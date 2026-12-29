//! The FM voice.

use crate::source::{GRID, Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_fir::{Oversampling, OversamplingFactor};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{FmPatch, FmSignals};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Latency, ModulationIndex, Samples};

/// The knobs of an [`Fm`] voice.
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct FmControls {
    /// The pitch, in hertz: each operator's ratio is multiplied by it.
    ///
    /// It is kept from 0 to half the sample rate. A control input moves it in octaves, at every
    /// sample.
    pub frequency: Param<Hz>,
    /// The level of the operators you hear (the *carriers*), added together.
    ///
    /// A control input adds decibels. The node limits it to
    /// [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub level: Param<Amplitude>,
    /// How strongly the bending operators (the *modulators*) bend, in radians. More is brighter.
    ///
    /// A control input adds to it, at every sample. It is never below 0.
    pub index: Param<ModulationIndex>,
    /// How strongly an operator with feedback bends itself, in radians. A control input adds to it.
    pub feedback: Param<ModulationIndex>,
}

/// A synthesizer voice of up to six sine waves that bend each other, known as *FM*.
///
/// Each sine is an *operator*. An [`Algorithm`](crate::Algorithm) says which operators bend which
/// and which you hear, and an [`FmPatch`] adds the settings of each. Strictly it is the phase that
/// is bent, as in the classic FM synthesizers.
///
/// The voice is computed at twice the sample rate and filtered down, so that its bright tones do
/// not turn into wrong pitches. It starts with a level of 1, and an index and feedback of 0.
///
/// # Examples
///
/// With an index of 0 nothing is bent, so two operators in a chain sound as one sine:
///
/// ```
/// use tutti_nodes_synthesis::{Algorithm, Fm, FmPatch, OperatorCount};
/// use tutti_units::{Amplitude, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let patch = FmPatch::new(Algorithm::chain(OperatorCount::new(2).unwrap()));
/// let (mut voice, knobs) = Fm::<f32>::new(patch, Hz::new(1_000.0));
/// knobs.level.store(Amplitude::clamped(0.5));
///
/// let mut rig = NodeRig::prepare(&mut voice, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// // Past the filter's delay, the peak is the level.
/// let peak = rig.audio_output(out).plane(0)[256..].iter().fold(0.0f32, |p, x| p.max(x.abs()));
/// assert!((peak - 0.5).abs() < 0.005);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the frequency control input, mono: octaves |
/// | audio input 1 | the level control input, mono: decibels |
/// | audio input 2 | the index control input, mono: added |
/// | audio input 3 | the feedback control input, mono: added |
/// | audio output 0 | the voice, mono |
///
/// The frequency and index inputs act at every sample. The knobs, and the level and feedback
/// inputs, are read every [`GRID`] samples and glided to.
///
/// # Latency, tail and idle
///
/// The latency is the delay of the filter that brings the voice down to the graph's rate, rounded
/// up to a whole sample. The node never rests.
#[derive(Debug)]
pub struct Fm<F> {
    patch: FmPatch,
    oversampling: Oversampling,
    cells: FmControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fm<F> {
    /// Creates a voice of `patch` at `frequency`, and the knobs that move it.
    ///
    /// See [`Fm`] for an example.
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

    /// Changes how many times the sample rate the voice is computed at.
    ///
    /// It is twice by default. More is cleaner and costs more.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_synthesis::{Algorithm, Fm, FmPatch, OperatorCount, Oversampling, OversamplingFactor};
    /// use tutti_units::Hz;
    ///
    /// let patch = FmPatch::new(Algorithm::chain(OperatorCount::new(2).unwrap()));
    /// let (voice, _knobs) = Fm::<f32>::new(patch, Hz::new(220.0));
    /// let cleaner = voice.with_oversampling(Oversampling::new(OversamplingFactor::X4));
    /// # let _ = cleaner;
    /// ```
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
