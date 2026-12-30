//! The ring modulator node.

use crate::{GRID, nyquist};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_modulator as dsp;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, SampleRate, Tail};

/// The knob of a [`RingModulator`]: the frequency of its sine.
///
/// Clones are the same knob, so any thread can have one. The node limits it to 0 up to half the
/// sample rate when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct RingModulatorControls {
    /// The frequency of the *carrier*, the sine the signal is multiplied by.
    ///
    /// A control input moves it in octaves: +1 doubles it.
    pub frequency: Param<Hz>,
}

/// Multiplies a signal by a sine wave, for bell-like and robotic sounds.
///
/// A tone at `f` hertz comes out as two tones, at `f - fc` and `f + fc` (with `fc` the carrier's
/// frequency), each half as loud. Neither the original tone nor the carrier is left. Mix in the dry
/// signal with a mixer node if you want it back.
///
/// All channels share one carrier, which is at its start on frame 0 of the graph. To move every
/// frequency one way only, use a [`FrequencyShifter`](crate::FrequencyShifter).
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the frequency control input, mono: octaves to add |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency and no tail. It rests while the signal and the control input are silent,
/// keeping its place in the carrier, and writing the frequency wakes it.
///
/// # Changing the frequency
///
/// The knob is read every [`GRID`] frames. The control input acts at every frame, so
/// a signal at audio rate can modulate the frequency. A change never makes the carrier jump.
///
/// # Examples
///
/// A steady signal comes out as the carrier itself:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_modulator::RingModulator;
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut ring, _controls) = RingModulator::<f32>::new(ChannelMap::MONO, Hz::new(100.0));
///
/// let mut rig = NodeRig::prepare(&mut ring, RenderConfig::default())?;
/// let [signal, _frequency] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!((heard.plane(0)[120] - 1.0).abs() < 1e-4); // the crest of the 100 Hz sine
/// assert!((heard.plane(0)[360] + 1.0).abs() < 1e-4); // its trough
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct RingModulator<F> {
    map: ChannelMap,
    frequency: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> RingModulator<F> {
    /// Creates a ring modulator for the channels of `map`, and the knob of its carrier.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_modulator::RingModulator;
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = RingModulator::<f32>::new(ChannelMap::MONO, Hz::new(440.0));
    /// controls.frequency.store(Hz::new(30.0)); // slow enough to hear as a pulse
    /// assert_eq!(controls.frequency.load(), Hz::new(30.0));
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, frequency: Hz) -> (Self, RingModulatorControls) {
        let controls = RingModulatorControls {
            frequency: Param::new(frequency),
        };
        let node = Self {
            map,
            frequency: controls.frequency.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for a frequency.
fn aim(frequency: f64) -> dsp::RingModulatorControls {
    dsp::RingModulatorControls {
        frequency: Hz::new(frequency),
    }
}

impl<F: Float> Node<F> for RingModulator<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate: SampleRate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let frequency = Control::declare(
            &mut ports,
            self.frequency.clone(),
            Offset::Octaves,
            Hz::ZERO..=nyquist(rate),
        );
        let out = ports.audio_output(self.map);
        let designed = frequency.value();
        let ring = dsp::RingModulator::new(self.map.channels(), rate, &aim(designed));
        let latency = ring.latency();
        ports.set_latency(latency);
        let processor = RingProcessor {
            ring,
            designed: DesignedValues::new([designed]),
            idle: Idle::new(latency, Tail::None),
            signal,
            frequency,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct RingProcessor {
    ring: dsp::RingModulator,
    designed: DesignedValues<1>,
    idle: Idle,
    signal: AudioInput,
    frequency: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for RingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let value = self.frequency.value();
            if self.designed.update([value]) {
                self.ring.retarget(&aim(value));
            }
        }
        // The carrier runs through the skipped frames before the cell is read, so a woken node runs
        // them at the frequency it had.
        self.ring.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let signal_silent = inputs.is_silent(self.signal);
            quiet = signal_silent && self.frequency.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let value = self.frequency.value();
                    if self.designed.update([value]) {
                        self.ring.retarget(&aim(value));
                    }
                }
                let range = cell.range;
                let frequency = self.frequency.modulation(&inputs, range.clone());
                run_range(&input, &mut output, range.clone(), |block| {
                    self.ring
                        .process(dsp::RingModulatorSignals { frequency }, block)
                });
                if signal_silent {
                    // The product of silence and the carrier is exact zeros, whatever its sign.
                    output.slice_mut(range).silence();
                }
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
