//! [`SubtractiveVoice`]: two oscillators and noise through a filter, with an envelope for the
//! level and one for the cutoff.

mod filter;
mod oscillator;

use std::sync::Arc;

use tutti_buffers::Float;
use tutti_dsp_interpolation::{Lerp, Ramp};
use tutti_dsp_noise::Noise;
use tutti_dsp_oscillator::{LfoWave, OscillatorStep, PulseWidth, UnisonTarget};
use tutti_dsp_section::Section;
use tutti_param::{Controls, Param, Stepped};
use tutti_ump::midi2::{ControlValue, RegisteredPerNoteController, Velocity};
use tutti_units::{
    Amplitude, Bipolar, Cents, Gain, Hz, Normalized, PhaseStep, RoundFrom, RunningPhase,
    SampleRate, Samples, Seconds, Semitones,
};
use tutti_voice_allocation::{Glide, NoteControl, NoteStart, NoteVoice, VoicePitch};

use crate::channel::VoiceChannel;
use crate::channel_ramps::{BRIGHTNESS_RANGE, ChannelRamps};
use crate::envelope::{NoteEnvelope, Stages, Times};
use crate::instrument::GAIN_RAMP;
use crate::level::{tremolo_gain, velocity_gain};
use crate::modulation::Modulation;
use crate::pitch::{GlidingPitch, hertz};
use crate::strip::ChannelStrip;
use crate::synth::LFO_RATE;
use crate::vibrato::Vibrato;
use crate::voice::{InstrumentVoice, VoiceOutputs};

pub use filter::{
    LadderCells, LadderFilter, LadderSaturation, LadderType, SvfCells, SvfFilter, SvfResponse,
    VoiceFilter,
};
pub use oscillator::Wave;
use oscillator::{Copies, VoiceOscillator};
pub use tutti_dsp_noise::NoiseColour;
pub use tutti_dsp_oscillator::{Unison, UnisonCopies};

/// The frames between two reads of the filter's envelope, the pitch and the modulation, counted
/// from the note's start.
const CONTROL_FRAMES: usize = 16;

/// The key that key tracking leaves the cutoff at, middle C.
const KEY_TRACK_CENTRE: f64 = 60.0;

/// The highest cutoff a cell is read as: beyond any filter's range, and small enough that its
/// ramp stays finite.
const MOST_HERTZ: f64 = 1.0e9;

/// The most cents an amount cell is read as, either way, for the same reason.
const MOST_CENTS: f64 = 1.0e6;

/// The fastest rate the LFO's cell is read as.
const MOST_LFO_HERTZ: f64 = 1_000.0;

/// The shape of a [`SubtractiveVoice`]'s LFO, the slow wave that makes its vibrato.
///
/// General MIDI 2 allows these two for vibrato.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LfoShape {
    /// A sine.
    #[default]
    Sine,
    /// A triangle.
    Triangle,
}

/// The controls of one envelope: how a note's loudness or brightness changes over time.
///
/// A [`SubtractiveVoice`] has two, in [`SubtractiveControls`].
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub struct EnvelopeControls {
    /// The attack: how long a new note takes to rise.
    pub attack: Param<Seconds>,
    /// The time a fall across the whole scale takes in the decay.
    pub decay: Param<Seconds>,
    /// The level the envelope keeps while the key is down, from 0 to 1.
    pub sustain: Param<Normalized>,
    /// The time a fall across the whole scale takes after the key is up.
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

/// The controls of a [`SubtractiveVoice`], shared by every voice cloned from one.
///
/// A new note takes the values as they are. A new value moves a sounding note from the next stretch
/// its voice renders. See [`SubtractiveVoice`] for an example.
///
/// # How a sounding note takes a new value
///
/// - A wave fades into the next over [`GAIN_RAMP`]. A change made during a fade starts when it
///   ends.
/// - The pulse widths, tuning, unison, cutoff, filter controls, key tracking and the two amounts
///   glide to the new value in a straight line over [`GAIN_RAMP`]. So do the mix levels and the LFO
///   depths.
/// - The envelopes take new times and levels where their stages stand.
///
/// A value in cents or hertz that is not finite (NaN or an infinity) is not taken: the one before
/// stays.
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub struct SubtractiveControls<F: VoiceFilter> {
    /// The first oscillator's wave. A saw at first.
    pub wave_1: Param<Wave>,
    /// The second oscillator's wave. A saw at first.
    pub wave_2: Param<Wave>,
    /// The part of its cycle that the first oscillator's pulse is high. A half at first.
    pub pulse_width_1: Param<Normalized>,
    /// The same for the second oscillator. A half at first.
    pub pulse_width_2: Param<Normalized>,
    /// The second oscillator's pitch over the first's, in cents (hundredths of a semitone). 0 at
    /// first.
    pub tune_2: Param<Cents>,
    /// How far the highest copy of a unison is from the note, and as far the lowest: 0 to
    /// [`Unison::MAX_DETUNE`], 20 cents at first. A voice of one copy does not read it.
    pub detune: Param<Cents>,
    /// How wide the copies of a unison stand: 0 is all in the middle, 1 from hard left to hard
    /// right. A half at first.
    pub spread: Param<Normalized>,
    /// The gain of a unison's outer copies against its middle one. 1 at first.
    pub blend: Param<Normalized>,
    /// The cutoff of the filter. 2 kHz at first.
    pub cutoff: Param<Hz>,
    /// The filter's own controls.
    pub filter: F::Cells,
    /// How far the cutoff follows the note's pitch, around middle C: 0 not at all, 1 a semitone for
    /// a semitone. 0 at first.
    pub key_track: Param<Normalized>,
    /// How far the filter's envelope moves the cutoff at its full level. 0 at first.
    pub envelope_amount: Param<Cents>,
    /// How far the softest velocity moves the cutoff from where the hardest leaves it: by this
    /// times `velocity - 1`, the velocity from 0 to 1. 0 at first.
    pub velocity_amount: Param<Cents>,
    /// How far the note's pressure (Polyphonic Key Pressure, or a Member Channel's Channel
    /// Pressure) moves the cutoff at its full value. 0 at first.
    pub pressure_amount: Param<Cents>,
    /// The first oscillator's level into the filter. 1 at first.
    pub level_1: Param<Normalized>,
    /// The second oscillator's level into the filter. 0 at first.
    pub level_2: Param<Normalized>,
    /// The noise's level into the filter. 0 at first. Its colour is the voice's
    /// ([`SubtractiveVoice::with_noise_colour`]).
    pub noise: Param<Normalized>,
    /// The rate of the LFO, [`LFO_RATE`] at first, from 0 to 1 kHz.
    ///
    /// CC 76 moves it from there. A new value moves a sounding note's LFO from where it stands.
    pub lfo_rate: Param<Hz>,
    /// The LFO's wave, a sine at first. A new value reaches the notes that start after it.
    pub lfo_wave: Param<LfoShape>,
    /// How far the LFO moves the cutoff either side, 0 at first.
    ///
    /// A destination's [`lfo_filter`](Modulation::lfo_filter) adds to it.
    pub lfo_cutoff: Param<Cents>,
    /// How far the LFO moves both pulses' widths either side. 0 at first.
    pub lfo_pulse_width: Param<Normalized>,
    /// The envelope of the loudness: 5 ms, 100 ms, 0.8 and 200 ms at first.
    pub amplitude_envelope: EnvelopeControls,
    /// The envelope of the cutoff: 5 ms, 200 ms, 0 and 200 ms at first.
    pub filter_envelope: EnvelopeControls,
}

/// The values of the [`SubtractiveControls`] a voice last read.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settings<S> {
    wave_1: Wave,
    wave_2: Wave,
    pulse_width_1: f64,
    pulse_width_2: f64,
    tune_2: f64,
    detune: f64,
    spread: f64,
    blend: f64,
    cutoff: f64,
    resonance: f64,
    shape: S,
    key_track: f64,
    envelope_amount: f64,
    velocity_amount: f64,
    pressure_amount: f64,
    level_1: f64,
    level_2: f64,
    noise: f64,
    lfo_rate: f64,
    lfo_cutoff: f64,
    lfo_pulse_width: f64,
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
            wave_1: self.wave_1.load(),
            wave_2: self.wave_2.load(),
            pulse_width_1: self.pulse_width_1.load().get(),
            pulse_width_2: self.pulse_width_2.load().get(),
            tune_2: finite_or(self.tune_2.load().get(), MOST_CENTS, before.tune_2),
            detune: finite_or(self.detune.load().get(), MOST_CENTS, before.detune),
            spread: self.spread.load().get(),
            blend: self.blend.load().get(),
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
            pressure_amount: finite_or(
                self.pressure_amount.load().get(),
                MOST_CENTS,
                before.pressure_amount,
            ),
            level_1: self.level_1.load().get(),
            level_2: self.level_2.load().get(),
            noise: self.noise.load().get(),
            lfo_rate: finite_or(self.lfo_rate.load().get(), MOST_LFO_HERTZ, before.lfo_rate)
                .max(0.0),
            lfo_cutoff: finite_or(self.lfo_cutoff.load().get(), MOST_CENTS, before.lfo_cutoff),
            lfo_pulse_width: self.lfo_pulse_width.load().get(),
            amplitude: self.amplitude_envelope.read(),
            contour: self.filter_envelope.read(),
        }
    }
}

/// The cells' values on their way to what was last read.
#[derive(Clone, Debug)]
struct CellRamps {
    pulse_width_1: Ramp<f64>,
    pulse_width_2: Ramp<f64>,
    tune_2: Ramp<f64>,
    detune: Ramp<f64>,
    spread: Ramp<f64>,
    blend: Ramp<f64>,
    cutoff: Ramp<f64>,
    resonance: Ramp<f64>,
    key_track: Ramp<f64>,
    envelope_amount: Ramp<f64>,
    velocity_amount: Ramp<f64>,
    pressure_amount: Ramp<f64>,
    level_1: Ramp<f64>,
    level_2: Ramp<f64>,
    noise: Ramp<f64>,
    lfo_cutoff: Ramp<f64>,
    lfo_pulse_width: Ramp<f64>,
}

impl CellRamps {
    /// At what `read` says, each moving over `steps` frames.
    fn new<S>(read: &Settings<S>, steps: Samples) -> Self {
        let at = |value| Ramp::new(value).with_steps(steps);
        Self {
            pulse_width_1: at(read.pulse_width_1),
            pulse_width_2: at(read.pulse_width_2),
            tune_2: at(read.tune_2),
            detune: at(read.detune),
            spread: at(read.spread),
            blend: at(read.blend),
            cutoff: at(read.cutoff),
            resonance: at(read.resonance),
            key_track: at(read.key_track),
            envelope_amount: at(read.envelope_amount),
            velocity_amount: at(read.velocity_amount),
            pressure_amount: at(read.pressure_amount),
            level_1: at(read.level_1),
            level_2: at(read.level_2),
            noise: at(read.noise),
            lfo_cutoff: at(read.lfo_cutoff),
            lfo_pulse_width: at(read.lfo_pulse_width),
        }
    }

    fn retarget<S>(&mut self, read: &Settings<S>) {
        self.pulse_width_1.retarget(read.pulse_width_1);
        self.pulse_width_2.retarget(read.pulse_width_2);
        self.tune_2.retarget(read.tune_2);
        self.detune.retarget(read.detune);
        self.spread.retarget(read.spread);
        self.blend.retarget(read.blend);
        self.cutoff.retarget(read.cutoff);
        self.resonance.retarget(read.resonance);
        self.key_track.retarget(read.key_track);
        self.envelope_amount.retarget(read.envelope_amount);
        self.velocity_amount.retarget(read.velocity_amount);
        self.pressure_amount.retarget(read.pressure_amount);
        self.level_1.retarget(read.level_1);
        self.level_2.retarget(read.level_2);
        self.noise.retarget(read.noise);
        self.lfo_cutoff.retarget(read.lfo_cutoff);
        self.lfo_pulse_width.retarget(read.lfo_pulse_width);
    }
}

/// What a note's own controllers say, each value on its way there in a straight line.
#[derive(Clone, Debug)]
struct NoteRamps {
    /// The note's pressure, from 0 to 1.
    pressure: Ramp<f64>,
    /// Its Sound Controller 5, from -1 to 1.
    timbre: Ramp<f64>,
    /// The gain of its Per-Note Volume.
    volume: Ramp<f64>,
}

impl NoteRamps {
    /// The values of a note that has been told nothing.
    fn new(steps: Samples) -> Self {
        let at = |value| Ramp::new(value).with_steps(steps);
        Self {
            pressure: at(0.0),
            timbre: at(0.0),
            volume: at(1.0),
        }
    }

    /// Takes the targets as they are, for a note that has given no frame.
    fn snap_to_targets(&mut self) {
        self.pressure.jump_to_target();
        self.timbre.jump_to_target();
        self.volume.jump_to_target();
    }
}

/// SplitMix64's output of `state`.
fn split_mix(state: u64) -> u64 {
    let mut z = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// What a note's random figures follow from, so that two notes do not share them: the voice's
/// seed, the note's Channel and key, and its count among the voice's notes.
fn note_seed(seed: u64, channel: u8, key: u8, count: u64) -> u64 {
    [u64::from(channel) << 8 | u64::from(key), count]
        .into_iter()
        .fold(seed, |state, word| split_mix(state ^ word))
}

/// The stream of a note's noise, after its two oscillators'.
const NOISE_STREAM: u64 = 2;

/// The phases the copies of `oscillator` start from: the start of the cycle for one copy, and
/// for more a random one each, as Szabo's supersaw has.
fn phases(note: u64, oscillator: u64, copies: UnisonCopies) -> [RunningPhase; Unison::MAX_COPIES] {
    core::array::from_fn(|copy| {
        if copies.get() == 1 {
            RunningPhase::ZERO
        } else {
            let word = split_mix(split_mix(note ^ oscillator) ^ copy as u64);
            RunningPhase::ZERO.wrapping_add(PhaseStep::new(word))
        }
    })
}

/// What a voice reads on its grid and moves between in a straight line.
#[derive(Clone, Copy, Debug)]
struct Point<C> {
    /// The LFO's value.
    wave: f64,
    filter: C,
}

/// The straight line from `from` to `to` at `frame` of a grid.
fn between(from: f64, to: f64, frame: usize) -> f64 {
    from + (to - from) * (frame as f64 / CONTROL_FRAMES as f64)
}

/// A synthesizer voice: two oscillators and noise, shaped by a filter and two envelopes.
///
/// An *oscillator* is a repeating wave. A *filter* takes away part of the sound; its *cutoff* is
/// where. This voice's cutoff moves with an envelope, the key, the velocity, the channel and the
/// note's own controllers. A second envelope shapes the loudness.
///
/// The filter is a type, [`SvfFilter`] or [`LadderFilter`], given to [`new`](Self::new).
/// [`SynthVoice`](crate::SynthVoice) is the small voice; this one is for making instruments.
///
/// # Examples
///
/// A note whose filter opens and closes with the envelope:
///
/// ```
/// use tutti_nodes_instrument::{InstrumentVoice, Modulation, SubtractiveVoice, SvfFilter};
/// use tutti_units::Cents;
/// # use tutti_nodes_instrument::{Instrument, MelodicPatch};
/// # use tutti_voice_allocation::VoiceConfig;
///
/// let (voice, sound) = SubtractiveVoice::new(SvfFilter);
/// sound.envelope_amount.store(Cents::new(3_600.0)); // three octaves at the peak
/// let (node, _volume) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
/// # let _ = node;
/// ```
///
/// Send it notes as on the [crate page](crate#examples).
///
/// # Oscillators and unison
///
/// Each oscillator has its own wave, pulse width and level. The second is
/// [`tune_2`](SubtractiveControls::tune_2) from the first. A wave is one of [`Wave`]'s,
/// band-limited (no rough aliasing) as [`UnisonOscillator`](tutti_dsp_oscillator::UnisonOscillator)
/// reads them. The pulse has no mean at any width.
///
/// [`with_unison`](Self::with_unison) gives each oscillator several slightly out-of-tune copies, a
/// [`Unison`], which sounds wider. The [`detune`](SubtractiveControls::detune),
/// [`spread`](SubtractiveControls::spread) and [`blend`](SubtractiveControls::blend) controls set
/// them, and the constant-power pan law places each copy. A voice of one copy reads none of the
/// three.
///
/// One copy starts its cycle where the note starts. More copies start at random places, as the
/// supersaw of Szabo's thesis does. Each place follows from the voice's [seed](Self::with_seed),
/// the note's channel and key, its count among the voice's notes since `prepare`, the oscillator
/// and the copy. So the same events from `prepare` give the same output.
///
/// The voices of an instrument are clones of one. So two of them playing the same key as their
/// first notes start alike.
///
/// # Pitch and level
///
/// The pitch is that of a [`SynthVoice`](crate::SynthVoice): equal temperament with A4 at
/// 440 Hz, moved by the key's tuning, the channel's pitch, a glide and the vibrato, or the
/// note's per-note pitch. The level is the amplitude envelope times the square of the velocity,
/// the channel's [`amplitude`](Modulation::amplitude), the LFO's
/// [`lfo_amplitude`](Modulation::lfo_amplitude) and the note's Per-Note Volume.
///
/// # Per-note controllers
///
/// | Controller | Moves | By |
/// |---|---|---|
/// | Polyphonic Key Pressure | the cutoff | `pressure_amount` times the value from 0 to 1 |
/// | Sound Controller 5 (74) | the cutoff | 4800 cents times the value from -1 through 0 at the centre to 1 |
/// | Volume (7) | the level | the square of the value from 0 to 1; 1 until one is sent |
///
/// Each reaches a sounding note in a straight line over [`GAIN_RAMP`]. In an MPE zone a Member
/// Channel's CC 74 is its notes' Sound Controller 5 alone, so it moves the cutoff once.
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
///            + 4800 * timbre
///            + pressure_amount * pressure
///            + filter_cutoff
///            + lfo * (lfo_cutoff + lfo_filter)) / 1200)
/// ```
///
/// - `pitch` is the note's pitch in semitones, without its vibrato.
/// - `cc74` is [`SoundControllers::brightness`](crate::SoundControllers::brightness), from -1 to 1.
/// - `timbre` and `pressure` are the note's own.
/// - `filter_cutoff` and `lfo_filter` are the [`Modulation`]'s.
///
/// # The grid
///
/// The filter's envelope, the pitch, the LFO and the cutoff are read every 16 frames, counted from
/// the note's start, and reached in a straight line over the next 16. So they lag by 16 frames, and
/// the output does not depend on how the frames are divided into calls.
///
/// The loudness envelope moves at every frame, so a note ends at its frame.
///
/// # Sound Controllers
///
/// As a [`SynthVoice`](crate::SynthVoice) does, with two differences: the times of CC 72, 73 and
/// 75 move both envelopes, and CC 71 moves the resonance by the filter's own law (see the filter
/// type). The LFO has the rate and wave of its controls, moved by CC 76 to 78.
///
/// # Level, pan and sends
///
/// A voice of one copy is one signal that a [`ChannelStrip`] places, as a
/// [`SynthVoice`](crate::SynthVoice)'s is. A voice of a unison has a left and a right, each
/// through a filter of its own, which [`ChannelStrip::apply_stereo`] balances.
///
/// # Noise
///
/// Each note has noise of its own, from the same seed as its copies' places. It goes to the middle:
/// into both filters of a unison, 3 dB down in each.
#[derive(Clone, Debug)]
pub struct SubtractiveVoice<F: VoiceFilter> {
    /// Shared by the voices, so that the number of controls does not make a voice larger.
    controls: Arc<SubtractiveControls<F>>,
    filter: F,
    rate: SampleRate,
    pitch: GlidingPitch,
    /// The velocity the note was struck with, from 0 to 1.
    velocity: f64,
    gain: f64,
    unison: Unison,
    /// What the notes' random figures follow from.
    seed: u64,
    oscillators: [VoiceOscillator; 2],
    copies: Copies,
    read: Settings<F::Shape>,
    cells: CellRamps,
    /// The filter's shape on its way from the first to the second, and how far it is, from 0
    /// to 1.
    shapes: (F::Shape, F::Shape),
    reshape_progress: Ramp<f64>,
    vibrato: Vibrato,
    times: Times,
    channel: ChannelRamps,
    amplitude: NoteEnvelope,
    contour: NoteEnvelope,
    note: NoteRamps,
    noise_colour: NoiseColour,
    noise: Noise<f64>,
    /// The notes started since `prepare`.
    notes: u64,
    /// The frames since the last grid point.
    since: usize,
    /// The values at the last two grid points; `None` before the note's first.
    points: Option<[Point<F::Coefficients>; 2]>,
    /// Whether the note has given no frame.
    fresh: bool,
    /// The filter's state for the left and the right; a voice of one copy has one signal and
    /// uses the first.
    states: [<F::Coefficients as Section>::State; 2],
    strip: ChannelStrip,
}

impl<F: VoiceFilter> SubtractiveVoice<F> {
    /// Creates a voice with `filter`, at rest, and the controls that move it and its clones.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::{LadderFilter, SubtractiveVoice, Wave};
    /// use tutti_units::{Cents, Resonance};
    ///
    /// let (_voice, sound) = SubtractiveVoice::new(LadderFilter::default());
    /// sound.wave_2.store(Wave::Pulse);
    /// sound.tune_2.store(Cents::new(-1200.0)); // an octave below
    /// sound.filter.resonance.store(Resonance::clamped(0.5));
    /// assert_eq!(sound.cutoff.load().get(), 2000.0);
    /// ```
    #[must_use]
    pub fn new(filter: F) -> (Self, SubtractiveControls<F>) {
        let controls = SubtractiveControls {
            wave_1: Param::new(Wave::Saw),
            wave_2: Param::new(Wave::Saw),
            pulse_width_1: Param::new(Normalized::clamped(0.5)),
            pulse_width_2: Param::new(Normalized::clamped(0.5)),
            tune_2: Param::new(Cents::new(0.0)),
            detune: Param::new(Cents::new(20.0)),
            spread: Param::new(Normalized::clamped(0.5)),
            blend: Param::new(Normalized::MAX),
            pressure_amount: Param::new(Cents::new(0.0)),
            level_1: Param::new(Normalized::MAX),
            level_2: Param::new(Normalized::MIN),
            noise: Param::new(Normalized::MIN),
            lfo_rate: Param::new(LFO_RATE),
            lfo_wave: Param::new(LfoShape::Sine),
            lfo_cutoff: Param::new(Cents::new(0.0)),
            lfo_pulse_width: Param::new(Normalized::MIN),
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
            wave_1: Wave::Saw,
            wave_2: Wave::Saw,
            pulse_width_1: 0.5,
            pulse_width_2: 0.5,
            tune_2: 0.0,
            detune: 20.0,
            spread: 0.5,
            blend: 1.0,
            cutoff: 2_000.0,
            resonance,
            shape,
            key_track: 0.0,
            envelope_amount: 0.0,
            velocity_amount: 0.0,
            pressure_amount: 0.0,
            level_1: 1.0,
            level_2: 0.0,
            noise: 0.0,
            lfo_rate: LFO_RATE.get(),
            lfo_cutoff: 0.0,
            lfo_pulse_width: 0.0,
            amplitude: controls.amplitude_envelope.read(),
            contour: controls.filter_envelope.read(),
        });
        let design = read.amplitude.design(Times::default(), rate);
        let unison = Unison::even(const { UnisonCopies::new(1).unwrap() });
        let voice = Self {
            filter,
            rate,
            pitch: GlidingPitch::new(),
            velocity: 0.0,
            gain: 0.0,
            unison,
            seed: 0,
            oscillators: [VoiceOscillator::new(unison.copies(), Wave::Saw); 2],
            copies: Copies::UNREAD,
            read,
            cells: CellRamps::new(&read, Samples::new(0)),
            shapes: (read.shape, read.shape),
            reshape_progress: Ramp::new(1.0),
            vibrato: Vibrato::new(rate),
            times: Times::default(),
            channel: ChannelRamps::new(Samples::new(0)),
            amplitude: NoteEnvelope::new(design),
            contour: NoteEnvelope::new(read.contour.design(Times::default(), rate)),
            note: NoteRamps::new(Samples::new(0)),
            noise_colour: NoiseColour::White,
            noise: Noise::new(NoiseColour::White, 0),
            notes: 0,
            since: 0,
            points: None,
            fresh: true,
            states: Default::default(),
            strip: ChannelStrip::new(rate),
            controls: Arc::new(controls.clone()),
        };
        (voice, controls)
    }

    /// Returns the voice with each oscillator in the copies of `unison`; one copy unless you say.
    ///
    /// A voice of more than one copy is stereo.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::{SubtractiveVoice, SvfFilter, Unison, UnisonCopies};
    /// # use tutti_nodes_instrument::{InstrumentVoice, Instrument, MelodicPatch};
    /// # use tutti_voice_allocation::VoiceConfig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_events::Timed;
    /// # use tutti_ump::midi1::channel_voice::{self, NoteNumber};
    /// # use tutti_ump::midi1::{MidiChannel, U7};
    /// # use tutti_ump::{Address, Group, Message, Ump};
    /// # use tutti_units::{Frame, Samples};
    /// # type Voice = SubtractiveVoice<SvfFilter>;
    /// # /// The left and right of one block of A4.
    /// # fn play(voice: Voice) -> Result<[Vec<f32>; 2], Box<dyn std::error::Error>> {
    /// #     let (mut node, _) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
    /// #     let mut rig = NodeRig::prepare(&mut node, RenderConfig::default())?;
    /// #     let [midi] = rig.declaration().event_inputs().indices()?;
    /// #     let [notes, ..] = rig.declaration().audio_outputs().indices::<8>()?;
    /// #     let channel = Address { group: Group::MIN, channel: MidiChannel::new(0).unwrap() };
    /// #     let press = channel_voice::Message::note_on(NoteNumber::new(69).unwrap(), U7::new(100).unwrap());
    /// #     let value = Ump::from(Message::midi1(channel, press));
    /// #     let block = Samples::new(512);
    /// #     rig.event_input_mut(midi).events_mut(block).push(Timed { offset: Samples::ZERO, value })?;
    /// #     rig.run(block, OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
    /// #     let out = rig.audio_output(notes);
    /// #     Ok([out.plane(0).to_vec(), out.plane(1).to_vec()])
    /// # }
    ///
    /// let (one, _) = SubtractiveVoice::new(SvfFilter);
    /// let [left, right] = play(one)?;
    /// assert_eq!(left, right); // one copy sits in the middle
    ///
    /// let (seven, _) = SubtractiveVoice::new(SvfFilter);
    /// let [left, right] = play(seven.with_unison(Unison::even(UnisonCopies::new(7).unwrap())))?;
    /// assert_ne!(left, right); // seven copies spread out
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_unison(mut self, unison: Unison) -> Self {
        self.unison = unison;
        self.copies = Copies::UNREAD;
        self.oscillators = [VoiceOscillator::new(unison.copies(), Wave::Saw); 2];
        self
    }

    /// Returns the voice with `seed` for its random phases and noise; 0 unless you say.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::{SubtractiveVoice, SvfFilter};
    /// use tutti_units::Normalized;
    /// # use tutti_nodes_instrument::{InstrumentVoice, Instrument, MelodicPatch};
    /// # use tutti_voice_allocation::VoiceConfig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_events::Timed;
    /// # use tutti_ump::midi1::channel_voice::{self, NoteNumber};
    /// # use tutti_ump::midi1::{MidiChannel, U7};
    /// # use tutti_ump::{Address, Group, Message, Ump};
    /// # use tutti_units::{Frame, Samples};
    /// # type Voice = SubtractiveVoice<SvfFilter>;
    /// # /// The left and right of one block of A4.
    /// # fn play(voice: Voice) -> Result<[Vec<f32>; 2], Box<dyn std::error::Error>> {
    /// #     let (mut node, _) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
    /// #     let mut rig = NodeRig::prepare(&mut node, RenderConfig::default())?;
    /// #     let [midi] = rig.declaration().event_inputs().indices()?;
    /// #     let [notes, ..] = rig.declaration().audio_outputs().indices::<8>()?;
    /// #     let channel = Address { group: Group::MIN, channel: MidiChannel::new(0).unwrap() };
    /// #     let press = channel_voice::Message::note_on(NoteNumber::new(69).unwrap(), U7::new(100).unwrap());
    /// #     let value = Ump::from(Message::midi1(channel, press));
    /// #     let block = Samples::new(512);
    /// #     rig.event_input_mut(midi).events_mut(block).push(Timed { offset: Samples::ZERO, value })?;
    /// #     rig.run(block, OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
    /// #     let out = rig.audio_output(notes);
    /// #     Ok([out.plane(0).to_vec(), out.plane(1).to_vec()])
    /// # }
    ///
    /// let noisy = |seed| {
    ///     let (voice, sound) = SubtractiveVoice::new(SvfFilter);
    ///     sound.noise.store(Normalized::MAX);
    ///     play(voice.with_seed(seed))
    /// };
    /// assert_eq!(noisy(1)?, noisy(1)?); // the same seed, the same sound
    /// assert_ne!(noisy(1)?, noisy(2)?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Whether the voice's sound has two sides: a unison's copies stand apart.
    fn is_stereo(&self) -> bool {
        self.unison.copies().get() > 1
    }

    /// Returns the voice with noise of `colour`; white unless you say.
    ///
    /// The noise is heard once the [`noise`](SubtractiveControls::noise) level is above 0.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::{NoiseColour, SubtractiveVoice, SvfFilter};
    /// use tutti_units::Normalized;
    ///
    /// let (voice, sound) = SubtractiveVoice::new(SvfFilter);
    /// let _voice = voice.with_noise_colour(NoiseColour::Pink);
    /// sound.level_1.store(Normalized::MIN); // the oscillator off
    /// sound.noise.store(Normalized::MAX); // the noise alone
    /// ```
    #[must_use]
    pub fn with_noise_colour(mut self, colour: NoiseColour) -> Self {
        self.noise_colour = colour;
        self
    }

    /// The frames of [`GAIN_RAMP`].
    fn ramp_frames(&self) -> Samples {
        // `as` saturates, and a rate is positive.
        Samples::new((GAIN_RAMP.get() * self.rate.get()).round() as usize)
    }

    /// Takes the cells as they are, with nothing on its way, for a note that starts.
    fn snap_to_cells(&mut self) {
        self.read = self.controls.read(&self.read);
        let steps = self.ramp_frames();
        self.cells = CellRamps::new(&self.read, steps);
        self.shapes = (self.read.shape, self.read.shape);
        self.reshape_progress = Ramp::new(1.0);
        self.channel = ChannelRamps::new(steps);
        self.times = Times::default();
        self.oscillators = [self.read.wave_1, self.read.wave_2]
            .map(|wave| VoiceOscillator::new(self.unison.copies(), wave));
        self.copies = Copies::UNREAD;
        self.states = Default::default();
        self.since = 0;
        self.points = None;
        self.fresh = true;
    }

    /// Reads the cells and the channel for a note that is sounding, and retargets it to them.
    fn follow(&mut self, modulation: &Modulation) {
        let sound = modulation.sound;
        let read = self.controls.read(&self.read);
        let times = Times::from(sound);
        self.vibrato.set_base(Hz::new(read.lfo_rate), self.rate);
        if self.fresh {
            self.note.snap_to_targets();
        }
        if read != self.read || times != self.times {
            self.read = read;
            self.times = times;
            self.cells.retarget(&read);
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

    /// Writes the next frames of the voice, with `modulation` on it: its one signal to `left`,
    /// or its two sides to `left` and `right`, which are as long.
    fn render_sides<S: Float>(
        &mut self,
        modulation: &Modulation,
        left: &mut [S],
        mut right: Option<&mut [S]>,
    ) {
        if self.amplitude.is_idle() {
            left.fill(S::ZERO);
            if let Some(right) = right {
                right.fill(S::ZERO);
            }
            return;
        }
        self.follow(modulation);
        let bend = modulation.bend.get();
        let mut done = 0;
        // Each turn renders at least one frame.
        while done < left.len() {
            if self.amplitude.is_idle() {
                left[done..].fill(S::ZERO);
                if let Some(right) = right {
                    right[done..].fill(S::ZERO);
                }
                return;
            }
            let frames = (CONTROL_FRAMES - self.since).min(left.len() - done);
            let span = done..done + frames;
            let right = right.as_deref_mut().map(|right| &mut right[span.clone()]);
            self.render_chunk(bend, &mut left[span], right);
            done += frames;
        }
    }

    /// Writes a chunk, which ends at the next grid point or before it.
    fn render_chunk<S: Float>(&mut self, bend: f64, left: &mut [S], mut right: Option<&mut [S]>) {
        let frames = Samples::new(left.len());
        let glide = self.pitch.glide_mut().block(frames);
        let pulse_width_1 = self.cells.pulse_width_1.block(frames);
        let pulse_width_2 = self.cells.pulse_width_2.block(frames);
        let tune_2 = self.cells.tune_2.block(frames);
        let detune = self.cells.detune.block(frames);
        let spread = self.cells.spread.block(frames);
        let blend = self.cells.blend.block(frames);
        let cutoff = self.cells.cutoff.block(frames);
        let resonance = self.cells.resonance.block(frames);
        let key_track = self.cells.key_track.block(frames);
        let envelope_amount = self.cells.envelope_amount.block(frames);
        let pressure_amount = self.cells.pressure_amount.block(frames);
        let level_1 = self.cells.level_1.block(frames);
        let level_2 = self.cells.level_2.block(frames);
        let noise_level = self.cells.noise.block(frames);
        let lfo_cutoff = self.cells.lfo_cutoff.block(frames);
        let lfo_pulse_width = self.cells.lfo_pulse_width.block(frames);
        let pressure = self.note.pressure.block(frames);
        let timbre = self.note.timbre.block(frames);
        let volume = self.note.volume.block(frames);
        let velocity_amount = self.cells.velocity_amount.block(frames);
        if self.since == 0 && !self.reshape_progress.is_moving() && self.shapes.1 != self.read.shape
        {
            self.shapes = (self.shapes.1, self.read.shape);
            self.reshape_progress = Ramp::new(0.0).with_steps(self.ramp_frames());
            self.reshape_progress.retarget(1.0);
        }
        let reshape_progress = self.reshape_progress.block(frames);
        let vibrato = self.channel.vibrato.block(frames);
        let brightness = self.channel.brightness.block(frames);
        let swell = self.channel.swell.block(frames);
        let sweep = self.channel.sweep.block(frames);
        let tremolo = self.channel.tremolo.block(frames);
        let emphasis = self.channel.emphasis.block(frames);

        if self.since == 0 {
            let pitch = self.pitch.pitch() + bend + glide.value_at(0);
            let wave = self.vibrato.lfo.value().get();
            let shaken = self.vibrato.pitch_lfo.value().get() * vibrato.value_at(0) / 100.0;
            let cents = key_track.value_at(0) * (pitch - KEY_TRACK_CENTRE) * 100.0
                + envelope_amount.value_at(0) * self.contour.level().get()
                + velocity_amount.value_at(0) * (self.velocity - 1.0)
                + brightness.value_at(0)
                + BRIGHTNESS_RANGE.get() * timbre.value_at(0)
                + pressure_amount.value_at(0) * pressure.value_at(0)
                + wave * (lfo_cutoff.value_at(0) + sweep.value_at(0));
            let hz = Hz::new(cutoff.value_at(0) * (cents / 1200.0).exp2());
            let design = |shape| {
                let (resonance, emphasis) = (resonance.value_at(0), emphasis.value_at(0));
                self.filter
                    .design(hz, resonance, emphasis, shape, self.rate)
            };
            let mut filter = design(self.shapes.1);
            let along = reshape_progress.value_at(0);
            if along < 1.0 {
                const LERP_STEPS: u32 = 1 << 16;
                let part = (along * f64::from(LERP_STEPS)) as u32;
                filter = design(self.shapes.0).lerp(&filter, part, LERP_STEPS);
            }
            let first = self.points.is_none();
            self.copies.follow(
                self.unison,
                detune.value_at(0),
                spread.value_at(0),
                blend.value_at(0),
            );
            let tuned = [0.0, tune_2.value_at(0) / 100.0];
            let widths = [pulse_width_1.value_at(0), pulse_width_2.value_at(0)];
            let levels = [level_1.value_at(0), level_2.value_at(0)];
            let waves = [self.read.wave_1, self.read.wave_2];
            let fade = self.ramp_frames();
            for (i, oscillator) in self.oscillators.iter_mut().enumerate() {
                let hz = hertz(pitch + shaken + tuned[i]);
                let width = widths[i] + wave * lfo_pulse_width.value_at(0);
                let copies = &self.copies;
                let gain = |gain: f32| Gain::new(f64::from(gain) * levels[i]);
                let target = UnisonTarget {
                    steps: copies.ratio.map(|ratio| {
                        OscillatorStep::new(Hz::new(hz * f64::from(ratio)), self.rate)
                    }),
                    left: copies.left.map(gain),
                    right: copies.right.map(gain),
                    width: PulseWidth::new(Normalized::clamped(width)),
                };
                oscillator.change(waves[i], fade);
                oscillator.retarget(&target, first);
            }
            let next = Point { wave, filter };
            let last = self.points.map_or(next, |[_, last]| last);
            self.points = Some([last, next]);
        }
        let Some([from, to]) = self.points else {
            return;
        };

        let since = self.since;
        let length = left.len();
        let stereo = right.is_some();
        let mut raw = [[0.0_f32; CONTROL_FRAMES]; 2];
        {
            let [raw_left, raw_right] = &mut raw;
            for oscillator in &mut self.oscillators {
                let right = stereo.then_some(&mut raw_right[..length]);
                oscillator.mix(&mut raw_left[..length], right);
            }
        }

        for (frame, sample) in left.iter_mut().enumerate() {
            if self.amplitude.is_idle() {
                *sample = S::ZERO;
                if let Some(right) = right.as_deref_mut() {
                    right[frame] = S::ZERO;
                }
                continue;
            }
            let at = since + frame;
            let filter = if from.filter == to.filter {
                to.filter
            } else {
                from.filter
                    .lerp(&to.filter, at as u32, CONTROL_FRAMES as u32)
            };
            let mut noise = self.noise.tick() * noise_level.value_at(frame);
            if stereo {
                // In the middle, as a copy is by the constant-power law.
                noise *= core::f64::consts::FRAC_1_SQRT_2;
            }
            let wave = between(from.wave, to.wave, at);
            let level = self.amplitude.level().get()
                * self.gain
                * swell.value_at(frame)
                * volume.value_at(frame)
                * tremolo_gain(tremolo.value_at(frame), wave);
            self.amplitude.advance(Samples::new(1));
            let [state_left, state_right] = &mut self.states;
            let mixed = f64::from(raw[0][frame]) + noise;
            *sample = S::from_design(filter.tick(state_left, mixed) * level);
            if let Some(right) = right.as_deref_mut() {
                let mixed = f64::from(raw[1][frame]) + noise;
                right[frame] = S::from_design(filter.tick(state_right, mixed) * level);
            }
        }
        for state in &mut self.states {
            reset_unbounded::<F::Coefficients>(state);
        }
        self.contour.advance(frames);
        self.vibrato.lfo.advance(frames);
        self.vibrato.pitch_lfo.advance(frames);
        self.since = (self.since + length) % CONTROL_FRAMES;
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
        self.pitch.note(note.pitch(), note.glide, self.rate);
        self.velocity = tutti_units::Velocity::round_from(note.velocity).get();
        self.gain = velocity_gain(note.velocity);
        self.snap_to_cells();
        let wave = match self.controls.lfo_wave.load() {
            LfoShape::Sine => LfoWave::Sine,
            LfoShape::Triangle => LfoWave::Triangle,
        };
        self.vibrato = Vibrato::with(wave, Hz::new(self.read.lfo_rate), self.rate);
        self.note = NoteRamps::new(self.ramp_frames());
        if note.pressure != ControlValue::MIN {
            self.control(NoteControl::Pressure(note.pressure));
        }
        self.notes = self.notes.wrapping_add(1);
        let random = note_seed(self.seed, note.channel.get(), note.key.get(), self.notes);
        for (index, oscillator) in (0..).zip(&mut self.oscillators) {
            oscillator.restart(phases(random, index, self.unison.copies()));
        }
        self.noise = Noise::new(self.noise_colour, split_mix(random ^ NOISE_STREAM));
        self.amplitude
            .start(self.read.amplitude.design(self.times, self.rate));
        self.contour
            .start(self.read.contour.design(self.times, self.rate));
        self.strip.restart();
    }

    fn retarget(
        &mut self,
        pitch: VoicePitch,
        _: Velocity,
        pressure: ControlValue,
        glide: Option<Glide>,
    ) {
        self.control(NoteControl::Pressure(pressure));
        self.pitch.note(pitch, glide, self.rate);
        self.amplitude.retrigger();
        self.contour.retrigger();
    }

    fn tune(&mut self, tune: Semitones) {
        self.pitch.set_tune(tune);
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
        match control {
            NoteControl::Pitch { key, per_note_bend } => {
                self.pitch.set_pitch(key + per_note_bend);
            }
            NoteControl::Pressure(value) => self
                .note
                .pressure
                .retarget(Normalized::round_from(value).get()),
            NoteControl::Registered(RegisteredPerNoteController::SoundController5, value) => {
                self.note.timbre.retarget(Bipolar::round_from(value).get());
            }
            NoteControl::Registered(RegisteredPerNoteController::Volume, value) => {
                self.note.volume.retarget(
                    Normalized::round_from(value).get() * Normalized::round_from(value).get(),
                );
            }
            _ => {}
        }
    }

    fn level(&self) -> Amplitude {
        let volume = self.note.volume.target();
        Amplitude::clamped(self.amplitude.level().get() * self.gain * volume)
    }
}

impl<F: VoiceFilter> InstrumentVoice for SubtractiveVoice<F> {
    fn prepare(&mut self, rate: SampleRate) {
        self.rate = rate;
        self.vibrato = Vibrato::new(rate);
        self.snap_to_cells();
        self.note = NoteRamps::new(self.ramp_frames());
        self.notes = 0;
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
        if self.is_stereo() {
            let [left, right] = &mut out.main;
            self.render_sides(&channel.modulation, left, Some(right));
            self.strip.apply_stereo(channel, &mut out);
        } else {
            self.render_sides(&channel.modulation, out.main[0], None);
            self.strip.apply(channel, &mut out);
        }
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
