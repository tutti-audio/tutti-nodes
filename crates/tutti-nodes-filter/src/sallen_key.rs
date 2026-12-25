//! The Sallen-Key filter node.

use crate::analog::{AnalogControls, Circuit, declare};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{SallenKeyCoefficients, SallenKeyControls};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::{SallenKeyMode, SallenKeySaturation};

/// A two-pole Sallen-Key filter over tutti-dsp-analog-filter, of a response, a saturation model
/// and a width chosen when it is built.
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
/// With the [`Linear`](SallenKeySaturation::Linear) model the response is the bilinear image of
/// `{1, s, s^2} / (s^2 + (2 - k) s + 1)` for the low-pass, the band-pass and the high-pass, with
/// `k = 2 resonance`, prewarped at the cutoff: each has the gain `1 / (2 - k)` at the cutoff, and
/// the low-pass `1` at DC. At a resonance of 1 the filter oscillates by itself; with the
/// [`Asinh`](SallenKeySaturation::Asinh) model the feedback weakens at high levels and the output
/// stays bounded.
///
/// # Controls, latency, tail and idle
///
/// As for [`Ladder`](crate::Ladder): the filter is aimed every [`GRID`](crate::GRID) frames, the
/// latency is none, and the node reports idle once the signal and the control inputs have been
/// silent for the filter's tail to 120 dB down, or every state is exactly 0. A write to a cell wakes a skipped node
/// (`Processor::wakes`), so from that call on it plays as a node called all along does. The ranges
/// are those of [`AnalogControls`].
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::{SallenKey, SallenKeyMode, SallenKeySaturation};
/// use tutti_units::{Drive, Hz, Resonance};
///
/// let (mut filter, _controls) = SallenKey::<f32>::new(
///     ChannelMap::MONO,
///     SallenKeyMode::BandPass,
///     SallenKeySaturation::Linear,
///     Hz::new(800.0),
///     Resonance::new(0.5).unwrap(),
///     Drive::UNITY,
/// );
/// let (declaration, _processor) = prepare_alone(&mut filter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct SallenKey<F> {
    map: ChannelMap,
    mode: SallenKeyMode,
    saturation: SallenKeySaturation,
    cells: AnalogControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> SallenKey<F> {
    /// A Sallen-Key filter of `mode` and `saturation` over `map`, at `cutoff`, `resonance` and
    /// `drive`, and the cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        mode: SallenKeyMode,
        saturation: SallenKeySaturation,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
    ) -> (Self, AnalogControls) {
        let controls = AnalogControls::new(cutoff, resonance, drive);
        let node = Self {
            map,
            mode,
            saturation,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for SallenKey<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let circuit = SallenKeyCircuit {
            mode: self.mode,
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

struct SallenKeyCircuit {
    mode: SallenKeyMode,
    saturation: SallenKeySaturation,
}

impl<F: Float> Circuit<F> for SallenKeyCircuit {
    type Design = SallenKeyCoefficients<F>;

    fn design(
        &self,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
        rate: SampleRate,
    ) -> SallenKeyCoefficients<F> {
        let controls = SallenKeyControls {
            mode: self.mode,
            cutoff,
            resonance,
            drive,
            saturation: self.saturation,
        };
        SallenKeyCoefficients::new_clamped(&controls, rate)
    }
}
