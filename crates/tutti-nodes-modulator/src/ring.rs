//! The ring modulator node.

use crate::nyquist;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, BlockPart, EffectControls};
use tutti_param::{Controls, Param};
use tutti_units::Hz;

/// The knob of a [`RingModulator`]: the frequency of its sine.
///
/// Clones are the same knob, so any thread can have one. The node limits it to 0 up to half the
/// sample rate when it reads it.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct RingModulatorControls {
    /// The frequency of the *carrier*, the sine the signal is multiplied by.
    ///
    /// A control input moves it in octaves: +1 doubles it.
    #[control(Octaves, Hz::ZERO..=nyquist(rate), per_frame)]
    pub frequency: Param<Hz>,
}

/// Multiplies a signal by a sine wave, for bell-like and robotic sounds.
///
/// A tone at `f` hertz comes out as two tones, at `f - fc` and `f + fc` (with `fc` the carrier's
/// frequency), each half as loud. Neither the original tone nor the carrier is left. Mix in the dry
/// signal with a mixer node if you want it back.
///
/// All channels share one carrier, which is at its start on frame 0 of the graph. To move every
/// frequency one way only, use a [`FrequencyShifter`](crate::FrequencyShifter).
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the frequency control input, mono: octaves to add |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency and no tail. It rests while the signal and the control input are silent,
/// keeping its place in the carrier, and writing the frequency wakes it.
///
/// # Changing the frequency
///
/// The knob is read every [`GRID`](crate::GRID) frames. The control input acts at every frame, so
/// a signal at audio rate can modulate the frequency. A change never makes the carrier jump.
///
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
///
/// # Examples
///
/// A steady signal comes out as the carrier itself:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_modulator::RingModulator;
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut ring, _controls) = RingModulator::<f32>::new(ChannelMap::MONO, Hz::new(100.0));
///
/// let mut rig = NodeRig::prepare(&mut ring, RenderConfig::default())?;
/// let [signal, _frequency] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!((heard.plane(0)[120] - 1.0).abs() < 1e-4); // the crest of the 100 Hz sine
/// assert!((heard.plane(0)[360] + 1.0).abs() < 1e-4); // its trough
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, AudioEffectNode)]
pub struct RingModulator<F> {
    map: ChannelMap,
    controls: RingModulatorControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> RingModulator<F> {
    /// Creates a ring modulator for the channels of `map`, and the knob of its carrier.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_modulator::RingModulator;
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = RingModulator::<f32>::new(ChannelMap::MONO, Hz::new(440.0));
    /// controls.frequency.store(Hz::new(30.0)); // slow enough to hear as a pulse
    /// assert_eq!(controls.frequency.load(), Hz::new(30.0));
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, frequency: Hz) -> (Self, RingModulatorControls) {
        let controls = RingModulatorControls {
            frequency: Param::new(frequency),
        };
        let node = Self {
            map,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The sound of a [`RingModulator`].
#[doc(hidden)]
#[derive(Debug)]
pub struct RingEffect;

impl<F: Float> AudioEffect<F> for RingEffect {
    type Controls = RingModulatorControls;
    type State = dsp::RingModulator;

    fn set_controls(
        &mut self,
        ring: &mut dsp::RingModulator,
        values: &RingModulatorControlsValues,
    ) {
        ring.retarget(&dsp::RingModulatorControls {
            frequency: values.frequency,
        });
    }

    fn process(
        &mut self,
        ring: &mut dsp::RingModulator,
        part: BlockPart<'_, '_, '_, F, RingModulatorControls>,
    ) {
        let frequency = part.modulation().frequency;
        part.run(|block, _| ring.process(dsp::RingModulatorSignals { frequency }, block));
    }
}

impl<F: Float> AudioEffectNode<F> for RingModulator<F> {
    type Effect = RingEffect;

    fn controls(&self) -> RingModulatorControls {
        self.controls.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn new_effect(
        &self,
        config: &RenderConfig,
        _: ChannelMap,
    ) -> Result<(RingEffect, dsp::RingModulator), PrepareError> {
        let aim = dsp::RingModulatorControls {
            frequency: self.controls.frequency.load(),
        };
        let ring = dsp::RingModulator::new(self.map.channels(), config.sample_rate(), &aim);
        Ok((RingEffect, ring))
    }
}
