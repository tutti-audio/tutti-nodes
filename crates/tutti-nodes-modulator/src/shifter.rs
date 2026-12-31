//! The frequency shifter node.

use crate::{GRID, nyquist};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_modulator as dsp;
use tutti_dsp_modulator::tutti_dsp_processor::StatefulProcessor;
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Tail};

/// The knob of a [`FrequencyShifter`]: how far it moves every frequency.
///
/// Clones are the same knob, so any thread can have one. The node limits it to plus or minus half
/// the sample rate when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct FrequencyShifterControls {
    /// Hertz to move every frequency: up if positive, down if negative.
    ///
    /// A control input adds hertz to it.
    pub shift: Param<Hz>,
}

/// Moves every frequency of a signal by the same number of hertz.
///
/// Shifted by 100 Hz, a 440 Hz tone comes out at 540 Hz and its overtone at 880 Hz at 980 Hz. The
/// overtones no longer line up, unlike in a pitch shifter, so the sound turns metallic. A tone
/// shifted below 0 comes back up: it is heard at `|f + shift|`.
///
/// # How clean it is
///
/// It works by splitting each channel into two copies a quarter cycle apart
/// (*single-sideband modulation*). This is accurate over a wide band of the spectrum, where the
/// unwanted copy is at most -44 dB of the wanted one. Outside that band a tone comes out both
/// shifted up and shifted down. `tutti-dsp-modulator` gives the band (`quadrature_band`) and the
/// error (`QUADRATURE_ERROR`).
///
/// All channels share one carrier, which is at its start on frame 0 of the graph. The output is the
/// shifted signal alone.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the shift control input, mono: hertz to add |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. The splitting filters ring on after the input stops (the *tail*, to 120 dB
/// down), and the node rests once that has passed with silent inputs. Writing the shift wakes it.
///
/// # Changing the shift
///
/// The knob is read every [`GRID`] frames. The control input acts at every frame, so
/// a signal at audio rate can modulate the shift. A change, through zero too, never makes the
/// carrier jump.
///
/// # Examples
///
/// A 1000 Hz tone shifted up by 500 Hz, counted by the times it rises through zero:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_modulator::FrequencyShifter;
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut shifter, _controls) = FrequencyShifter::<f32>::new(ChannelMap::MONO, Hz::new(500.0));
///
/// let mut rig = NodeRig::prepare(&mut shifter, RenderConfig::default())?;
/// let [signal, _shift] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
///
/// // 200 ms in blocks of 480 samples.
/// let mut heard = Vec::new();
/// for block in 0..20_u64 {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().take(480).enumerate() {
///         let n = block * 480 + i as u64;
///         *x = (std::f32::consts::TAU * 1_000.0 * n as f32 / 48_000.0).sin();
///     }
///     # let at = OutputFrame::new(Frame::new(block * 480), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(480), at)?;
///     heard.extend_from_slice(&rig.audio_output(out).plane(0)[..480]);
/// }
///
/// // In the last 100 ms, a 1500 Hz tone rises 150 times.
/// let rises = heard[4_800..].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
/// assert!((149..=151).contains(&rises));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct FrequencyShifter<F> {
    map: ChannelMap,
    shift: Param<Hz>,
    float: core::marker::PhantomData<fn() -> F>,
}

impl<F: Float> FrequencyShifter<F> {
    /// Creates a frequency shifter for the channels of `map`, and the knob of its shift.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_modulator::FrequencyShifter;
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = FrequencyShifter::<f32>::new(ChannelMap::STEREO, Hz::new(100.0));
    /// controls.shift.store(Hz::new(-50.0)); // now down
    /// assert_eq!(controls.shift.load(), Hz::new(-50.0));
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, shift: Hz) -> (Self, FrequencyShifterControls) {
        let controls = FrequencyShifterControls {
            shift: Param::new(shift),
        };
        let node = Self {
            map,
            shift: controls.shift.clone(),
            float: core::marker::PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for a shift.
fn aim(shift: f64) -> dsp::FrequencyShifterControls {
    dsp::FrequencyShifterControls {
        shift: Hz::new(shift),
    }
}

impl<F: Float> Node<F> for FrequencyShifter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let top = nyquist(config.sample_rate());
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let shift = Control::declare(&mut ports, self.shift.clone(), LinearLaw, -top..=top);
        let out = ports.audio_output(self.map);
        let designed = shift.value();
        let shifter = dsp::FrequencyShifter::<F>::new(
            self.map.channels(),
            config.sample_rate(),
            &aim(designed),
        );
        let latency = shifter.latency();
        ports.set_latency(latency);
        let processor = ShifterProcessor {
            shifter,
            designed: DesignedValues::new([designed]),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            shift,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct ShifterProcessor<F: Float> {
    shifter: dsp::FrequencyShifter<F>,
    designed: DesignedValues<1>,
    idle: Idle,
    signal: AudioInput,
    shift: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for ShifterProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let value = self.shift.value();
            if self.designed.update([value]) {
                self.shifter.retarget(&aim(value));
            }
        }
        // The carrier runs through the skipped frames before the cell is read, so a woken node runs
        // them at the shift it had.
        self.shifter.advance(self.idle.start_block(first, frames));
        // The last call reported, or this one is the first of a node added past frame 0: the
        // networks are clear.
        let clear = self.idle.take_resumed();
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let signal_silent = inputs.is_silent(self.signal);
            quiet = signal_silent && self.shift.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let value = self.shift.value();
                    if self.designed.update([value]) {
                        self.shifter.retarget(&aim(value));
                    }
                }
                let range = cell.range;
                let shift = self.shift.modulation(&inputs, range.clone());
                run_range(&input, &mut output, range.clone(), |block| {
                    self.shifter
                        .process(dsp::FrequencyShifterSignals { shift }, block)
                });
                if clear && signal_silent {
                    // Silence through clear networks is exact zeros, whatever sign they give.
                    output.slice_mut(range).silence();
                }
            }
        }
        if quiet {
            self.idle.set_tail(self.shifter.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || {
            // A reset would end a glide.
            if !StatefulProcessor::is_ramping(&self.shifter) {
                self.shifter.reset();
            }
        }) {
            io.report_idle();
        }
    }
}
