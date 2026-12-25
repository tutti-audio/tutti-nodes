//! What a note's channel says of its sound, each value on its way there in a straight line, and
//! the figures General MIDI 2's Sound Controllers move it by.

use tutti_dsp_interpolation::Ramp;
use tutti_units::{Bipolar, Cents, Samples};

use crate::modulation::Modulation;
use crate::vibrato;

/// The doublings a full Sound Controller 2, 3, 4 or 6 gives the resonance or an envelope time:
/// sixteen times at 127, a sixteenth at 0.
pub(crate) const SHAPE_OCTAVES: f64 = 4.0;

/// How far a full Brightness (CC 74) moves the cutoff either way.
pub(crate) const BRIGHTNESS_RANGE: Cents = Cents::new(4_800.0);

/// The factor Sound Controller 2 (CC 71) at `sound` gives a quality factor.
pub(crate) fn q_factor(sound: Bipolar) -> f64 {
    (SHAPE_OCTAVES * sound.get()).exp2()
}

/// The channel's values as one note has them.
#[derive(Clone, Debug)]
pub(crate) struct ChannelRamps {
    /// The vibrato's depth in cents.
    pub(crate) vibrato: Ramp<f64>,
    /// The cutoff's offset in cents.
    pub(crate) brightness: Ramp<f64>,
    /// The gain.
    pub(crate) swell: Ramp<f64>,
    /// The filter's LFO depth in cents.
    pub(crate) sweep: Ramp<f64>,
    /// The amplitude's LFO depth.
    pub(crate) tremolo: Ramp<f64>,
    /// What CC 71 says of the resonance, as the voice's filter reads it.
    pub(crate) emphasis: Ramp<f64>,
}

impl ChannelRamps {
    /// The values of a channel that says nothing, each moving over `steps` frames.
    pub(crate) fn new(steps: Samples) -> Self {
        let at = |value| Ramp::new(value).with_steps(steps);
        Self {
            vibrato: at(0.0),
            brightness: at(0.0),
            swell: at(1.0),
            sweep: at(0.0),
            tremolo: at(0.0),
            emphasis: at(1.0),
        }
    }

    /// Aims the values at what `modulation` says, or takes them for a `fresh` note. `emphasis`
    /// is what the voice's filter makes of CC 71.
    pub(crate) fn follow(&mut self, modulation: &Modulation, fresh: bool, emphasis: f64) {
        let sound = modulation.sound;
        let targets = [
            vibrato::depth(modulation.lfo_pitch, sound),
            modulation.filter_cutoff.get() + BRIGHTNESS_RANGE.get() * sound.brightness.get(),
            modulation.amplitude.get(),
            modulation.lfo_filter.get(),
            modulation.lfo_amplitude.get(),
            emphasis,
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
            if fresh {
                ramp.jump_to_target();
            }
        }
    }
}
