//! What the tests share: a voice whose output says which notes sound, and the streams of an
//! instrument.

use core::num::NonZeroUsize;
use std::f64::consts::FRAC_PI_4;
use tutti_nodes_contract::rendered_every_block;

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::{first_address, midi1_ump, midi2_ump, note_number, timed};
use tutti_nodes_instrument::{
    ChannelStrip, Instrument, InstrumentControls, InstrumentVoice, VoiceChannel, VoiceOutputs,
};
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
use tutti_ump::{Group, Message, Ump, sysex7};
use tutti_units::{SampleRate, Semitones};
use tutti_voice_allocation::{
    Glide, NoteStart, NoteVoice, Patch, Strike, VoiceConfig, VoicePitch, VoiceSpec,
};

/// The frames of each block the streams are read in.
pub(crate) const BLOCK: usize = 64;

/// Three stereo outputs and five mono ones.
const PLANES: usize = 11;

/// The level control input and no signal.
pub(crate) const SHAPE: Shape = Shape::new(0, 1);

/// The gain of a channel at its initial Volume of 100 and Expression of 127 (GM2 sections
/// 3.3.4 and 3.3.6): each proportional to the square of its value, read on 14 bits with an LSB
/// of 0 out of 16383.
pub(crate) fn initial() -> f64 {
    (100.0 * 128.0 / 16383.0 * (127.0 * 128.0 / 16383.0_f64)).powi(2)
}

/// What each side of a centred channel at its initial levels gives for `keys`.
pub(crate) fn centred(keys: &[u8]) -> f64 {
    let sum: f64 = keys.iter().map(|&key| f64::from(key) / 1000.0).sum();
    sum * initial() * FRAC_PI_4.cos()
}

/// A voice that writes `(key + bend) / 1000` while its note is on and ends at once on a
/// release, so the output of a centred channel says which keys sound. A [`ChannelStrip`] places
/// it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Level {
    key: u8,
    on: bool,
    /// The frames of silence each note starts with, and those still to come of this one.
    delay: usize,
    waiting: usize,
    strip: ChannelStrip,
}

impl Level {
    /// A voice whose notes are silent for their first `delay` frames.
    pub(crate) fn delayed(delay: usize) -> Self {
        Self {
            delay,
            ..Self::default()
        }
    }
}

impl NoteVoice for Level {
    type Context = ();

    fn start(&mut self, note: &NoteStart, (): &()) {
        self.key = note.key.get();
        self.on = true;
        self.waiting = self.delay;
        self.strip.restart();
    }

    fn retarget(&mut self, pitch: VoicePitch, _: Velocity, _: ControlValue, _: Option<Glide>) {
        let key = pitch.key();
        self.key = key.get();
    }

    fn tune(&mut self, _: Semitones) {}

    fn release(&mut self, _: Velocity) {
        self.on = false;
    }

    fn damp(&mut self) {
        self.on = false;
    }

    fn level(&self) -> tutti_units::Amplitude {
        tutti_units::Amplitude::UNITY
    }
}

impl InstrumentVoice for Level {
    fn prepare(&mut self, rate: SampleRate) {
        *self = Self::delayed(self.delay);
        self.strip = ChannelStrip::new(rate);
    }

    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        (): &(),
        mut out: VoiceOutputs<'_, F>,
    ) {
        let value = if self.on {
            (f64::from(self.key) + channel.modulation.bend.get()) / 1000.0
        } else {
            0.0
        };
        let silent = self.waiting.min(out.len());
        self.waiting -= silent;
        out.main[0][silent..].fill(F::from_design(value));
        self.strip.apply(channel, &mut out);
    }

    fn is_at_rest(&self) -> bool {
        !self.on
    }
}

/// One voice for every note.
#[derive(Clone, Copy, Debug)]
pub(crate) struct One;

impl Patch for One {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        });
    }
}

pub(crate) fn rules(polyphony: usize) -> VoiceConfig {
    VoiceConfig::poly(NonZeroUsize::new(polyphony).unwrap())
}

pub(crate) fn instrument(polyphony: usize) -> Instrument<Level, One> {
    instrument_and_controls(polyphony, Level::default()).0
}

pub(crate) fn instrument_and_controls(
    polyphony: usize,
    voice: Level,
) -> (Instrument<Level, One>, InstrumentControls) {
    Instrument::new(rules(polyphony), One, voice)
}

/// A MIDI 2.0 message to the first channel of the first Group, at `frame`.
pub(crate) fn sent(frame: u64, message: ChannelVoice) -> Timed<Ump> {
    timed(frame, midi2_ump(first_address(), message))
}

/// A MIDI 1.0 Control Change of `number` to the 7-bit `value`, at `frame`.
pub(crate) fn control(frame: u64, number: u8, value: u8) -> Timed<Ump> {
    let message = channel_voice::Message::ControlChange {
        controller: ControllerNumber::new(number).unwrap(),
        value: U7::new(value).unwrap(),
    };
    timed(frame, midi1_ump(first_address(), message))
}

/// A System Real Time message of the first Group, at `frame`.
pub(crate) fn real_time(frame: u64, message: RealTime) -> Timed<Ump> {
    let message = system::Message::RealTime(message);
    timed(frame, Message::System(Group::MIN, message).into())
}

/// The SysEx7 packets of `bytes` (`F0` to `F7`), all at `frame`.
pub(crate) fn sysex(frame: u64, bytes: &[u8]) -> Vec<Timed<Ump>> {
    let message = sysex7::Message::try_from(bytes).expect("a System Exclusive message");
    let packets = message.packets(Group::MIN);
    packets.map(|packet| timed(frame, packet)).collect()
}

/// A Note On of `key` at `frame`, at half velocity.
pub(crate) fn on(frame: u64, key: u8) -> Timed<Ump> {
    let message = ChannelVoice::NoteOn {
        note: note_number(key),
        velocity: Velocity::CENTER,
        attribute: tutti_ump::midi2::Attribute::NoAttributeData,
    };
    sent(frame, message)
}

/// A Note Off of `key` at `frame`.
pub(crate) fn off(frame: u64, key: u8) -> Timed<Ump> {
    sent(frame, tutti_nodes_contract::midi::note_off(key))
}

/// The left and right streams of `instance` over `blocks` blocks of [`BLOCK`] frames, with the
/// level control input silent.
pub(crate) fn streams<F: Float>(instance: Instance<F>, blocks: usize) -> [Vec<f64>; 2] {
    let [left, right, ..] = every_stream(instance, blocks);
    [left, right]
}

/// The planes of all three outputs, as [`streams`]: left and right of the main output, of the
/// reverb send and of the chorus send.
pub(crate) fn every_stream<F: Float>(instance: Instance<F>, blocks: usize) -> [Vec<f64>; 6] {
    let mut planes = planes(instance, blocks).into_iter();
    core::array::from_fn(|_| {
        planes
            .next()
            .expect("the planes of the three stereo outputs")
    })
}

/// The five control outputs of the effect settings, as [`streams`].
pub(crate) fn setting_streams<F: Float>(instance: Instance<F>, blocks: usize) -> [Vec<f64>; 5] {
    let mut planes = planes(instance, blocks).into_iter().skip(6);
    core::array::from_fn(|_| {
        planes
            .next()
            .expect("the planes of the five control outputs")
    })
}

/// Every plane of the outputs.
fn planes<F: Float>(instance: Instance<F>, blocks: usize) -> Vec<Vec<f64>> {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); blocks];
    let rendered = rendered_every_block(instance, SHAPE, RenderConfig::default(), &script);
    let mut sides = vec![Vec::new(); PLANES];
    for planes in rendered {
        assert_eq!(
            planes.len(),
            PLANES * BLOCK,
            "three stereo and five mono outputs"
        );
        for (side, plane) in sides.iter_mut().zip(planes.as_chunks::<BLOCK>().0) {
            side.extend_from_slice(plane);
        }
    }
    sides
}

/// Panics unless every frame of `stream` is within `bound` of `want` of that frame.
pub(crate) fn assert_stream(stream: &[f64], want: impl Fn(usize) -> f64, bound: f64, what: &str) {
    for (frame, &got) in stream.iter().enumerate() {
        let want = want(frame);
        assert!(
            (got - want).abs() <= bound,
            "{what}: frame {frame}: got {got}, want {want}"
        );
    }
}

/// The frequency of `stream` in hertz, from the frames between its first and last rising zero
/// crossings, each placed between its two samples by a straight line.
pub(crate) fn frequency(stream: &[f64]) -> f64 {
    let crossings: Vec<f64> = stream
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
        .map(|(n, pair)| n as f64 + pair[0] / (pair[0] - pair[1]))
        .collect();
    let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
    (crossings.len() - 1) as f64 / (last - first) * f64::from(RenderConfig::default().sample_rate())
}
