//! The compressor node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    CompressorCurve, Dynamics, DynamicsControls, DynamicsSignals, GAIN_RAMP, MAX_MAKEUP,
    MAX_THRESHOLD, clamped_ballistics,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Offset, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{CompressionRatio, Db, Seconds, Tail};

/// The frames between two reads of the controls: the ratio, the times and the makeup are aimed at
/// every frame that is a multiple of it.
const GRID: usize = 16;

/// Which signal the compressor measures to decide how much gain to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The signal itself.
    Own,
    /// A side-chain: a second audio input of the signal's map, which the node declares. The gain
    /// it asks for is applied to the signal; a key with nothing on it is silence, which a
    /// compressor leaves alone.
    SideChain,
}

/// The cells an app writes to move a [`Compressor`]; clones share the cells.
///
/// Each control is read where the node's control input has moved it, and kept inside its range:
/// the threshold from the level of silence (`Db::FLOOR`, -144 dB) up to the dsp's
/// `MAX_THRESHOLD`, the ratio from 1 up, the times from zero up, the makeup within the dsp's
/// `MAX_MAKEUP` either way.
#[derive(Clone, Debug)]
pub struct CompressorControls {
    /// The level above which the signal is compressed, in dB. A control input adds dB, at every
    /// frame.
    pub threshold: Param<Db>,
    /// The ratio, 1 (none) and up. A control input moves it in octaves: +1 doubles it.
    pub ratio: Param<CompressionRatio>,
    /// The time constant of the gain falling. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the gain recovering. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// The gain added after the compression, in dB. A control input adds dB.
    pub makeup: Param<Db>,
}

/// A feed-forward compressor over tutti-dsp-dynamics, of a width and a key chosen when it is
/// built, with a hard knee.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1, only with [`Key::SideChain`]: the key, of the signal's map;
/// 3. a control input each, mono, for the threshold, the ratio, the attack, the release and the
///    makeup, in that order, each an offset in the unit [`CompressorControls`] names;
/// 4. audio output 0: the compressed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The threshold is read at every frame (`DynamicsSignals`), so a threshold control input at audio
/// rate moves it per frame and a write to its cell is heard from the next block's first frame. The
/// ratio, the times and the makeup are aimed at every frame that is a multiple of 16 counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut; the
/// makeup ramps to a new value as the dsp processor does. The design is made again only when a
/// value it is made from moved.
///
/// # Latency, tail and idle
///
/// The latency is the dsp processor's (none). With the signal, the key and every control input
/// silent for the dsp processor's tail to 120 dB down (`Dynamics::tail`) the node reports idle and
/// clears the processor's state in that call, so that the calls the renderer then skips and calls
/// that would have compressed silence give the same bits. The first call after a skip takes the
/// makeup to its aim at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_dynamics::{Compressor, Key};
/// use tutti_units::Db;
///
/// let (mut compressor, controls) = Compressor::<f32>::new(ChannelMap::STEREO, Key::SideChain);
/// controls.threshold.store(Db::new(-24.0));
/// let (declaration, _processor) = compressor.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 7);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Compressor<F> {
    map: ChannelMap,
    key: Key,
    threshold: Param<Db>,
    ratio: Param<CompressionRatio>,
    attack: Param<Seconds>,
    release: Param<Seconds>,
    makeup: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Compressor<F> {
    /// A compressor over `map` keyed by `key`, at -18 dB, 4:1, 10 ms, 100 ms and no makeup, and the
    /// cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, CompressorControls) {
        let controls = CompressorControls {
            threshold: Param::new(Db::new(-18.0)),
            ratio: Param::new(CompressionRatio::clamped(4.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            makeup: Param::new(Db::new(0.0)),
        };
        let node = Self {
            map,
            key,
            threshold: controls.threshold.clone(),
            ratio: controls.ratio.clone(),
            attack: controls.attack.clone(),
            release: controls.release.clone(),
            makeup: controls.makeup.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the threshold, ratio, attack, release and makeup, in that order.
fn aim(values: [f64; 5]) -> DynamicsControls<CompressorCurve> {
    let [threshold, ratio, attack, release, makeup] = values;
    let curve = CompressorCurve::clamped(
        Db::new(threshold),
        Some(CompressionRatio::clamped(ratio)),
        Db::new(0.0),
    );
    let mut controls = DynamicsControls::new(curve);
    controls.times = clamped_ballistics(Seconds::new(attack), Seconds::new(release));
    controls.makeup = Db::new(makeup);
    controls
}

impl<F: Float> Node<F> for Compressor<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let threshold = Control::declare(
            &mut ports,
            self.threshold.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = Control::declare(
            &mut ports,
            self.ratio.clone(),
            Offset::Octaves,
            CompressionRatio::MIN..=CompressionRatio::MAX,
        );
        let attack = Control::declare(
            &mut ports,
            self.attack.clone(),
            Offset::Octaves,
            Seconds::ZERO..=Seconds::new(f64::MAX),
        );
        let release = Control::declare(
            &mut ports,
            self.release.clone(),
            Offset::Octaves,
            Seconds::ZERO..=Seconds::new(f64::MAX),
        );
        let makeup = Control::declare(
            &mut ports,
            self.makeup.clone(),
            Offset::Linear,
            -MAX_MAKEUP..=MAX_MAKEUP,
        );
        let out = ports.audio_output(self.map);
        let aimed = [
            threshold.value(),
            ratio.value(),
            attack.value(),
            release.value(),
            makeup.value(),
        ];
        let mut dynamics = Dynamics::new(
            self.map.channels(),
            rate,
            GAIN_RAMP.to_samples_ceil(rate),
            CompressorCurve::default(),
        );
        dynamics.retarget_clamped(&aim(aimed));
        dynamics.jump_to_target();
        ports.set_latency(dynamics.latency());
        let processor = CompressorProcessor {
            dynamics,
            thresholds: vec![F::ZERO; config.max_block().get()],
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            key,
            threshold,
            ratio,
            attack,
            release,
            makeup,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct CompressorProcessor<F: Float> {
    dynamics: Dynamics<F, CompressorCurve>,
    /// The threshold at each frame of the block, in dB.
    thresholds: Vec<F>,
    aimed: Aimed<5>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    makeup: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for CompressorProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.threshold.is_silent(&inputs)
                && self.ratio.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.makeup.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for (frame, threshold) in self.thresholds[..frames.get()].iter_mut().enumerate() {
                *threshold = F::from_design(self.threshold.at(&inputs, frame));
            }
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let first_after_skip = resumed && start == 0;
                if cell.on_grid || first_after_skip {
                    let values = [
                        self.threshold.at(&inputs, start),
                        self.ratio.at(&inputs, start),
                        self.attack.at(&inputs, start),
                        self.release.at(&inputs, start),
                        self.makeup.at(&inputs, start),
                    ];
                    if self.aimed.moved(values) {
                        self.dynamics.retarget_clamped(&aim(values));
                    }
                    if first_after_skip {
                        self.dynamics.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = DynamicsSignals {
                    threshold: Some(&self.thresholds[range.clone()]),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.dynamics.process(signals, key, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.dynamics.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || self.dynamics.reset()) {
            io.report_idle();
        }
    }
}
