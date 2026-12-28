//! [`ClipPlayer`]'s chase, at the receiving end: a General MIDI 2 receiver for each Group reads
//! what the player sends.

use core::num::NonZeroUsize;

use assert_no_alloc::assert_no_alloc;
use tutti_general_midi::receiver::{Config, GeneralMidi, InitializedMode, Level2, Modes, Receiver};
use tutti_midi_effects::tutti_timeline::Transport;
use tutti_midi_effects::{Capacity, ClipPlayer, ClipTimeline, Count};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, U14, channel_voice, system};
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_ump::{Address, Form, Group, Message, Ump, sysex7};
use tutti_units::{Frame, Losses, Semitones};
use tutti_universal_sysex::{DeviceId, universal};

use crate::clip_player::{assert_reads_as, at_the_start, clip, play_from, player, seek};
use crate::common::{control, on};
use crate::player::*;

/// The frames of a beat at 120 beats per minute.
const BEAT: u64 = 24_000;

/// The Groups a clip of these tests may use.
const GROUPS: u8 = 4;

/// A receiver for each Group, as an instrument downstream is.
struct Downstream {
    receivers: Vec<Receiver<u32>>,
    readers: Vec<universal::Reader>,
}

impl Downstream {
    fn new() -> Self {
        let groups = (0..GROUPS).map(|group| Group::new(group).unwrap());
        let receivers = groups
            .clone()
            .map(|group| {
                // One that takes a GM System Off: it can be returned to where it started.
                let level = Level2::new().with_recommended_ignores(false);
                let modes = Modes::OwnAndGeneralMidi(
                    InitializedMode::general_midi_2(),
                    GeneralMidi::Level2(level),
                );
                let config =
                    Config::new(NonZeroUsize::MIN, Semitones::new(48.0), Capacity::DEFAULT)
                        .with_modes(modes)
                        .with_nrpn();
                Receiver::new(group, config)
            })
            .collect();
        let readers = groups
            .map(|group| universal::Reader::new(group, DeviceId::DEFAULT))
            .collect();
        Self { receivers, readers }
    }

    fn feed(&mut self, packet: Ump) {
        let group = usize::from(packet.group().unwrap().get());
        let receiver = &mut self.receivers[group];
        match packet.decode().unwrap() {
            Message::Midi1ChannelVoice(address, voice) => {
                if let Some(voice) = receiver.translate(address.channel, voice) {
                    receiver.receive(address.channel, voice, 0, |_| None);
                }
            }
            Message::Midi2ChannelVoice(address, voice) => {
                receiver.receive(address.channel, voice, 0, |_| None);
            }
            _ => {
                if let Some(universal::Received::Message(heard)) = self.readers[group].push(packet)
                {
                    receiver.receive_universal(heard);
                }
            }
        }
    }

    /// Asserts that each Group's receiver reads and acts as `want`'s does.
    fn assert_reads_as(&self, want: &Self, what: &str) {
        for (group, (got, want)) in self.receivers.iter().zip(&want.receivers).enumerate() {
            assert_reads_as(got, want, &format!("{what}, Group {group}"));
        }
    }

    /// The status of each Group, as what would bring a new receiver to it. Notes are no part of
    /// what is compared.
    fn status(&self) -> Vec<Vec<Ump>> {
        self.receivers
            .iter()
            .map(|receiver| {
                let mut packets = Vec::new();
                receiver.chase(|packet| {
                    if !matches!(
                        packet.decode(),
                        Ok(Message::Midi2ChannelVoice(_, ChannelVoice::NoteOn { .. }))
                    ) {
                        packets.push(packet);
                    }
                });
                packets
            })
            .collect()
    }

    fn of(out: &[(u64, Ump)]) -> Self {
        let mut downstream = Self::new();
        for &(_, packet) in out {
            downstream.feed(packet);
        }
        downstream
    }
}

/// A seeded generator of numbers.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }

    fn value(&mut self) -> u8 {
        self.below(128) as u8
    }
}

fn address(group: u8, channel: u8) -> Address {
    Address {
        group: Group::new(group).unwrap(),
        channel: MidiChannel::new(channel).unwrap(),
    }
}

fn change(at: Address, controller: u8, value: u8) -> Ump {
    Ump::from(Message::midi1(
        at,
        channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(controller).unwrap(),
            value: U7::new(value).unwrap(),
        },
    ))
}

fn voice1(at: Address, message: channel_voice::Message) -> Ump {
    Ump::from(Message::midi1(at, message))
}

fn voice2(at: Address, message: ChannelVoice) -> Ump {
    Ump::from(Message::midi2(at, message))
}

fn exclusive(group: u8, payload: &[u8]) -> Vec<Ump> {
    sysex7::Packets::from_payload(
        Group::new(group).unwrap(),
        sysex7::Payload::try_from(payload).unwrap(),
    )
    .collect()
}

/// A Real Time Single Note Tuning Change of one key of tuning program `program`.
fn retune(group: u8, program: u8, key: u8, semitone: u8) -> Vec<Ump> {
    exclusive(
        group,
        &[0x7F, 0x7F, 0x08, 0x02, program, 1, key, semitone, 0x40, 0],
    )
}

/// A Real Time Single Note Tuning Change of 127 keys of tuning program `program`: what returns
/// it and what sets it again are each a dump of the program.
fn retune_all(program: u8) -> Vec<Ump> {
    let mut payload = vec![0x7F, 0x7F, 0x08, 0x02, program, 127];
    payload.extend((0..127).flat_map(|key| [key, 126 - key, 0x40, 0]));
    exclusive(0, &payload)
}

fn master_volume(group: u8, value: u8) -> Vec<Ump> {
    exclusive(group, &[0x7F, 0x7F, 0x04, 0x01, 0, value])
}

fn system_on(group: u8) -> Vec<Ump> {
    exclusive(group, &[0x7E, 0x7F, 0x09, 0x03])
}

/// The events of one place of a random clip in the MIDI 1.0 Protocol.
fn midi1_events(random: &mut Random) -> Vec<Ump> {
    let group = [0, 1, 3][random.below(3) as usize];
    let at = address(group, random.below(2) as u8);
    match random.below(16) {
        0..=4 => {
            let controller = [1, 7, 10, 11, 64, 66, 71, 74, 91][random.below(9) as usize];
            vec![change(at, controller, random.value())]
        }
        5 => vec![
            change(at, 0, [121, 120][random.below(2) as usize]),
            change(at, 32, random.below(3) as u8),
            voice1(
                at,
                channel_voice::Message::ProgramChange(U7::new(random.value()).unwrap()),
            ),
        ],
        6 => vec![voice1(
            at,
            channel_voice::Message::PitchBend(U14::new(random.below(16_384) as u16).unwrap()),
        )],
        // A registered parameter, selected and set: pitch bend range, fine and coarse tuning,
        // modulation depth range.
        7 => vec![
            change(at, 101, 0),
            change(at, 100, [0, 1, 2, 5][random.below(4) as usize]),
            change(at, 6, random.below(80) as u8),
            change(at, 38, random.below(100) as u8),
        ],
        // Data Entry alone, to the parameter selected before.
        8 => vec![change(at, 6, random.below(80) as u8)],
        9 => master_volume(group, random.value()),
        10 => retune(
            group,
            random.below(6) as u8,
            random.value(),
            random.below(127) as u8,
        ),
        // A tuning program is selected.
        11 => vec![
            change(at, 101, 0),
            change(at, 100, 3),
            change(at, 6, random.below(6) as u8),
        ],
        // A SoundFont generator.
        12 => vec![
            change(at, 99, 120),
            change(at, 98, [8, 9, 34][random.below(3) as usize]),
            change(at, 38, random.value()),
            change(at, 6, random.value()),
        ],
        13 if random.below(4) == 0 => system_on(group),
        _ => vec![voice1(
            at,
            channel_voice::Message::ChannelPressure(U7::new(random.value()).unwrap()),
        )],
    }
}

/// The events of one place of a random clip in the MIDI 2.0 Protocol.
fn midi2_events(random: &mut Random) -> Vec<Ump> {
    let group = [0, 1, 3][random.below(3) as usize];
    let at = address(group, random.below(2) as u8);
    let value = ControlValue::new(random.below(u64::from(u32::MAX)) as u32);
    match random.below(8) {
        0..=2 => {
            let controller = [1, 7, 10, 11, 64, 66, 71, 74, 91][random.below(9) as usize];
            let controller = ControllerNumber::new(controller).unwrap();
            vec![voice2(at, ChannelVoice::control_change(controller, value))]
        }
        3 => vec![voice2(
            at,
            ChannelVoice::ProgramChange {
                program: U7::new(random.value()).unwrap(),
                bank: None,
            },
        )],
        4 => master_volume(group, random.value()),
        5 => retune(
            group,
            random.below(6) as u8,
            random.value(),
            random.below(127) as u8,
        ),
        6 if random.below(4) == 0 => system_on(group),
        _ => vec![voice2(at, ChannelVoice::ChannelPressure(value))],
    }
}

/// A clip of `places` places over 8 beats, each on a thirty-second of a beat.
fn random_clip(
    random: &mut Random,
    places: usize,
    events: fn(&mut Random) -> Vec<Ump>,
) -> ClipTimeline {
    let mut places: Vec<u64> = (0..places).map(|_| random.below(256)).collect();
    places.sort_unstable();
    let mut packets = Vec::new();
    for place in places {
        let beat = place as f64 / 32.0;
        packets.extend(events(random).into_iter().map(|packet| (beat, packet)));
    }
    clip(&packets)
}

/// What a player that starts at the start of `clip` sends up to frame `end`.
fn from_the_start(clip: &ClipTimeline, end: u64) -> Vec<(u64, Ump)> {
    play_from(&mut player(), clip, &[(0, rolling())], 0, end, 1_024)
}

/// Seeks of one player, forward and back, to places between two of a clip's, then a beat played:
/// its receivers are as those of a player that played from the start to the same place.
fn a_seek_is_as_playing_from_the_start(events: fn(&mut Random) -> Vec<Ump>) {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    for round in 0..24 {
        // Every other round the clip is long enough to have checkpoints.
        let places = if round % 2 == 0 { 160 } else { 3_000 };
        let first = random_clip(&mut random, places, events);
        let second = random_clip(&mut random, places, events);
        // A beat of an odd number of sixty-fourths, on a frame.
        let place = |random: &mut Random| (2 * random.below(200) + 1) as f64 / 64.0;
        let frames = |beat: f64| (beat * BEAT as f64) as u64;
        let mut player = player();
        let from = place(&mut random);
        let mut out = play_from(
            &mut player,
            &first,
            &[(0, rolling())],
            0,
            frames(from),
            1_024,
        );
        // Every third round the clip is replaced before the jump.
        let now = if round % 3 == 0 {
            player.clip_replaced();
            &second
        } else {
            &first
        };
        let to = place(&mut random);
        let at = frames(from);
        let [_, (_, sought)] = seek(at, to);
        out.extend(play_from(
            &mut player,
            now,
            &[(at, sought)],
            at,
            at + BEAT,
            1_024,
        ));
        let straight = from_the_start(now, frames(to) + BEAT);
        let (sought, played) = (Downstream::of(&out), Downstream::of(&straight));
        let case = format!("round {round}, from {from} to {to}");
        sought.assert_reads_as(&played, &case);
        assert_eq!(player.counts().refused_messages, Losses::ZERO);
    }
}

#[test]
fn a_seek_in_midi1_is_as_playing_from_the_start() {
    a_seek_is_as_playing_from_the_start(midi1_events);
}

#[test]
fn a_seek_in_midi2_is_as_playing_from_the_start() {
    a_seek_is_as_playing_from_the_start(midi2_events);
}

#[test]
fn a_soundfont_generator_reaches_a_midi1_receiver_as_the_clip_set_it() {
    let at = address(0, 0);
    let clip = clip(&[
        (1.0, change(at, 99, 120)),
        (1.0, change(at, 98, 8)),
        (1.0, change(at, 38, 0x11)),
        (1.0, change(at, 6, 0x45)),
        (8.0, on(60)),
    ]);
    let straight = Downstream::of(&from_the_start(&clip, 2 * BEAT));
    let jump = BEAT / 2;
    let chased = Downstream::of(&play_from(
        &mut player(),
        &clip,
        &seek(jump, 4.0),
        0,
        jump + 1_024,
        256,
    ));
    assert_eq!(chased.status()[0], straight.status()[0]);
}

#[test]
fn a_program_of_a_bank_general_midi_2_has_not_is_chased_on_its_group() {
    let at = address(2, 1);
    let program = voice1(
        at,
        channel_voice::Message::ProgramChange(U7::new(3).unwrap()),
    );
    let bank = change(at, 0, 5);
    let clip = clip(&[(1.0, bank), (1.0, program), (8.0, on(60))]);
    let jump = BEAT / 2;
    let out = play_from(&mut player(), &clip, &seek(jump, 4.0), 0, jump + 256, 256);
    let chased: Vec<Ump> = out.iter().filter(|s| s.0 == jump).map(|s| s.1).collect();
    // Bank Select goes as its pair: the LSB the clip never set is written with the MSB.
    assert_eq!(
        chased[..3],
        [bank, change(at, 32, 0), program],
        "{chased:?}"
    );
    assert!(
        chased.iter().all(|p| p.group() == at.group.into()),
        "{chased:?}"
    );
}

/// Plays `clip` through `transport` from `start` to `end` in blocks of 256 frames, the output
/// with room for 1 024 packets a block.
fn with_room(
    player: &mut ClipPlayer,
    clip: &ClipTimeline,
    transport: &Transport,
    frames: core::ops::Range<u64>,
) -> Vec<(u64, Ump)> {
    let mut out = Vec::with_capacity(1 << 16);
    let mut from = frames.start;
    while from < frames.end {
        let mut room = 1_024;
        assert_no_alloc(|| {
            player.process(
                clip,
                &at_the_start(),
                transport,
                Frame::new(from)..Frame::new(from + 256),
                |at, packet| {
                    let taken = room > 0;
                    if taken {
                        room -= 1;
                        out.push((at.get(), packet));
                    }
                    taken
                },
            );
        });
        from += 256;
    }
    out
}

#[test]
fn a_clip_without_tunings_is_chased_within_the_block_of_the_jump() {
    // 60 000 events over 16 Groups and two Channels of each, some 15 times a call's steps.
    let mut random = Random(7);
    let mut packets: Vec<(f64, Ump)> = (0..60_000)
        .map(|i| {
            let at = address(random.below(16) as u8, random.below(2) as u8);
            let controller = [1, 7, 10, 11, 64, 71, 74, 91][random.below(8) as usize];
            (
                f64::from(i) / 8_000.0,
                change(at, controller, random.value()),
            )
        })
        .collect();
    packets.push((8.0, on(60)));
    let clip = clip(&packets);
    let jump = 512;
    let [_, (_, sought)] = seek(jump, 8.0);
    let out = with_room(&mut player(), &clip, &sought, jump..jump + 256);
    // A player that was not in the clip comes into it one frame after the jump.
    assert_eq!(out.last(), Some(&(jump + 1, on(60))), "{} sent", out.len());
}

/// 127 tuning programs retuned, program 5 selected, a note at beat 2 and, a little after it,
/// one more key of a program nothing selects.
fn tunings() -> ClipTimeline {
    let at = address(0, 0);
    let mut packets = Vec::new();
    for program in 1..=127 {
        let beat = f64::from(program) / 1_000.0;
        packets.extend(retune_all(program).into_iter().map(|p| (beat, p)));
    }
    packets.extend([
        (0.2, control(7, 80)),
        (0.3, change(at, 101, 0)),
        (0.3, change(at, 100, 3)),
        (0.3, change(at, 6, 5)),
        (2.0, on(60)),
    ]);
    packets.extend(retune(0, 100, 30, 90).into_iter().map(|p| (2.001, p)));
    clip(&packets)
}

#[test]
fn notes_wait_for_the_tunings_their_channels_selected_and_not_for_the_others() {
    let clip = tunings();
    let mut player = player();
    // A fresh output is told all of it from the note's beat, some 8 000 packets and more.
    let end = 3 * BEAT;
    let [_, (_, back)] = seek(end, 2.0);
    let out = with_room(&mut player, &clip, &back, end..end + BEAT);
    let before = 0;
    let sent = &out[before..];
    let note = sent.iter().position(|s| s.1 == on(60)).unwrap();
    assert!(sent.len() > 8_000, "{} sent, note {note}", sent.len());
    assert!(note < sent.len() / 4, "the note was packet {note}");

    let straight = from_the_start(&clip, 2 * BEAT + BEAT / 2);
    let played = Downstream::of(&straight);
    // Where the note sounds, its Channel is set and tuned as it was.
    let at_note = Downstream::of(&out[..before + note]);
    let tuned = |downstream: &Downstream| {
        let voice = downstream.receivers[0]
            .universal_receiver()
            .channel_voice_receiver();
        let channel = voice.channel(MidiChannel::new(0).unwrap());
        let program = channel.tuning_program();
        let table = downstream.receivers[0]
            .universal_receiver()
            .tuning()
            .table(channel.tuning_bank(), program)
            .cloned();
        (program, table, channel.volume())
    };
    assert_eq!(tuned(&at_note), tuned(&played));
    // And in the end all is, with the key retuned after the note.
    assert_eq!(Downstream::of(&out).status(), played.status());
    assert_eq!(player.counts().refused_messages, Losses::ZERO);
}

/// A Real Time Single Note Tuning Change of one key of program `program` of bank `bank`.
fn retune_in(bank: u8, program: u8) -> Vec<Ump> {
    exclusive(0, &[0x7F, 0x7F, 0x08, 0x07, bank, program, 1, 60, 61, 0, 0])
}

#[test]
fn a_tuning_is_chased_when_there_is_room_for_its_bank() {
    let mut packets = Vec::new();
    packets.extend(retune_in(1, 3).into_iter().map(|p| (1.0, p)));
    packets.push((8.0, on(60)));
    let clip = clip(&packets);
    let jump = BEAT / 2;
    let chased = |player: &mut ClipPlayer| {
        let out = play_from(player, &clip, &seek(jump, 4.0), 0, jump + 256, 256);
        out.len()
    };
    let mut without = player();
    assert_eq!(chased(&mut without), 0);
    assert!(without.counts().refused_messages.total() > 0);
    let banks = |count| Count::new(count).unwrap();
    let mut with = player().with_tuning(Capacity::new(banks(2), banks(128)));
    assert!(chased(&mut with) > 0);
    assert_eq!(with.counts().refused_messages, Losses::ZERO);
}

#[test]
fn a_call_passes_over_a_bounded_number_of_other_groups_events() {
    // A System Exclusive message of Group 0 that never ends, so the clip has no checkpoint:
    // every Group's chase reads from the start. The 60 000 events are Group 15's, and Groups 1
    // to 14 have one each, so 15 Groups pass over 900 000 events of another.
    let start = sysex7::Packet::new(Form::Start, &[0x7E, 0x7F]).unwrap();
    let mut packets = vec![(0.0, Ump::from(Message::SysEx7(Group::MIN, start)))];
    packets.extend((1..15).map(|group| (0.0, change(address(group, 0), 7, 40))));
    packets.extend((0..60_000).map(|i| {
        let value = (i % 128) as u8;
        (f64::from(i) / 8_000.0, change(address(15, 0), 7, value))
    }));
    packets.push((8.0, on(60)));
    let clip = clip(&packets);
    let jump = 512;
    let [_, (_, sought)] = seek(jump, 8.0);
    let out = with_room(&mut player(), &clip, &sought, jump..jump + 40 * 256);
    let note = out.iter().find(|s| s.1 == on(60)).unwrap().0;
    let call = (note - jump) / 256;
    // Group 15 reads its own in 15 calls of 4 096 steps; the others' passing over takes 14
    // calls of 65 536 events before them.
    assert!((27..=30).contains(&call), "the note came in call {call}");
}

/// A System Reset in a clip puts what reads it at its defaults (MIDI 1.0, System Real Time): a
/// jump past one sends nothing from before it, and an output that took one is sent again what it
/// had until then.
#[test]
fn a_system_reset_in_a_clip_is_chased() {
    let at = address(0, 0);
    let volume = change(at, 7, 30);
    let reset = Ump::from(Message::System(
        at.group,
        system::Message::RealTime(system::RealTime::Reset),
    ));
    let clip = clip(&[(1.0, volume), (2.0, reset), (8.0, on(60))]);

    let jump = BEAT / 2;
    let past = play_from(&mut player(), &clip, &seek(jump, 4.0), 0, jump + 256, 256);
    assert_eq!(past, []);

    let mut player = player();
    let played = 3 * BEAT;
    let out = play_from(&mut player, &clip, &[(0, rolling())], 0, played, 256);
    assert_eq!(out, [(BEAT, volume), (2 * BEAT, reset)]);
    let [_, (_, back)] = seek(played, 1.5);
    let out = play_from(
        &mut player,
        &clip,
        &[(played, back)],
        played,
        played + 256,
        256,
    );
    assert!(out.contains(&(played, volume)), "{out:?}");
}
