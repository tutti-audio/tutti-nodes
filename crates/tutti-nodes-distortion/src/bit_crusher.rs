//! The bit crusher node.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_quantization::{BitCrusher as Crusher, BitCrusherControls as Aim};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{BitDepth, HoldFactor, Tail};

/// The cells an app writes to move a [`BitCrusher`]; clones share the cells.
///
/// The depth is kept from 1 to 32 bits and the hold from 1 frame up to `HoldFactor::MAX` where the
/// node reads them, after the control input has moved them; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct BitCrusherControls {
    /// The word length of the quantizer, in bits; fractional values are taken. A control input
    /// adds bits.
    pub bits: Param<BitDepth>,
    /// The frames each captured value is repeated for, rounded to the nearest whole number (ties to
    /// even). A control input moves it in octaves.
    pub hold: Param<HoldFactor>,
}

/// A sample-rate reducer followed by a requantizer, over tutti-dsp-quantization's `BitCrusher`, of
/// a width chosen when it is built.
///
/// Every `N` frames the input is captured (`N` is the hold), the captured value is repeated for the
/// `N` frames from the capture on with no filter before it, and every frame it goes through a
/// uniform quantizer of `2^(bits - 1)` levels a unit, so the output is a whole number of steps of
/// `2^-(bits - 1)`. Frequencies above the reduced Nyquist frequency alias, which is the effect;
/// the node has no oversampling.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the depth control input, mono, an offset in bits;
/// 3. audio input 2: the hold control input, mono, an offset in octaves;
/// 4. audio output 0: the crushed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The crusher is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame. The depth and the hold are not smoothed: a change is heard from its
/// frame. The aim is made again only when a value moved. A node first called past frame 0 aims at
/// the cells on that frame, and counts the frames before it at that hold; a control input is read from the next multiple of [`GRID`].
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is the dsp's (`BitCrusher::tail`): the hold in frames, the time a
/// value captured at the last frame of input is repeated for. The node reports idle once the signal
/// and both control inputs have been silent for that tail, and clears the captured values in that
/// call; a hold of millions of frames reports idle after millions of silent frames.
///
/// The position in the hold is counted from frame 0 of the graph's outputs: the first call, when it
/// comes after frame 0, and the first call after a skip move it on by the frames not called for
/// (`BitCrusher::advance`) at the hold it had, so the values are captured on the frames they are
/// captured on for a node called through the silence. A write to a cell wakes a skipped node
/// (`Processor::wakes`), which moves the position on before it reads the cell, so from that call on
/// it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_distortion::BitCrusher;
/// use tutti_units::BitDepth;
///
/// let (mut crusher, controls) = BitCrusher::<f32>::new(ChannelMap::STEREO);
/// controls.bits.store(BitDepth::new(4.0).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut crusher, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct BitCrusher<F> {
    map: ChannelMap,
    bits: Param<BitDepth>,
    hold: Param<HoldFactor>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> BitCrusher<F> {
    /// A crusher over `map` at 8 bits and a hold of 1 frame (which is no sample-rate reduction),
    /// and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, BitCrusherControls) {
        let aim = Aim::DEFAULT;
        let controls = BitCrusherControls {
            bits: Param::new(aim.bits),
            hold: Param::new(aim.hold),
        };
        let node = Self {
            map,
            bits: controls.bits.clone(),
            hold: controls.hold.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the depth and the hold, in that order, each already kept in its range.
fn aim(values: [f64; 2]) -> Aim {
    Aim {
        bits: BitDepth::clamped(values[0]),
        hold: HoldFactor::clamped(values[1]),
    }
}

impl<F: Float> Node<F> for BitCrusher<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let bits = Control::declare(
            &mut ports,
            self.bits.clone(),
            Offset::Linear,
            BitDepth::MIN..=BitDepth::MAX,
        );
        let hold = Control::declare(
            &mut ports,
            self.hold.clone(),
            Offset::Octaves,
            HoldFactor::MIN..=HoldFactor::MAX,
        );
        let out = ports.audio_output(self.map);
        let designed = [bits.value(), hold.value()];
        let crusher = Crusher::new(self.map.channels(), aim(designed));
        ports.set_latency(crusher.latency());
        let processor = BitCrusherProcessor {
            crusher,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            bits,
            hold,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct BitCrusherProcessor<F: Float> {
    crusher: Crusher<F>,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    bits: Control<BitDepth>,
    hold: Control<HoldFactor>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for BitCrusherProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self.idle.start_block(first, frames);
        if adding {
            // The frames before a first call count at the hold the node takes there.
            let values = [self.bits.value(), self.hold.value()];
            if self.designed.update(values) {
                self.crusher.retarget(&aim(values));
            }
        }
        // The frames skipped count in the hold the crusher had, before a cell is read.
        self.crusher.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.bits.is_silent(&inputs)
                && self.hold.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let values = [
                        self.bits.value_at(&inputs, start),
                        self.hold.value_at(&inputs, start),
                    ];
                    if self.designed.update(values) {
                        self.crusher.retarget(&aim(values));
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    self.crusher.process(block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.crusher.tail());
        }
        if self.idle.rest(quiet, frames, || self.crusher.reset()) {
            io.report_idle();
        }
    }
}
