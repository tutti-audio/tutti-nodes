//! The Sallen-Key filter node.

use crate::analog::{AnalogControls, Circuit, declare};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{SallenKeyCoefficients, SallenKeyControls};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::{SallenKeyMode, SallenKeySaturation};

/// A two-pole Sallen-Key filter: low-pass, band-pass or high-pass, with an analog character.
///
/// It runs the model of `tutti-dsp-analog-filter`. Its slope is gentler than that of a
/// [`Ladder`](crate::Ladder).
///
/// # Choosing the settings
///
/// The [`SallenKeyMode`] chooses what it keeps. With the
/// [`Asinh`](SallenKeySaturation::Asinh) model the feedback weakens at high levels, so the output
/// stays bounded even as it oscillates.
///
/// # How loud it is
///
/// For the [`Linear`](SallenKeySaturation::Linear) model, with `k = 2 resonance`, the gain at the
/// cutoff is `1 / (2 - k)` for all three modes, and a low-pass has the gain 1 at DC. The response
/// is the bilinear transform of `{1, s, s^2} / (s^2 + (2 - k) s + 1)` for low-pass, band-pass and
/// high-pass, prewarped at the cutoff. At a resonance of 1 it oscillates by itself.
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
/// # Latency, tail, idle and changing the controls
///
/// As for the [`Ladder`](crate::Ladder#latency-tail-and-idle): no latency, the knobs and control
/// inputs read every 16 frames, and rest once it has rung out.
///
/// # Examples
///
/// A low-pass keeps a constant signal and a high-pass removes it:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{SallenKey, SallenKeyMode, SallenKeySaturation};
/// use tutti_units::{Drive, Hz, Resonance};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// for (mode, kept) in [(SallenKeyMode::LowPass, 1.0), (SallenKeyMode::HighPass, 0.0)] {
///     let (mut filter, _controls) = SallenKey::<f32>::new(
///         ChannelMap::MONO,
///         mode,
///         SallenKeySaturation::Linear,
///         Hz::new(1_000.0),
///         Resonance::new(0.5).unwrap(),
///         Drive::UNITY,
///     );
///
///     let mut rig = NodeRig::prepare(&mut filter, RenderConfig::default())?;
///     let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
///     # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     assert!((rig.audio_output(out).plane(0)[511] - kept).abs() < 1e-3);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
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
    /// Creates a Sallen-Key filter for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{SallenKey, SallenKeyMode, SallenKeySaturation};
    /// use tutti_units::{Drive, Hz, Resonance};
    ///
    /// let (_node, controls) = SallenKey::<f32>::new(
    ///     ChannelMap::MONO,
    ///     SallenKeyMode::BandPass,
    ///     SallenKeySaturation::Linear,
    ///     Hz::new(800.0),
    ///     Resonance::new(0.5).unwrap(),
    ///     Drive::UNITY,
    /// );
    /// controls.cutoff.store(Hz::new(1_600.0));
    /// ```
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
