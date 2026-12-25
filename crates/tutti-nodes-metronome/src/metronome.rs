//! The metronome node.

use crate::beats::clicks;
use crate::count_in::CountIn;
use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Offset, Ramp};
use tutti_dsp_synthesis::{Click, ClickControls};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, Published, SyncedTransport};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Db, Frame, Losses, Samples, Tail};

/// The frames between two reads of the level, and the frames it takes to reach a new one.
const GRID: usize = 16;

/// The cells an app writes to move a [`Metronome`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct MetronomeControls {
    /// The gain of the clicks, within [`MetronomeControls::MIN`] and [`MetronomeControls::MAX`];
    /// [`Db::FLOOR`] is silence.
    pub level: Param<Db>,
    /// The count-in before the transport's play start, `None` for none: publishing `None` calls
    /// one off.
    pub count_in: Publisher<Option<CountIn>>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

impl MetronomeControls {
    /// The lowest level: silence.
    pub const MIN: Db = Db::FLOOR;

    /// The highest level.
    pub const MAX: Db = Db::new(60.0);
}

/// A metronome over tutti-dsp-synthesis's `Click`: mono audio with a click that starts on the frame
/// of each beat of a published transport's meter, an accent on the first beat of each bar.
///
/// The frames of the beats are the transport's (`Transport::next_grid_frame` of the beat length of
/// the signature in force), asked at the frame each sample comes out at (`Io::output_frame`), so a
/// change of tempo or of meter, a loop wrap and a seek move the clicks with the song. A stopped
/// transport gives none but a [`CountIn`]'s; a click that is sounding rings to its end. A node
/// first called part way through a click, past frame 0, gives the rest of it, as one that had
/// been running does.
///
/// # Ports
///
/// 1. audio input 0: the level control input, mono, an offset in decibels added to the cell;
/// 2. audio output 0: the clicks, mono.
///
/// The level is read at every frame that is a multiple of 16, counted from frame 0 of the graph's
/// outputs, and reaches a new value in 16 frames.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once the transport has been stopped with no count-in to come, and the
/// level's input silent, for the length of a click, and a publication of the transport or of the
/// count-in, or a queued change of the transport, wakes it (`Processor::wakes`). While the transport plays it never reports.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](MetronomeControls::transport_losses) and not followed. While it is, the node gives no clicks, those of a
/// count-in included, and a click that is sounding rings to its end: no click is better than one off the beat.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](MetronomeControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_metronome::tutti_timeline::Transport;
/// use tutti_nodes_metronome::{ClickControls, Metronome, Publisher};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Bpm, SampleRate, Samples, Seconds};
///
/// let transport = Publisher::new(Transport::new(
///     TempoMap::constant(Bpm::new(90.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// ));
/// let clicks = ClickControls {
///     length: Seconds::new(0.05),
///     ..ClickControls::DEFAULT
/// };
/// let (metronome, _controls) = Metronome::<f32>::new(&transport);
/// let mut metronome = metronome.with_clicks(clicks);
/// let (declaration, _processor) = prepare_alone(&mut metronome, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Metronome<F> {
    transport: Publisher<Transport>,
    clicks: ClickControls,
    level: Param<Db>,
    count_in: Publisher<Option<CountIn>>,
    transport_losses: SharedCounter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Metronome<F> {
    /// A metronome on the beats of `transport`, with the dsp's clicks
    /// (`ClickControls::DEFAULT`) at 0 dB, and the cells that move it.
    #[must_use]
    pub fn new(transport: &Publisher<Transport>) -> (Self, MetronomeControls) {
        let controls = MetronomeControls {
            level: Param::new(Db::new(0.0)),
            count_in: Publisher::new(None),
            transport_losses: SharedCounter::new(),
        };
        let node = Self {
            transport: transport.clone(),
            clicks: ClickControls::DEFAULT,
            level: controls.level.clone(),
            count_in: controls.count_in.clone(),
            transport_losses: controls.transport_losses.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The metronome with the tones and lengths of `clicks`.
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
            Offset::Linear,
            MetronomeControls::MIN..=MetronomeControls::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let click = Click::new(cx.config().sample_rate(), self.clicks);
        let mut idle = Idle::new(Tail::None);
        idle.set_tail(click.tail());
        let designed = level.value();
        let processor = MetronomeProcessor {
            click,
            transport: SyncedTransport::new(&self.transport, self.transport_losses.clone(), cx)
                .map_err(PrepareError::failed)?,
            count_in: Published::new(&self.count_in, cx),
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
    count_in: Published<Option<CountIn>>,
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
        let count_in = self.count_in.read(|count_in| *count_in);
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
        if self.idle.rest(quiet, frames, || click.reset()) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.count_in.written()
    }
}
