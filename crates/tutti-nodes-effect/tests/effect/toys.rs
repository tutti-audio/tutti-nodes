//! Small effects that show what the node did to them.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tutti_nodes_effect::tutti_buffers::{ChannelMap, Float};
use tutti_nodes_effect::tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{
    AudioEffect, AudioEffectNode, EffectControls, NoState, StatefulProcessor, Stretch,
};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Azimuth, Db, Latency, Samples, Tail};

#[derive(Clone, Copy, Debug, PartialEq, Stepped)]
pub(crate) enum Mode {
    AsIs,
    Negated,
}

#[derive(Clone, Debug, Controls, EffectControls)]
pub(crate) struct ProbeControls {
    #[control(Linear, Db::new(-60.0)..=Db::new(12.0), glides)]
    pub(crate) level: Param<Db>,
    #[control(Linear, Azimuth::new(-180.0)..=Azimuth::new(180.0), glides)]
    pub(crate) angle: Param<Azimuth>,
    pub(crate) mode: Param<Mode>,
}

/// Writes its level, or its negation, to the first output and its angle to the second, while the
/// signal is nonzero.
#[derive(Debug, AudioEffectNode)]
pub(crate) struct Probe {
    controls: ProbeControls,
}

impl Probe {
    pub(crate) fn new() -> (Self, ProbeControls) {
        let controls = ProbeControls {
            level: Param::new(Db::new(-12.0)),
            angle: Param::new(Azimuth::new(0.0)),
            mode: Param::new(Mode::AsIs),
        };
        let node = Self {
            controls: controls.clone(),
        };
        (node, controls)
    }
}

pub(crate) struct Probing {
    values: [f64; 2],
}

impl<F: Float> AudioEffect<F> for Probing {
    type Controls = ProbeControls;
    type State = NoState;

    fn set_controls(&mut self, _: &mut NoState, values: &ProbeControlsValues) {
        let sign = match values.mode {
            Mode::AsIs => 1.0,
            Mode::Negated => -1.0,
        };
        self.values = [sign * values.level.get(), values.angle.get()];
    }

    fn process(&mut self, _: &mut NoState, now: Stretch<'_, '_, '_, F, ProbeControls>) {
        let values = self.values;
        now.run(|block, _| {
            let (input, mut output) = block.split();
            let signal = input.get_plane(0).expect("a mono signal");
            for (channel, value) in values.into_iter().enumerate() {
                for (out, &sample) in output.plane_mut(channel).iter_mut().zip(signal) {
                    // The checks give a node never told of silence 1e-20 in place of zero.
                    *out = if Into::<f64>::into(sample).abs() < 1e-9 {
                        F::from_design(0.0)
                    } else {
                        F::from_design(value)
                    };
                }
            }
            Ok(())
        });
    }
}

impl<F: Float> AudioEffectNode<F> for Probe {
    type Effect = Probing;

    fn controls(&self) -> ProbeControls {
        self.controls.clone()
    }
    fn input_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn output_channels(&self) -> ChannelMap {
        ChannelMap::STEREO
    }
    fn new_effect(&self, _: &RenderConfig) -> Result<(Probing, NoState), PrepareError> {
        Ok((Probing { values: [0.0; 2] }, NoState))
    }
}

/// How often an [`Echo`] was reset, and how many frames it was moved over.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    resets: AtomicUsize,
    skipped: AtomicUsize,
}

impl Counts {
    pub(crate) fn resets(&self) -> usize {
        self.resets.load(Ordering::Relaxed)
    }

    pub(crate) fn skipped(&self) -> usize {
        self.skipped.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug, Controls, EffectControls)]
pub(crate) struct NoControls {}

/// The signal, delayed.
#[derive(Debug, AudioEffectNode)]
pub(crate) struct Echo {
    frames: usize,
    counts: Arc<Counts>,
}

impl Echo {
    pub(crate) fn new(frames: usize) -> (Self, Arc<Counts>) {
        let counts = Arc::new(Counts::default());
        let node = Self {
            frames,
            counts: Arc::clone(&counts),
        };
        (node, counts)
    }
}

/// The samples on their way.
pub(crate) struct Line {
    samples: Box<[f64]>,
    at: usize,
    counts: Arc<Counts>,
}

impl StatefulProcessor for Line {
    fn latency(&self) -> Latency {
        Latency::ZERO
    }
    fn tail(&self, _: Db) -> Tail {
        Tail::Finite(Samples::new(self.samples.len()))
    }
    fn is_ramping(&self) -> bool {
        false
    }
    fn jump_to_target(&mut self) {}
    fn is_at_rest(&self) -> bool {
        self.samples.iter().all(|&sample| sample == 0.0)
    }
    fn advance(&mut self, frames: Samples) {
        self.counts
            .skipped
            .fetch_add(frames.get(), Ordering::Relaxed);
        for _ in 0..frames.get().min(self.samples.len()) {
            self.samples[self.at] = 0.0;
            self.at = (self.at + 1) % self.samples.len();
        }
    }
    fn reset(&mut self) {
        self.counts.resets.fetch_add(1, Ordering::Relaxed);
        self.samples.fill(0.0);
    }
}

pub(crate) struct Echoing;

impl<F: Float> AudioEffect<F> for Echoing {
    type Controls = NoControls;
    type State = Line;

    fn set_controls(&mut self, _: &mut Line, _: &NoControlsValues) {}

    fn process(&mut self, line: &mut Line, now: Stretch<'_, '_, '_, F, NoControls>) {
        now.run(|block, _| {
            let (input, mut output) = block.split();
            let signal = input.get_plane(0).expect("a mono signal");
            for (out, &sample) in output.plane_mut(0).iter_mut().zip(signal) {
                *out = F::from_design(line.samples[line.at]);
                line.samples[line.at] = sample.into();
                line.at = (line.at + 1) % line.samples.len();
            }
            Ok(())
        });
    }
}

impl<F: Float> AudioEffectNode<F> for Echo {
    type Effect = Echoing;

    fn controls(&self) -> NoControls {
        NoControls {}
    }
    fn input_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn output_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn new_effect(&self, _: &RenderConfig) -> Result<(Echoing, Line), PrepareError> {
        let line = Line {
            samples: vec![0.0; self.frames].into_boxed_slice(),
            at: 0,
            counts: Arc::clone(&self.counts),
        };
        Ok((Echoing, line))
    }
}

#[derive(Clone, Debug, Controls, EffectControls)]
pub(crate) struct SwellControls {
    // Wrong on purpose: the state ramps it.
    #[control(Linear, Db::new(-60.0)..=Db::new(0.0), glides)]
    pub(crate) level: Param<Db>,
}

/// An effect whose state ramps a control that says `glides`.
#[derive(Debug, AudioEffectNode)]
pub(crate) struct Swell {
    controls: SwellControls,
}

impl Swell {
    pub(crate) fn new() -> (Self, SwellControls) {
        let controls = SwellControls {
            level: Param::new(Db::new(-6.0)),
        };
        let node = Self {
            controls: controls.clone(),
        };
        (node, controls)
    }
}

/// Ramping from a new value until it is told to jump.
#[derive(Default)]
pub(crate) struct Ramping(bool);

impl StatefulProcessor for Ramping {
    fn latency(&self) -> Latency {
        Latency::ZERO
    }
    fn tail(&self, _: Db) -> Tail {
        Tail::None
    }
    fn is_ramping(&self) -> bool {
        self.0
    }
    fn jump_to_target(&mut self) {
        self.0 = false;
    }
    fn is_at_rest(&self) -> bool {
        !self.0
    }
    fn advance(&mut self, _: Samples) {}
    fn reset(&mut self) {}
}

pub(crate) struct Swelling;

impl<F: Float> AudioEffect<F> for Swelling {
    type Controls = SwellControls;
    type State = Ramping;

    fn set_controls(&mut self, ramp: &mut Ramping, _: &SwellControlsValues) {
        ramp.0 = true;
    }

    fn process(&mut self, _: &mut Ramping, now: Stretch<'_, '_, '_, F, SwellControls>) {
        now.run(|_, _| Ok(()));
    }
}

impl<F: Float> AudioEffectNode<F> for Swell {
    type Effect = Swelling;

    fn controls(&self) -> SwellControls {
        self.controls.clone()
    }
    fn input_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn output_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn new_effect(&self, _: &RenderConfig) -> Result<(Swelling, Ramping), PrepareError> {
        Ok((Swelling, Ramping::default()))
    }
}

#[derive(Clone, Debug, Controls, EffectControls)]
pub(crate) struct BandControls {
    #[control(Linear, Db::new(-60.0)..=Db::new(60.0), per_frame, steps)]
    pub(crate) weights: Vec<Param<Db>>,
    pub(crate) muted: Param<bool>,
}

#[derive(Clone, Debug, Controls, EffectControls)]
pub(crate) struct SumControls {
    pub(crate) bands: Vec<BandControls>,
    pub(crate) absent: Option<BandControls>,
    #[controls(skip)]
    pub(crate) unlisted: Param<Db>,
}

/// The side chain, plus for every band that is not muted the signal for each weight that is one,
/// and each weight's modulation.
#[derive(Debug, AudioEffectNode)]
pub(crate) struct Sum {
    controls: SumControls,
}

impl Sum {
    pub(crate) fn new(bands: usize) -> (Self, SumControls) {
        // The first band's first weight is one, so is the second band's first.
        let band = || BandControls {
            weights: vec![Param::new(Db::new(1.0)), Param::new(Db::new(0.0))],
            muted: Param::new(false),
        };
        let controls = SumControls {
            bands: (0..bands).map(|_| band()).collect(),
            absent: None,
            unlisted: Param::new(Db::new(0.0)),
        };
        let node = Self {
            controls: controls.clone(),
        };
        (node, controls)
    }
}

pub(crate) struct Summing {
    weights: [f64; 2],
}

impl<F: Float> AudioEffect<F> for Summing {
    type Controls = SumControls;
    type State = NoState;

    fn set_controls(&mut self, _: &mut NoState, values: &SumControlsValues) {
        assert!(values.absent.is_none());
        for (weight, band) in self.weights.iter_mut().zip(&values.bands) {
            let sum: f64 = band.weights.iter().map(|db| db.get()).sum();
            *weight = if band.muted { 0.0 } else { sum };
        }
    }

    fn process(&mut self, _: &mut NoState, now: Stretch<'_, '_, '_, F, SumControls>) {
        let modulation = now.modulation();
        let weights = self.weights;
        let mut moved = 0.0_f64;
        for (band, &weight) in weights.iter().enumerate().take(modulation.bands.len()) {
            let list = modulation.bands.get(band).weights;
            if weight != 0.0 {
                for index in 0..list.len() {
                    moved += list.get(index).frames[0].into();
                }
            }
        }
        now.run(|block, side| {
            let (input, mut output) = block.split();
            let signal = input.get_plane(0).expect("a mono signal");
            let side = side.get_plane(0).expect("a mono side chain");
            for ((out, &sample), &side) in output.plane_mut(0).iter_mut().zip(signal).zip(side) {
                let total = weights.iter().sum::<f64>() + moved;
                *out = side + sample * F::from_design(total);
            }
            Ok(())
        });
    }
}

impl<F: Float> AudioEffectNode<F> for Sum {
    type Effect = Summing;

    fn controls(&self) -> SumControls {
        self.controls.clone()
    }
    fn input_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn output_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }
    fn has_side_chain(&self) -> bool {
        true
    }
    fn new_effect(&self, _: &RenderConfig) -> Result<(Summing, NoState), PrepareError> {
        Ok((Summing { weights: [0.0; 2] }, NoState))
    }
}
