//! The metronome node.

use crate::beats::clicks;
use crate::count_in::CountIn;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_synthesis::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_synthesis::{Click, ClickControls};
use tutti_graph_controls::{
    Control, DesignedValues, Grid, LinearLaw, Ports, PublishedValueReader, Setting,
};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::{SyncedTransport, TransportReadings, TransportSource};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Db, Frame, Latency, Losses, Samples, Tail};

/// The frames between two reads of the level, and the frames it takes to reach a new one.
const GRID: usize = 16;

/// The controls of a [`Metronome`]: its level, its count-in and what it reports.
///
/// Keep it when the node goes into the graph. Clones are the same controls.
#[derive(Clone, Debug, Controls)]
pub struct MetronomeControls {
    /// The level of the clicks in decibels, from [`MIN`](Self::MIN) to [`MAX`](Self::MAX).
    ///
    /// 0 dB plays the clicks as [`ClickControls`] sets them.
    pub level: Param<Db>,
    /// The count-in before the song. Set `Some` to count, and `None` to call it off. See
    /// [`CountIn`].
    #[controls(skip)]
    pub count_in: Setting<Option<CountIn>>,
    /// What the node reports about following the transport. See
    /// [Falling behind the transport](Metronome#falling-behind-the-transport).
    #[controls(skip)]
    pub readings: TransportReadings,
}

impl MetronomeControls {
    /// The lowest level, -144 dB: exact silence.
    pub const MIN: Db = Db::FLOOR;

    /// The highest level, +60 dB.
    pub const MAX: Db = Db::new(60.0);
}

/// A metronome: a click on every beat while the song plays, louder on the first beat of each bar.
///
/// A beat is the meter's, so a bar of 7/8 has seven clicks an eighth note apart. When the tempo or
/// meter changes, or the song loops or jumps, the clicks move with it. A click that is sounding
/// when the transport stops plays to its end. A metronome added in the middle of a click plays the
/// rest of it.
///
/// A stopped transport gives no clicks, except those of a [`CountIn`].
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the level control input, mono: decibels to add to the level |
/// | audio output 0 | the clicks, mono |
///
/// # Changing the level
///
/// Store a value in [`MetronomeControls::level`] from any thread. A signal wired to the control
/// input is added to it. The node looks at both every 16 frames, counted from the first frame the
/// graph plays, and reaches a new level in 16 frames.
///
/// # Latency, tail and idle
///
/// The node adds no latency. It rests once the transport has been stopped for the length of a
/// click, with no count-in coming and nothing on the control input. A published transport or
/// count-in wakes it. While the transport plays it does not rest.
///
/// # Falling behind the transport
///
/// A transport must count frames at the graph's sample rate. Adding the node fails with
/// [`TransportRateError`](crate::TransportRateError) otherwise. A transport published later at
/// another rate is not followed: it is counted in
/// [`transport_losses`](TransportReadings::transport_losses), and until a good one arrives there
/// are no clicks. No click is better than one off the beat.
///
/// A change queued on the transport ([`Transport::next_change`]) is followed on its frame. If it
/// is published after the node has passed that frame, it takes effect from the next one and is
/// counted as lost, and a beat in between is not clicked. So give
/// [`Machine::command`](tutti_timeline::Machine::command) a frame the graph has not rendered yet.
///
/// # Examples
///
/// A bar counted in, then the song. Each beat is half a second at 120 BPM, and the count's first
/// click and the song's first are the loud ones. The node runs alone here, without a graph:
///
/// ```
/// use core::num::NonZeroU32;
/// use tutti_nodes_metronome::tutti_timeline::{At, Command, Transport};
/// use tutti_nodes_metronome::{CountIn, Metronome, TransportPublisher};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
///
/// let stopped = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(), // 4/4
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// );
/// let mut transport = TransportPublisher::new(stopped.clone());
/// let (mut metronome, controls) = Metronome::<f32>::new(&transport);
///
/// // Count one bar in, and start the song when it ends.
/// let bars = NonZeroU32::MIN;
/// let play_at = Frame::new(CountIn::length(&stopped, bars).unwrap().get() as u64);
/// controls.count_in.set(Some(CountIn { play_at, bars }));
/// transport.command(Command::Play { at: At::Frame(play_at) }, Frame::ZERO)?;
///
/// let mut rig = NodeRig::prepare(&mut metronome, RenderConfig::default())?;
/// let [_level] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut heard = Vec::new();
/// for block in 0..250u64 {
/// #     let start = OutputFrame::new(Frame::new(block * 480), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(480), start)?;
///     heard.extend_from_slice(&rig.audio_output(out).plane(0)[..480]);
/// }
///
/// // The peak of the click that starts on beat `n`.
/// let click = |n: usize| {
///     heard[n * 24_000..][..1_440].iter().fold(0.0f32, |p, x| p.max(x.abs()))
/// };
/// for (n, loudness) in [(0, 1.0), (1, 0.7), (2, 0.7), (3, 0.7), (4, 1.0)] {
///     assert!((click(n) - loudness).abs() < 0.01, "beat {n}");
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Metronome<F> {
    transport: TransportSource,
    clicks: ClickControls,
    level: Param<Db>,
    count_in: Setting<Option<CountIn>>,
    transport_losses: SharedCounterWriter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Metronome<F> {
    /// Creates a metronome that follows `transport`, and its controls.
    ///
    /// The clicks are [`ClickControls::DEFAULT`](crate::ClickControls::DEFAULT) at 0 dB.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_metronome::tutti_timeline::Transport;
    /// use tutti_nodes_metronome::{Metronome, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Bpm, Db, SampleRate, Samples};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(90.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (_node, controls) = Metronome::<f32>::new(&transport);
    /// assert_eq!(controls.level.load(), Db::new(0.0));
    /// controls.level.store(Db::new(-12.0)); // quieter
    /// ```
    #[must_use]
    pub fn new(transport: impl Into<TransportSource>) -> (Self, MetronomeControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = MetronomeControls {
            level: Param::new(Db::new(0.0)),
            count_in: Setting::new(None),
            readings,
        };
        let node = Self {
            transport: transport.into(),
            clicks: ClickControls::DEFAULT,
            level: controls.level.clone(),
            count_in: controls.count_in.clone(),
            transport_losses,
            float: PhantomData,
        };
        (node, controls)
    }

    /// Sets the pitch, loudness and length of the two clicks.
    ///
    /// # Examples
    ///
    /// A longer, lower pair:
    ///
    /// ```
    /// use tutti_nodes_metronome::tutti_timeline::Transport;
    /// use tutti_nodes_metronome::{ClickControls, Metronome, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Bpm, SampleRate, Samples, Seconds};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(90.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let clicks = ClickControls { length: Seconds::new(0.05), ..ClickControls::DEFAULT };
    /// let node = Metronome::<f32>::new(&transport).0.with_clicks(clicks);
    /// ```
    #[must_use]
    pub fn with_clicks(mut self, clicks: ClickControls) -> Self {
        self.clicks = clicks;
        self
    }
}

/// The gain of a level in decibels.
fn amplitude(db: f64) -> f64 {
    if db <= Db::FLOOR.get() {
        0.0
    } else {
        Db::new(db).to_amplitude().get()
    }
}

impl<F: Float> Node<F> for Metronome<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let level = Control::declare(
            &mut ports,
            self.level.clone(),
            LinearLaw,
            MetronomeControls::MIN..=MetronomeControls::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let click = Click::new(cx.config().sample_rate(), self.clicks);
        let mut idle = Idle::new(Latency::ZERO, Tail::None);
        idle.set_tail(click.tail(Idle::FLOOR));
        let designed = level.value();
        let processor = MetronomeProcessor {
            click,
            transport: SyncedTransport::new(&self.transport, self.transport_losses.clone(), cx)
                .map_err(PrepareError::failed)?,
            count_in: self.count_in.reader(cx),
            length: self
                .clicks
                .length
                .to_samples_ceil(cx.config().sample_rate()),
            ramp: Ramp::new(amplitude(designed)),
            designed: DesignedValues::new([designed]),
            idle,
            level,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct MetronomeProcessor {
    click: Click,
    transport: SyncedTransport,
    count_in: PublishedValueReader<Option<CountIn>>,
    /// The frames of a click.
    length: Samples,
    ramp: Ramp<f64>,
    designed: DesignedValues<1>,
    idle: Idle,
    level: Control<Db>,
    out: AudioOutput,
}

impl MetronomeProcessor {
    fn aim(&mut self, level: f64) {
        if self.designed.update([level]) {
            self.ramp.retarget_in(amplitude(level), Samples::new(GRID));
        }
    }
}

impl<F: Float> Processor<F> for MetronomeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its level at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.idle.start_block(first, frames);
        if adding {
            self.aim(self.level.value());
            self.ramp.jump_to_target();
        }
        // Whether a click may still come.
        let mut coming = false;
        let count_in = self.count_in.read(first, |count_in| *count_in);
        let length = self.length.get() as u64;
        let (inputs, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.out);
        let out = &mut output.plane_mut(0)[..frames.get()];
        // The clicks first, each begun on the frame of its beat, then the level over them.
        let mut written = 0;
        let click = &mut self.click;
        let end = first + frames;
        self.transport.read(first..end, |transport| {
            // With no transport to follow there are no beats, of a count-in either: a click that
            // is sounding rings to its end.
            let Some(transport) = transport else {
                return;
            };
            // One given in this block sounds past its end, also where the transport stops in it.
            let plays = |now: &Transport| matches!(now.playback(), Playback::Playing { .. });
            coming = transport.spans(first..end).any(|(_, now)| plays(now))
                || plays(transport.at(end))
                || count_in.is_some_and(|count_in| count_in.play_at > first);
            if adding {
                // The click still sounding here, if one is: the last to start within its length.
                let since = Frame::new(first.get().saturating_sub(length));
                let mut last = None;
                clicks(transport, count_in, since, first, |frame, kind| {
                    last = Some((frame, kind));
                });
                if let Some((frame, kind)) = last {
                    click.trigger(kind);
                    // The frames it has sounded, written here and then over.
                    let mut past = (first.get() - frame.get()) as usize;
                    while past > 0 {
                        let step = past.min(out.len());
                        click.process(&mut out[..step]);
                        past -= step;
                    }
                }
            }
            clicks(transport, count_in, first, end, |frame, kind| {
                let at = (frame.get() - first.get()) as usize;
                click.process(&mut out[written..at]);
                click.trigger(kind);
                written = at;
            });
        });
        click.process(&mut out[written..]);
        for cell in Grid::new(GRID).cells(first, frames) {
            if cell.on_grid {
                self.aim(self.level.value_at(&inputs, cell.range.start));
            }
            let gain = self.ramp.block(Samples::new(cell.range.len()));
            for (frame, y) in out[cell.range].iter_mut().enumerate() {
                *y *= F::from_design(gain.value_at(frame));
            }
        }
        let quiet = !coming && self.level.is_silent(&inputs);
        let click = &mut self.click;
        if self.idle.rest(quiet, frames, || {
            // A reset would end a glide.
            if !StatefulProcessor::is_ramping(click) {
                click.reset();
            }
        }) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.count_in.has_new_value()
    }
}
