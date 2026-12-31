//! The bit crusher node.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_quantization::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_quantization::{BitCrusher as Crusher, BitCrusherControls as Aim};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{BitDepth, HoldFactor, Tail};

/// The knobs of a [`BitCrusher`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct BitCrusherControls {
    /// How many bits each sample is rounded to, from 1 to 32. Fractions are allowed.
    ///
    /// Fewer bits means a coarser, noisier sound. A control input adds bits.
    pub bits: Param<BitDepth>,
    /// How many samples each value is repeated for, rounded to a whole number (ties to even).
    ///
    /// 1 changes nothing, and larger values lower the sample rate. It is from 1 to
    /// `HoldFactor::MAX`. A control input moves it in octaves.
    pub hold: Param<HoldFactor>,
}

/// A lo-fi effect: fewer bits and a lower sample rate, like early digital gear.
///
/// Every `hold` samples it takes the input's value and repeats it. Each value is then rounded to a
/// step of `2^-(bits - 1)`. Nothing filters the input first, so high tones turn into wrong pitches:
/// that is the effect. It starts at 8 bits and a hold of 1.
///
/// # Examples
///
/// At 3 bits the step is 0.25. With a hold of 4, a rising input becomes a staircase:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_distortion::BitCrusher;
/// use tutti_units::{BitDepth, HoldFactor};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut crusher, knobs) = BitCrusher::<f32>::new(ChannelMap::MONO);
/// knobs.bits.store(BitDepth::new(3.0).unwrap());
/// knobs.hold.store(HoldFactor::clamped(4.0));
///
/// let mut rig = NodeRig::prepare(&mut crusher, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///     *x = i as f32 * 0.05;
/// }
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(8), start)?;
///
/// // 0.0 is taken for four samples, then 0.2, which rounds to 0.25.
/// assert_eq!(rig.audio_output(out).plane(0), [0.0, 0.0, 0.0, 0.0, 0.25, 0.25, 0.25, 0.25]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the depth control input, mono: bits |
/// | audio input 2 | the hold control input, mono: octaves |
/// | audio output 0 | the result, with the signal's channels |
///
/// The knobs and inputs are read every [`GRID`] samples. A change is heard at once, with no glide.
/// The hold is counted from the first sample the graph plays, over any time the node rested.
///
/// # Latency, tail and idle
///
/// There is no latency. The tail is the hold: the last value taken is repeated that long. The node
/// rests once its inputs have been silent for it, so a hold of millions of samples takes millions
/// of silent samples.
#[derive(Debug)]
pub struct BitCrusher<F> {
    map: ChannelMap,
    bits: Param<BitDepth>,
    hold: Param<HoldFactor>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> BitCrusher<F> {
    /// Creates a bit crusher and the knobs that move it.
    ///
    /// See [`BitCrusher`] for an example.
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
            LinearLaw,
            BitDepth::MIN..=BitDepth::MAX,
        );
        let hold = Control::declare(
            &mut ports,
            self.hold.clone(),
            OctaveLaw,
            HoldFactor::MIN..=HoldFactor::MAX,
        );
        let out = ports.audio_output(self.map);
        let designed = [bits.value(), hold.value()];
        let crusher = Crusher::new(self.map.channels(), aim(designed));
        let latency = crusher.latency();
        ports.set_latency(latency);
        let processor = BitCrusherProcessor {
            crusher,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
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
            self.idle.set_tail(self.crusher.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || {
            // A reset would end a glide.
            if !StatefulProcessor::is_ramping(&self.crusher) {
                self.crusher.reset();
            }
        }) {
            io.report_idle();
        }
    }
}
