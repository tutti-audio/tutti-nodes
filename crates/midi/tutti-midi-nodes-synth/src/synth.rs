//! The first voice: a saw, a low-pass filter and an envelope, and the patch that plays it.

use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_oscillator::{Oscillator, OscillatorStep, OscillatorWave};
use tutti_dsp_section::{Svf, SvfCoefficients, SvfState};
use tutti_dsp_synthesis::{Envelope, EnvelopeDesign, EnvelopeStage, EnvelopeStages};
use tutti_param::Param;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, Hz, Normalized, Q, SampleRate, Samples, Seconds, Semitones};
use tutti_voice_allocation::{
    Glide, NoteControl, NoteStart, NoteVoice, Patch, Role, Strike, VoiceSpec,
};

use crate::voice::InstrumentVoice;

/// How long a [`SynthVoice`] that is damped (Damper off a key struck again, an exclusive set)
/// takes to fall, at the longest.
pub const DAMP_TIME: Seconds = Seconds::new(0.006);

/// The cells an app writes to move the [`SynthVoice`]s cloned from one; clones share the cells.
/// A voice reads them when a note starts, and the note keeps what it started with.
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
    fn design(&self, rate: SampleRate) -> EnvelopeDesign {
        let stages = EnvelopeStages::new(
            self.attack.load(),
            self.decay.load(),
            self.sustain.load(),
            self.release.load(),
        );
        EnvelopeDesign::new(&stages, rate)
    }
}

/// A subtractive voice: a band-limited sawtooth through a low-pass state variable filter, shaped
/// by an ADSR envelope with straight segments.
///
/// The pitch is equal temperament with A4 (key 69) at 440 Hz, moved by the key's tuning, the
/// channel's pitch and a glide; a per-note pitch replaces the key and its tuning. The level is
/// the envelope times the square of the velocity, and a note moved to another key without a new
/// attack keeps the level of the velocity it was struck with. The damper catching a release
/// leaves it releasing.
#[derive(Clone, Debug)]
pub struct SynthVoice {
    controls: SynthControls,
    rate: SampleRate,
    channel: MidiChannel,
    /// The key and its tuning, in semitones.
    key: f64,
    tune: f64,
    /// A per-note pitch, which replaces `key + tune`.
    told: Option<f64>,
    /// The semitones the glide still has to go, moving to 0.
    glide: Ramp<f64>,
    gain: f64,
    oscillator: Oscillator,
    filter: SvfCoefficients<f64>,
    state: SvfState<f64>,
    envelope: Envelope,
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
        let voice = Self {
            rate,
            channel: MidiChannel::MIN,
            key: 69.0,
            tune: 0.0,
            told: None,
            glide: Ramp::new(0.0),
            gain: 0.0,
            oscillator: Oscillator::new(OscillatorWave::Saw),
            filter: design_filter(&controls, rate),
            state: SvfState::default(),
            envelope: Envelope::new(controls.design(rate)),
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
}

fn design_filter(controls: &SynthControls, rate: SampleRate) -> SvfCoefficients<f64> {
    let design =
        Svf::<f64>::lowpass_clamped(controls.cutoff.load(), controls.resonance.load(), rate);
    SvfCoefficients::from(design)
}

impl NoteVoice for SynthVoice {
    type Context = ();

    fn start(&mut self, note: &NoteStart, (): &()) {
        self.channel = note.channel;
        self.key = f64::from(note.key.get());
        self.tune = note.tune.get();
        self.told = None;
        self.glide_to(note.glide);
        let velocity = f64::from(note.velocity.get()) / f64::from(u16::MAX);
        self.gain = velocity * velocity;
        self.oscillator.restart();
        self.filter = design_filter(&self.controls, self.rate);
        self.state = SvfState::default();
        self.envelope.start(self.controls.design(self.rate));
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

    fn damp(&mut self) {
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
        self.state = SvfState::default();
        self.envelope = Envelope::new(self.controls.design(rate));
    }

    fn channel(&self) -> MidiChannel {
        self.channel
    }

    fn render<F: Float>(&mut self, bend: Semitones, out: &mut [F]) {
        let pitch = self.told.unwrap_or(self.key + self.tune) + bend.get();
        let rate = self.rate;
        let step = |pitch: f64| {
            let hz = 440.0 * ((pitch - 69.0) / 12.0).exp2();
            OscillatorStep::<f64>::new(Hz::new(hz), rate)
        };
        let gliding = self.glide.is_moving();
        let glide = self.glide.block(Samples::new(out.len()));
        let steady = step(pitch);
        for (frame, sample) in out.iter_mut().enumerate() {
            if self.envelope.is_idle() {
                *sample = F::ZERO;
                continue;
            }
            let at = if gliding {
                step(pitch + glide.value_at(frame))
            } else {
                steady
            };
            let raw = self.oscillator.tick(at);
            let filtered = self.filter.tick(&mut self.state, raw);
            let level = self.envelope.level().get() * self.gain;
            self.envelope.advance(Samples::new(1));
            *sample = F::from_design(filtered * level);
        }
    }

    fn is_at_rest(&self) -> bool {
        self.envelope.is_idle()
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
