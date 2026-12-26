//! The DC blocker node.

use crate::design::cutoff_range;
use crate::runner::{Aim, Runner, section_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{Filter, FirstOrder};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, SampleRate};

/// The cell an app writes to move a [`DcBlocker`]; clones share it.
///
/// The corner is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// where the filter reads it, after the control input has moved it; a cell keeps what was
/// written.
#[derive(Clone, Debug, Controls)]
pub struct DcBlockerControls {
    /// The corner: a constant input decays with the time constant `1 / (2 pi corner)`. A control
    /// input moves it in octaves.
    pub corner: Param<Hz>,
}

/// A DC blocker over tutti-dsp-section's `FirstOrder::dc_blocker`, `(1 - z^-1) / (1 - R z^-1)` with
/// `R = exp(-2 pi corner / rate)`, of a width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the corner control input, mono, an offset in octaves;
/// 3. audio output 0: the filtered signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// The gain is 0 at DC, `2 / (1 + R)` at Nyquist and, for a corner far under the rate, close to
/// `1 / sqrt 2` at the corner; at the frequency `w` (radians a frame) it is
/// `2 |sin(w / 2)| / sqrt(1 - 2 R cos w + R^2)`.
///
/// # Controls
///
/// The filter is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the corner at that frame, and the dsp ramps its coefficients to it in [`GRID`](crate::GRID)
/// frames. A control input that is NaN or infinite at that frame moves nothing. The design is made
/// again only when the corner moved.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and the control input silent for the filter's tail to 120
/// dB down (`Filter::tail`) the node reports idle and clears the filter's state in that call.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::DcBlocker;
/// use tutti_units::Hz;
///
/// let (mut blocker, controls) = DcBlocker::<f32>::new(ChannelMap::STEREO, Hz::new(20.0));
/// controls.corner.store(Hz::new(40.0));
/// let (declaration, _processor) = prepare_alone(&mut blocker, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct DcBlocker<F> {
    map: ChannelMap,
    corner: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DcBlocker<F> {
    /// A DC blocker over `map` with its corner at `corner`, and the cell that moves it.
    #[must_use]
    pub fn new(map: ChannelMap, corner: Hz) -> (Self, DcBlockerControls) {
        let controls = DcBlockerControls {
            corner: Param::new(corner),
        };
        let node = Self {
            map,
            corner: controls.corner.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for DcBlocker<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let corner = Control::declare(
            &mut ports,
            self.corner.clone(),
            Offset::Octaves,
            cutoff_range(rate),
        );
        let out = ports.audio_output(self.map);
        let runner = Runner::new(
            BlockerAim { corner },
            rate,
            self.map.channels(),
            signal,
            out,
        );
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct BlockerAim {
    corner: Control<Hz>,
}

impl<F: Float> Aim<F, 1> for BlockerAim {
    type Design = FirstOrder<F>;
    type Engine = Filter<FirstOrder<F>>;

    fn engine(&self, initial: &FirstOrder<F>, width: ChannelCount) -> Self::Engine {
        section_engine(*initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.corner.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.corner.value_at(inputs, frame)]
    }

    fn values(&self) -> [f64; 1] {
        [self.corner.value()]
    }

    fn design(&self, values: [f64; 1], rate: SampleRate) -> FirstOrder<F> {
        FirstOrder::dc_blocker_clamped(Hz::new(values[0]), rate)
    }
}
