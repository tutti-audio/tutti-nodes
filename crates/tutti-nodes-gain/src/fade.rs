//! The fade node.

use crate::scale::Scale;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Normalized, Samples};

/// The cell an app writes to start a [`Fade`]; clones share the cell.
#[derive(Clone, Debug, Controls)]
pub struct FadeControls {
    /// The level the fade is going to, 0 (silence) up to 1 (the signal as it is). A control input
    /// adds to it, and the sum is kept between 0 and 1.
    pub level: Param<Normalized>,
}

/// A signal times a level that takes a fixed number of frames to reach each new value: a fade in
/// or a fade out that the app starts by writing the level it is to reach.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the level control input, mono, an offset added to the level;
/// 3. audio output 0: the signal times the level, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The level is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value the control has at that frame. When it differs from the level the fade is going to,
/// the level moves in a straight line (`tutti_dsp_interpolation::Ramp`) from where it is to the new
/// one in exactly `length` frames: frame `k` after the aim, counting from 1 at the first frame, is
/// the fraction `k / length` of the way, so the level is the new one at frame `length` and from
/// then on. A level written during a fade starts a new one from where the level is, again over
/// `length` frames. With the control input silent the cell is read once a block, at its first such
/// frame, so a write made while a block renders is heard from the next one on. A length of 0 reaches the level at the aim. A control input that is NaN or
/// infinite at that frame moves nothing.
///
/// The level multiplies the signal, so a fade from 0 to 1 is a fade in and one from 1 to 0 a fade
/// out. A fade between two signals is the crossfade node.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with the signal and the control input silent, and the
/// level arrived at its aim, the node reports idle. A write to the cell wakes a skipped node
/// (`Processor::wakes`), so the fade starts in the write's block, as in a node called all along. A
/// node first called past frame 0 takes the level to its aim at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_gain::Fade;
/// use tutti_units::{Normalized, Samples};
///
/// // A second at 48 kHz, starting silent.
/// let (mut fade, controls) = Fade::<f32>::new(
///     ChannelMap::STEREO,
///     Samples::new(48_000),
///     Normalized::new(0.0).unwrap(),
/// );
/// // The app starts the fade in.
/// controls.level.store(Normalized::new(1.0).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut fade, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Fade<F> {
    map: ChannelMap,
    length: Samples,
    level: Param<Normalized>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fade<F> {
    /// A fade over `map` that takes `length` frames to reach each level, starting at `level`, and
    /// the cell that starts it.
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
