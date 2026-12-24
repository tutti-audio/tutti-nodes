//! The early reflections node.

use crate::fixed::Fixed;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_reverb::{EarlyReflections as Dsp, EarlyReflectionsError, Tap};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// A set of delayed, scaled copies of the signal, each sent to an output channel, as a node.
///
/// The reverb is `tutti-dsp-reverb`'s `EarlyReflections`: the mean of the input's channels goes
/// through a tapped delay line, and each [`Tap`] of the list given to [`new`](Self::new) adds the
/// signal delayed by its frames and scaled by its gain to its output channel. A fraction of a frame
/// is read between two frames, so an impulse puts `g (1 - f)` at the whole frame and `g f` at the
/// next, for a delay with the fraction `f`. The output has one channel more than the highest a tap
/// feeds, and the output is the reflections alone: the direct sound is the graph's mix, unless a tap
/// is at a delay of 0.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio output 0: the reflections, one channel for each channel a tap feeds, counted up to the
///    highest.
///
/// The node has no control: the taps are fixed when it is built, and delays are in frames, so a
/// room's reflections for another sample rate are another list (`ShoeboxRoom` makes the list for a
/// rate).
///
/// # Latency, tail and idle
///
/// The latency is none: the reflections are the effect. With the signal silent for the last tap's
/// delay (and the frame its read spreads over) the node reports idle and clears the line in that
/// call, so that the calls the renderer then skips and calls that would have delayed silence give
/// the same bits. The tail is the dsp's `EarlyReflections::tail`, exact because the line has no
/// feedback.
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelIndex, ChannelMap};
/// use tutti_dsp_reverb::Tap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_reverb::EarlyReflections;
/// use tutti_units::{Gain, SampleSpan};
///
/// let tap = Tap {
///     delay: SampleSpan::new(480.0).unwrap(),
///     gain: Gain::new(0.5),
///     channel: ChannelIndex::new(0).unwrap(),
/// };
/// let mut reflections = EarlyReflections::<f32>::new(ChannelMap::MONO, &[tap])?;
/// let (declaration, _processor) = prepare_alone(&mut reflections, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct EarlyReflections<F: Float> {
    map: ChannelMap,
    reflections: Dsp<F>,
}

impl<F: Float> EarlyReflections<F> {
    /// The reflections `taps` of a signal of `map`.
    ///
    /// # Errors
    ///
    /// [`EarlyReflectionsError`] for the first tap whose gain is not finite, whose channel is past
    /// the most channels a stage has or whose delay is past `MAX_TAP_DELAY`.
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
