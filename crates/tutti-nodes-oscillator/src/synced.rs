//! The hard-synced oscillator nodes, with PolyBLEP and PolyBLAMP or with a minBLEP at the reset.

use crate::source::amplitude_control;
use core::marker::PhantomData;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator as dsp;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, SampleRate};

/// The cells an app writes to move a [`SyncedOscillator`] or a [`MinBlepSynced`]; clones share the
/// cells.
///
/// The frequencies are the dsp oscillator's to limit: one below zero, NaN or infinite stops its
/// phase, and one above Nyquist plays at Nyquist.
#[derive(Clone, Debug, Controls)]
pub struct SyncedControls {
    /// The master's frequency: each time the master wraps, the wave starts again, so it is the
    /// pitch heard. A control input moves it in octaves, at every frame.
    pub master: Param<Hz>,
    /// The slave's frequency, that of the wave that is reset: it sets the timbre. A control input
    /// moves it in octaves, at every frame.
    pub slave: Param<Hz>,
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and the
    /// result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

impl SyncedControls {
    fn new(master: Hz, slave: Hz, amplitude: Amplitude) -> Self {
        Self {
            master: Param::new(master),
            slave: Param::new(slave),
            amplitude: Param::new(amplitude),
        }
    }

    /// The ports of a synced node over `wave`, and its processor.
    fn prepare<F: Float, W: Synced>(
        &self,
        config: &RenderConfig,
        wave: W,
    ) -> (Declaration, Box<dyn Processor<F>>) {
        let mut ports = Ports::new();
        let every = Hz::new(f64::NEG_INFINITY)..=Hz::new(f64::INFINITY);
        let master = Control::declare(
            &mut ports,
            self.master.clone(),
            Offset::Octaves,
            every.clone(),
        );
        let slave = Control::declare(&mut ports, self.slave.clone(), Offset::Octaves, every);
        let amplitude = amplitude_control(&mut ports, self.amplitude.clone());
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = SyncedProcessor {
            wave,
            rate: config.sample_rate(),
            master,
            slave,
            amplitude,
            out,
        };
        ports.finish(processor)
    }
}

/// A hard-synced oscillator that plays one sample for the steps of its master and its slave.
trait Synced: Send + 'static {
    fn tick<F: Float>(
        &mut self,
        master: dsp::OscillatorStep<F>,
        slave: dsp::OscillatorStep<F>,
    ) -> F;
}

impl Synced for dsp::SyncedOscillator {
    fn tick<F: Float>(
        &mut self,
        master: dsp::OscillatorStep<F>,
        slave: dsp::OscillatorStep<F>,
    ) -> F {
        dsp::SyncedOscillator::tick(self, master, slave)
    }
}

impl Synced for dsp::MinBlepSynced {
    fn tick<F: Float>(
        &mut self,
        master: dsp::OscillatorStep<F>,
        slave: dsp::OscillatorStep<F>,
    ) -> F {
        dsp::MinBlepSynced::tick(self, master, slave)
    }
}

struct SyncedProcessor<W> {
    wave: W,
    rate: SampleRate,
    master: Control<Hz>,
    slave: Control<Hz>,
    amplitude: Control<Amplitude>,
    out: AudioOutput,
}

impl<F: Float, W: Synced> Processor<F> for SyncedProcessor<W> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let off;
        {
            let (inputs, mut outputs) = io.audio();
            let steady = self.master.is_silent(&inputs)
                && self.slave.is_silent(&inputs)
                && self.amplitude.is_silent(&inputs);
            off = self.amplitude.is_silent(&inputs) && self.amplitude.value() == 0.0;
            let mut out = outputs.get_mut(self.out);
            let samples = out.plane_mut(0);
            let step = |hz| dsp::OscillatorStep::<F>::new(Hz::new(hz), self.rate);
            if off {
                samples.fill(F::ZERO);
                // Read so that a write wakes the node once, though nothing here uses them.
                let _ = (self.master.value(), self.slave.value());
            } else if steady {
                let master = step(self.master.value());
                let slave = step(self.slave.value());
                let gain = F::from_design(self.amplitude.value());
                for sample in samples {
                    *sample = self.wave.tick(master, slave) * gain;
                }
            } else {
                for (frame, sample) in samples.iter_mut().enumerate() {
                    let master = step(self.master.value_at(&inputs, frame));
                    let slave = step(self.slave.value_at(&inputs, frame));
                    let gain = F::from_design(self.amplitude.value_at(&inputs, frame));
                    *sample = self.wave.tick(master, slave) * gain;
                }
            }
        }
        if off {
            io.silence_audio_output(self.out);
            io.report_idle();
        }
    }
}

/// A hard-synced oscillator over tutti-dsp-oscillator's `SyncedOscillator`, of a wave chosen when
/// it is built: a master phase resets the phase of the wave, and the reset is corrected with
/// PolyBLEP (its jump) and PolyBLAMP (its change of slope).
///
/// The master is a frequency and not a signal: the dsp keeps its phase and places each reset from
/// it, so the node has no sync input.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the master frequency control input, mono, an offset in octaves;
/// 2. audio input 1: the slave frequency control input, mono, an offset in octaves;
/// 3. audio input 2: the amplitude control input, mono, an offset in decibels;
/// 4. audio output 0: the wave, mono.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Latency, phase and silence
///
/// There is no latency. Both phases are 0 at the node's first call and count the frames the node
/// has sounded since. An amplitude of exactly zero with a silent amplitude control input writes
/// `+0.0`, marks the output silent, leaves the phases where they were and reports idle; at any
/// other amplitude the node never reports.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::{OscillatorWave, SyncedOscillator};
/// use tutti_units::{Amplitude, Hz};
///
/// let (mut synced, controls) = SyncedOscillator::<f32>::new(
///     OscillatorWave::Saw,
///     Hz::new(110.0),
///     Hz::new(275.0),
///     Amplitude::new(0.5).unwrap(),
/// );
/// controls.slave.store(Hz::new(330.0));
/// let (declaration, _processor) = prepare_alone(&mut synced, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct SyncedOscillator<F> {
    wave: dsp::OscillatorWave,
    controls: SyncedControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> SyncedOscillator<F> {
    /// A synced oscillator of `wave` with a master at `master` and a slave at `slave`, at
    /// `amplitude`, and the cells that move them.
    #[must_use]
    pub fn new(
        wave: dsp::OscillatorWave,
        master: Hz,
        slave: Hz,
        amplitude: Amplitude,
    ) -> (Self, SyncedControls) {
        let controls = SyncedControls::new(master, slave, amplitude);
        let node = Self {
            wave,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for SyncedOscillator<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        Ok(self
            .controls
            .prepare(cx.config(), dsp::SyncedOscillator::new(self.wave)))
    }
}

/// A hard-synced saw or square whose jumps, the reset among them, are corrected with a minBLEP,
/// over tutti-dsp-oscillator's `MinBlepSynced`.
///
/// The table is [`MinBlepOscillator`](crate::MinBlepOscillator)'s, built by the app and given to
/// the node in an [`Arc`]. The wave away from a jump is the naive hard-synced wave, and the
/// correction is causal, so the node has no latency.
///
/// The ports, the controls ([`SyncedControls`]), the phases and the silence rule are
/// [`SyncedOscillator`]'s; the pending corrections stay where they were with the phases.
///
/// # Example
///
/// ```
/// use core::num::NonZeroUsize;
/// use std::sync::Arc;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::{MinBlepSynced, MinBlepTable, MinBlepWave};
/// use tutti_units::{Amplitude, Hz};
///
/// let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).unwrap());
/// let (mut synced, _controls) = MinBlepSynced::<f32>::new(
///     MinBlepWave::Saw,
///     table,
///     Hz::new(110.0),
///     Hz::new(275.0),
///     Amplitude::new(0.5).unwrap(),
/// );
/// let (declaration, _processor) = prepare_alone(&mut synced, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct MinBlepSynced<F> {
    wave: dsp::MinBlepWave,
    table: Arc<dsp::MinBlepTable>,
    controls: SyncedControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> MinBlepSynced<F> {
    /// A synced oscillator of `wave` corrected by `table`, with a master at `master` and a slave
    /// at `slave`, at `amplitude`, and the cells that move them.
    #[must_use]
    pub fn new(
        wave: dsp::MinBlepWave,
        table: Arc<dsp::MinBlepTable>,
        master: Hz,
        slave: Hz,
        amplitude: Amplitude,
    ) -> (Self, SyncedControls) {
        let controls = SyncedControls::new(master, slave, amplitude);
        let node = Self {
            wave,
            table,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for MinBlepSynced<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let wave = dsp::MinBlepSynced::new(self.wave, Arc::clone(&self.table));
        Ok(self.controls.prepare(cx.config(), wave))
    }
}
