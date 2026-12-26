//! The frequency shifter node.

use crate::{GRID, nyquist};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Tail};

/// The cell an app writes to move a [`FrequencyShifter`]; clones share the cell.
///
/// The shift is clamped to plus or minus half the sample rate it is prepared for, where the effect
/// reads it, after the control input has moved it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct FrequencyShifterControls {
    /// How far every frequency moves, up when positive and down when negative. A control input adds
    /// hertz to it.
    pub shift: Param<Hz>,
}

/// A frequency shifter over tutti-dsp-modulator: every frequency of the signal moved by a shift in
/// hertz, of a width chosen when it is built.
///
/// A pair of all-pass chains whose outputs are 90 degrees apart turns each channel into its analytic
/// signal, which a carrier at the shift then multiplies (single-sideband modulation): a sine at `f`
/// comes out at `f + shift`, or at `|f + shift|` when that is below zero, with no copy at the
/// difference as a ring modulator makes. The pair is in quadrature to within the dsp's
/// `QUADRATURE_ERROR` over the dsp's `quadrature_band`, where the sideband it should not make is at
/// most -44 dB of the wanted one; outside the band a sine comes out as both sidebands. The channels
/// share one carrier, which is at phase 0 at frame 0 of the graph's outputs wherever the node was
/// added. The output is the shifted signal alone.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the shift control input, mono, an offset in hertz;
/// 3. audio output 0: the shifted signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The carrier is aimed at the shift cell at every frame that is a multiple of [`GRID`], counted
/// from frame 0 of the graph's outputs, and the control input moves it at every frame: each frame of
/// the input is added to the cell's value, and the sum clamped, for that frame's step of the carrier
/// (`FrequencyShifterSignals`), so a source at audio rate modulates the shift. A frame that is not
/// finite moves nothing. A change of shift, through zero too, bends the carrier's phase slope and
/// never jumps it. The output is the same bits whatever the renderer's block length.
///
/// # Latency, tail and idle
///
/// The latency is none: the network is a phase network and not a delay. The network rings for
/// the dsp's `tail` to `Idle::FLOOR` (120 dB down), and the node reports idle once
/// the signal and the control input have been silent for it, clearing the networks in that call.
/// A write to the shift cell wakes a skipped node (`Processor::wakes`), which moves the carrier on
/// by the frames skipped (`FrequencyShifter::advance`), at the shift it had, before it reads the
/// cell: from that call on it plays as a node called all along does, so the new shift applies from
/// its own block.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_modulator::FrequencyShifter;
/// use tutti_units::{Hz, Tail};
///
/// let (mut shifter, controls) = FrequencyShifter::<f32>::new(ChannelMap::STEREO, Hz::new(100.0));
/// controls.shift.store(Hz::new(-50.0));
/// let (declaration, _processor) = prepare_alone(&mut shifter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct FrequencyShifter<F> {
    map: ChannelMap,
    shift: Param<Hz>,
    float: core::marker::PhantomData<fn() -> F>,
}

impl<F: Float> FrequencyShifter<F> {
    /// A frequency shifter over `map` shifting by `shift`, and the cell that moves it.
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
        let shift = Control::declare(&mut ports, self.shift.clone(), Offset::Linear, -top..=top);
        let out = ports.audio_output(self.map);
        let designed = shift.value();
        let shifter = dsp::FrequencyShifter::<F>::new(
            self.map.channels(),
            config.sample_rate(),
            &aim(designed),
        );
        ports.set_latency(shifter.latency());
        let processor = ShifterProcessor {
            shifter,
            designed: DesignedValues::new([designed]),
            idle: Idle::new(Tail::Unknown),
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
        if self.idle.rest(quiet, frames, || self.shifter.reset()) {
            io.report_idle();
        }
    }
}
