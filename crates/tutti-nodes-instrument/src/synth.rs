//! The first voice: a saw, a low-pass filter and an envelope, and the patch that plays it.

use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_oscillator::{Lfo, LfoWave, Oscillator, OscillatorStep, OscillatorWave};
use tutti_dsp_section::{Svf, SvfCoefficients, SvfState};
use tutti_dsp_synthesis::{Envelope, EnvelopeDesign, EnvelopeStage, EnvelopeStages};
use tutti_param::Param;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::Velocity;
use tutti_units::{
    Amplitude, Bipolar, Cents, Hz, Normalized, Q, SampleRate, Samples, Seconds, Semitones,
};
use tutti_voice_allocation::{
    Glide, NoteControl, NoteStart, NoteVoice, Patch, Role, Strike, VoiceSpec,
};

use crate::channel::VoiceChannel;
use crate::instrument::GAIN_RAMP;
use crate::modulation::{Modulation, SoundControllers};
use crate::strip::ChannelStrip;
use crate::voice::{InstrumentVoice, VoiceOutputs};

/// How long a [`SynthVoice`] that is damped (Damper off a key struck again, an exclusive set)
/// takes to fall, at the longest.
pub const DAMP_TIME: Seconds = Seconds::new(0.006);

/// The rate of a [`SynthVoice`]'s LFO, 5 Hz. General MIDI 2 names no rate: the vibrato's is
/// the sound's own (section 3.3.16 moves it from there).
pub const LFO_RATE: Hz = Hz::new(5.0);

/// The doublings a full Sound Controller 2, 3, 4 or 6 gives the resonance or an envelope time:
/// sixteen times at 127, a sixteenth at 0.
const SHAPE_OCTAVES: f64 = 4.0;

/// How far a full Brightness (CC 74) moves the cutoff either way.
const BRIGHTNESS_RANGE: Cents = Cents::new(4_800.0);

/// How far a full Vibrato Depth (CC 77) moves the vibrato's depth either way: the initial
/// Modulation Depth Range.
const VIBRATO_DEPTH_RANGE: Cents = Cents::new(50.0);

/// The time a full Vibrato Delay (CC 78) adds before the vibrato begins.
const VIBRATO_DELAY_RANGE: Seconds = Seconds::new(2.0);

/// The cells an app writes to move the [`SynthVoice`]s cloned from one; clones share the cells.
///
/// A write moves the notes that are sounding, from the next span their voices render (at the
/// latest the next block). The cutoff and the resonance reach what was written in a straight line
/// over [`GAIN_RAMP`]. The envelope takes its new times and level where its stage stands: a stage
/// that is running goes on from the level it is at, a new sustain level is reached by a short
/// glide, and a damped note stays within [`DAMP_TIME`]. A new note takes what the cells say at
/// once.
#[derive(Clone, Debug)]
pub struct SynthControls {
    /// The cutoff of the low-pass filter; 2 kHz at first.
    pub cutoff: Param<Hz>,
    /// The quality factor of the filter; `1 / sqrt(2)`, no peak, at first.
    pub resonance: Param<Q>,
    /// The attack time; 5 ms at first.
    pub attack: Param<Seconds>,
    /// The time a fall across the whole scale takes in the decay; 100 ms at first.
    pub decay: Param<Seconds>,
    /// The level the note keeps while its key is down; 0.8 at first.
    pub sustain: Param<Normalized>,
    /// The time a fall across the whole scale takes in the release; 200 ms at first.
    pub release: Param<Seconds>,
}

impl SynthControls {
    fn read(&self) -> Settings {
        Settings {
            cutoff: self.cutoff.load(),
            resonance: self.resonance.load(),
            attack: self.attack.load(),
            decay: self.decay.load(),
            sustain: self.sustain.load(),
            release: self.release.load(),
        }
    }
}

/// The values of the [`SynthControls`] a voice last read.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settings {
    cutoff: Hz,
    resonance: Q,
    attack: Seconds,
    decay: Seconds,
    sustain: Normalized,
    release: Seconds,
}

impl Settings {
    fn design(&self, times: Times, rate: SampleRate) -> EnvelopeDesign {
        let scaled = |time: Seconds, by: Bipolar| {
            Seconds::new(time.get() * (SHAPE_OCTAVES * by.get()).exp2())
        };
        let stages = EnvelopeStages::new(
            scaled(self.attack, times.attack),
            scaled(self.decay, times.decay),
            self.sustain,
            scaled(self.release, times.release),
        );
        EnvelopeDesign::new(&stages, rate)
    }
}

/// The Sound Controllers that move the envelope's times.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Times {
    attack: Bipolar,
    decay: Bipolar,
    release: Bipolar,
}

impl From<SoundControllers> for Times {
    fn from(sound: SoundControllers) -> Self {
        Self {
            attack: sound.attack,
            decay: sound.decay,
            release: sound.release,
        }
    }
}

/// A subtractive voice: a band-limited sawtooth through a low-pass state variable filter, shaped
/// by an ADSR envelope with straight segments.
///
/// The pitch is equal temperament with A4 (key 69) at 440 Hz, moved by the key's tuning, the
/// channel's pitch, a glide and the vibrato; a per-note pitch replaces the key and its tuning. The level is
/// the envelope times the square of the velocity, and a note moved to another key without a new
/// attack keeps the level of the velocity it was struck with. The damper catching a release
/// ([`VoiceConfig::redamper`](tutti_voice_allocation::VoiceConfig::redamper)) takes a note that
/// is above its sustain level back to it: it decays from where it is at its decay's curve and
/// holds. A note at or under that level, or one that was damped, falls on.
///
/// # Level, pan and sends
///
/// The voice is one signal that a [`ChannelStrip`] places: General MIDI 2's Volume, Expression,
/// Pan, reverb and chorus sends and Key-Based Instrument Controls, with the Drum Set's preset
/// Pan on a Rhythm Channel.
///
/// # Destinations
///
/// Beside the pitch, the voice renders the rest of its channel's [`Modulation`] (General MIDI 2
/// section 4.6): the cutoff is the cell's moved by [`filter_cutoff`](Modulation::filter_cutoff)
/// and, either side, by the LFO's [`lfo_filter`](Modulation::lfo_filter); the note's level is
/// times [`amplitude`](Modulation::amplitude), and the LFO takes
/// [`lfo_amplitude`](Modulation::lfo_amplitude) of it away at the bottom of its wave and nothing
/// at the top. A value that changes under a note is reached in a straight line over
/// [`GAIN_RAMP`].
///
/// # Vibrato
///
/// An LFO moves the pitch either side by [`Modulation::lfo_pitch`] cents (General MIDI 2 section
/// 3.3.2, Modulation Depth, and section 3.4.4, its range), moved by Vibrato Depth below. It is a
/// sine, one of the two waves the section allows, so it has no corner; it runs at [`LFO_RATE`],
/// moved by Vibrato Rate, and starts at zero, rising, with each note, or after its Vibrato Delay.
/// The one rate is that of the pitch, the filter and the level; the delay holds back the pitch
/// alone. A note moved to another key without a new attack keeps it running. A depth written
/// under a note is reached in a straight line over [`GAIN_RAMP`].
///
/// # Sound Controllers
///
/// The voice responds to CC 71 to 78 ([`Modulation::sound`]), each relative to its own preset,
/// with `x` from -1 at the value 0 through 0 at 64 to 1 at 127. General MIDI 2 (sections 3.3.11
/// to 3.3.18, each recommended) says which way each moves the sound and leaves the rest open:
/// "Exact behavior is left to the manufacturer's discretion". The figures are this voice's.
///
/// | CC | Moves | By |
/// |---|---|---|
/// | 71 | the resonance | times `16^x` |
/// | 72 | the release time | times `16^x` |
/// | 73 | the attack time | times `16^x` |
/// | 74 | the cutoff | `4800 x` cents |
/// | 75 | the decay time | times `16^x` |
/// | 76 | the LFO's rate | times `2^x` |
/// | 77 | the vibrato's depth | `50 x` cents, the sum with CC 1 no lower than zero |
/// | 78 | the vibrato's delay | `2 x` seconds, no lower than zero |
///
/// - They move a sounding note: the resonance, the cutoff and the depth in a straight line over
///   [`GAIN_RAMP`], the times as a write to the cells does. MIDI 1.0 (Sound Controllers, p.16)
///   allows that for envelope phases already started. The delay is the one the channel had when
///   the note began.
/// - MIDI 1.0 (p.15) has Harmonic Content "treated as an absolute rather than relative value";
///   General MIDI 2 section 3.3.11, which RP-021 goes with, has the timbre "recognize it as a
///   relative change, where the center (null point) is 64", which is followed.
/// - Vibrato Depth is added to the Modulation Depth, so a full wheel still reaches the
///   Modulation Depth Range while CC 77 is at 64 (section 3.3.2).
/// - The voice's preset delay is zero, so CC 78 below 64 changes nothing.
#[derive(Clone, Debug)]
pub struct SynthVoice {
    controls: SynthControls,
    rate: SampleRate,
    /// The key and its tuning, in semitones.
    key: f64,
    tune: f64,
    /// A per-note pitch, which replaces `key + tune`.
    told: Option<f64>,
    /// The semitones the glide still has to go, moving to 0.
    glide: Ramp<f64>,
    gain: f64,
    oscillator: Oscillator,
    read: Settings,
    /// The cutoff in hertz and the resonance, on their way to what was last read.
    cutoff: Ramp<f64>,
    resonance: Ramp<f64>,
    /// Whether the note has been damped, which bounds its release whatever the cell says.
    damped: bool,
    lfo: Lfo,
    /// The pitch's LFO: `lfo`, after the vibrato's delay.
    shake: Lfo,
    /// The LFOs' rate over [`LFO_RATE`], in octaves.
    quickened: Bipolar,
    /// The envelope's Sound Controllers, as last read.
    times: Times,
    /// The resonance's factor, on its way to what CC 71 says.
    emphasis: Ramp<f64>,
    /// What the channel says, on the way to it: the vibrato's depth in cents, the cutoff's
    /// offset in cents, the gain, the filter's LFO depth in cents and the amplitude's.
    vibrato: Ramp<f64>,
    brightness: Ramp<f64>,
    swell: Ramp<f64>,
    sweep: Ramp<f64>,
    tremolo: Ramp<f64>,
    /// The cutoff and resonance `filter` is designed for.
    designed: (f64, f64),
    /// Whether the note has given no frame: it takes its channel's modulation at once.
    fresh: bool,
    filter: SvfCoefficients<f64>,
    state: SvfState<f64>,
    envelope: Envelope,
    /// Where the channel puts the signal.
    strip: ChannelStrip,
}

impl SynthVoice {
    /// A voice at rest, and the cells that move it and its clones.
    #[must_use]
    pub fn new() -> (Self, SynthControls) {
        let controls = SynthControls {
            cutoff: Param::new(Hz::new(2_000.0)),
            resonance: Param::new(Q::clamped(core::f64::consts::FRAC_1_SQRT_2)),
            attack: Param::new(Seconds::new(0.005)),
            decay: Param::new(Seconds::new(0.1)),
            sustain: Param::new(Normalized::new(0.8).unwrap_or(Normalized::MAX)),
            release: Param::new(Seconds::new(0.2)),
        };
        let rate = SampleRate::HZ_48000;
        let read = controls.read();
        let voice = Self {
            rate,
            key: 69.0,
            tune: 0.0,
            told: None,
            glide: Ramp::new(0.0),
            gain: 0.0,
            oscillator: Oscillator::new(OscillatorWave::Saw),
            read,
            cutoff: Ramp::new(read.cutoff.get()),
            resonance: Ramp::new(read.resonance.get()),
            damped: false,
            lfo: lfo(rate),
            shake: lfo(rate),
            quickened: Bipolar::default(),
            times: Times::default(),
            emphasis: Ramp::new(1.0),
            vibrato: Ramp::new(0.0),
            brightness: Ramp::new(0.0),
            swell: Ramp::new(1.0),
            sweep: Ramp::new(0.0),
            tremolo: Ramp::new(0.0),
            designed: (read.cutoff.get(), read.resonance.get()),
            fresh: true,
            filter: design_filter(read.cutoff, read.resonance, rate),
            state: SvfState::default(),
            envelope: Envelope::new(read.design(Times::default(), rate)),
            strip: ChannelStrip::new(rate),
            controls: controls.clone(),
        };
        (voice, controls)
    }

    /// Glides from where `glide` says to the key and tuning the voice is at, or is there.
    fn glide_to(&mut self, glide: Option<Glide>) {
        let (from, time) = glide.map_or((0.0, 0.0), |glide| {
            let from = f64::from(glide.from.get()) + glide.from_tune.get();
            (from - self.key - self.tune, glide.time.get())
        });
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((time * self.rate.get()).round() as usize);
        self.glide = Ramp::new(from).with_steps(steps);
        self.glide.retarget(0.0);
    }

    /// Takes the cells as they are, with nothing on its way.
    fn take_cells(&mut self) {
        self.read = self.controls.read();
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((GAIN_RAMP.get() * self.rate.get()).round() as usize);
        self.cutoff = Ramp::new(self.read.cutoff.get()).with_steps(steps);
        self.resonance = Ramp::new(self.read.resonance.get()).with_steps(steps);
        self.design(self.read.cutoff.get(), self.read.resonance.get());
        self.vibrato = Ramp::new(0.0).with_steps(steps);
        self.brightness = Ramp::new(0.0).with_steps(steps);
        self.swell = Ramp::new(1.0).with_steps(steps);
        self.sweep = Ramp::new(0.0).with_steps(steps);
        self.tremolo = Ramp::new(0.0).with_steps(steps);
        self.emphasis = Ramp::new(1.0).with_steps(steps);
        self.quickened = Bipolar::default();
        self.times = Times::default();
        self.fresh = true;
    }

    /// Aims the modulation at what `modulation` says, or takes it for a note that is new.
    fn follow_modulation(&mut self, modulation: &Modulation) {
        let sound = modulation.sound;
        if self.fresh || sound.vibrato_rate != self.quickened {
            self.quickened = sound.vibrato_rate;
            let hz = Hz::new(LFO_RATE.get() * self.quickened.get().exp2());
            self.lfo.retarget(hz, self.rate);
            self.shake.retarget(hz, self.rate);
        }
        if self.fresh {
            let delay = VIBRATO_DELAY_RANGE.get() * sound.vibrato_delay.get().max(0.0);
            self.shake = self.lfo.with_delay(Seconds::new(delay));
        }
        let depth = VIBRATO_DEPTH_RANGE.get() * sound.vibrato_depth.get();
        let targets = [
            (modulation.lfo_pitch.get() + depth).max(0.0),
            modulation.filter_cutoff.get() + BRIGHTNESS_RANGE.get() * sound.brightness.get(),
            modulation.amplitude.get(),
            modulation.lfo_filter.get(),
            modulation.lfo_amplitude.get(),
            (SHAPE_OCTAVES * sound.resonance.get()).exp2(),
        ];
        let ramps = [
            &mut self.vibrato,
            &mut self.brightness,
            &mut self.swell,
            &mut self.sweep,
            &mut self.tremolo,
            &mut self.emphasis,
        ];
        for (ramp, target) in ramps.into_iter().zip(targets) {
            ramp.retarget(target);
            if self.fresh {
                ramp.jump_to_target();
            }
        }
        self.fresh = false;
    }

    /// Designs the filter for `cutoff` hertz and `resonance`.
    fn design(&mut self, cutoff: f64, resonance: f64) {
        self.designed = (cutoff, resonance);
        self.filter = design_filter(Hz::new(cutoff), Q::clamped(resonance), self.rate);
    }

    /// Reads the cells of a note that is sounding, and the Sound Controllers of its envelope,
    /// and moves it toward them. A note that has given no frame starts its envelope on them.
    fn follow_envelope(&mut self, sound: SoundControllers) {
        let read = self.controls.read();
        let times = Times::from(sound);
        if read == self.read && times == self.times {
            return;
        }
        self.read = read;
        self.times = times;
        self.cutoff.retarget(read.cutoff.get());
        self.resonance.retarget(read.resonance.get());
        let design = read.design(times, self.rate);
        let design = if self.damped {
            design.with_release_within(DAMP_TIME)
        } else {
            design
        };
        if self.fresh && self.envelope.stage() != EnvelopeStage::Release {
            // A retarget would not let a stage move faster than the whole scale in 5 ms.
            self.envelope.start(design);
        } else {
            self.envelope.retarget(design);
        }
    }
}

fn lfo(rate: SampleRate) -> Lfo {
    Lfo::new(LfoWave::Sine, LFO_RATE, rate)
}

fn design_filter(cutoff: Hz, resonance: Q, rate: SampleRate) -> SvfCoefficients<f64> {
    SvfCoefficients::from(Svf::<f64>::lowpass_clamped(cutoff, resonance, rate))
}

impl NoteVoice for SynthVoice {
    type Context = ();

    fn start(&mut self, note: &NoteStart, (): &()) {
        self.key = f64::from(note.key.get());
        self.tune = note.tune.get();
        self.told = None;
        self.glide_to(note.glide);
        let velocity = f64::from(note.velocity.get()) / f64::from(u16::MAX);
        self.gain = velocity * velocity;
        self.oscillator.restart();
        self.lfo.restart();
        self.take_cells();
        self.damped = false;
        self.state = SvfState::default();
        self.envelope.start(self.read.design(self.times, self.rate));
        self.strip.restart();
    }

    fn retarget(&mut self, key: NoteNumber, tune: Semitones, _: Velocity, glide: Option<Glide>) {
        self.key = f64::from(key.get());
        self.tune = tune.get();
        self.told = None;
        self.glide_to(glide);
        if self.envelope.stage() == EnvelopeStage::Release {
            self.envelope.retrigger();
        }
    }

    fn tune(&mut self, tune: Semitones) {
        self.tune = tune.get();
    }

    fn release(&mut self, _: Velocity) {
        self.envelope.release();
    }

    fn recapture(&mut self) {
        if !self.damped {
            self.envelope.recapture();
        }
    }

    fn damp(&mut self) {
        self.damped = true;
        self.envelope.release_within(DAMP_TIME);
        self.envelope.release();
    }

    fn control(&mut self, control: NoteControl) {
        if let NoteControl::Pitch(pitch) = control {
            self.told = Some(pitch.to_semitones().get());
        }
    }

    fn reset_controls(&mut self) {
        self.told = None;
    }

    fn level(&self) -> Amplitude {
        Amplitude::clamped(self.envelope.level().get() * self.gain)
    }
}

impl InstrumentVoice for SynthVoice {
    fn prepare(&mut self, rate: SampleRate) {
        self.rate = rate;
        self.lfo = lfo(rate);
        self.shake = lfo(rate);
        self.state = SvfState::default();
        self.take_cells();
        self.damped = false;
        self.envelope = Envelope::new(self.read.design(self.times, rate));
        self.strip = ChannelStrip::new(rate);
    }

    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        (): &(),
        mut out: VoiceOutputs<'_, F>,
    ) {
        self.render_mono(&channel.modulation, out.main[0]);
        self.strip.apply(channel, &mut out);
    }

    fn is_at_rest(&self) -> bool {
        self.envelope.is_idle()
    }
}

impl SynthVoice {
    /// Writes the next `out.len()` frames of the voice's one signal, before its
    /// [`ChannelStrip`], with `modulation` on it: what a voice that places this sound by other
    /// laws renders. The frames do not depend on how they are cut into calls. A voice at rest
    /// writes zeros.
    pub fn render_mono<F: Float>(&mut self, modulation: &Modulation, out: &mut [F]) {
        let pitch = self.told.unwrap_or(self.key + self.tune) + modulation.bend.get();
        let rate = self.rate;
        let step = |pitch: f64| {
            let hz = 440.0 * ((pitch - 69.0) / 12.0).exp2();
            OscillatorStep::<f64>::new(Hz::new(hz), rate)
        };
        if !self.envelope.is_idle() {
            self.follow_envelope(modulation.sound);
            self.follow_modulation(modulation);
        }
        let cutoff = self.cutoff.block(Samples::new(out.len()));
        let resonance = self.resonance.block(Samples::new(out.len()));
        let gliding = self.glide.is_moving();
        let glide = self.glide.block(Samples::new(out.len()));
        // An LFO is read only where a depth is not 0 or is on its way; it runs on either way.
        let in_use = |depth: &Ramp<f64>| depth.is_moving() || depth.target() != 0.0;
        let shaken = in_use(&self.vibrato);
        let waved = in_use(&self.sweep) || in_use(&self.tremolo);
        let vibrato = self.vibrato.block(Samples::new(out.len()));
        let brightness = self.brightness.block(Samples::new(out.len()));
        let swell = self.swell.block(Samples::new(out.len()));
        let sweep = self.sweep.block(Samples::new(out.len()));
        let tremolo = self.tremolo.block(Samples::new(out.len()));
        let emphasis = self.emphasis.block(Samples::new(out.len()));
        let steady = step(pitch);
        let mut sounded = 0;
        for (frame, sample) in out.iter_mut().enumerate() {
            if self.envelope.is_idle() {
                *sample = F::ZERO;
                continue;
            }
            sounded += 1;
            let mut wave = 0.0;
            if waved {
                wave = self.lfo.value().get();
                self.lfo.advance(Samples::new(1));
            }
            let mut pitched = 0.0;
            if shaken {
                pitched = self.shake.value().get();
                self.shake.advance(Samples::new(1));
            }
            let at = if gliding || shaken {
                let glide = if gliding { glide.value_at(frame) } else { 0.0 };
                step(pitch + glide + pitched * vibrato.value_at(frame) / 100.0)
            } else {
                steady
            };
            let cents = brightness.value_at(frame) + wave * sweep.value_at(frame);
            let mut hz = cutoff.value_at(frame);
            if cents != 0.0 {
                hz *= (cents / 1200.0).exp2();
            }
            let q = resonance.value_at(frame) * emphasis.value_at(frame);
            if (hz, q) != self.designed {
                self.design(hz, q);
            }
            let raw = self.oscillator.tick(at);
            let filtered = self.filter.tick(&mut self.state, raw);
            // Whole at the top of the wave, and less the depth at its bottom.
            let shaking = 1.0 - tremolo.value_at(frame) * (1.0 - wave) / 2.0;
            let level = self.envelope.level().get() * self.gain * swell.value_at(frame) * shaking;
            self.envelope.advance(Samples::new(1));
            *sample = F::from_design(filtered * level);
        }
        // An LFO that was not read moves over the frames the voice sounded in one step.
        if !waved {
            self.lfo.advance(Samples::new(sounded));
        }
        if !shaken {
            self.shake.advance(Samples::new(sounded));
        }
    }
}

/// The patch of a melodic instrument with one kind of voice: each note of a Melody Channel
/// starts one, and a Rhythm Channel's starts none, since its keys are percussion sounds.
#[derive(Clone, Copy, Debug, Default)]
pub struct MelodicPatch;

impl Patch for MelodicPatch {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        if strike.role == Role::Melody {
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag: 0,
            });
        }
    }
}
