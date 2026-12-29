//! The wavetable oscillator node.

use crate::source::amplitude_control;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Normalized, SampleRate};

/// The knobs of a [`WavetableOscillator`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct WavetableControls {
    /// The pitch, in hertz. A control input moves it in octaves.
    ///
    /// A negative value is read as zero and one above half the sample rate as that limit. NaN or
    /// infinity stops the wave.
    pub frequency: Param<Hz>,
    /// The height of the wave as a plain factor. A control input moves it in decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// Which of the table's waveforms plays: 0 is the first and 1 the last.
    ///
    /// A position between two waveforms mixes them, fading from one to the next. A control input
    /// adds to it, and the result stays between 0 and 1.
    pub position: Param<Normalized>,
}

/// An oscillator that plays waveforms you supply, at any pitch.
///
/// You give it a [`Wavetable`](crate::Wavetable): one or more single cycles of a wave. The
/// *position* knob chooses among them, so moving it changes the colour of the sound while a note
/// plays. For a plain sine or saw, [`Oscillator`](crate::Oscillator) needs no table.
///
/// Build the table once, while setting up, and share it in an [`Arc`]. It holds simpler copies of
/// each wave for high pitches, so that they do not add wrong pitches.
///
/// # Examples
///
/// A table of one sine cycle, played at 12 kHz: four samples a cycle at 48 kHz.
///
/// ```
/// use std::sync::Arc;
/// use tutti_nodes_oscillator::{Wavetable, WavetableOscillator};
/// use tutti_units::{Amplitude, Hz, Normalized};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let cycle: Vec<f32> = (0..64)
///     .map(|i| (core::f32::consts::TAU * i as f32 / 64.0).sin())
///     .collect();
/// let table = Arc::new(Wavetable::new(&[&cycle])?);
/// let (mut oscillator, _knobs) =
///     WavetableOscillator::new(table, Hz::new(12_000.0), Amplitude::UNITY, Normalized::MIN);
///
/// let mut rig = NodeRig::prepare(&mut oscillator, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(4), start)?;
///
/// let wave = rig.audio_output(out).plane(0);
/// assert!((wave[1] - 1.0).abs() < 1e-4); // the peak of the sine
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the frequency control input, mono: octaves |
/// | audio input 1 | the amplitude control input, mono: decibels |
/// | audio input 2 | the position control input, mono: added to the position |
/// | audio output 0 | the wave, mono |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. Its wave starts at the beginning the first time it runs. It
/// rests at an amplitude of zero, as [every source does](crate#latency-and-silence).
///
/// # Accuracy and cost
///
/// The output has no partial above half the sample rate beyond the small error of reading between
/// table points (`Wavetable::interpolation_error` gives its bound).
///
/// While the frequency or position input carries a signal, the node redoes its table lookup set-up
/// at every sample, which costs more than a steady pitch.
#[derive(Debug)]
pub struct WavetableOscillator<F: Float> {
    table: Arc<dsp::Wavetable<F>>,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    position: Param<Normalized>,
}

impl<F: Float> WavetableOscillator<F> {
    /// Creates an oscillator that plays `table`, and the knobs that move it.
    ///
    /// See [`WavetableOscillator`] for an example.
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
