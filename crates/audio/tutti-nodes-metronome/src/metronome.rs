//! The metronome node.

use crate::beats::beats;
use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Offset, Ramp};
use tutti_dsp_synthesis::{Click, ClickControls};
use tutti_graph_node::{
    AudioOutput, Cells, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, Published};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Db, Frame, Samples, Tail};

/// The frames between two reads of the level, and the frames it takes to reach a new one.
const GRID: usize = 16;

/// The cells an app writes to move a [`Metronome`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct MetronomeControls {
    /// The gain of the clicks, within [`MetronomeControls::MIN`] and [`MetronomeControls::MAX`];
    /// [`Db::FLOOR`] is silence.
    pub level: Param<Db>,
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
/// transport gives none; a click that is sounding rings to its end. A node first called past frame
/// 0 starts with the next beat.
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
/// The latency is none. The node reports idle once the transport has been stopped, and the level's
/// input silent, for the length of a click, and a publication wakes it
/// (`Processor::wakes`). While the transport plays it never reports.
///
/// # Example
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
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
/// let (declaration, _processor) = metronome.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Metronome<F> {
    transport: Publisher<Transport>,
    clicks: ClickControls,
    level: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Metronome<F> {
    /// A metronome on the beats of `transport`, with the dsp's clicks
    /// (`ClickControls::DEFAULT`) at 0 dB, and the cells that move it.
    #[must_use]
    pub fn new(transport: &Publisher<Transport>) -> (Self, MetronomeControls) {
        let controls = MetronomeControls {
            level: Param::new(Db::new(0.0)),
        };
        let node = Self {
            transport: transport.clone(),
            clicks: ClickControls::DEFAULT,
            level: controls.level.clone(),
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let level = Control::declare(
            &mut ports,
            self.level.clone(),
            Offset::Linear,
            MetronomeControls::MIN..=MetronomeControls::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let click = Click::new(config.sample_rate(), self.clicks);
        let mut idle = Idle::new(Tail::None);
        idle.set_tail(click.tail());
        let designed = level.value();
        let processor = MetronomeProcessor {
            click,
            transport: Published::new(self.transport.reader()),
            ramp: Ramp::new(amplitude(designed)),
            designed: DesignedValues::new([designed]),
            idle,
            level,
            out,
        };
        Ok(ports.finish(processor))
    }

    fn collect(&self, cells: &mut Cells<'_>) {
        cells.add(&self.transport);
    }
}

struct MetronomeProcessor {
    click: Click,
    transport: Published<Transport>,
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
        let mut playing = false;
        let (inputs, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.out);
        let out = &mut output.plane_mut(0)[..frames.get()];
        // The clicks first, each begun on the frame of its beat, then the level over them.
        let mut written = 0;
        let click = &mut self.click;
        self.transport.read(|transport| {
            playing = matches!(transport.playback(), Playback::Playing { .. });
            let end = Frame::new(first.get() + frames.get() as u64);
            beats(transport, first, end, |frame, kind| {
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
        let quiet = !playing && self.level.is_silent(&inputs);
        let click = &mut self.click;
        if self.idle.rest(quiet, frames, || click.reset()) {
            io.report_idle();
        }
    }

    fn wakes(&mut self) -> bool {
        self.transport.written()
    }
}
