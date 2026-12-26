//! The hard-synced oscillator nodes.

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

/// The knobs of a [`SyncedOscillator`] or a [`MinBlepSynced`].
///
/// Clones are the same knobs, so any thread can have them.
///
/// For both frequencies, zero, a negative value, NaN or infinity stops that wave where it is, and
/// one above half the sample rate is limited to it.
#[derive(Clone, Debug, Controls)]
pub struct SyncedControls {
    /// The frequency of the *master*, which is the pitch you hear.
    ///
    /// Each time the master completes a cycle, the wave starts again. A control input moves it in
    /// octaves.
    pub master: Param<Hz>,
    /// The frequency of the *slave*, the wave that is restarted: it sets the colour of the sound.
    ///
    /// A control input moves it in octaves.
    pub slave: Param<Hz>,
    /// The height of the wave as a plain factor. A control input moves it in decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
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

/// An oscillator that another one restarts, known as *hard sync*.
///
/// You hear the pitch of the *master*. Sweeping the pitch of the other wave, the *slave*, gives the
/// sharp sound of analogue synthesizers.
///
/// The master is only a frequency, so the node has no input to sync it from another signal. The
/// jump and the corner a restart makes are band-limited (rounded, by PolyBLEP and PolyBLAMP).
///
/// # Examples
///
/// A 1 kHz master restarts a saw every 48 samples, so each period repeats the first:
///
/// ```
/// use tutti_nodes_oscillator::{OscillatorWave, SyncedOscillator};
/// use tutti_units::{Amplitude, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (master, slave) = (Hz::new(1_000.0), Hz::new(2_500.0));
/// let (mut synced, _knobs) =
///     SyncedOscillator::<f32>::new(OscillatorWave::Saw, master, slave, Amplitude::UNITY);
///
/// let mut rig = NodeRig::prepare(&mut synced, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(96), start)?;
///
/// let wave = rig.audio_output(out).plane(0);
/// assert!((wave[49] - wave[1]).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the master frequency control input, mono: octaves |
/// | audio input 1 | the slave frequency control input, mono: octaves |
/// | audio input 2 | the amplitude control input, mono: decibels |
/// | audio output 0 | the wave, mono |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. Both waves start at the beginning the first time it runs.
/// It rests at an amplitude of zero, as [every source does](crate#latency-and-silence).
#[derive(Debug)]
pub struct SyncedOscillator<F> {
    wave: dsp::OscillatorWave,
    controls: SyncedControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> SyncedOscillator<F> {
    /// Creates a synced oscillator and the knobs that move it.
    ///
    /// See [`SyncedOscillator`] for an example.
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

/// A hard-synced saw or square, smoothed with a table you build.
///
/// It plays what [`SyncedOscillator`] plays, but rounds each jump with a *minBLEP* table: a stored
/// smooth step. Away from a jump the wave is the exact saw or square.
///
/// The table is the one a [`MinBlepOscillator`](crate::MinBlepOscillator) uses. Build it once,
/// while setting up, and share it in an [`Arc`].
///
/// # Examples
///
/// A tiny table of three points, enough to show the shape of a restart:
///
/// ```
/// use core::num::NonZeroUsize;
/// use std::sync::Arc;
/// use tutti_nodes_oscillator::{MinBlepSynced, MinBlepTable, MinBlepWave};
/// use tutti_units::{Amplitude, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN)?);
/// let (master, slave) = (Hz::new(1_000.0), Hz::new(2_500.0));
/// let (mut synced, _knobs) =
///     MinBlepSynced::<f32>::new(MinBlepWave::Saw, table, master, slave, Amplitude::UNITY);
///
/// let mut rig = NodeRig::prepare(&mut synced, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(192), start)?;
///
/// // The master restarts the saw every 48 samples.
/// let wave = rig.audio_output(out).plane(0);
/// assert!((wave[154] - wave[106]).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports, latency and idle
///
/// The ports and the knobs ([`SyncedControls`]) are those of [`SyncedOscillator`], and so is what
/// it does at an amplitude of zero. The node has no latency: nothing of a correction comes before
/// its jump.
#[derive(Debug)]
pub struct MinBlepSynced<F> {
    wave: dsp::MinBlepWave,
    table: Arc<dsp::MinBlepTable>,
    controls: SyncedControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> MinBlepSynced<F> {
    /// Creates a synced oscillator that smooths its jumps with `table`, and the knobs that move it.
    ///
    /// See [`MinBlepSynced`] for an example.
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
