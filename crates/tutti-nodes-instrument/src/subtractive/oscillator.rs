//! The voice's oscillator: one band-limited wave at a time.

use tutti_dsp_oscillator::{Oscillator, OscillatorStep, OscillatorWave, PulseOscillator};
use tutti_param::Stepped;
use tutti_units::Normalized;

/// The wave of a [`SubtractiveVoice`](crate::SubtractiveVoice)'s oscillator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
pub enum Wave {
    /// A rising sawtooth.
    #[default]
    Saw,
    /// A pulse of the width the cells say, with its mean removed.
    Pulse,
    /// A triangle.
    Triangle,
    /// A sine.
    Sine,
}

/// The oscillator of one note.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VoiceOscillator {
    wave: Wave,
    tone: Oscillator,
    pulse: PulseOscillator,
}

impl VoiceOscillator {
    /// An oscillator of `wave` at the start of its cycle.
    pub(crate) fn new(wave: Wave) -> Self {
        let tone = match wave {
            Wave::Saw | Wave::Pulse => OscillatorWave::Saw,
            Wave::Triangle => OscillatorWave::Triangle,
            Wave::Sine => OscillatorWave::Sine,
        };
        Self {
            wave,
            tone: Oscillator::new(tone),
            pulse: PulseOscillator::new(),
        }
    }

    /// Writes the next `out.len()` frames; `at` gives each frame's phase step and pulse width.
    pub(crate) fn fill(
        &mut self,
        out: &mut [f32],
        at: impl Fn(usize) -> (OscillatorStep<f32>, Normalized),
    ) {
        if self.wave == Wave::Pulse {
            for (frame, sample) in out.iter_mut().enumerate() {
                let (step, width) = at(frame);
                // A pulse of width `w` has a mean of `2 w - 1`.
                let mean = (2.0 * width.get() - 1.0) as f32;
                *sample = self.pulse.tick::<f32>(step, width) - mean;
            }
        } else {
            for (frame, sample) in out.iter_mut().enumerate() {
                *sample = self.tone.tick::<f32>(at(frame).0);
            }
        }
    }
}
