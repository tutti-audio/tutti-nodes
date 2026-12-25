//! The Moog ladder filter node.

use crate::analog::{AnalogControls, Circuit, declare};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{LadderCoefficients, LadderControls};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::{LadderSaturation, LadderType};

/// A four-stage Moog ladder filter over tutti-dsp-analog-filter, of a tap, a saturation model and
/// a width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the cutoff control input, mono, an offset in octaves;
/// 3. audio input 2: the resonance control input, mono, an offset added to the resonance;
/// 4. audio input 3: the drive control input, mono, an offset added to the drive;
/// 5. audio output 0: the filtered signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// With the [`Linear`](LadderSaturation::Linear) model the response is the bilinear image of the
/// analog ladder `1 / ((1 + s)^4 + k)` with `k = 4 resonance`, prewarped at the cutoff: a 24 dB
/// low-pass has the gain `1 / |4 - k|` at the cutoff and `1 / (1 + k)` at DC, a 12 dB low-pass
/// the gain `0.5 / |1 - k / 4|` at the cutoff, and a high-pass the gain of its low-pass at the
/// cutoff and none at DC. The saturating models differ for a loud signal. At a resonance of 1 the
/// ladder oscillates by itself at the cutoff.
///
/// # Controls
///
/// The filter is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value each control has at that frame, and the dsp ramps to it in [`GRID`](crate::GRID)
/// frames. A control input that is NaN or infinite at that frame moves nothing. The design is made
/// again only when a value it is made from moved. The ranges are those of [`AnalogControls`].
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and the three control inputs silent for the filter's tail
/// to 120 dB down (`Filter::tail`), or once every state is exactly 0, the node reports idle and
/// clears the filter's state in that call. A resonance of 1 under the linear model never decays, and the node then never reports
/// idle.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::{Ladder, LadderSaturation, LadderType};
/// use tutti_units::{Drive, Hz, Resonance};
///
/// let (mut filter, controls) = Ladder::<f32>::new(
///     ChannelMap::STEREO,
///     LadderType::LP24,
///     LadderSaturation::PerStage,
///     Hz::new(1_000.0),
///     Resonance::new(0.5).unwrap(),
///     Drive::UNITY,
/// );
/// controls.cutoff.store(Hz::new(2_000.0));
/// let (declaration, _processor) = prepare_alone(&mut filter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Ladder<F> {
    map: ChannelMap,
    ladder_type: LadderType,
    saturation: LadderSaturation,
    cells: AnalogControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Ladder<F> {
    /// A ladder of `ladder_type` and `saturation` over `map`, at `cutoff`, `resonance` and `drive`, and the
    /// cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        ladder_type: LadderType,
        saturation: LadderSaturation,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
    ) -> (Self, AnalogControls) {
        let controls = AnalogControls::new(cutoff, resonance, drive);
        let node = Self {
            map,
            ladder_type,
            saturation,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Ladder<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let circuit = LadderCircuit {
            ladder_type: self.ladder_type,
            saturation: self.saturation,
        };
        Ok(declare(
            self.map,
            &self.cells,
            circuit,
            cx.config().sample_rate(),
        ))
    }
}

struct LadderCircuit {
    ladder_type: LadderType,
    saturation: LadderSaturation,
}

impl<F: Float> Circuit<F> for LadderCircuit {
    type Design = LadderCoefficients<F>;

    fn design(
        &self,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
        rate: SampleRate,
    ) -> LadderCoefficients<F> {
        let controls = LadderControls {
            ladder_type: self.ladder_type,
            cutoff,
            resonance,
            drive,
            saturation: self.saturation,
        };
        LadderCoefficients::new_clamped(&controls, rate)
    }
}
