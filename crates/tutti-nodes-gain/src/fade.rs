//! The fade node.

use crate::scale::Scale;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Normalized, Samples};

/// The level a [`Fade`] node goes to. Writing one starts a fade.
///
/// Clones are the same control, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct FadeControls {
    /// The level to go to: 0 is silence, and 1 the signal as it is.
    pub level: Param<Normalized>,
}

/// Fades a signal in or out over a length you choose.
///
/// Write 1 to [`FadeControls::level`] to fade in and 0 to fade out. The level is a factor on the
/// signal. It moves in a straight line and arrives after exactly the length given to
/// [`new`](Self::new).
///
/// A level written during a fade starts a new fade from where the level is, over the full length
/// again. A length of 0 jumps.
///
/// To fade from one signal to another, use [`Crossfade`](crate::Crossfade).
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the level control input, mono: what to add to the level |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once both inputs are silent and the fade is over.
/// Writing a level wakes it, and [Changing a control](crate#changing-a-control) says when the fade
/// starts.
///
/// # Examples
///
/// Fade in over 100 samples, here by running the node alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_gain::Fade;
/// use tutti_units::Normalized;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let silent = Normalized::new(0.0).unwrap();
/// let (mut fade, controls) = Fade::<f32>::new(ChannelMap::MONO, Samples::new(100), silent);
///
/// let mut rig = NodeRig::prepare(&mut fade, RenderConfig::default())?;
/// let [signal, _control] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
///
/// controls.level.store(Normalized::new(1.0).unwrap()); // fade in
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(128), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!((heard.plane(0)[49] - 0.5).abs() < 1e-6); // sample 50 of 100: halfway
/// assert_eq!(heard.plane(0)[99], 1.0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Fade<F> {
    map: ChannelMap,
    length: Samples,
    level: Param<Normalized>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fade<F> {
    /// Creates a fade for a signal with the channels of `map`, and the control that starts it.
    ///
    /// It starts at `level`. Every later level is reached in `length` frames (samples of each
    /// channel).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_gain::Fade;
    /// use tutti_units::{Normalized, SampleRate, Seconds};
    ///
    /// // Starts silent, and fades in or out over half a second.
    /// let length = Seconds::new(0.5).to_samples_ceil(SampleRate::HZ_48000);
    /// let silent = Normalized::new(0.0).unwrap();
    /// let (_node, controls) = Fade::<f32>::new(ChannelMap::STEREO, length, silent);
    /// controls.level.store(Normalized::new(1.0).unwrap());
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, length: Samples, level: Normalized) -> (Self, FadeControls) {
        let controls = FadeControls {
            level: Param::new(level),
        };
        let node = Self {
            map,
            length,
            level: controls.level.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The level itself is the amplitude.
fn amplitude(level: f64) -> f64 {
    level
}

impl<F: Float> Node<F> for Fade<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let level = Control::declare(
            &mut ports,
            self.level.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(self.map);
        let processor = Scale::new(level, amplitude, self.length, signal, out);
        Ok(ports.finish(processor))
    }
}
