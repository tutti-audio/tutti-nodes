//! The frequency shifter node.

use crate::{GRID, nyquist};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Offset, run_range};
use tutti_param::Param;
use tutti_units::Hz;

/// The cell an app writes to move a [`FrequencyShifter`]; clones share the cell.
///
/// The shift is clamped to plus or minus half the sample rate it is prepared for, where the effect
/// reads it, after the control input has moved it; a cell keeps what was written.
#[derive(Clone, Debug)]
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
/// share one carrier, which starts at phase 0. The output is the shifted signal alone.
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
/// The carrier is aimed at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value the shift has at that frame, so the output is the same bits
/// whatever the renderer's block length. A change of shift, through zero too, bends the carrier's
/// phase slope and never jumps it. The dsp takes the shift once per call and no signal per frame, so
/// a shift control input is read at the grid and not at every frame.
///
/// # Latency, tail and idle
///
/// The latency is none: the network is a phase network and not a delay. The network rings for
/// the dsp's `tail`, but the node never reports idle, because the carrier's phase runs with the
/// frames and the dsp cannot move it, so a node that was skipped would be behind one that was called
/// through the silence.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_modulator::FrequencyShifter;
/// use tutti_units::Hz;
///
/// let (mut shifter, controls) = FrequencyShifter::<f32>::new(ChannelMap::STEREO, Hz::new(100.0));
/// controls.shift.store(Hz::new(-50.0));
/// let (declaration, _processor) = shifter.prepare(&RenderConfig::default())?;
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let top = nyquist(config.sample_rate());
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let shift = Control::declare(&mut ports, self.shift.clone(), Offset::Linear, -top..=top);
        let out = ports.audio_output(self.map);
        let aimed = shift.value();
        let shifter =
            dsp::FrequencyShifter::<F>::new(self.map.channels(), config.sample_rate(), &aim(aimed));
        ports.set_latency(shifter.latency());
        let processor = ShifterProcessor {
            shifter,
            aimed: Aimed::new([aimed]),
            signal,
            shift,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ShifterProcessor<F: Float> {
    shifter: dsp::FrequencyShifter<F>,
    aimed: Aimed<1>,
    signal: AudioInput,
    shift: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for ShifterProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let (inputs, mut outputs) = io.audio();
        let input = inputs.get(self.signal);
        let mut output = outputs.get_mut(self.out);
        for cell in Grid::new(GRID).cells(first, frames) {
            if cell.on_grid {
                let value = self.shift.at(&inputs, cell.range.start);
                if self.aimed.moved([value]) {
                    self.shifter.retarget(&aim(value));
                }
            }
            run_range(&input, &mut output, cell.range, |block| {
                self.shifter.process(block)
            });
        }
    }
}
