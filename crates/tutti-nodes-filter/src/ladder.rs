//! The Moog ladder filter node.

use crate::analog::{AnalogControls, Circuit, declare};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{LadderCoefficients, LadderControls};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::{LadderSaturation, LadderType};

/// The Moog ladder: the classic synthesizer filter, low-pass or high-pass.
///
/// It has four stages, and runs the model of `tutti-dsp-analog-filter`. For a filter without
/// analog character use [`Svf`](crate::Svf).
///
/// # Choosing the settings
///
/// The [`LadderType`] chooses low-pass or high-pass, 12 or 24 dB an octave. The
/// [`LadderSaturation`] chooses whether loud signals are rounded off; see its docs.
///
/// # How loud it is
///
/// These figures are for the [`Linear`](LadderSaturation::Linear) model, with `k = 4 resonance`:
///
/// | | gain |
/// |---|---|
/// | 24 dB low-pass at DC | `1 / (1 + k)` |
/// | 24 dB low-pass at the cutoff | `1 / \|4 - k\|` |
/// | 12 dB low-pass at the cutoff | `0.5 / \|1 - k / 4\|` |
/// | a high-pass at the cutoff | that of its low-pass, and 0 at DC |
///
/// So more resonance makes the low end quieter. The response is the bilinear transform of the
/// analog ladder `1 / ((1 + s)^4 + k)`, prewarped at the cutoff. The saturating models differ for
/// a loud signal. At a resonance of 1 it oscillates by itself at the cutoff.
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
/// There is no latency. With all inputs silent it rests once it has rung out, to 120 dB down or to
/// exactly 0. At a resonance of 1 in the linear model the ring never ends, so it never rests.
///
/// # Changing the controls
///
/// Knobs and control inputs are read every [`GRID`](crate::GRID) frames (16), and the filter glides
/// there over 16 frames.
///
/// # Examples
///
/// A constant signal is at 0 Hz. At a resonance of 0.5, `k` is 2 and a third of it comes through:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{Ladder, LadderSaturation, LadderType};
/// use tutti_units::{Drive, Hz, Resonance};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut filter, _controls) = Ladder::<f32>::new(
///     ChannelMap::MONO,
///     LadderType::LP24,
///     LadderSaturation::Linear,
///     Hz::new(1_000.0),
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
/// assert!((rig.audio_output(out).plane(0)[511] - 1.0 / 3.0).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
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
    /// Creates a ladder for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{Ladder, LadderSaturation, LadderType};
    /// use tutti_units::{Drive, Hz, Resonance};
    ///
    /// let (_node, controls) = Ladder::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     LadderType::LP24,
    ///     LadderSaturation::PerStage,
    ///     Hz::new(1_000.0),
    ///     Resonance::MIN,
    ///     Drive::UNITY,
    /// );
    /// controls.cutoff.store(Hz::new(2_000.0));
    /// controls.resonance.store(Resonance::new(0.7).unwrap());
    /// ```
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
