//! The dynamic equalizer node.

use crate::Key;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_dynamics::{
    DynamicEq as Runner, DynamicEqControls as RunnerControls, DynamicEqSignals, DynamicMode,
    MAX_THRESHOLD,
};
use tutti_dsp_section::Svf;
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Hz, Q, Samples, Seconds, Tail};

/// The frames between two reads of the cells and the ratio's control input, and between two designs
/// of the bell: they are aimed at every frame that is a multiple of it, and the dsp equalizer
/// designs the bell at the same interval.
const GRID: usize = 16;

/// The knobs of a [`DynamicEq`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct DynamicEqControls {
    /// The middle frequency of the band. A control input moves it in octaves.
    ///
    /// It is kept in the range the filter allows at the graph's sample rate (`Svf::cutoff_range`).
    pub centre: Param<Hz>,
    /// How narrow the band is: a larger quality (Q) is narrower. A control input adds to it.
    ///
    /// It is kept from `Svf::MIN_Q` to `Svf::MAX_Q`.
    pub quality: Param<Q>,
    /// The level of the band where it starts to act, in dB. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    pub threshold: Param<Db>,
    /// How strongly it acts. 1 does nothing, and it is never lower. A control input moves it in
    /// octaves.
    pub ratio: Param<CompressionRatio>,
    /// How fast the band moves further, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast the band moves back, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
    /// The most the band is cut or lifted, from 0 to 100 dB. A control input adds dB.
    pub range: Param<Db>,
}

/// An equalizer band that acts only when its frequencies get loud, or quiet.
///
/// An *equalizer* cuts or boosts one band of frequencies. This one moves the cut with the level of
/// that band, to tame a harsh "s" or a note that rings out, and leaves the sound alone otherwise.
///
/// [`DynamicMode`] picks the direction. *Downward* cuts the band while it is over the threshold.
/// *Upward* lifts it while it is under.
///
/// It starts at 1 kHz, a quality of [`Q::BUTTERWORTH`], -20 dB, 2:1, an attack of 10 ms, a release
/// of 100 ms and a range of 12 dB.
///
/// # Examples
///
/// A 1 kHz tone at -10 dB is in the band and over the threshold. With a range of 3 dB, that is how
/// much it is cut:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{DynamicEq, DynamicMode, Key};
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut eq, knobs) = DynamicEq::<f32>::new(ChannelMap::MONO, Key::Own, DynamicMode::Downward);
/// knobs.range.store(Db::new(3.0));
///
/// let mut rig = NodeRig::prepare(&mut eq, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<8>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut peak = 0.0f32;
/// for block in 0..40 {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///         *x = 0.316 * (std::f32::consts::TAU * ((block * 512 + i) % 48) as f32 / 48.0).sin();
///     }
/// #     let start = OutputFrame::new(Frame::new((block * 512) as u64), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     peak = rig.audio_output(out).plane(0).iter().fold(0.0, |p, x| p.max(x.abs()));
/// }
///
/// // 3 dB under 0.316 is about 0.224.
/// assert!((peak - 0.224).abs() < 0.005);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | only with [`Key::SideChain`]: the key, with the signal's channels |
/// | then | a mono control input each: centre, quality, threshold, ratio, attack, release, range |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Changing settings while it plays
///
/// The ratio's control input is read every 16 samples, and those of the centre and quality every 8.
/// The others act at every sample. The filter is redesigned every 16 samples and glides to each new
/// design.
///
/// The 8-sample points are counted from when the node was built, or from the graph's first sample
/// for a node that rested or was added while playing.
///
/// # Latency, tail and idle
///
/// There is no latency. A band that silence leaves at 0 dB rests once it has died away. An upward
/// band that lifts silence (a threshold over -144 dB, a ratio over 1 and a range over 0) rests once
/// it has stopped moving, and keeps its lift. A node with a signal on a control input does not
/// rest.
///
/// # Added while it plays
///
/// A band added while the graph plays starts at 0 dB, as one there from the first frame does: it
/// has no lift already in. An upward band's attack brings the lift in, and a short one does so
/// within the first cycles of a sound.
///
/// # Sample rate
///
/// The graph must run at 2 kHz or more. Below that, preparing the node fails.
///
/// # How the level is found
///
/// The key is measured through a band-pass at the band's centre and quality. For each dB over (or
/// under) the threshold the band moves by `1 - 1/ratio` dB, up to the range. The knee is hard.
#[derive(Debug)]
pub struct DynamicEq<F> {
    map: ChannelMap,
    key: Key,
    mode: DynamicMode,
    cells: DynamicEqControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DynamicEq<F> {
    /// Creates a band for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// `key` says what it listens to and `mode` which way it moves. See [`DynamicEq`] for an
    /// example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key, mode: DynamicMode) -> (Self, DynamicEqControls) {
        let controls = DynamicEqControls {
            centre: Param::new(Hz::new(1_000.0)),
            quality: Param::new(Q::BUTTERWORTH),
            threshold: Param::new(Db::new(-20.0)),
            ratio: Param::new(CompressionRatio::clamped(2.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            range: Param::new(Db::new(12.0)),
        };
        let node = Self {
            map,
            key,
            mode,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the centre, quality, threshold, ratio, attack, release and range, in that
/// order, in a band moving `mode`.
fn aim(values: [f64; 7], mode: DynamicMode) -> RunnerControls {
    let [centre, quality, threshold, ratio, attack, release, range] = values;
    RunnerControls {
        centre: Hz::new(centre),
        q: Q::clamped(quality),
        mode,
        threshold: Db::new(threshold),
        knee: Db::UNITY,
        ratio: Some(CompressionRatio::clamped(ratio)),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
        range: Db::new(range),
    }
}

impl<F: Float> Node<F> for DynamicEq<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let cells = &self.cells;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let centre = Control::declare(
            &mut ports,
            cells.centre.clone(),
            OctaveLaw,
            Svf::<F>::cutoff_range(rate),
        );
        let quality = Control::declare(
            &mut ports,
            cells.quality.clone(),
            LinearLaw,
            Svf::<F>::MIN_Q..=Svf::<F>::MAX_Q,
        );
        let threshold = Control::declare(
            &mut ports,
            cells.threshold.clone(),
            LinearLaw,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = Control::declare(
            &mut ports,
            cells.ratio.clone(),
            OctaveLaw,
            CompressionRatio::MIN..=CompressionRatio::MAX,
        );
        let attack = Control::declare(&mut ports, cells.attack.clone(), OctaveLaw, seconds.clone());
        let release = Control::declare(&mut ports, cells.release.clone(), OctaveLaw, seconds);
        let range = Control::declare(
            &mut ports,
            cells.range.clone(),
            LinearLaw,
            Db::UNITY..=RunnerControls::MAX_RANGE,
        );
        let out = ports.audio_output(self.map);
        let designed = [
            centre.value(),
            quality.value(),
            threshold.value(),
            ratio.value(),
            attack.value(),
            release.value(),
            range.value(),
        ];
        let mut eq = Runner::new(self.map.channels(), rate, Samples::new(GRID))
            .map_err(PrepareError::failed)?;
        eq.retarget_clamped(&aim(designed, self.mode));
        eq.jump_to_target();
        let latency = eq.latency();
        ports.set_latency(latency);
        let processor = DynamicEqProcessor {
            eq,
            mode: self.mode,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            key,
            centre,
            quality,
            threshold,
            ratio,
            attack,
            release,
            range,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct DynamicEqProcessor<F: Float> {
    eq: Runner<F>,
    mode: DynamicMode,
    designed: DesignedValues<7>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    centre: Control<Hz>,
    quality: Control<Q>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    range: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for DynamicEqProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.eq.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.centre.is_silent(&inputs)
                && self.quality.is_silent(&inputs)
                && self.threshold.is_silent(&inputs)
                && self.ratio.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.range.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let values = [
                        self.centre.value(),
                        self.quality.value(),
                        self.threshold.value(),
                        self.ratio.value_at(&inputs, start),
                        self.attack.value(),
                        self.release.value(),
                        self.range.value(),
                    ];
                    if self.designed.update(values) {
                        self.eq.retarget_clamped(&aim(values, self.mode));
                        // The band ramps to the new values, and can rest elsewhere.
                        self.idle.end_report();
                    }
                    if at_once {
                        // Added as the sound plays: where silence leaves it, for these knobs, but not
                        // lifted. No knob makes this band cut silence, so it starts at 0 dB.
                        self.eq.reset();
                    }
                }
                let range = cell.range;
                let signals = DynamicEqSignals {
                    centre: self.centre.modulation(&inputs, range.clone()),
                    q: self.quality.modulation(&inputs, range.clone()),
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                    range: self.range.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.eq.process(signals, key, block)
                });
            }
        }
        if quiet {
            // A band at 0 dB on silence is cleared to it when the tail has run; one that rests
            // elsewhere is at rest when the runner says so.
            let tail = if self.eq.rest().get() == 0.0 {
                self.eq.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.eq,
            Runner::is_at_rest,
            // A reset would end a glide.
            |eq| {
                if !StatefulProcessor::is_ramping(eq) {
                    eq.reset();
                }
            },
        ) {
            io.report_idle();
        }
        if !quiet {
            // The band follows the key: the first figure of the next silence counts from the end of
            // the call that states it.
            self.idle.set_tail(Tail::Unknown);
        }
    }
}
