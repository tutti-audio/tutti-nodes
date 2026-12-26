//! The early reflections node.

use crate::fixed::Fixed;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_reverb::{EarlyReflections as Dsp, EarlyReflectionsError, Tap};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// The first distinct echoes of a room, from a list you give.
///
/// Each [`Tap`] in the list is one echo: how late it comes, how loud, and on which output. The mean
/// of the input's channels is what they echo. The output has one channel for each up to the highest
/// a tap names.
///
/// The output is the echoes alone, unless a tap has a delay of 0. To make the list for a
/// rectangular room see `ShoeboxRoom` in `tutti-dsp-reverb`.
///
/// # Examples
///
/// One echo, 480 frames (10 ms) late and half as loud:
///
/// ```
/// use tutti_buffers::{ChannelIndex, ChannelMap};
/// use tutti_dsp_reverb::Tap;
/// use tutti_nodes_reverb::EarlyReflections;
/// use tutti_units::{Gain, SampleSpan};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let echo = Tap {
///     delay: SampleSpan::new(480.0).unwrap(),
///     gain: Gain::new(0.5),
///     channel: ChannelIndex::new(0).unwrap(),
/// };
/// let mut walls = EarlyReflections::<f32>::new(ChannelMap::MONO, &[echo])?;
///
/// let mut rig = NodeRig::prepare(&mut walls, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0; // the click
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// assert_eq!(rig.audio_output(out).plane(0)[480], 0.5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio output 0 | the echoes, with one channel for each up to the highest a tap names |
///
/// # Delays in frames
///
/// The taps are fixed when the node is built, and their delays are in frames. Another sample rate
/// needs another list. A delay between two frames is shared between them: a delay with fraction `f`
/// and gain `g` puts `g (1 - f)` at the whole frame and `g f` at the next.
///
/// # Latency, tail and idle
///
/// The node has no latency. Its tail is exactly its longest tap, after which it rests.
///
/// A block with a NaN or an infinity is passed on, and the node then forgets what it heard.
#[derive(Debug)]
pub struct EarlyReflections<F: Float> {
    map: ChannelMap,
    reflections: Dsp<F>,
}

impl<F: Float> EarlyReflections<F> {
    /// Creates the echoes `taps` of a signal with the channels of `map`.
    ///
    /// See [`EarlyReflections`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`EarlyReflectionsError`] for the first tap whose gain is not finite, whose channel
    /// is past the most a stage has, or whose delay is past `MAX_TAP_DELAY`.
    pub fn new(map: ChannelMap, taps: &[Tap]) -> Result<Self, EarlyReflectionsError> {
        Ok(Self {
            map,
            reflections: Dsp::new(taps)?,
        })
    }
}

impl<F: Float> Node<F> for EarlyReflections<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let out = ports.audio_output(ChannelMap::default_for(self.reflections.width()));
        let processor = Fixed::new(self.reflections.clone(), signal, out);
        Ok((ports, Box::new(processor)))
    }
}
