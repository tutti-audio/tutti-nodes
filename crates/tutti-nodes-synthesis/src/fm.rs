//! The FM voice.

use crate::source::{GRID, Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_fir::{Oversampling, OversamplingFactor};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{FmPatch, FmSignals};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Latency, ModulationIndex, Samples};

/// The cells an app writes to move an [`Fm`] voice; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct FmControls {
    /// The voice's frequency, which the operators' ratios multiply, clamped to 0 up to half the
    /// sample rate. A control input adds octaves to it, at every frame.
    pub frequency: Param<Hz>,
    /// The level of the sum of the carriers. A control input adds decibels to it.
    pub level: Param<Amplitude>,
    /// The index every modulator's output is scaled by, in radians. A control input adds to it,
    /// at every frame.
    pub index: Param<ModulationIndex>,
    /// The index of the operators' feedback. A control input adds to it.
    pub feedback: Param<ModulationIndex>,
}

/// A voice of up to six sine operators in frequency (phase) modulation, over
/// tutti-dsp-synthesis' `FmVoice`, run oversampled.
///
/// # Ports
///
/// 1. audio inputs 0 to 3: the control inputs of the frequency (octaves), the level (decibels), the
///    index and the feedback, mono;
/// 2. audio output 0: the voice, mono.
///
/// The cells, and the level and feedback inputs, are read on the [`GRID`] and ramped
/// to over the grid's frames; the frequency and index inputs are read at every frame.
///
/// # Latency, tail and idle
///
/// The latency is the delay of the down-sampling filter, rounded up to a whole frame. The node
/// never reports idle: an envelope shapes it through a `Vca`. A control frame that is not finite
/// moves nothing.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_synthesis::{Algorithm, Fm, FmPatch, OperatorCount};
/// use tutti_units::{Hz, ModulationIndex};
///
/// // One operator modulating another.
/// let patch = FmPatch::new(Algorithm::chain(OperatorCount::new(2).unwrap()));
/// let (mut voice, controls) = Fm::<f32>::new(patch, Hz::new(220.0));
/// controls.index.store(ModulationIndex::clamped(2.0));
/// let (declaration, _processor) = prepare_alone(&mut voice, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Fm<F> {
    patch: FmPatch,
    oversampling: Oversampling,
    cells: FmControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fm<F> {
    /// A voice of `patch` at `frequency`, at twice the sample rate, and the cells that move it: a
    /// level of 1, and an index and a feedback of 0.
    #[must_use]
    pub fn new(patch: FmPatch, frequency: Hz) -> (Self, FmControls) {
        let defaults = dsp::FmControls::DEFAULT;
        let controls = FmControls {
            frequency: Param::new(frequency),
            level: Param::new(defaults.level),
            index: Param::new(defaults.index),
            feedback: Param::new(defaults.feedback),
        };
        let node = Self {
            patch,
            oversampling: Oversampling::new(OversamplingFactor::X2),
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The voice run at `oversampling`.
    #[must_use]
    pub const fn with_oversampling(mut self, oversampling: Oversampling) -> Self {
        self.oversampling = oversampling;
        self
    }
}

impl<F: Float> Node<F> for Fm<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let rate = config.sample_rate();
        let voice = self
            .patch
            .voice::<F>(
                self.oversampling,
                rate,
                config.max_block(),
                Samples::new(GRID),
            )
            .map_err(PrepareError::failed)?;
        let mut ports = Ports::new();
        let frequency = Control::declare(
            &mut ports,
            self.cells.frequency.clone(),
            Offset::Octaves,
            Hz::ZERO..=Hz::new(rate.get() / 2.0),
        );
        let level = amplitude_control(&mut ports, &self.cells.level);
        let mut index = |cell: &Param<ModulationIndex>| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
                ModulationIndex::MIN..=ModulationIndex::clamped(f64::from(u16::MAX)),
            )
        };
        let (index, feedback) = (index(&self.cells.index), index(&self.cells.feedback));
        let out = ports.audio_output(ChannelMap::MONO);
        let latency = Latency::new(voice.delay().to_samples_ceil()).unwrap_or(Latency::MAX);
        ports.set_latency(latency);
        let processor = SourceProcessor::new(
            Voice {
                voice,
                frequency,
                level,
                index,
                feedback,
            },
            out,
        );
        Ok(ports.finish(processor))
    }
}

struct Voice<F: Float> {
    voice: dsp::FmVoice<F>,
    frequency: Control<Hz>,
    level: Control<Amplitude>,
    index: Control<ModulationIndex>,
    feedback: Control<ModulationIndex>,
}

impl<F: Float> Generator<F> for Voice<F> {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, at_once: bool) {
        // The frequency and the index are cells alone here: the dsp adds their inputs per frame.
        self.voice.retarget(&dsp::FmControls {
            frequency: Hz::new(self.frequency.value()),
            level: Amplitude::clamped(self.level.value_at(inputs, frame)),
            index: ModulationIndex::clamped(self.index.value()),
            feedback: ModulationIndex::clamped(self.feedback.value_at(inputs, frame)),
        });
        if at_once {
            self.voice.jump_to_target();
        }
    }

    fn render(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        mut out: PlanesMut<'_, F>,
    ) {
        let signals = FmSignals {
            frequency: self.frequency.modulation(inputs, range.clone()),
            index: self.index.modulation(inputs, range),
        };
        let out = out.plane_mut(0);
        if self.voice.process_modulated(signals, out).is_err() {
            out.fill(F::ZERO);
        }
    }
}
