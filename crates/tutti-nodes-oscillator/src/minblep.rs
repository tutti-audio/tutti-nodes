//! The minBLEP oscillator node.

use crate::oscillator::{OscillatorControls, PitchedProcessor, Tone};
use crate::source::amplitude_control;
use core::marker::PhantomData;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator as dsp;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::{Amplitude, Hz};

impl Tone for dsp::MinBlepOscillator {
    fn tick<F: Float>(&mut self, step: dsp::OscillatorStep<F>) -> F {
        dsp::MinBlepOscillator::tick(self, step)
    }
}

/// A saw or square wave, smoothed with a table you build.
///
/// A *minBLEP* table is a stored smooth step. The node uses it to round each jump of the wave, so
/// that the jump does not add wrong pitches. Away from a jump the wave is the exact saw or square.
///
/// For most uses [`Oscillator`](crate::Oscillator) is enough and needs no table. Build the table
/// once, while setting up, and share it in an [`Arc`]. `design_min_blep_table` (feature
/// `min-blep-design`) designs one. [`MinBlepTable::new`](dsp::MinBlepTable::new) takes a step of
/// your own.
///
/// # Examples
///
/// A tiny table of three points. A saw at a quarter of the sample rate rises from -1:
///
/// ```
/// use core::num::NonZeroUsize;
/// use std::sync::Arc;
/// use tutti_nodes_oscillator::{MinBlepOscillator, MinBlepTable, MinBlepWave};
/// use tutti_units::{Amplitude, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN)?);
/// let (mut saw, _knobs) = MinBlepOscillator::<f32>::new(
///     MinBlepWave::Saw,
///     table,
///     Hz::new(12_000.0),
///     Amplitude::UNITY,
/// );
///
/// let mut rig = NodeRig::prepare(&mut saw, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(4), start)?;
///
/// assert_eq!(rig.audio_output(out).plane(0), [-1.0, -0.5, 0.0, 0.5]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the frequency control input, mono: octaves |
/// | audio input 1 | the amplitude control input, mono: decibels |
/// | audio output 0 | the wave, mono |
///
/// The knobs are [`OscillatorControls`]. A frequency control input may move at audio speed. Each
/// jump is placed using the frequency of the sample before it.
///
/// # Latency, tail and idle
///
/// The node has no latency: nothing of a correction comes before its jump. Its wave starts at the
/// beginning the first time it runs. It rests at an amplitude of zero, as
/// [every source does](crate#latency-and-silence), and any correction still pending waits with it.
#[derive(Debug)]
pub struct MinBlepOscillator<F> {
    wave: dsp::MinBlepWave,
    table: Arc<dsp::MinBlepTable>,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> MinBlepOscillator<F> {
    /// Creates an oscillator that smooths its jumps with `table`, and the knobs that move it.
    ///
    /// See [`MinBlepOscillator`] for an example.
    #[must_use]
    pub fn new(
        wave: dsp::MinBlepWave,
        table: Arc<dsp::MinBlepTable>,
        frequency: Hz,
        amplitude: Amplitude,
    ) -> (Self, OscillatorControls) {
        let controls = OscillatorControls {
            frequency: Param::new(frequency),
            amplitude: Param::new(amplitude),
        };
        let node = Self {
            wave,
            table,
            frequency: controls.frequency.clone(),
            amplitude: controls.amplitude.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for MinBlepOscillator<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let frequency = Control::declare(
            &mut ports,
            self.frequency.clone(),
            Offset::Octaves,
            Hz::new(f64::NEG_INFINITY)..=Hz::new(f64::INFINITY),
        );
        let amplitude = amplitude_control(&mut ports, self.amplitude.clone());
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = PitchedProcessor {
            wave: dsp::MinBlepOscillator::new(self.wave, Arc::clone(&self.table)),
            rate: cx.config().sample_rate(),
            frequency,
            amplitude,
            out,
        };
        Ok(ports.finish(processor))
    }
}
