//! The gain node.

use crate::scale::Scale;
use crate::weigh::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Samples};

/// The volume knob of a [`Gain`] node.
///
/// Keep it when the node goes into the graph. Clones are the same knob, so any thread can have one.
///
/// The value is kept as you wrote it. The node limits it to [`MIN`](Self::MIN) to
/// [`MAX`](Self::MAX) when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct GainControls {
    /// The gain in decibels: 0 dB changes nothing, and every -6 dB halves the signal.
    pub gain: Param<Db>,
}

/// A volume control: makes a signal louder or quieter by a gain in decibels.
///
/// The gain goes from [`GainControls::MIN`] (-144 dB, exact silence) to [`GainControls::MAX`]
/// (+60 dB). A new gain is reached in a short glide, so it does not click. See
/// [Changing a control](crate#changing-a-control).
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
#[derive(Debug)]
pub struct Gain<F> {
    map: ChannelMap,
    gain: Param<Db>,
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
            gain: controls.gain.clone(),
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

impl<F: Float> Node<F> for Gain<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let gain = Control::declare(
            &mut ports,
            self.gain.clone(),
            Offset::Linear,
            GainControls::MIN..=GainControls::MAX,
        );
        let out = ports.audio_output(self.map);
        let processor = Scale::new(gain, amplitude, Samples::new(GRID), signal, out);
        Ok(ports.finish(processor))
    }
}
