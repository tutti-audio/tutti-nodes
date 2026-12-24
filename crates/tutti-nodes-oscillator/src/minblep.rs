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

/// A saw or square oscillator whose jumps are corrected with a minBLEP, over tutti-dsp-oscillator's
/// `MinBlepOscillator`.
///
/// It is a different runner from [`Oscillator`](crate::Oscillator): the correction is a table the
/// app builds when it sets up (`design_min_blep_table`, behind this crate's `min-blep-design`
/// feature, or `MinBlepTable::new` over a step of the app's own; both allocate) and gives the node
/// in an [`Arc`], so a table is shared by every node that plays it. The wave away from a jump is the naive wave,
/// exactly; the table's span of samples after a jump follow the band-limited step. The correction
/// is causal, so the node has no latency.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the frequency control input, mono, an offset in octaves;
/// 2. audio input 1: the amplitude control input, mono, an offset in decibels;
/// 3. audio output 0: the wave, mono.
///
/// # Controls
///
/// The same as [`Oscillator`](crate::Oscillator)'s, [`OscillatorControls`]: both control inputs
/// are read at every frame, so a frequency control input at audio rate is frequency modulation, and
/// each jump is placed with the step of the sample before it. While both read silence the
/// frequency and the amplitude are read once per block.
///
/// # Phase
///
/// The phase is 0 at the node's first call and counts the frames the node has sounded since, as
/// [`Oscillator`](crate::Oscillator)'s does: what a node plays depends on when it was added.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent amplitude control input writes `+0.0` to the whole block, marks
/// the output silent for the renderer and leaves the phase and the pending
/// corrections where they were. The node then reports idle,
/// and the renderer skips it until a control input has sound or one of its cells is written. At any
/// other amplitude it never reports.
///
/// # Example
///
/// ```
/// use core::num::NonZeroUsize;
/// use std::sync::Arc;
/// use tutti_dsp_oscillator::{MinBlepTable, MinBlepWave};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::MinBlepOscillator;
/// use tutti_units::{Amplitude, Hz};
///
/// let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).unwrap());
/// let (mut oscillator, _controls) = MinBlepOscillator::<f32>::new(
///     MinBlepWave::Saw,
///     table,
///     Hz::new(440.0),
///     Amplitude::new(0.5).unwrap(),
/// );
/// let (declaration, _processor) = prepare_alone(&mut oscillator, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct MinBlepOscillator<F> {
    wave: dsp::MinBlepWave,
    table: Arc<dsp::MinBlepTable>,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> MinBlepOscillator<F> {
    /// An oscillator of `wave` corrected by `table`, at `frequency` and `amplitude`, and the
    /// cells that move them.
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
