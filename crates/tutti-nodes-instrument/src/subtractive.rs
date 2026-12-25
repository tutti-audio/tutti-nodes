//! [`SubtractiveVoice`]: an oscillator through a filter, with an envelope for the level and one
//! for the cutoff.

mod filter;
mod oscillator;

use tutti_buffers::Float;
use tutti_dsp_interpolation::{Lerp, Ramp};
use tutti_dsp_oscillator::OscillatorStep;
use tutti_dsp_section::Section;
use tutti_param::Param;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, Cents, Hz, Normalized, SampleRate, Samples, Seconds, Semitones};
use tutti_voice_allocation::{Glide, NoteControl, NoteStart, NoteVoice};

use crate::channel::VoiceChannel;
use crate::channel_ramps::ChannelRamps;
use crate::envelope::{NoteEnvelope, Stages, Times};
use crate::instrument::GAIN_RAMP;
use crate::level::{tremolo_gain, velocity_gain};
use crate::modulation::Modulation;
use crate::pitch::{NotePitch, hertz};
use crate::strip::ChannelStrip;
use crate::vibrato::Vibrato;
use crate::voice::{InstrumentVoice, VoiceOutputs};

pub use filter::{SvfCells, SvfFilter, SvfResponse, VoiceFilter};
use oscillator::VoiceOscillator;
pub use oscillator::Wave;

/// The frames between two reads of the filter's envelope, the pitch and the modulation, counted
/// from the note's start.
const GRID: usize = 16;

/// The key that key tracking leaves the cutoff at, middle C.
const TRACKED_FROM: f64 = 60.0;

/// The highest cutoff a cell is read as: beyond any filter's range, and small enough that its
/// ramp stays finite.
const MOST_HERTZ: f64 = 1.0e9;

/// The most cents an amount cell is read as, either way, for the same reason.
const MOST_CENTS: f64 = 1.0e6;

/// The cells of one envelope.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct EnvelopeControls {
    /// The attack time.
    pub attack: Param<Seconds>,
    /// The time a fall across the whole scale takes in the decay.
    pub decay: Param<Seconds>,
    /// The level the envelope keeps while its key is down.
    pub sustain: Param<Normalized>,
    /// The time a fall across the whole scale takes in the release.
    pub release: Param<Seconds>,
}

impl EnvelopeControls {
    fn new(attack: f64, decay: f64, sustain: f64, release: f64) -> Self {
        Self {
            attack: Param::new(Seconds::new(attack)),
            decay: Param::new(Seconds::new(decay)),
            sustain: Param::new(Normalized::clamped(sustain)),
            release: Param::new(Seconds::new(release)),
        }
    }

    fn read(&self) -> Stages {
        Stages {
            attack: self.attack.load(),
            decay: self.decay.load(),
            sustain: self.sustain.load(),
            release: self.release.load(),
        }
    }
}

/// The cells an app writes to move the [`SubtractiveVoice`]s cloned from one; clones share the
/// cells.
///
/// A new note takes what the cells say at once. A write moves a sounding note from the next
/// span its voice renders: the pulse width, the cutoff, the filter's cells, the key tracking
/// and the two amounts reach what was written in a straight line over [`GAIN_RAMP`], and the
/// envelopes take their new times and levels where their stages stand. A value that is not
/// finite, of the cutoff or an amount, is not taken: the one before it stays.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct SubtractiveControls<F: VoiceFilter> {
    /// The oscillator's wave; a saw at first. A write reaches the notes that start after it:
    /// a sounding note keeps its wave.
    pub wave: Param<Wave>,
    /// The width of the pulse wave as a part of its cycle; a half at first.
    pub pulse_width: Param<Normalized>,
    /// The cutoff of the filter; 2 kHz at first.
    pub cutoff: Param<Hz>,
    /// The filter's own cells.
    pub filter: F::Cells,
    /// How far the cutoff follows the note's pitch: 0, not at all, at first; 1, a semitone of
    /// cutoff for a semitone of pitch, about middle C.
    pub key_track: Param<Normalized>,
    /// How far the filter's envelope moves the cutoff at its full level; 0 at first.
    pub envelope_amount: Param<Cents>,
    /// How far the softest velocity moves the cutoff from where the hardest leaves it: the
    /// cutoff moves by this times `velocity - 1`, the velocity from 0 to 1; 0 at first.
    pub velocity_amount: Param<Cents>,
    /// The envelope of the level: 5 ms, 100 ms, 0.8 and 200 ms at first.
    pub amplitude_envelope: EnvelopeControls,
    /// The envelope of the cutoff: 5 ms, 200 ms, 0 and 200 ms at first.
    pub filter_envelope: EnvelopeControls,
}

/// The values of the [`SubtractiveControls`] a voice last read.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settings<S> {
    pulse_width: f64,
    cutoff: f64,
    resonance: f64,
    shape: S,
    key_track: f64,
    envelope_amount: f64,
    velocity_amount: f64,
    amplitude: Stages,
    contour: Stages,
}

/// `value` within `-most` to `most`, or `before` where it is not finite.
fn finite_or(value: f64, most: f64, before: f64) -> f64 {
    if value.is_finite() {
        value.clamp(-most, most)
    } else {
        before
    }
}

impl<F: VoiceFilter> SubtractiveControls<F> {
    /// What the cells say, with `before` for a value that is not finite.
    fn read(&self, before: &Settings<F::Shape>) -> Settings<F::Shape> {
        let (resonance, shape) = F::read(&self.filter);
        Settings {
            pulse_width: self.pulse_width.load().get(),
            cutoff: finite_or(self.cutoff.load().get(), MOST_HERTZ, before.cutoff),
            resonance,
            shape,
            key_track: self.key_track.load().get(),
            envelope_amount: finite_or(
                self.envelope_amount.load().get(),
                MOST_CENTS,
                before.envelope_amount,
            ),
            velocity_amount: finite_or(
                self.velocity_amount.load().get(),
                MOST_CENTS,
                before.velocity_amount,
            ),
            amplitude: self.amplitude_envelope.read(),
            contour: self.filter_envelope.read(),
        }
    }
}

/// The cells' values on their way to what was last read.
#[derive(Clone, Debug)]
struct CellRamps {
    pulse_width: Ramp<f64>,
    cutoff: Ramp<f64>,
    resonance: Ramp<f64>,
    key_track: Ramp<f64>,
    envelope_amount: Ramp<f64>,
    velocity_amount: Ramp<f64>,
}

impl CellRamps {
    /// At what `read` says, each moving over `steps` frames.
    fn new<S>(read: &Settings<S>, steps: Samples) -> Self {
        let at = |value| Ramp::new(value).with_steps(steps);
        Self {
            pulse_width: at(read.pulse_width),
            cutoff: at(read.cutoff),
            resonance: at(read.resonance),
            key_track: at(read.key_track),
            envelope_amount: at(read.envelope_amount),
            velocity_amount: at(read.velocity_amount),
        }
    }

    fn aim<S>(&mut self, read: &Settings<S>) {
        self.pulse_width.retarget(read.pulse_width);
        self.cutoff.retarget(read.cutoff);
        self.resonance.retarget(read.resonance);
        self.key_track.retarget(read.key_track);
        self.envelope_amount.retarget(read.envelope_amount);
        self.velocity_amount.retarget(read.velocity_amount);
    }
}

/// What a voice reads on its grid and moves between in a straight line.
#[derive(Clone, Copy, Debug)]
struct Point<C> {
    /// The oscillator's frequency.
    hertz: f64,
    pulse_width: f64,
    /// The LFO's value.
    wave: f64,
    filter: C,
}

/// The straight line from `from` to `to` at `frame` of a grid.
fn between(from: f64, to: f64, frame: usize) -> f64 {
    from + (to - from) * (frame as f64 / GRID as f64)
}

/// A subtractive voice: a band-limited oscillator through a filter whose cutoff an envelope, the
/// keyboard, the velocity and the channel move, and an envelope for its level.
///
/// The filter is a type, [`SvfFilter`], given to [`new`](Self::new); its cells are in
/// [`SubtractiveControls::filter`]. [`SynthVoice`](crate::SynthVoice) is the small example of a
/// voice; this one is an instrument's.
///
/// ```
/// use tutti_nodes_instrument::{Instrument, MelodicPatch, SubtractiveVoice, SvfFilter};
/// use tutti_units::Cents;
/// use tutti_voice_allocation::VoiceConfig;
///
/// let (voice, controls) = SubtractiveVoice::new(SvfFilter);
/// controls.envelope_amount.store(Cents::new(3_600.0));
/// let (node, _controls) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
/// # let _ = node;
/// ```
///
/// # Pitch and level
///
/// The pitch is that of a [`SynthVoice`](crate::SynthVoice): equal temperament with A4 at
/// 440 Hz, moved by the key's tuning, the channel's pitch, a glide and the vibrato, or the
/// note's per-note pitch. The level is the amplitude envelope times the square of the velocity,
/// the channel's [`amplitude`](Modulation::amplitude) and the LFO's
/// [`lfo_amplitude`](Modulation::lfo_amplitude).
///
/// # The cutoff
///
/// Everything that moves the cutoff is added once, in cents, and the result moved into the
/// filter's range:
///
/// ```text
/// cutoff * 2^((key_track * (pitch - 60) * 100
///            + envelope_amount * filter_envelope
///            + velocity_amount * (velocity - 1)
///            + 4800 * cc74
///            + filter_cutoff
///            + lfo * lfo_filter) / 1200)
/// ```
///
/// `pitch` is the note's in semitones without its vibrato; `cc74` is
/// [`SoundControllers::brightness`](crate::SoundControllers::brightness), from -1 to 1;
/// `filter_cutoff` and `lfo_filter` are the [`Modulation`]'s.
///
/// # The grid
///
/// The filter's envelope, the pitch, the LFO and the cutoff are read every 16 frames counted
/// from the note's start and reached in a straight line over the next 16, so what a voice
/// renders does not depend on how its frames are cut into calls, and these lag by 16 frames.
/// The amplitude envelope moves with every frame, so a note ends at its frame.
///
/// # Sound Controllers
///
/// As a [`SynthVoice`](crate::SynthVoice) does, with two differences: the times of CC 72, 73 and
/// 75 move both envelopes, and CC 71 moves the resonance by the filter's own law (see the filter
/// type). The LFO is a sine at [`LFO_RATE`](crate::LFO_RATE), moved by CC 76 to 78.
///
/// # Level, pan and sends
///
/// The voice is one signal that a [`ChannelStrip`] places, as a
/// [`SynthVoice`](crate::SynthVoice)'s is.
#[derive(Clone, Debug)]
pub struct SubtractiveVoice<F: VoiceFilter> {
    controls: SubtractiveControls<F>,
    filter: F,
    rate: SampleRate,
    pitch: NotePitch,
    /// The velocity the note was struck with, from 0 to 1.
    velocity: f64,
    gain: f64,
    oscillator: VoiceOscillator,
    read: Settings<F::Shape>,
    cells: CellRamps,
    /// The filter's shape on its way from the first to the second, and how far it is, from 0
    /// to 1.
    shapes: (F::Shape, F::Shape),
    reshaped: Ramp<f64>,
    vibrato: Vibrato,
    times: Times,
    channel: ChannelRamps,
    amplitude: NoteEnvelope,
    contour: NoteEnvelope,
    /// The frames since the last grid point.
    since: usize,
    /// The values at the last two grid points; `None` before the note's first.
    points: Option<[Point<F::Coefficients>; 2]>,
    /// Whether the note has given no frame.
    fresh: bool,
    state: <F::Coefficients as Section>::State,
    strip: ChannelStrip,
}

impl<F: VoiceFilter> SubtractiveVoice<F> {
    /// A voice with `filter`, at rest, and the cells that move it and its clones.
    #[must_use]
    pub fn new(filter: F) -> (Self, SubtractiveControls<F>) {
        let controls = SubtractiveControls {
            wave: Param::new(Wave::Saw),
            pulse_width: Param::new(Normalized::clamped(0.5)),
            cutoff: Param::new(Hz::new(2_000.0)),
            filter: F::cells(),
            key_track: Param::new(Normalized::MIN),
            envelope_amount: Param::new(Cents::new(0.0)),
            velocity_amount: Param::new(Cents::new(0.0)),
            amplitude_envelope: EnvelopeControls::new(0.005, 0.1, 0.8, 0.2),
            filter_envelope: EnvelopeControls::new(0.005, 0.2, 0.0, 0.2),
        };
        let rate = SampleRate::HZ_48000;
        let (resonance, shape) = F::read(&controls.filter);
        let read = controls.read(&Settings {
            pulse_width: 0.5,
            cutoff: 2_000.0,
            resonance,
            shape,
            key_track: 0.0,
            envelope_amount: 0.0,
            velocity_amount: 0.0,
            amplitude: controls.amplitude_envelope.read(),
            contour: controls.filter_envelope.read(),
        });
        let design = read.amplitude.design(Times::default(), rate);
        let voice = Self {
            filter,
            rate,
            pitch: NotePitch::new(),
            velocity: 0.0,
            gain: 0.0,
            oscillator: VoiceOscillator::new(Wave::Saw),
            read,
            cells: CellRamps::new(&read, Samples::new(0)),
            shapes: (read.shape, read.shape),
            reshaped: Ramp::new(1.0),
            vibrato: Vibrato::new(rate),
            times: Times::default(),
            channel: ChannelRamps::new(Samples::new(0)),
            amplitude: NoteEnvelope::new(design),
            contour: NoteEnvelope::new(read.contour.design(Times::default(), rate)),
            since: 0,
            points: None,
            fresh: true,
            state: Default::default(),
            strip: ChannelStrip::new(rate),
            controls: controls.clone(),
        };
        (voice, controls)
    }

    /// The frames of [`GAIN_RAMP`].
    fn ramp_frames(&self) -> Samples {
        // `as` saturates, and a rate is positive.
        Samples::new((GAIN_RAMP.get() * self.rate.get()).round() as usize)
    }

    /// Takes the cells as they are, with nothing on its way, for a note that starts.
    fn take_cells(&mut self) {
        self.read = self.controls.read(&self.read);
        let steps = self.ramp_frames();
        self.cells = CellRamps::new(&self.read, steps);
        self.shapes = (self.read.shape, self.read.shape);
        self.reshaped = Ramp::new(1.0);
        self.channel = ChannelRamps::new(steps);
        self.times = Times::default();
        self.oscillator = VoiceOscillator::new(self.controls.wave.load());
        self.state = Default::default();
        self.since = 0;
        self.points = None;
        self.fresh = true;
    }

    /// Reads the cells and the channel for a note that is sounding, and aims it at them.
    fn follow(&mut self, modulation: &Modulation) {
        let sound = modulation.sound;
        let read = self.controls.read(&self.read);
        let times = Times::from(sound);
        if read != self.read || times != self.times {
            self.read = read;
            self.times = times;
            self.cells.aim(&read);
            self.amplitude
                .follow(read.amplitude.design(times, self.rate), self.fresh);
            self.contour
                .follow(read.contour.design(times, self.rate), self.fresh);
        }
        self.vibrato.follow(sound, self.fresh, self.rate);
        self.channel
            .follow(modulation, self.fresh, F::emphasis(sound.resonance));
        self.fresh = false;
    }

    /// Writes the next `out.len()` frames of the voice's one signal, with `modulation` on it.
    fn render_mono<S: Float>(&mut self, modulation: &Modulation, out: &mut [S]) {
        if self.amplitude.is_idle() {
            out.fill(S::ZERO);
            return;
        }
        self.follow(modulation);
        let bend = modulation.bend.get();
        let mut done = 0;
        // Each turn renders at least one frame.
        while done < out.len() {
            if self.amplitude.is_idle() {
                out[done..].fill(S::ZERO);
                return;
            }
            let frames = (GRID - self.since).min(out.len() - done);
            self.render_chunk(bend, &mut out[done..done + frames]);
            done += frames;
        }
    }

    /// Writes `out`, which ends at the next grid point or before it.
    fn render_chunk<S: Float>(&mut self, bend: f64, out: &mut [S]) {
        let frames = Samples::new(out.len());
        let glide = self.pitch.glide.block(frames);
        let pulse_width = self.cells.pulse_width.block(frames);
        let cutoff = self.cells.cutoff.block(frames);
        let resonance = self.cells.resonance.block(frames);
        let key_track = self.cells.key_track.block(frames);
        let envelope_amount = self.cells.envelope_amount.block(frames);
        let velocity_amount = self.cells.velocity_amount.block(frames);
        if self.since == 0 && !self.reshaped.is_moving() && self.shapes.1 != self.read.shape {
            self.shapes = (self.shapes.1, self.read.shape);
            self.reshaped = Ramp::new(0.0).with_steps(self.ramp_frames());
            self.reshaped.retarget(1.0);
        }
        let reshaped = self.reshaped.block(frames);
        let vibrato = self.channel.vibrato.block(frames);
        let brightness = self.channel.brightness.block(frames);
        let swell = self.channel.swell.block(frames);
        let sweep = self.channel.sweep.block(frames);
        let tremolo = self.channel.tremolo.block(frames);
        let emphasis = self.channel.emphasis.block(frames);

        if self.since == 0 {
            let pitch = self.pitch.pitch() + bend + glide.value_at(0);
            let wave = self.vibrato.lfo.value().get();
            let shaken = self.vibrato.shake.value().get() * vibrato.value_at(0) / 100.0;
            let cents = key_track.value_at(0) * (pitch - TRACKED_FROM) * 100.0
                + envelope_amount.value_at(0) * self.contour.level().get()
                + velocity_amount.value_at(0) * (self.velocity - 1.0)
                + brightness.value_at(0)
                + wave * sweep.value_at(0);
            let hz = Hz::new(cutoff.value_at(0) * (cents / 1200.0).exp2());
            let design = |shape| {
                let (resonance, emphasis) = (resonance.value_at(0), emphasis.value_at(0));
                self.filter
                    .design(hz, resonance, emphasis, shape, self.rate)
            };
            let mut filter = design(self.shapes.1);
            let along = reshaped.value_at(0);
            if along < 1.0 {
                const PARTS: u32 = 1 << 16;
                let part = (along * f64::from(PARTS)) as u32;
                filter = design(self.shapes.0).lerp(&filter, part, PARTS);
            }
            let next = Point {
                hertz: hertz(pitch + shaken),
                pulse_width: pulse_width.value_at(0),
                wave,
                filter,
            };
            let last = self.points.map_or(next, |[_, last]| last);
            self.points = Some([last, next]);
        }
        let Some([from, to]) = self.points else {
            return;
        };

        let since = self.since;
        let rate = self.rate;
        let step = |hz: f64| OscillatorStep::<f32>::new(Hz::new(hz), rate);
        let steady = step(to.hertz);
        let mut raw = [0.0_f32; GRID];
        let raw = &mut raw[..out.len()];
        self.oscillator.fill(raw, |frame| {
            let at = since + frame;
            let step = if from.hertz == to.hertz {
                steady
            } else {
                step(between(from.hertz, to.hertz, at))
            };
            let width = between(from.pulse_width, to.pulse_width, at);
            (step, Normalized::clamped(width))
        });

        for (frame, (sample, &raw)) in out.iter_mut().zip(raw.iter()).enumerate() {
            if self.amplitude.is_idle() {
                *sample = S::ZERO;
                continue;
            }
            let at = since + frame;
            let filter = if from.filter == to.filter {
                to.filter
            } else {
                from.filter.lerp(&to.filter, at as u32, GRID as u32)
            };
            let filtered = filter.tick(&mut self.state, f64::from(raw));
            let wave = between(from.wave, to.wave, at);
            let level = self.amplitude.level().get()
                * self.gain
                * swell.value_at(frame)
                * tremolo_gain(tremolo.value_at(frame), wave);
            self.amplitude.advance(Samples::new(1));
            *sample = S::from_design(filtered * level);
        }
        reset_unbounded::<F::Coefficients>(&mut self.state);
        self.contour.advance(frames);
        self.vibrato.lfo.advance(frames);
        self.vibrato.shake.advance(frames);
        self.since = (self.since + out.len()) % GRID;
    }
}

/// Clears a filter's state that is no longer finite, which would otherwise stay so for the rest
/// of the note.
fn reset_unbounded<C: Section>(state: &mut C::State) {
    if !C::is_finite(state) {
        *state = Default::default();
    }
}

impl<F: VoiceFilter> NoteVoice for SubtractiveVoice<F> {
    type Context = ();

    fn start(&mut self, note: &NoteStart, (): &()) {
        self.pitch.note(note.key, note.tune, note.glide, self.rate);
        self.velocity = f64::from(note.velocity.get()) / f64::from(u16::MAX);
        self.gain = velocity_gain(note.velocity);
        self.vibrato.restart();
        self.take_cells();
        self.amplitude
            .start(self.read.amplitude.design(self.times, self.rate));
        self.contour
            .start(self.read.contour.design(self.times, self.rate));
        self.strip.restart();
    }

    fn retarget(&mut self, key: NoteNumber, tune: Semitones, _: Velocity, glide: Option<Glide>) {
        self.pitch.note(key, tune, glide, self.rate);
        self.amplitude.retrigger();
        self.contour.retrigger();
    }

    fn tune(&mut self, tune: Semitones) {
        self.pitch.tune(tune);
    }

    fn release(&mut self, _: Velocity) {
        self.amplitude.release();
        self.contour.release();
    }

    fn recapture(&mut self) {
        self.amplitude.recapture();
        self.contour.recapture();
    }

    fn damp(&mut self) {
        self.amplitude.damp();
        self.contour.damp();
    }

    fn control(&mut self, control: NoteControl) {
        if let NoteControl::Pitch(pitch) = control {
            self.pitch.tell(pitch.to_semitones());
        }
    }

    fn reset_controls(&mut self) {
        self.pitch.forget();
    }

    fn level(&self) -> Amplitude {
        Amplitude::clamped(self.amplitude.level().get() * self.gain)
    }
}

impl<F: VoiceFilter> InstrumentVoice for SubtractiveVoice<F> {
    fn prepare(&mut self, rate: SampleRate) {
        self.rate = rate;
        self.vibrato = Vibrato::new(rate);
        self.take_cells();
        self.amplitude = NoteEnvelope::new(self.read.amplitude.design(self.times, rate));
        self.contour = NoteEnvelope::new(self.read.contour.design(self.times, rate));
        self.strip = ChannelStrip::new(rate);
    }

    fn render<S: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        (): &(),
        mut out: VoiceOutputs<'_, S>,
    ) {
        self.render_mono(&channel.modulation, out.main[0]);
        self.strip.apply(channel, &mut out);
    }

    fn is_at_rest(&self) -> bool {
        self.amplitude.is_idle()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tutti_dsp_section::{Svf, SvfCoefficients, SvfState};
    use tutti_units::Q;

    /// No cell can drive the filter's state out of range, so this hands the reset such a state.
    #[test]
    fn a_state_that_is_no_longer_finite_is_cleared() {
        let filter = SvfCoefficients::from(Svf::<f64>::lowpass_clamped(
            Hz::new(1_000.0),
            Q::BUTTERWORTH,
            SampleRate::HZ_48000,
        ));
        let mut state = SvfState::default();
        filter.tick(&mut state, f64::INFINITY);
        assert!(!SvfCoefficients::is_finite(&state));
        reset_unbounded::<SvfCoefficients<f64>>(&mut state);
        assert_eq!(state, SvfState::default());
    }
}
