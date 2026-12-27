//! A note's LFOs: one rate, moved by Vibrato Rate (CC 76), with the pitch's delayed by the
//! Vibrato Delay (CC 78) and its depth moved by Vibrato Depth (CC 77).

use tutti_dsp_oscillator::{Lfo, LfoWave};
use tutti_general_midi::modulation_depth_range;
use tutti_units::{Bipolar, Cents, Hz, SampleRate, Seconds};

use crate::modulation::SoundControllers;
use crate::synth::LFO_RATE;

/// How far a full Vibrato Depth (CC 77) moves the vibrato's depth either way: the initial
/// Modulation Depth Range.
const VIBRATO_DEPTH_RANGE: Cents = modulation_depth_range::DEFAULT;

/// The time a full Vibrato Delay (CC 78) adds before the vibrato begins.
const VIBRATO_DELAY_RANGE: Seconds = Seconds::new(2.0);

/// The LFOs of one note.
#[derive(Clone, Debug)]
pub(crate) struct Vibrato {
    pub(crate) lfo: Lfo,
    /// The pitch's LFO: `lfo`, after the vibrato's delay.
    pub(crate) pitch_lfo: Lfo,
    /// The LFOs' rate before Vibrato Rate.
    base: Hz,
    /// The LFOs' rate over `base`, in octaves.
    vibrato_rate_control: Bipolar,
}

impl Vibrato {
    /// Sines at [`LFO_RATE`], at their start.
    pub(crate) fn new(rate: SampleRate) -> Self {
        Self::with(LfoWave::Sine, LFO_RATE, rate)
    }

    /// LFOs of `wave` at `base`, at their start.
    pub(crate) fn with(wave: LfoWave, base: Hz, rate: SampleRate) -> Self {
        let lfo = Lfo::new(wave, base, rate);
        Self {
            lfo,
            pitch_lfo: lfo,
            base,
            vibrato_rate_control: Bipolar::default(),
        }
    }

    /// Moves the LFOs to `base`, from where they stand.
    pub(crate) fn set_base(&mut self, base: Hz, rate: SampleRate) {
        if base != self.base {
            self.base = base;
            self.retarget(rate);
        }
    }

    fn retarget(&mut self, rate: SampleRate) {
        let hz = Hz::new(self.base.get() * self.vibrato_rate_control.get().exp2());
        self.lfo.retarget(hz, rate);
        self.pitch_lfo.retarget(hz, rate);
    }

    /// Starts the LFO of a new note again. The pitch's follows at the next
    /// [`follow`](Self::follow) of a new note.
    pub(crate) fn restart(&mut self) {
        self.lfo.restart();
        self.vibrato_rate_control = Bipolar::default();
    }

    /// Takes the channel's Vibrato Rate, and for a `fresh` note its Vibrato Delay.
    pub(crate) fn follow(&mut self, sound: SoundControllers, fresh: bool, rate: SampleRate) {
        if fresh || sound.vibrato_rate != self.vibrato_rate_control {
            self.vibrato_rate_control = sound.vibrato_rate;
            self.retarget(rate);
        }
        if fresh {
            let delay = VIBRATO_DELAY_RANGE.get() * sound.vibrato_delay.get().max(0.0);
            self.pitch_lfo = self.lfo.with_delay(Seconds::new(delay));
        }
    }
}

/// How far the vibrato moves the pitch either side, in cents: what the wheel and the
/// destinations give, `routed`, moved by Vibrato Depth, and no lower than zero.
pub(crate) fn depth(routed: Cents, sound: SoundControllers) -> f64 {
    let moved = VIBRATO_DEPTH_RANGE.get() * sound.vibrato_depth.get();
    (routed.get() + moved).max(0.0)
}
