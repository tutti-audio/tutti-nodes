//! The diode ladder filter node.

use crate::analog::{AnalogControls, Circuit, declare};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{DiodeLadderCoefficients, DiodeLadderControls};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::DiodeSaturation;

/// The diode ladder: a 24 dB low-pass with the sound of another classic synthesizer circuit.
///
/// It has four stages, and runs the model of `tutti-dsp-analog-filter`. Compare it with the
/// [`Ladder`](crate::Ladder) by ear.
///
/// # How loud it is
///
/// For the [`Linear`](DiodeSaturation::Linear) model, with `k = 17 resonance`, the gain is
/// `1 / (1 + k)` at DC and `1 / |(k - 31) - 16 j|` at the cutoff (`j` the imaginary unit). The
/// response is the bilinear transform of `1 / (8 (1 + s)^4 - 8 (1 + s)^2 + 1 + k)`, prewarped at
/// the cutoff. At a resonance of 1 it oscillates by itself.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the cutoff control input, mono: octaves to add |
/// | audio input 2 | the resonance control input, mono: what to add to the resonance |
/// | audio input 3 | the drive control input, mono: what to add to the drive |
/// | audio output 0 | the filtered signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With the [`Linear`](DiodeSaturation::Linear) model it rests once its
/// inputs have been silent for its tail, to 120 dB down.
///
/// With [`Tanh`](DiodeSaturation::Tanh) no tail can be predicted, since a loud ring can outlast
/// the linear one. The node rests only once every value inside it is exactly 0. At a low cutoff and
/// a high resonance that is slow: at 20 Hz and a resonance of 0.99, about 8.3 million frames in
/// `f32`, near 3 minutes at 48 kHz. The ring is not cut short.
///
/// # Changing the controls
///
/// Knobs and control inputs are read every [`GRID`](crate::GRID) frames (16), and the filter glides
/// there over 16 frames.
///
/// # Examples
///
/// A constant signal is at 0 Hz. At a resonance of 0.5, `k` is 8.5:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{DiodeLadder, DiodeSaturation};
/// use tutti_units::{Drive, Hz, Resonance};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut filter, _controls) = DiodeLadder::<f32>::new(
///     ChannelMap::MONO,
///     DiodeSaturation::Linear,
///     Hz::new(5_000.0),
///     Resonance::new(0.5).unwrap(),
///     Drive::UNITY,
/// );
///
/// let mut rig = NodeRig::prepare(&mut filter, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
/// assert!((rig.audio_output(out).plane(0)[511] - 1.0 / 9.5).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct DiodeLadder<F> {
    map: ChannelMap,
    saturation: DiodeSaturation,
    cells: AnalogControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DiodeLadder<F> {
    /// Creates a diode ladder for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{DiodeLadder, DiodeSaturation};
    /// use tutti_units::{Drive, Hz, Resonance};
    ///
    /// let (_node, controls) = DiodeLadder::<f32>::new(
    ///     ChannelMap::MONO,
    ///     DiodeSaturation::Tanh,
    ///     Hz::new(800.0),
    ///     Resonance::new(0.5).unwrap(),
    ///     Drive::UNITY,
    /// );
    /// controls.drive.store(Drive::new(4.0));
    /// ```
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
