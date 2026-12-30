//! Instruments over sample files of constants and ramps, and the rig that plays them.

use core::num::NonZeroUsize;
use std::f64::consts::FRAC_PI_4;
use std::io::Cursor;
use std::sync::Arc;

use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::tutti_rt_notify::Notifiers;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, BackgroundWork, Due, EventInput, Node,
    OutputFrame, RenderConfig, WorkContext, WorkError,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_contract::midi::{first_address, midi1_ump, midi2_ump, note_number, timed};
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzConfig, SfzControls, SfzNode};
use tutti_param::Param;
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, SourceNumber, Text};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::midi1::{channel_voice, system};
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_ump::{Address, Group, Message, Ump, sysex7};
use tutti_units::{Frame, Normalized, Samples};

pub(crate) const RATE: u32 = 48_000;

/// The sample of a control input at a frame of a run.
pub(crate) type Signal = fn(usize) -> f64;

/// Long enough that no test reaches the end of a sample.
pub(crate) const LENGTH: usize = 96_000;

/// A WAV file of 32-bit float frames at [`RATE`], mono.
pub(crate) fn wav(frames: impl ExactSizeIterator<Item = f32>) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
    }
    let mut body = b"WAVE".to_vec();
    let mut fmt = Vec::new();
    for half in [3_u16, 1] {
        fmt.extend_from_slice(&half.to_le_bytes());
    }
    fmt.extend_from_slice(&RATE.to_le_bytes());
    fmt.extend_from_slice(&(RATE * 4).to_le_bytes());
    for half in [4_u16, 32] {
        fmt.extend_from_slice(&half.to_le_bytes());
    }
    chunk(&mut body, b"fmt ", &fmt);
    let data: Vec<u8> = frames.flat_map(f32::to_le_bytes).collect();
    chunk(&mut body, b"data", &data);
    let mut file = Vec::new();
    chunk(&mut file, b"RIFF", &body);
    file
}

/// The sample files the tests name: `cN.wav` is `N` tenths all through, and `ramp.wav` has
/// frame `i` at `i / 100000`.
pub(crate) struct Files;

#[derive(Debug, thiserror::Error)]
#[error("no such file")]
pub(crate) struct NoFile;

impl SampleSource for Files {
    type Reader<'a> = Cursor<Vec<u8>>;
    type Error = NoFile;

    fn open(&self, path: &Text) -> Result<Cursor<Vec<u8>>, NoFile> {
        let path = path.as_bytes();
        if path == b"ramp.wav" {
            return Ok(Cursor::new(wav((0..LENGTH).map(|i| i as f32 / 100_000.0))));
        }
        match path {
            [b'c', tenths @ b'0'..=b'9', b'.', b'w', b'a', b'v'] => {
                let value = f32::from(tenths - b'0') / 10.0;
                Ok(Cursor::new(wav((0..LENGTH).map(|_| value))))
            }
            _ => Err(NoFile),
        }
    }
}

pub(crate) fn loaded<F: tutti_buffers::Float>(text: &str) -> Arc<LoadedSfz<F>> {
    let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
        .expect("a text that parses");
    let loaded = LoadSfz::new(sfz, Files).run().expect("an instrument");
    assert_eq!(loaded.bank().skipped(), [], "{text}");
    loaded
}

/// What one channel of the node's output is for a voice of a mono sample of `value` at
/// `amp_veltrack=0`: CC 7 at 100 multiplies by its square, and `pan_law=mma` puts the centre
/// at a quarter of a turn's cosine.
pub(crate) fn level(value: f64) -> f64 {
    value * (100.0_f64 / 127.0).powi(2) * FRAC_PI_4.cos()
}

pub(crate) fn config(voices: usize) -> SfzConfig {
    SfzConfig {
        voices: NonZeroUsize::new(voices).expect("some voices"),
        ..SfzConfig::default()
    }
}

/// The cell of the instrument's own controller `number`.
#[track_caller]
pub(crate) fn knob(controls: &SfzControls<f64>, number: u16) -> Param<Normalized> {
    let number = SourceNumber::new(number);
    controls
        .controllers
        .find_by_number(number)
        .expect("a controller of the file")
}

/// A node, its controls and the frame it has rendered to.
pub(crate) struct Rig {
    pub(crate) rig: NodeRig<f64>,
    events: EventInput,
    /// The outputs and after them the sends.
    outputs: Vec<AudioOutput>,
    level: AudioInput,
    /// The level input's offset in decibels at each frame of a run; the input is marked silent
    /// without it.
    pub(crate) offset: Option<fn(usize) -> f64>,
    /// The signal at each control input of an own controller, at each frame of a run; an input
    /// without one is marked silent.
    pub(crate) signals: Vec<(AudioInput, Option<Signal>)>,
    frame: u64,
    pub(crate) controls: SfzControls<f64>,
    /// The node's work, which [`serve`](Rig::serve) runs as a graph would.
    work: Option<Box<dyn BackgroundWork>>,
}

impl Rig {
    pub(crate) fn new(text: &str, config: SfzConfig) -> Self {
        let (node, controls) = SfzNode::new(loaded::<f64>(text), config);
        Self::from_node(node, controls)
    }

    pub(crate) fn from_node(mut node: SfzNode<f64>, controls: SfzControls<f64>) -> Self {
        Self::over(&mut node, controls)
    }

    pub(crate) fn over(node: &mut SfzNode<f64>, controls: SfzControls<f64>) -> Self {
        let rig = NodeRig::prepare(node, RenderConfig::default()).expect("the node prepares");
        let declaration = rig.declaration();
        let [events] = declaration.event_inputs().indices().expect("one input");
        let mut inputs = declaration.audio_inputs().iter().map(|(port, _)| port);
        let level = inputs.next().expect("the level's input");
        let signals = inputs.map(|port| (port, None)).collect();
        let outputs = declaration
            .audio_outputs()
            .iter()
            .map(|(port, _)| port)
            .collect();
        Self {
            rig,
            events,
            outputs,
            level,
            offset: None,
            signals,
            frame: 0,
            controls,
            work: node.take_work(),
        }
    }

    /// The left output of the next `frames` frames in blocks of `block`, given `events`, whose
    /// frames count from the first of the run. Both sides of the first output must be equal.
    pub(crate) fn play_in(
        &mut self,
        block: usize,
        frames: usize,
        events: &[Timed<Ump>],
    ) -> Vec<f64> {
        let mut buses = self.buses_in(block, frames, events);
        let [left, right] = buses.swap_remove(0);
        for (at, (l, r)) in left.iter().zip(&right).enumerate() {
            assert!((l - r).abs() < 1e-12, "{l} and {r} at frame {at}");
        }
        left
    }

    /// Both sides of every output and send, as [`play_in`](Self::play_in) plays them. Every
    /// block is rendered under `allocates_nothing`, and a block of which the node says nothing
    /// sounds must be zeros.
    pub(crate) fn buses_in(
        &mut self,
        block: usize,
        frames: usize,
        events: &[Timed<Ump>],
    ) -> Vec<[Vec<f64>; 2]> {
        let mut out = vec![[Vec::new(), Vec::new()]; self.outputs.len()];
        let start = self.frame;
        let mut from = 0;
        while from < frames {
            let length = block.min(frames - from);
            let slots = self.rig.event_input_mut(self.events);
            slots.clear();
            let mut slots = slots.events_mut(Samples::new(length));
            for event in events {
                let at = event.offset.get();
                if (from..from + length).contains(&at) {
                    slots
                        .push(Timed {
                            offset: Samples::new(at - from),
                            value: event.value,
                        })
                        .expect("room for the block's events");
                }
            }
            match self.offset {
                Some(offset) => {
                    let mut planes = self.rig.audio_input_mut(self.level);
                    for (k, sample) in planes.plane_mut(0)[..length].iter_mut().enumerate() {
                        *sample = offset(from + k);
                    }
                }
                None => self.rig.silence_audio_input(self.level),
            }
            for &(port, signal) in &self.signals {
                match signal {
                    Some(signal) => {
                        let mut planes = self.rig.audio_input_mut(port);
                        for (k, sample) in planes.plane_mut(0)[..length].iter_mut().enumerate() {
                            *sample = signal(from + k);
                        }
                    }
                    None => self.rig.silence_audio_input(port),
                }
            }
            let output = OutputFrame::new(
                Frame::new(start + from as u64),
                Alignment::new(Samples::ZERO),
                Arrival::new(Samples::ZERO),
            );
            let rig = &mut self.rig;
            allocates_nothing(|| rig.run(Samples::new(length), output)).expect("a block");
            for (out, &port) in out.iter_mut().zip(&self.outputs) {
                let planes = self.rig.audio_output(port);
                for (side, out) in out.iter_mut().enumerate() {
                    let plane = &planes.plane(side)[..length];
                    if self.rig.audio_output_is_silent(port) {
                        assert!(plane.iter().all(|&y| y == 0.0), "silent and not zeros");
                    }
                    out.extend_from_slice(plane);
                }
            }
            from += length;
        }
        self.frame += frames as u64;
        out
    }

    /// Runs the node's work until it has nothing to do at once.
    pub(crate) fn serve(&mut self) {
        let work = self.work.as_mut().expect("a node rendered live has a work");
        let failures = serve(work.as_mut());
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// Has the rig skip the node where the graph would.
    pub(crate) fn honour_idle(&mut self) {
        self.rig.honour_idle(true);
    }

    pub(crate) fn buses(&mut self, frames: usize, events: &[Timed<Ump>]) -> Vec<[Vec<f64>; 2]> {
        self.buses_in(256, frames, events)
    }

    /// Has the next block start at output frame `frame`, as after a latency change.
    pub(crate) fn jump_to(&mut self, frame: u64) {
        self.frame = frame;
    }

    pub(crate) fn play(&mut self, frames: usize, events: &[Timed<Ump>]) -> Vec<f64> {
        self.play_in(256, frames, events)
    }
}

/// Steps `work` for as long as it asks to be at once, and returns what failed.
pub(crate) fn serve(work: &mut dyn BackgroundWork) -> Vec<WorkError> {
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, _listener) = notifiers.notifier();
    let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    let mut failures = Vec::new();
    for _ in 0..1_000 {
        if !matches!(work.due(&mut cx), Due::Now { .. }) {
            return failures;
        }
        if let Err(error) = work.step(&mut cx) {
            failures.push(error);
        }
    }
    panic!("the work did not come to rest");
}

#[track_caller]
pub(crate) fn near(value: f64, wanted: f64) {
    assert!((value - wanted).abs() < 1e-6, "{value} for {wanted}");
}

fn address(channel: u8) -> Address {
    Address {
        group: Group::MIN,
        channel: MidiChannel::new(channel).expect("a channel"),
    }
}

/// A MIDI 2.0 Channel Voice message on the first channel.
pub(crate) fn voice(frame: u64, message: ChannelVoice) -> Timed<Ump> {
    timed(frame, midi2_ump(address(0), message))
}

/// A MIDI 2.0 Note On on the first channel, at `velocity` of 127.
pub(crate) fn on(frame: u64, key: u8) -> Timed<Ump> {
    on_channel(frame, 0, key)
}

pub(crate) fn on_channel(frame: u64, channel: u8, key: u8) -> Timed<Ump> {
    let message = ChannelVoice::NoteOn {
        note: note_number(key),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    };
    timed(frame, midi2_ump(address(channel), message))
}

/// A MIDI 1.0 Note On on the first channel at `velocity`.
pub(crate) fn struck(frame: u64, key: u8, velocity: u8) -> Timed<Ump> {
    midi1(
        frame,
        channel_voice::Message::NoteOn {
            note: note_number(key),
            velocity: U7::new(velocity).expect("seven bits"),
        },
    )
}

pub(crate) fn off(frame: u64, key: u8) -> Timed<Ump> {
    let message = tutti_nodes_contract::midi::note_off(key);
    timed(frame, midi2_ump(first_address(), message))
}

pub(crate) fn off_channel(channel: u8, key: u8) -> Timed<Ump> {
    let message = tutti_nodes_contract::midi::note_off(key);
    timed(0, midi2_ump(address(channel), message))
}

/// A MIDI 1.0 Control Change on `channel`, at frame 0.
pub(crate) fn on_channel_control(channel: u8, number: u8, value: u8) -> Timed<Ump> {
    let message = channel_voice::Message::ControlChange {
        controller: ControllerNumber::new(number).expect("a controller"),
        value: U7::new(value).expect("seven bits"),
    };
    timed(0, midi1_ump(address(channel), message))
}

/// A MIDI 1.0 message on the first channel.
pub(crate) fn midi1(frame: u64, message: channel_voice::Message) -> Timed<Ump> {
    timed(frame, midi1_ump(first_address(), message))
}

pub(crate) fn control(frame: u64, number: u8, value: u8) -> Timed<Ump> {
    midi1(
        frame,
        channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(number).expect("a controller"),
            value: U7::new(value).expect("seven bits"),
        },
    )
}

/// The SysEx7 packets of `bytes`, all at `frame`.
pub(crate) fn system_reset(frame: u64) -> Timed<Ump> {
    let reset = system::Message::RealTime(system::RealTime::Reset);
    timed(frame, Message::System(Group::MIN, reset).into())
}

pub(crate) fn sysex(frame: u64, bytes: &[u8]) -> Vec<Timed<Ump>> {
    let message = sysex7::Message::try_from(bytes).expect("a System Exclusive message");
    let packets = message.packets(Group::MIN);
    packets.map(|packet| timed(frame, packet)).collect()
}
