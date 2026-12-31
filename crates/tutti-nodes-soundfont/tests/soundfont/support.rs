//! Banks built in code, and the streams of an instrument that plays one.
//!
//! The samples are two constants, the first at half of full scale and the second at a quarter,
//! and a sine of 480 Hz at its root key, 60, so that a plane reads which sample, at what gain,
//! and at what pitch.

use std::f64::consts::PI;
use std::sync::Arc;
use tutti_nodes_contract::rendered_every_block;

use tutti_events::Timed;
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::tutti_rt_notify::Notifiers;
use tutti_graph_node::{BackgroundWork, Due, RenderConfig, WorkContext, WorkError};
use tutti_nodes_contract::midi::{first_address, midi1_ump, midi2_ump, timed};
use tutti_nodes_soundfont::{SoundFontConfig, SoundFontInstrument, soundfont_instrument};
use tutti_soundfont::{Bank, BankLoader};
use tutti_soundfont_file_testing as testing;
use tutti_soundfont_file_testing::{Generator, Preset, Sample, Zone, amount, instrument, sample};
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Group, Ump, sysex7};
use tutti_units::Frame;
use tutti_voice_allocation::VoiceConfig;

pub(crate) const BLOCK: usize = 64;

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

/// The level control input and no signal.
pub(crate) const SHAPE: Shape = Shape::new(0, 1);

pub(crate) const ATTACK_VOL: u16 = 34;
pub(crate) const DECAY_VOL: u16 = 36;
pub(crate) const SUSTAIN_VOL: u16 = 37;
pub(crate) const RELEASE_VOL: u16 = 38;
pub(crate) const PAN: u16 = 17;
pub(crate) const CHORUS: u16 = 15;
pub(crate) const REVERB: u16 = 16;
pub(crate) const MODES: u16 = 54;
pub(crate) const EXCLUSIVE_CLASS: u16 = 57;

/// The samples of [`Bank`]s here: half of full scale, a quarter, and the sine.
pub(crate) const HALF: i16 = 0;
pub(crate) const QUARTER: i16 = 1;
pub(crate) const SINE: i16 = 2;

/// An instrument zone over `keys`, sounding the sample `of` from its first frame, looped, with
/// its volume envelope out of the way, and `more` besides.
pub(crate) fn zone(keys: (u8, u8), of: i16, more: &[Generator]) -> Zone {
    // Delay, attack and hold, of -32768, which is no time.
    let instant = [33, 34, 35].map(|generator| amount(generator, -32_768));
    let mut generators = vec![testing::keys(keys.0, keys.1)];
    generators.extend(instant);
    generators.push(amount(MODES, 1));
    generators.extend_from_slice(more);
    generators.push(sample(of));
    testing::zone(generators)
}

/// A preset of `bank` and `number` that plays the instrument `of`.
pub(crate) fn preset(bank: u16, number: u16, of: i16) -> Preset {
    Preset {
        name: "preset",
        bank,
        number,
        zones: vec![testing::zone([instrument(of)])],
        ..Preset::default()
    }
}

/// A file of `presets` over `instruments`, each a list of zones.
pub(crate) fn file(presets: Vec<Preset>, instruments: Vec<Vec<Zone>>) -> testing::Bank {
    let constant = |value: i16| vec![value; 100];
    let sine: Vec<i16> = (0..1000)
        .map(|at| (16_000.0 * (2.0 * PI * at as f64 / 100.0).sin()).round() as i16)
        .collect();
    let blocks = [constant(16_384), constant(8_192), sine];
    let mut points = Vec::new();
    let mut headers = Vec::new();
    for block in blocks {
        let start = u32::try_from(points.len()).unwrap();
        let length = u32::try_from(block.len()).unwrap();
        headers.push(Sample {
            points: [
                start,
                start + length,
                start + length / 10,
                start + length * 9 / 10,
            ],
            rate: 48_000,
            ..Sample::default()
        });
        points.extend(block);
        // The zeros the specification has after each sample.
        points.extend([0; 46]);
    }
    testing::Bank {
        smpl: Some(
            points
                .iter()
                .flat_map(|point| point.to_le_bytes())
                .collect(),
        ),
        presets,
        instruments: instruments
            .into_iter()
            .map(|zones| testing::Instrument {
                name: "instrument",
                zones,
            })
            .collect(),
        samples: headers,
        ..testing::Bank::default()
    }
}

pub(crate) fn load(file: &testing::Bank) -> Arc<Bank> {
    let bank = BankLoader::new(file.bytes()).run();
    Arc::new(bank.expect("a bank the test built"))
}

/// A bank of one preset, bank 0 program 0, of these zones.
pub(crate) fn one(zones: Vec<Zone>) -> Arc<Bank> {
    load(&file(vec![preset(0, 0, 0)], vec![zones]))
}

pub(crate) fn rules() -> VoiceConfig {
    VoiceConfig::poly(8.try_into().unwrap())
}

pub(crate) fn node(bank: Arc<Bank>) -> SoundFontInstrument {
    soundfont_instrument(config(rules()), bank).0
}

/// The settings with `voices` in them.
pub(crate) fn config(voices: VoiceConfig) -> SoundFontConfig {
    SoundFontConfig {
        voices,
        ..SoundFontConfig::default()
    }
}

fn address(channel: u8) -> Address {
    Address::from(MidiChannel::new(channel).unwrap())
}

/// A MIDI 2.0 message to `channel`, at `frame`.
pub(crate) fn sent_on(frame: u64, channel: u8, message: ChannelVoice) -> Timed<Ump> {
    timed(frame, midi2_ump(address(channel), message))
}

pub(crate) fn sent(frame: u64, message: ChannelVoice) -> Timed<Ump> {
    timed(frame, midi2_ump(first_address(), message))
}

/// A Note On of `key` at `velocity` of 127, to the first channel.
pub(crate) fn on(frame: u64, key: u8, velocity: u8) -> Timed<Ump> {
    on_to(frame, 0, key, velocity)
}

pub(crate) fn on_to(frame: u64, channel: u8, key: u8, velocity: u8) -> Timed<Ump> {
    let velocity = u16::from(velocity) << 9 | u16::from(velocity) << 2 | u16::from(velocity) >> 5;
    sent_on(
        frame,
        channel,
        tutti_nodes_contract::midi::note_on(key, velocity),
    )
}

pub(crate) fn off(frame: u64, key: u8) -> Timed<Ump> {
    sent(frame, tutti_nodes_contract::midi::note_off(key))
}

/// A MIDI 1.0 Control Change to `channel`.
pub(crate) fn control_on(frame: u64, channel: u8, number: u8, value: u8) -> Timed<Ump> {
    let message = channel_voice::Message::ControlChange {
        controller: ControllerNumber::new(number).unwrap(),
        value: U7::new(value).unwrap(),
    };
    timed(frame, midi1_ump(address(channel), message))
}

pub(crate) fn control(frame: u64, number: u8, value: u8) -> Timed<Ump> {
    control_on(frame, 0, number, value)
}

/// Key-Based Instrument Control of `key` of `channel` (CA-023).
pub(crate) fn keyed(frame: u64, channel: u8, key: u8, pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    let mut bytes = vec![0xF0, 0x7F, 0x7F, 0x0A, 0x01, channel, key];
    bytes.extend(pairs.iter().flat_map(|&(number, value)| [number, value]));
    bytes.push(0xF7);
    system_exclusive(frame, &bytes)
}

/// A Controller Destination Setting of the first channel (CA-022): Control Change `controller`
/// routed to `pairs`, at frame 0.
pub(crate) fn routed(controller: u8, pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    let mut bytes = vec![0xF0, 0x7F, 0x7F, 0x09, 0x03, 0x00, controller];
    bytes.extend(pairs.iter().flat_map(|&(pp, rr)| [pp, rr]));
    bytes.push(0xF7);
    system_exclusive(0, &bytes)
}

/// A Controller Destination Setting of the first channel (CA-022): Channel Pressure routed to
/// `pairs`, at frame 0.
pub(crate) fn pressure_routed(pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    let mut bytes = vec![0xF0, 0x7F, 0x7F, 0x09, 0x01, 0x00];
    bytes.extend(pairs.iter().flat_map(|&(pp, rr)| [pp, rr]));
    bytes.push(0xF7);
    system_exclusive(0, &bytes)
}

/// A MIDI 1.0 Channel Pressure to the first channel.
pub(crate) fn pressure(frame: u64, value: u8) -> Timed<Ump> {
    let message = channel_voice::Message::ChannelPressure(U7::new(value).unwrap());
    timed(frame, midi1_ump(first_address(), message))
}

pub(crate) fn system_exclusive(frame: u64, bytes: &[u8]) -> Vec<Timed<Ump>> {
    let message = sysex7::Message::try_from(bytes).expect("a System Exclusive message");
    message
        .packets(Group::MIN)
        .map(|packet| timed(frame, packet))
        .collect()
}

/// The six planes of the three outputs over `blocks` blocks of [`BLOCK`] frames: left and right
/// of the notes, of the reverb send and of the chorus send.
pub(crate) fn streams(
    node: SoundFontInstrument,
    events: impl IntoIterator<Item = Timed<Ump>>,
    blocks: usize,
) -> [Vec<f64>; 6] {
    let instance = Instance::<f64>::new(node).with_events(0, events);
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); blocks];
    let mut streams: [Vec<f64>; 6] = Default::default();
    for planes in rendered_every_block(instance, SHAPE, RenderConfig::default(), &script) {
        // Three stereo outputs and five mono ones.
        for (stream, plane) in streams.iter_mut().zip(planes.as_chunks::<BLOCK>().0) {
            stream.extend_from_slice(plane);
        }
    }
    streams
}

/// The packets of a Bulk Tuning Dump Request of program 0 to all devices, at `frame`.
pub(crate) fn request(frame: u64) -> impl Iterator<Item = Timed<Ump>> {
    const BYTES: &[u8] = &[0xF0, 0x7E, 0x7F, 0x08, 0x00, 0x00, 0xF7];
    let message = sysex7::Message::try_from(BYTES).expect("a System Exclusive message");
    message
        .packets(Group::MIN)
        .map(move |packet| timed(frame, packet))
}
