//! The wavetable oscillator node.

use crate::source::amplitude_control;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Normalized, SampleRate};

/// The cells an app writes to move a [`WavetableOscillator`]; clones share the cells.
///
/// The frequency is the dsp's to limit: a frequency below zero is read as zero, one above Nyquist
/// as Nyquist, and a NaN or an infinity stops the phase.
#[derive(Clone, Debug, Controls)]
pub struct WavetableControls {
    /// The frequency. A control input moves it in octaves, at every frame.
    pub frequency: Param<Hz>,
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and
    /// the result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// The position among the table's waveforms, `0..=1`: 0 is the first waveform, 1 the last, and
    /// a position between two waveforms crossfades them. A control input adds to it, at every
    /// frame, and the result stays in `0..=1`.
    pub position: Param<Normalized>,
}

/// A wavetable oscillator over tutti-dsp-synthesis' `WavetableOscillator`: a running phase reading
/// a shared [`Wavetable`](crate::Wavetable) of single-cycle waveforms.
///
/// The table is built on the control side (`Wavetable::new`, which allocates and runs FFTs) and
/// given to the node in an [`Arc`]. It is band-limited in levels, and the dsp reads the two levels
/// that suit the frequency of each frame, so the output has no partial the table does not hold
/// above Nyquist: the deviation from the band-limited table is the dsp's interpolation bound
/// (`Wavetable::interpolation_error`). The node has no latency.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the frequency control input, mono, an offset in octaves;
/// 2. audio input 1: the amplitude control input, mono, an offset in decibels;
/// 3. audio input 2: the position control input, mono, a linear offset;
/// 4. audio output 0: the wave, mono.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The three control inputs are read at every frame, so a frequency control input at audio rate is
/// frequency modulation. The dsp's step (the phase increment, the pair of levels and the pair of
/// waveforms) is made again for every frame while the frequency or the position control input has
/// sound, and once per block while both read silence.
///
/// # Phase
///
/// The phase is 0 at the node's first call and counts the frames the node has sounded since, as
/// [`Oscillator`](crate::Oscillator)'s does: what a node plays depends on when it was added.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent amplitude control input writes `+0.0` to the whole block, marks
/// the output silent for the renderer and leaves the phase where it was. The node then reports idle,
/// and the renderer skips it until a control input has sound or one of its cells is written. At any
/// other amplitude it never reports.
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::{Wavetable, WavetableOscillator};
/// use tutti_units::{Amplitude, Hz, Normalized};
///
/// let cycle: Vec<f32> = (0..64)
///     .map(|i| (core::f32::consts::TAU * i as f32 / 64.0).sin())
///     .collect();
/// let table = Arc::new(Wavetable::new(&[&cycle]).unwrap());
/// let (mut oscillator, _controls) = WavetableOscillator::new(
///     table,
///     Hz::new(440.0),
///     Amplitude::new(0.5).unwrap(),
///     Normalized::MIN,
/// );
/// let (declaration, _processor) = prepare_alone(&mut oscillator, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct WavetableOscillator<F: Float> {
    table: Arc<dsp::Wavetable<F>>,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    position: Param<Normalized>,
}

impl<F: Float> WavetableOscillator<F> {
    /// An oscillator of `table` at `frequency`, `amplitude` and `position`, and the cells that move
    /// them.
    #[must_use]
    pub fn new(
        table: Arc<dsp::Wavetable<F>>,
        frequency: Hz,
        amplitude: Amplitude,
        position: Normalized,
    ) -> (Self, WavetableControls) {
        let controls = WavetableControls {
            frequency: Param::new(frequency),
            amplitude: Param::new(amplitude),
            position: Param::new(position),
        };
        let node = Self {
            table,
            frequency: controls.frequency.clone(),
            amplitude: controls.amplitude.clone(),
            position: controls.position.clone(),
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for WavetableOscillator<F> {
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
        let position = Control::declare(
            &mut ports,
            self.position.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = WavetableProcessor {
            oscillator: dsp::WavetableOscillator::new(Arc::clone(&self.table)),
            table: Arc::clone(&self.table),
            rate: cx.config().sample_rate(),
            frequency,
            amplitude,
            position,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct WavetableProcessor<F: Float> {
    oscillator: dsp::WavetableOscillator<F>,
    table: Arc<dsp::Wavetable<F>>,
    rate: SampleRate,
    frequency: Control<Hz>,
    amplitude: Control<Amplitude>,
    position: Control<Normalized>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for WavetableProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let off;
        {
            let (inputs, mut outputs) = io.audio();
            let table = &*self.table;
            let step = |hz: f64, position: f64| {
                dsp::WavetableStep::new(
                    table,
                    Hz::new(hz),
                    self.rate,
                    Normalized::clamped(position),
                )
            };
            let fixed = self.frequency.is_silent(&inputs) && self.position.is_silent(&inputs);
            let steady = fixed && self.amplitude.is_silent(&inputs);
            off = self.amplitude.is_silent(&inputs) && self.amplitude.value() == 0.0;
            let mut out = outputs.get_mut(self.out);
            let samples = out.plane_mut(0);
            if off {
                samples.fill(F::ZERO);
                // Read so that a write wakes the node once, though nothing here uses them.
                let _ = (self.frequency.value(), self.position.value());
            } else if steady {
                let gain = F::from_design(self.amplitude.value());
                let step = step(self.frequency.value(), self.position.value());
                for sample in samples {
                    *sample = self.oscillator.tick(step) * gain;
                }
            } else {
                for (frame, sample) in samples.iter_mut().enumerate() {
                    let step = step(
                        self.frequency.value_at(&inputs, frame),
                        self.position.value_at(&inputs, frame),
                    );
                    let gain = self.amplitude.value_at(&inputs, frame);
                    *sample = self.oscillator.tick(step) * F::from_design(gain);
                }
            }
        }
        if off {
            io.silence_audio_output(self.out);
            io.report_idle();
        }
    }
}
