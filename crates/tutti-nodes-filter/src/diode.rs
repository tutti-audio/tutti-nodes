//! The diode ladder filter node.

use crate::analog::{AnalogControls, Circuit, declare};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{DiodeLadderCoefficients, DiodeLadderControls};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::DiodeSaturation;

/// A four-element diode ladder low-pass over tutti-dsp-analog-filter, of a saturation model and a
/// width chosen when it is built.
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
/// With the [`Linear`](DiodeSaturation::Linear) model the response is the bilinear image of the
/// analog diode ladder `1 / (8 (1 + s)^4 - 8 (1 + s)^2 + 1 + k)` with `k = 17 resonance`,
/// prewarped at the cutoff: a gain of `1 / (1 + k)` at DC and `1 / |(k - 31) - 16 j|` at the
/// cutoff. At a resonance of 1 the diode ladder oscillates by itself.
///
/// # Controls, latency, tail and idle
///
/// The filter is aimed every [`GRID`](crate::GRID) frames and the latency is none. A write to a
/// cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a node called
/// all along does. The ranges are those of [`AnalogControls`].
///
/// With the [`Linear`](DiodeSaturation::Linear) model the node reports idle once the signal and the
/// control inputs have been silent for the filter's tail to 120 dB down. With
/// [`Tanh`](DiodeSaturation::Tanh) the dsp states no tail, since a loud ring can outlast the linear
/// figure, and the node reports idle once they are silent and every state is exactly 0. That is
/// some way past 120 dB down, and at a low cutoff and a high resonance it is slow: at 20 Hz and a
/// resonance of 0.99, about 8.3 million frames in `f32`, near 3 minutes at 48 kHz. The ring is not
/// cut.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::{DiodeLadder, DiodeSaturation};
/// use tutti_units::{Drive, Hz, Resonance};
///
/// let (mut filter, _controls) = DiodeLadder::<f32>::new(
///     ChannelMap::MONO,
///     DiodeSaturation::Tanh,
///     Hz::new(800.0),
///     Resonance::new(0.5).unwrap(),
///     Drive::UNITY,
/// );
/// let (declaration, _processor) = prepare_alone(&mut filter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct DiodeLadder<F> {
    map: ChannelMap,
    saturation: DiodeSaturation,
    cells: AnalogControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DiodeLadder<F> {
    /// A diode ladder of `saturation` over `map`, at `cutoff`, `resonance` and `drive`, and the
    /// cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        saturation: DiodeSaturation,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
    ) -> (Self, AnalogControls) {
        let controls = AnalogControls::new(cutoff, resonance, drive);
        let node = Self {
            map,
            saturation,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for DiodeLadder<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let circuit = DiodeCircuit {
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

struct DiodeCircuit {
    saturation: DiodeSaturation,
}

impl<F: Float> Circuit<F> for DiodeCircuit {
    type Design = DiodeLadderCoefficients<F>;

    fn design(
        &self,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
        rate: SampleRate,
    ) -> DiodeLadderCoefficients<F> {
        let controls = DiodeLadderControls {
            cutoff,
            resonance,
            drive,
            saturation: self.saturation,
        };
        DiodeLadderCoefficients::new_clamped(&controls, rate)
    }
}
