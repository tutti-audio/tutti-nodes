//! The compressor node.

use crate::key::{KeyFilterCells, KeyFilterPorts, key_filter};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    CompressorCurve, Dynamics, DynamicsControls, DynamicsSignals, GAIN_RAMP, MAX_MAKEUP,
    MAX_THRESHOLD,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Seconds, Tail};

/// The frames between two reads of the cells and the ratio's control input, at every frame that is a
/// multiple of it.
const GRID: usize = 16;

/// The cells an app writes to move a [`Compressor`]; clones share the cells.
///
/// Each cell is kept inside its range: the threshold from the level of silence (`Db::FLOOR`,
/// -144 dB) up to the dsp's `MAX_THRESHOLD`, the ratio from 1 up (with its control input), the times
/// from zero up, the makeup within the dsp's `MAX_MAKEUP` either way. What the other control inputs
/// add is bounded by the dsp's domain and not by these ranges.
#[derive(Clone, Debug, Controls)]
pub struct CompressorControls {
    /// The level above which the signal is compressed, in dB. A control input adds dB.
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
///    makeup, in that order, each an offset in the unit [`CompressorControls`] names, and after
///    them, only with [`with_key_filter`](Self::with_key_filter), one for the key filter's cutoff
///    and one for its quality ([`KeyFilterControls`]);
/// 4. audio output 0: the compressed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The threshold, the makeup and the times take their control inputs at every frame
/// (`DynamicsSignals`), so an input at audio rate acts per frame. The cells, and the ratio's
/// control input, are read at every frame that is a multiple of 16 counted from frame 0 of the
/// graph's outputs, and on the first frame of a node added past frame 0, so the output does not
/// depend on where the blocks were cut; the makeup cell ramps to a new value as the dsp processor
/// does. The design is made again only when a value it is made from moved. A control input is never
/// ramped: it is added to the control at every frame by the dsp runner, which keeps the sum in its
/// own domain, not in the range of the cell. A frame that is not finite moves nothing.
///
/// # Key filter
///
/// With [`with_key_filter`](Self::with_key_filter) the detector reads the key (the signal itself
/// with [`Key::Own`]) through a high-pass or a band-pass of the dsp's (`KeyFilter`). The cutoff and
/// the quality are aimed with the other cells and take effect at once, since the filter only feeds
/// the detector. The dsp's figure for the filter's ring, which the tail counts, assumes a key within
/// full scale (a peak of 1): a louder key can ring longer than it says, and then the node reports
/// idle while the filter still holds a little over the floor, which the clear drops.
///
/// A compressor with a band-pass on its own signal is a de-esser:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Compressor, Key, KeyFilterKind};
/// use tutti_units::{Db, Hz, Q};
///
/// let (de_esser, controls) = Compressor::<f32>::new(ChannelMap::MONO, Key::Own);
/// let (de_esser, band) = de_esser.with_key_filter(KeyFilterKind::BandPass);
/// controls.threshold.store(Db::new(-30.0));
/// band.cutoff.store(Hz::new(6_500.0));
/// band.quality.store(Q::clamped(2.0));
/// # let _ = de_esser;
/// ```
///
/// # Latency, tail and idle
///
/// The latency is the dsp processor's (none). With the signal, the key and every control input
/// silent for the dsp processor's tail to 120 dB down (`Dynamics::tail`) the node reports idle and
/// clears the processor's state in that call, so that the calls the renderer then skips and calls
/// that would have compressed silence give the same bits. It reports too once the processor is at
/// rest (`Dynamics::is_at_rest`), as one that has heard only silence is. While the makeup is still ramping the
/// node waits for the ramp, which the clear would cut short. A write to a cell wakes a skipped node
/// (`Processor::wakes`), which moves the makeup on by the frames skipped (`Dynamics::advance`)
/// before it reads the cell, so from that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{Compressor, Key};
/// use tutti_units::Db;
///
/// let (mut compressor, controls) = Compressor::<f32>::new(ChannelMap::STEREO, Key::SideChain);
/// controls.threshold.store(Db::new(-24.0));
/// let (declaration, _processor) = prepare_alone(&mut compressor, &RenderConfig::default())?;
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
    filter: Option<KeyFilterCells>,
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
            filter: None,
            float: PhantomData,
        };
        (node, controls)
    }

    /// This compressor with its detector reading the key through a filter of `kind`, and the cells
    /// that move the filter. The signal is not filtered. Two control inputs, the cutoff's and the
    /// quality's, are added after the makeup's.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.filter = Some(filter);
        (self, controls)
    }
}

/// The dsp controls for the threshold, ratio, attack, release, makeup and the key filter's cutoff
/// and quality, in that order.
fn aim(values: [f64; 7], filter: Option<&KeyFilterPorts>) -> DynamicsControls<CompressorCurve> {
    let [threshold, ratio, attack, release, makeup, cutoff, quality] = values;
    let curve = CompressorCurve::clamped(
        Db::new(threshold),
        Some(CompressionRatio::clamped(ratio)),
        Db::new(0.0),
    );
    let mut controls = DynamicsControls::new(curve);
    controls.times = Ballistics::clamped(Seconds::new(attack), Seconds::new(release));
    controls.makeup = Db::new(makeup);
    controls.key_filter = key_filter(filter, [cutoff, quality]);
    controls
}

impl<F: Float> Node<F> for Compressor<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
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
        let filter = self
            .filter
            .as_ref()
            .map(|f| f.declare::<F>(&mut ports, rate));
        let out = ports.audio_output(self.map);
        let [cutoff, quality] = filter.as_ref().map_or([0.0; 2], KeyFilterPorts::values);
        let designed = [
            threshold.value(),
            ratio.value(),
            attack.value(),
            release.value(),
            makeup.value(),
            cutoff,
            quality,
        ];
        let mut dynamics = Dynamics::new(
            self.map.channels(),
            rate,
            GAIN_RAMP.to_samples_ceil(rate),
            CompressorCurve::default(),
        );
        dynamics.retarget_clamped(&aim(designed, filter.as_ref()));
        dynamics.jump_to_target();
        ports.set_latency(dynamics.latency());
        let processor = CompressorProcessor {
            dynamics,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            key,
            threshold,
            ratio,
            attack,
            release,
            makeup,
            filter,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct CompressorProcessor<F: Float> {
    dynamics: Dynamics<F, CompressorCurve>,
    designed: DesignedValues<7>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    makeup: Control<Db>,
    filter: Option<KeyFilterPorts>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for CompressorProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.dynamics.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.threshold.is_silent(&inputs)
                && self.ratio.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.makeup.is_silent(&inputs)
                && self.filter.as_ref().is_none_or(|f| f.is_silent(&inputs));
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let [cutoff, quality] = self
                        .filter
                        .as_ref()
                        .map_or([0.0; 2], |f| f.values_at(&inputs, start));
                    let values = [
                        self.threshold.value(),
                        self.ratio.value_at(&inputs, start),
                        self.attack.value(),
                        self.release.value(),
                        self.makeup.value(),
                        cutoff,
                        quality,
                    ];
                    if self.designed.update(values) {
                        self.dynamics
                            .retarget_clamped(&aim(values, self.filter.as_ref()));
                    }
                    if at_once {
                        self.dynamics.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = DynamicsSignals {
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    makeup: self.makeup.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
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
        // The clear takes a makeup ramp to its aim at once: it waits for the ramp.
        self.idle.set_ramping(self.dynamics.is_makeup_ramping());
        // Cleared once: `advance` moves the makeup of a cleared compressor on.
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.dynamics,
            Dynamics::is_at_rest,
            Dynamics::reset,
        ) {
            io.report_idle();
        }
    }
}
