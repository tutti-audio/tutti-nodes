//! The gain node.

use crate::weigh::{GRID, accumulate};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Ramp;
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, BlockPart, EffectControls};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Samples};

/// The volume knob of a [`Gain`] node.
///
/// Keep it when the node goes into the graph. Clones are the same knob, so any thread can have one.
///
/// The value is kept as you wrote it. The node limits it to [`MIN`](Self::MIN) to
/// [`MAX`](Self::MAX) when it reads it.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct GainControls {
    /// The gain in decibels: 0 dB changes nothing, and every -6 dB halves the signal.
    #[control(Linear, GainControls::MIN..=GainControls::MAX)]
    pub gain: Param<Db>,
}

/// A volume control: makes a signal louder or quieter by a gain in decibels.
///
/// The gain goes from [`GainControls::MIN`] (-144 dB, exact silence) to [`GainControls::MAX`]
/// (+60 dB). A new gain is reached in a short glide, so it does not click. See
/// [Changing a control](crate#changing-a-control).
///
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the gain control input, mono: decibels to add to the gain |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once both inputs are silent and the glide is over.
/// Changing the gain wakes it.
///
/// # Examples
///
/// Halve a signal, here by running the node alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_gain::Gain;
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut gain, _volume) = Gain::<f32>::new(ChannelMap::MONO, Db::new(-6.0));
///
/// let mut rig = NodeRig::prepare(&mut gain, RenderConfig::default())?;
/// let [signal, _control] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// // -6 dB is a factor of 10^(-6/20), about one half.
/// assert!((rig.audio_output(out).plane(0)[63] - 0.501).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one in a graph, turned down while it plays.
#[derive(Debug, AudioEffectNode)]
pub struct Gain<F> {
    map: ChannelMap,
    controls: GainControls,
    float: PhantomData<fn() -> F>,
}

impl GainControls {
    /// The lowest gain, -144 dB. It is exact silence.
    pub const MIN: Db = Db::FLOOR;

    /// The highest gain, +60 dB.
    pub const MAX: Db = Db::new(60.0);
}

impl<F: Float> Gain<F> {
    /// Creates a gain node for a signal with the channels of `map`, and the knob that moves it.
    ///
    /// It starts at `gain`, with no glide.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_gain::Gain;
    /// use tutti_units::Db;
    ///
    /// let (_node, volume) = Gain::<f32>::new(ChannelMap::STEREO, Db::new(-6.0));
    /// volume.gain.store(Db::new(-12.0));
    /// assert_eq!(volume.gain.load(), Db::new(-12.0));
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, gain: Db) -> (Self, GainControls) {
        let controls = GainControls {
            gain: Param::new(gain),
        };
        let node = Self {
            map,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The amplitude of a gain of `db` decibels: 0 at the lowest gain.
fn amplitude(db: f64) -> f64 {
    if db <= Db::FLOOR.get() {
        0.0
    } else {
        Db::new(db).to_amplitude().get()
    }
}

/// The sound of a [`Gain`]: the signal times the ramp of its amplitude.
#[doc(hidden)]
#[derive(Debug)]
pub struct GainEffect;

impl<F: Float> AudioEffect<F> for GainEffect {
    type Controls = GainControls;
    type State = Ramp<f64>;

    fn set_controls(&mut self, gain: &mut Ramp<f64>, values: &GainControlsValues) {
        gain.retarget(amplitude(values.gain.get()));
    }

    fn process(&mut self, gain: &mut Ramp<f64>, part: BlockPart<'_, '_, '_, F, GainControls>) {
        part.run(|block, _| {
            let frames = block.frames();
            let (input, mut output) = block.split();
            output.silence();
            accumulate(&mut output, &input, 0..frames.get(), &gain.block(frames));
            Ok(())
        });
    }
}

impl<F: Float> AudioEffectNode<F> for Gain<F> {
    type Effect = GainEffect;

    fn controls(&self) -> GainControls {
        self.controls.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn new_effect(
        &self,
        _: &RenderConfig,
        _: ChannelMap,
    ) -> Result<(GainEffect, Ramp<f64>), PrepareError> {
        Ok((GainEffect, Ramp::new(1.0).with_steps(Samples::new(GRID))))
    }
}
