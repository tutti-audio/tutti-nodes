//! The first voice: a saw, a low-pass filter and an envelope, and the patch that plays it.

use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_oscillator::{Oscillator, OscillatorStep, OscillatorWave};
use tutti_dsp_section::{Svf, SvfCoefficients, SvfState};
use tutti_param::{Controls, Param};
use tutti_ump::midi2::{ControlValue, Velocity};
use tutti_units::{Amplitude, Hz, Normalized, Q, SampleRate, Samples, Seconds, Semitones};
use tutti_voice_allocation::{
    Glide, NoteControl, NoteStart, NoteVoice, Patch, Role, Strike, VoicePitch, VoiceSpec,
};

use crate::channel::VoiceChannel;
use crate::channel_ramps::{ChannelRamps, q_factor};
use crate::envelope::{NoteEnvelope, Stages, Times};
use crate::instrument::GAIN_RAMP;
use crate::level::{tremolo_gain, velocity_gain};
use crate::modulation::{Modulation, SoundControllers};
use crate::pitch::{GlidingPitch, hertz};
use crate::strip::ChannelStrip;
use crate::vibrato::Vibrato;
use crate::voice::{InstrumentVoice, VoiceOutputs};

/// The longest a damped [`SynthVoice`] takes to fall silent, 6 ms.
///
/// A note is damped when its key is struck again with the damper off, or by another note of its
/// exclusive set.
pub const DAMP_TIME: Seconds = Seconds::new(0.006);

/// The rate of a [`SynthVoice`]'s LFO, 5 Hz.
///
/// General MIDI 2 names no rate: the vibrato's is the sound's own (section 3.3.16 moves it from
/// there).
pub const LFO_RATE: Hz = Hz::new(5.0);

/// The controls of a [`SynthVoice`], shared by every voice cloned from one.
///
/// A new value moves the notes that are sounding, from the next stretch their voices render (at the
/// latest the next block). A new note takes the values as they are.
///
/// The cutoff and resonance glide to a new value in a straight line over [`GAIN_RAMP`]. The
/// envelope takes new times and levels where it stands: a running stage goes on from its current
/// level, a new sustain level is reached by a short glide, and a damped note stays within
/// [`DAMP_TIME`].
///
/// See [`SynthVoice::new`] for an example.
#[derive(Clone, Debug, Controls)]
pub struct SynthControls {
    /// The cutoff of the low-pass filter: it lets through what is below. 2 kHz at first.
    pub cutoff: Param<Hz>,
    /// The quality factor of the filter, how much it rings at the cutoff. `1 / sqrt(2)`, no peak,
    /// at first.
    pub resonance: Param<Q>,
    /// The attack: how long a new note takes to rise. 5 ms at first.
    pub attack: Param<Seconds>,
    /// The time a fall across the whole scale takes in the decay. 100 ms at first.
    pub decay: Param<Seconds>,
    /// The level the note keeps while its key is down, from 0 to 1. 0.8 at first.
    pub sustain: Param<Normalized>,
    /// The time a fall across the whole scale takes after the key is up. 200 ms at first.
    pub release: Param<Seconds>,
}

impl SynthControls {
    fn read(&self) -> Settings {
        Settings {
            cutoff: self.cutoff.load(),
            resonance: self.resonance.load(),
            stages: Stages {
                attack: self.attack.load(),
                decay: self.decay.load(),
                sustain: self.sustain.load(),
                release: self.release.load(),
            },
        }
    }
}

/// The values of the [`SynthControls`] a voice last read.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settings {
    cutoff: Hz,
    resonance: Q,
    stages: Stages,
}

/// A small synthesizer voice: a sawtooth wave, a low-pass filter and an envelope.
///
/// The *envelope* shapes the note's loudness over time: it rises (attack), falls (decay) to a level
/// kept while the key is down (sustain), and fades once the key is up (release). The segments are
/// straight lines. The sawtooth is band-limited, so high notes do not sound rough.
///
/// Use it to try an instrument. [`SubtractiveVoice`](crate::SubtractiveVoice) is the fuller voice.
///
/// # Examples
///
/// Play it through an [`Instrument`](crate::Instrument), as on the
/// [crate page](crate#examples):
///
/// ```
/// use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
/// use tutti_units::Hz;
/// use tutti_voice_allocation::VoiceConfig;
///
/// let (voice, sound) = SynthVoice::new();
/// sound.cutoff.store(Hz::new(500.0)); // darker
/// let (node, _volume) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
/// # let _ = node;
/// ```
///
/// [`new`](Self::new) shows a single voice on its own.
///
/// # Pitch and loudness
///
/// The pitch is equal temperament with A4 (key 69) at 440 Hz. The key's tuning, the channel's
/// pitch, a glide and the vibrato move it. A per-note pitch replaces the key and its tuning.
///
/// The level is the envelope times the square of the velocity (how hard the key was struck). A note
/// moved to another key without a new attack keeps the level of the velocity it was struck with.
///
/// The damper catching a release
/// ([`VoiceConfig::redamper`](tutti_voice_allocation::VoiceConfig::redamper)) takes a note above
/// its sustain level back to it: it decays from where it is along its decay curve and stays. A note
/// at or under that level, or one that was damped, falls on.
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
/// section 4.6):
///
/// - The cutoff is the control's, moved by [`filter_cutoff`](Modulation::filter_cutoff) and,
///   either side, by the LFO's [`lfo_filter`](Modulation::lfo_filter).
/// - The level is times [`amplitude`](Modulation::amplitude). The LFO takes
///   [`lfo_amplitude`](Modulation::lfo_amplitude) of it away at the bottom of its wave and nothing
///   at the top.
///
/// A value that changes under a note is reached in a straight line over [`GAIN_RAMP`].
///
/// # Vibrato
///
/// An *LFO* is a slow wave. One moves the pitch either side by [`Modulation::lfo_pitch`] cents
/// (General MIDI 2 section 3.3.2, Modulation Depth, and section 3.4.4, its range), moved by Vibrato
/// Depth below.
///
/// It is a sine, one of the two waves the section allows, so it has no corner. It runs at
/// [`LFO_RATE`], moved by Vibrato Rate, and starts at zero, rising, with each note, or after its
/// Vibrato Delay. A note moved to another key without a new attack keeps it running.
///
/// The one rate is that of the pitch, the filter and the level; the delay holds back the pitch
/// alone. A depth changed under a note is reached in a straight line over [`GAIN_RAMP`].
///
/// # Sound Controllers
///
/// The voice responds to CC 71 to 78 ([`Modulation::sound`]), each relative to its own settings,
/// with `x` from -1 at the value 0 through 0 at 64 to 1 at 127.
///
/// General MIDI 2 (sections 3.3.11 to 3.3.18, each recommended) says which way each moves the sound
/// and leaves the rest open: "Exact behavior is left to the manufacturer's discretion". The figures
/// are this voice's.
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
///   [`GAIN_RAMP`], the times as a new control value does. MIDI 1.0 (Sound Controllers, p.16)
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
    pitch: GlidingPitch,
    gain: f64,
    oscillator: Oscillator,
    read: Settings,
    /// The cutoff in hertz and the resonance, on their way to what was last read.
    cutoff: Ramp<f64>,
    resonance: Ramp<f64>,
    vibrato: Vibrato,
    /// The envelope's Sound Controllers, as last read.
    times: Times,
    /// What the channel says, on the way to it.
    channel: ChannelRamps,
    /// The cutoff and resonance `filter` is designed for.
    designed: (f64, f64),
    /// Whether the note has given no frame: it takes its channel's modulation at once.
    fresh: bool,
    filter: SvfCoefficients<f64>,
    state: SvfState<f64>,
    envelope: NoteEnvelope,
    /// Where the channel puts the signal.
    strip: ChannelStrip,
}

impl SynthVoice {
    /// Creates a voice at rest, and the controls that move it and its clones.
    ///
    /// # Examples
    ///
    /// With the sustain at 0, a note dies away by itself while its key is still down:
    ///
    /// ```
    /// use tutti_nodes_instrument::{InstrumentVoice, Modulation, SynthVoice};
    /// use tutti_units::{Normalized, SampleRate, Semitones};
    /// use tutti_voice_allocation::{NoteStart, NoteVoice, VoiceSpec};
    /// # use tutti_ump::midi1::MidiChannel;
    /// # use tutti_ump::midi1::channel_voice::NoteNumber;
    /// # use tutti_ump::midi2::{ControlValue, Velocity};
    ///
    /// let (mut voice, sound) = SynthVoice::new();
    /// sound.sustain.store(Normalized::MIN);
    /// voice.prepare(SampleRate::HZ_48000);
    ///
    /// // What an instrument does at a Note On.
    /// let a4 = NoteStart {
    ///     channel: MidiChannel::new(0).unwrap(),
    ///     key: NoteNumber::new(69).unwrap(),
    ///     tune: Semitones::new(0.0),
    ///     own_pitch: None,
    ///     pressure: ControlValue::MIN,
    ///     velocity: Velocity::CENTER,
    ///     spec: VoiceSpec { group: None, scope: 0, tag: 0 },
    ///     glide: None,
    /// };
    /// voice.start(&a4, &());
    ///
    /// let mut out = vec![0.0f32; 48_000];
    /// voice.render_mono(&Modulation::default(), &mut out);
    /// assert!(out[..480].iter().any(|&x| x != 0.0)); // it starts
    /// assert!(out[24_000..].iter().all(|&x| x == 0.0)); // and has died by 0.5 s
    /// ```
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
            pitch: GlidingPitch::new(),
            gain: 0.0,
            oscillator: Oscillator::new(OscillatorWave::Saw),
            read,
            cutoff: Ramp::new(read.cutoff.get()),
            resonance: Ramp::new(read.resonance.get()),
            vibrato: Vibrato::new(rate),
            times: Times::default(),
            channel: ChannelRamps::new(Samples::new(0)),
            designed: (read.cutoff.get(), read.resonance.get()),
            fresh: true,
            filter: design_filter(read.cutoff, read.resonance, rate),
            state: SvfState::default(),
            envelope: NoteEnvelope::new(read.stages.design(Times::default(), rate)),
            strip: ChannelStrip::new(rate),
            controls: controls.clone(),
        };
        (voice, controls)
    }

    /// Takes the cells as they are, with nothing on its way.
    fn snap_to_cells(&mut self) {
        self.read = self.controls.read();
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((GAIN_RAMP.get() * self.rate.get()).round() as usize);
        self.cutoff = Ramp::new(self.read.cutoff.get()).with_steps(steps);
        self.resonance = Ramp::new(self.read.resonance.get()).with_steps(steps);
        self.design(self.read.cutoff.get(), self.read.resonance.get());
        self.channel = ChannelRamps::new(steps);
        self.times = Times::default();
        self.fresh = true;
    }

    /// Aims the modulation at what `modulation` says, or takes it for a note that is new.
    fn follow_modulation(&mut self, modulation: &Modulation) {
        self.vibrato.follow(modulation.sound, self.fresh, self.rate);
        let emphasis = q_factor(modulation.sound.resonance);
        self.channel.follow(modulation, self.fresh, emphasis);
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
        self.envelope
            .follow(read.stages.design(times, self.rate), self.fresh);
    }
}

fn design_filter(cutoff: Hz, resonance: Q, rate: SampleRate) -> SvfCoefficients<f64> {
    SvfCoefficients::from(Svf::<f64>::lowpass_clamped(cutoff, resonance, rate))
}

impl NoteVoice for SynthVoice {
    type Context = ();

    fn start(&mut self, note: &NoteStart, (): &()) {
        self.pitch.note(note.pitch(), note.glide, self.rate);
        self.gain = velocity_gain(note.velocity);
        self.oscillator.restart();
        self.vibrato.restart();
        self.snap_to_cells();
        self.state = SvfState::default();
        self.envelope
            .start(self.read.stages.design(self.times, self.rate));
        self.strip.restart();
    }

    fn retarget(&mut self, pitch: VoicePitch, _: Velocity, _: ControlValue, glide: Option<Glide>) {
        self.pitch.note(pitch, glide, self.rate);
        self.envelope.retrigger();
    }

    fn tune(&mut self, tune: Semitones) {
        self.pitch.set_tune(tune);
    }

    fn release(&mut self, _: Velocity) {
        self.envelope.release();
    }

    fn recapture(&mut self) {
        self.envelope.recapture();
    }

    fn damp(&mut self) {
        self.envelope.damp();
    }

    fn control(&mut self, control: NoteControl) {
        if let NoteControl::Pitch { key, per_note_bend } = control {
            self.pitch.set_pitch(key + per_note_bend);
        }
    }

    fn level(&self) -> Amplitude {
        Amplitude::clamped(self.envelope.level().get() * self.gain)
    }
}

impl InstrumentVoice for SynthVoice {
    fn prepare(&mut self, rate: SampleRate) {
        self.rate = rate;
        self.vibrato = Vibrato::new(rate);
        self.state = SvfState::default();
        self.snap_to_cells();
        self.envelope = NoteEnvelope::new(self.read.stages.design(self.times, rate));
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
    /// Writes the next `out.len()` frames of the voice's one signal, with `modulation` on it.
    ///
    /// This is the sound before its [`ChannelStrip`]. Use it in a voice of your own that places
    /// this sound by other laws. The frames do not depend on how they are divided into calls. A
    /// voice at rest writes zeros.
    ///
    /// See [`new`](Self::new) for an example.
    pub fn render_mono<F: Float>(&mut self, modulation: &Modulation, out: &mut [F]) {
        let pitch = self.pitch.pitch() + modulation.bend.get();
        let rate = self.rate;
        let step = |pitch: f64| OscillatorStep::<f64>::new(Hz::new(hertz(pitch)), rate);
        if !self.envelope.is_idle() {
            self.follow_envelope(modulation.sound);
            self.follow_modulation(modulation);
        }
        let cutoff = self.cutoff.block(Samples::new(out.len()));
        let resonance = self.resonance.block(Samples::new(out.len()));
        let gliding = self.pitch.glide_mut().is_moving();
        let glide = self.pitch.glide_mut().block(Samples::new(out.len()));
        // An LFO is read only where a depth is not 0 or is on its way; it runs on either way.
        let in_use = |depth: &Ramp<f64>| depth.is_moving() || depth.target() != 0.0;
        let channel = &mut self.channel;
        let shaken = in_use(&channel.vibrato);
        let waved = in_use(&channel.sweep) || in_use(&channel.tremolo);
        let vibrato = channel.vibrato.block(Samples::new(out.len()));
        let brightness = channel.brightness.block(Samples::new(out.len()));
        let swell = channel.swell.block(Samples::new(out.len()));
        let sweep = channel.sweep.block(Samples::new(out.len()));
        let tremolo = channel.tremolo.block(Samples::new(out.len()));
        let emphasis = channel.emphasis.block(Samples::new(out.len()));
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
                wave = self.vibrato.lfo.value().get();
                self.vibrato.lfo.advance(Samples::new(1));
            }
            let mut pitched = 0.0;
            if shaken {
                pitched = self.vibrato.pitch_lfo.value().get();
                self.vibrato.pitch_lfo.advance(Samples::new(1));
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
            let shaking = tremolo_gain(tremolo.value_at(frame), wave);
            let level = self.envelope.level().get() * self.gain * swell.value_at(frame) * shaking;
            self.envelope.advance(Samples::new(1));
            *sample = F::from_design(filtered * level);
        }
        // An LFO that was not read moves over the frames the voice sounded in one step.
        if !waved {
            self.vibrato.lfo.advance(Samples::new(sounded));
        }
        if !shaken {
            self.vibrato.pitch_lfo.advance(Samples::new(sounded));
        }
    }
}

/// A patch that starts one voice for each note of a Melody Channel.
///
/// A Rhythm Channel starts none, since its keys are drum sounds. No channel is one unless
/// [`VoiceConfig::rhythm_channels`](tutti_voice_allocation::VoiceConfig::rhythm_channels) says so
/// or a message makes one; a General MIDI System On makes channel 10 one.
///
/// # Examples
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
/// use tutti_voice_allocation::VoiceConfig;
///
/// let rules = VoiceConfig::poly(NonZeroUsize::new(4).unwrap());
/// let (voice, _sound) = SynthVoice::new();
/// let (node, _volume) = Instrument::new(rules, MelodicPatch, voice);
/// # let _ = node;
/// ```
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
