//! One of a voice's two oscillators: the copies of a unison on one bank, and the fade from one
//! wave to another.

use tutti_dsp_interpolation::Ramp;
use tutti_dsp_oscillator::{Unison, UnisonCopies, UnisonOscillator, UnisonTarget, UnisonWave};
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_param::Stepped;
use tutti_units::{Cents, Normalized, RunningPhase, Samples};

use super::CONTROL_FRAMES;

/// The wave of one of a [`SubtractiveVoice`](crate::SubtractiveVoice)'s oscillators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Wave {
    /// A rising sawtooth.
    #[default]
    Saw,
    /// A pulse of the width the controls set, with its mean removed.
    Pulse,
    /// A triangle.
    Triangle,
    /// A sine.
    Sine,
}

impl Wave {
    fn unison_wave(self) -> UnisonWave {
        match self {
            Self::Saw => UnisonWave::Saw,
            Self::Pulse => UnisonWave::Pulse,
            Self::Triangle => UnisonWave::Triangle,
            Self::Sine => UnisonWave::Sine,
        }
    }
}

/// What the unison law gives each copy, kept for the figures it was last asked of. They are in
/// `f32`, the width of the oscillator's samples, to keep the voice small.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Copies {
    /// The detune, spread and blend the rest is of.
    of: (f64, f64, f64),
    /// Each copy's frequency over its note's.
    pub(crate) ratio: [f32; Unison::MAX_COPIES],
    /// Each copy's gain to the left, or to the one output of a single copy.
    pub(crate) left: [f32; Unison::MAX_COPIES],
    /// Each copy's gain to the right.
    pub(crate) right: [f32; Unison::MAX_COPIES],
}

impl Copies {
    /// Of no figures yet: the first [`follow`](Self::follow) reads the law.
    pub(crate) const UNREAD: Self = Self {
        of: (f64::NAN, f64::NAN, f64::NAN),
        ratio: [1.0; Unison::MAX_COPIES],
        left: [0.0; Unison::MAX_COPIES],
        right: [0.0; Unison::MAX_COPIES],
    };

    /// Reads `unison` at `detune` cents, `spread` and `blend`, unless it was last read at them.
    pub(crate) fn follow(&mut self, unison: Unison, detune: f64, spread: f64, blend: f64) {
        if self.of == (detune, spread, blend) {
            return;
        }
        self.of = (detune, spread, blend);
        let copies = unison.at(
            Cents::new(detune),
            Normalized::clamped(spread),
            Normalized::clamped(blend),
        );
        for (i, copy) in copies.iter().enumerate() {
            self.ratio[i] = copy.ratio.get() as f32;
            // One copy is one signal, which the channel's Pan places.
            let (left, right) = if unison.copies().get() == 1 {
                (1.0, 0.0)
            } else {
                pan_gains::<f32>(copy.pan, PanLaw::Sine)
            };
            self.left[i] = copy.gain.get() as f32 * left;
            self.right[i] = copy.gain.get() as f32 * right;
        }
    }
}

/// One oscillator of one note.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VoiceOscillator {
    bank: UnisonOscillator,
    wave: Wave,
    /// The wave a fade comes from.
    from: Wave,
    /// How far the fade from `from` to `wave` is, from 0 to 1.
    fade: Ramp<f64>,
}

impl VoiceOscillator {
    /// An oscillator of `copies` copies of `wave`, silent.
    pub(crate) fn new(copies: UnisonCopies, wave: Wave) -> Self {
        Self {
            bank: UnisonOscillator::new(copies),
            wave,
            from: wave,
            fade: Ramp::new(1.0),
        }
    }

    /// Sets the phase each copy starts from.
    pub(crate) fn restart(&mut self, phases: [RunningPhase; Unison::MAX_COPIES]) {
        self.bank.restart(phases);
    }

    /// Moves to `target` over the grid that starts, or is there at the note's `first`.
    pub(crate) fn retarget(&mut self, target: &UnisonTarget, first: bool) {
        if first {
            self.bank.set(target);
        } else {
            self.bank.ramp_to(target, Samples::new(CONTROL_FRAMES));
        }
    }

    /// Fades to `wave` over `frames` frames, unless a fade is under way: then it waits.
    pub(crate) fn change(&mut self, wave: Wave, frames: Samples) {
        if wave != self.wave && !self.fade.is_moving() {
            self.from = self.wave;
            self.wave = wave;
            self.fade = Ramp::new(0.0).with_steps(frames);
            self.fade.retarget(1.0);
        }
    }

    /// Adds the next frames, at most a grid of them, to `left` and, for a unison, `right`.
    pub(crate) fn mix(&mut self, left: &mut [f32], right: Option<&mut [f32]>) {
        let frames = left.len();
        let fade = self.fade.block(Samples::new(frames));
        if fade.value_at(0) >= 1.0 {
            match right {
                Some(right) => self.bank.mix_into(self.wave.unison_wave(), left, right),
                None => self.bank.mix_mono_into(self.wave.unison_wave(), left),
            }
            return;
        }
        // The copy reads the same phases, so the two waves are of one note.
        let mut before = self.bank;
        let (mut old, mut new) = (
            [[0.0_f32; CONTROL_FRAMES]; 2],
            [[0.0_f32; CONTROL_FRAMES]; 2],
        );
        {
            let [old_left, old_right] = &mut old;
            let [new_left, new_right] = &mut new;
            let from = self.from.unison_wave();
            let to = self.wave.unison_wave();
            if right.is_some() {
                before.mix_into(from, &mut old_left[..frames], &mut old_right[..frames]);
                self.bank
                    .mix_into(to, &mut new_left[..frames], &mut new_right[..frames]);
            } else {
                before.mix_mono_into(from, &mut old_left[..frames]);
                self.bank.mix_mono_into(to, &mut new_left[..frames]);
            }
        }
        let blend = |out: &mut [f32], side: usize| {
            for (frame, out) in out.iter_mut().enumerate() {
                let along = fade.value_at(frame) as f32;
                let (old, new) = (old[side][frame], new[side][frame]);
                *out += old + (new - old) * along;
            }
        };
        blend(left, 0);
        if let Some(right) = right {
            blend(right, 1);
        }
    }
}
