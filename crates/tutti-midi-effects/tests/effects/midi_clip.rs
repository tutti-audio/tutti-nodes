//! A [`MidiClipConfig`] in a player: the frames of a clip with a place, and what sounds at each
//! of its edges. A beat is 24 000 frames at 120 BPM and 48 kHz.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::tutti_general_midi::receiver::{InitializedMode, Modes};
use tutti_midi_effects::tutti_midi_file::clip::Timeline;
use tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi_effects::{ClipPlayer, ClipTimeline, MidiClipConfig, MidiClipError};
use tutti_midi1::{U7, channel_voice};
use tutti_music::MeterMap;
use tutti_ump::{Group, Ump, sysex7, sysex8};
use tutti_units::{Beat, BeatDuration, Frame};

use crate::clip_player::{clip, play_placed, player, seek};
use crate::common::{control, midi1, off, on};
use crate::player::*;

/// A clip's notes and where it is in the song.
type Placed = (ClipTimeline, MidiClipConfig);

/// A clip of `packets` that starts on song beat `start`.
fn placed(packets: &[(f64, Ump)], start: f64) -> Placed {
    (clip(packets), MidiClipConfig::new(Beat::new(start)))
}

fn long((notes, config): Placed, beats: f64) -> Placed {
    (notes, config.with_length(BeatDuration::new(beats)))
}

fn trimmed((notes, config): Placed, content_start: f64) -> Placed {
    (notes, config.with_content_start(Beat::new(content_start)))
}

fn program(number: u8) -> Ump {
    midi1(channel_voice::Message::ProgramChange(
        U7::new(number).unwrap(),
    ))
}

/// What `config` plays under `transport` from frame 0 to `end`, the same at both block lengths.
fn heard(config: &Placed, transports: &[(u64, Transport)], end: u64) -> Out {
    let [small, odd] =
        [64, 513].map(|block| play_placed(&mut player(), config, transports, 0, end, block));
    assert_eq!(small, odd);
    small
}

/// Plays `edits`, each a clip from its frame on, under a transport rolling from frame 0, in
/// blocks of 256, saying `clip_replaced` where the edit says so.
fn edited(edits: &[(u64, &Placed, bool)], end: u64) -> Out {
    let mut player = player();
    let mut out = Vec::new();
    let ends = edits.iter().skip(1).map(|edit| edit.0).chain([end]);
    for (&(start, config, replaced), end) in edits.iter().zip(ends) {
        if replaced {
            assert_no_alloc(|| player.clip_replaced());
        }
        out.extend(play_placed(
            &mut player,
            config,
            &[(0, rolling())],
            start,
            end,
            256,
        ));
    }
    out
}

#[test]
fn a_clip_plays_its_content_from_the_beat_it_starts_on() {
    let config = placed(&[(0.0, on(60)), (1.0, off(60))], 4.0);
    let out = heard(&config, &[(0, rolling())], 130_000);
    assert_eq!(out, [(96_000, on(60)), (120_000, off(60))]);
}

#[test]
fn a_trimmed_clip_chases_what_is_before_its_content_start_and_strikes_no_note_again() {
    let config = trimmed(
        placed(
            &[
                (0.0, program(5)),
                (0.5, control(7, 40)),
                (0.5, on(62)),
                // A frame and a half before the content start: on the frame before the clip's first.
                (1.0 - 1.5 / 24_000.0, on(66)),
                (1.5, on(64)),
                (1.75, off(64)),
                (2.0, off(62)),
            ],
            2.0,
        ),
        1.0,
    );
    // Content beat 1 is on song beat 2, so content beat 1.5 is on frame 60 000.
    let mut player = player();
    let out = play_placed(&mut player, &config, &[(0, rolling())], 0, 80_000, 64);
    assert_eq!(ons(&out), [(60_000, 64)]);
    assert_eq!(offs(&out), [(66_000, 64)]);
    let chased: Vec<_> = out.iter().filter(|sent| sent.0 == 48_000).collect();
    assert_eq!(chased.len(), out.len() - 2, "{out:?}");
    assert!(chased.iter().any(|sent| sent.1 == program(5)), "{out:?}");
    assert!(
        chased.iter().any(|sent| sent.1 == control(7, 40)),
        "{out:?}"
    );
    // The Note Off of the note begun before the content start matches no Note On.
    assert_eq!(player.counts().unmatched_note_offs, 1);
}

#[test]
fn a_clip_ends_its_notes_and_lifts_its_pedals_one_frame_before_its_end() {
    let config = long(
        placed(
            &[
                (0.0, control(7, 30)),
                (1.0, control(64, 127)),
                (1.0, on(60)),
                (2.0, on(62)),
                (3.0, off(60)),
                (3.0, off(62)),
            ],
            0.0,
        ),
        2.0,
    );
    let out = heard(&config, &[(0, rolling())], 100_000);
    // Beat 2 is frame 48 000. The volume stays, and nothing at or after the end is sent.
    assert_eq!(
        out,
        [
            (0, control(7, 30)),
            (24_000, control(64, 127)),
            (24_000, on(60)),
            (47_999, off_as_the_player_ends(60)),
            (47_999, control(64, 0)),
        ]
    );
}

/// The Note Off a player makes for a MIDI 1.0 Note On.
fn off_as_the_player_ends(key: u8) -> Ump {
    let note = tutti_midi1::channel_voice::NoteNumber::new(key).unwrap();
    midi1(channel_voice::Message::note_off(note, U7::new(64).unwrap()))
}

#[test]
fn a_loop_that_wraps_out_of_a_clip_ends_its_notes_one_frame_before() {
    let notes = [(0.0, on(60)), (3.0, off(60))];
    let transport = looped(rolling(), 0.0, 2.0);
    // The clip ends where the loop does, and then after it.
    for length in [1.0, 4.0] {
        let config = long(placed(&notes, 1.0), length);
        let out = heard(&config, &[(0, transport.clone())], 100_000);
        assert_eq!(ons(&out), [(24_000, 60), (72_000, 60)], "{length}");
        assert_eq!(offs(&out), [(47_999, 60), (95_999, 60)], "{length}");
    }
}

#[test]
fn a_loop_that_wraps_into_a_clip_comes_in_on_the_frame_of_the_wrap() {
    let config = long(placed(&[(0.0, on(60)), (3.0, off(60))], 0.0), 1.0);
    let out = heard(&config, &[(0, looped(rolling(), 0.0, 2.0))], 80_000);
    assert_eq!(ons(&out), [(0, 60), (48_000, 60)]);
    assert_eq!(offs(&out), [(23_999, 60), (71_999, 60)]);
}

#[test]
fn a_clip_entered_again_sends_all_that_it_states() {
    // The volume is before the content start, so each entry chases it.
    let config = long(
        trimmed(placed(&[(0.0, control(7, 40)), (5.0, on(60))], 0.0), 1.0),
        1.0,
    );
    let out = heard(&config, &[(0, looped(rolling(), 0.0, 2.0))], 50_000);
    assert_eq!(out, [(0, control(7, 40)), (48_000, control(7, 40))]);
}

#[test]
fn a_stop_after_a_clip_has_ended_returns_what_it_sent() {
    let config = long(placed(&[(0.0, control(7, 30))], 0.0), 1.0);
    let mut machine = Machine::new(rolling());
    let stop = Command::Stop {
        mode: StopMode::Pause,
        at: Frame::new(30_000).into(),
    };
    machine.command(stop, Frame::ZERO).unwrap();
    let halted = machine.advance(Frame::new(30_000)).unwrap().clone();
    let out = heard(&config, &[(0, rolling()), (30_000, halted)], 31_000);
    assert_eq!(
        out,
        [
            (0, control(7, 30)),
            (30_000, control(7, 100)),
            (30_000, control(39, 0)),
        ]
    );
}

/// A clip on beats 4 to 8, with a volume before its content start and a note from there on.
fn in_the_second_bar() -> Placed {
    long(
        trimmed(
            placed(&[(0.0, control(7, 40)), (1.0, on(60)), (9.0, off(60))], 4.0),
            1.0,
        ),
        4.0,
    )
}

#[test]
fn a_seek_into_a_clip_comes_in_one_frame_later_and_a_seek_out_chases_nothing() {
    // At frame 511, the last of a block of 256: the clip comes in on the next call's first.
    let into = seek(511, 4.0);
    let mut machine = Machine::new(into[1].1.clone());
    let out_again = Command::Seek {
        to: Beat::new(10.0),
        at: Frame::new(30_000).into(),
    };
    machine.command(out_again, Frame::new(511)).unwrap();
    let after = machine.advance(Frame::new(30_000)).unwrap().clone();
    let [first, second] = into;
    let transports = [first, second, (30_000, after)];
    let config = in_the_second_bar();
    let mut player = player();
    let out = play_placed(&mut player, &config, &transports, 0, 40_000, 256);
    assert_eq!(
        out,
        [
            (512, control(7, 40)),
            (512, on(60)),
            (30_000, off_as_the_player_ends(60)),
        ]
    );
}

#[test]
fn a_seek_into_a_clip_that_is_stopped_before_its_next_frame_sends_nothing() {
    let halted = stopped(tempo(120.0), MeterMap::default());
    let [before, (_, sought)] = seek(512, 10.0);
    let transports = [before, (512, sought), (513, halted)];
    let out = heard(&placed(&[(0.0, on(60))], 10.0), &transports, 1_000);
    assert_eq!(out, []);
}

#[test]
fn a_loop_switched_off_on_the_frame_it_would_wrap_leaves_the_notes_ended() {
    let config = placed(&[(0.0, control(7, 40)), (0.0, on(60)), (5.0, off(60))], 1.0);
    let transports = [(0, looped(rolling(), 0.0, 2.0)), (48_000, rolling())];
    let out = heard(&config, &transports, 60_000);
    assert_eq!(ons(&out), [(24_000, 60)]);
    assert_eq!(offs(&out), [(47_999, 60)]);
    // The player comes into the clip again, as it did not know it would still be in it.
    assert!(out.contains(&(48_001, control(7, 40))), "{out:?}");
}

#[test]
fn edges_moved_around_the_position_leave_a_note_sounding() {
    let notes = [(0.0, on(60)), (3.0, off(60))];
    let first = long(placed(&notes, 0.0), 2.0);
    let longer = long(placed(&notes, 0.0), 4.0);
    let shorter = long(placed(&notes, 0.0), 3.5);
    // Both edges' beats move by as much: the content stays where it is in the song.
    let trimmed = long(trimmed(placed(&notes, 0.25), 0.25), 3.0);
    let out = edited(
        &[
            (0, &first, false),
            (12_032, &longer, false),
            (24_064, &shorter, false),
            (36_096, &trimmed, false),
        ],
        80_000,
    );
    assert_eq!(out, [(0, on(60)), (72_000, off(60))]);
}

#[test]
fn an_edge_moved_past_the_position_leaves_or_comes_into_the_clip() {
    let notes = [(0.0, on(60)), (0.5, on(62)), (3.0, off(60)), (3.0, off(62))];
    let first = long(placed(&notes, 0.0), 2.0);
    let ended = long(placed(&notes, 0.0), 0.25);
    let out = edited(
        &[
            (0, &first, false),
            // Beat 0.536: past the new end, so the clip ends on the block's first frame.
            (12_800, &ended, false),
            // Longer again: the position comes into the clip one frame later.
            (25_600, &first, false),
        ],
        80_000,
    );
    assert_eq!(ons(&out), [(0, 60), (12_000, 62)]);
    assert_eq!(offs(&out), [(12_800, 60), (12_800, 62)]);
}

#[test]
fn a_clip_moved_under_a_sounding_note_ends_it_and_chases_the_new_position() {
    let notes = [(0.0, on(60)), (0.25, control(7, 40)), (0.75, on(62))];
    let first = placed(&notes, 0.0);
    let moved = placed(&notes, 0.25);
    // At frame 12 800, content beat 0.283 of the moved clip: the volume is before it.
    let out = edited(&[(0, &first, false), (12_800, &moved, true)], 30_000);
    assert_eq!(offs(&out), [(12_800, 60)]);
    assert_eq!(ons(&out), [(0, 60), (24_000, 62)]);
}

#[test]
fn a_clip_moved_onto_the_position_comes_in_one_frame_later() {
    let notes = [(0.0, control(7, 40)), (2.0, on(60))];
    let ahead = placed(&notes, 8.0);
    let here = placed(&notes, 0.0);
    let out = edited(&[(0, &ahead, false), (12_800, &here, true)], 30_000);
    assert_eq!(out, [(12_801, control(7, 40))]);
}

#[test]
fn a_clip_that_cannot_be_played_is_refused_and_plays_nothing() {
    let notes = [(0.0, on(60))];
    let fine = placed(&notes, 0.0);
    assert_eq!(fine.1.check(), Ok(()));
    let mut refused = Vec::new();
    for beat in [f64::NAN, f64::INFINITY] {
        refused.push((placed(&notes, beat), MidiClipError::Start));
        refused.push((trimmed(fine.clone(), beat), MidiClipError::ContentStart));
    }
    for (config, error) in &refused {
        assert_eq!(config.1.check(), Err(*error));
    }
    let lengths = [0.0, -1.0, f64::NAN, f64::INFINITY];
    for length in lengths {
        let config = long(fine.clone(), length);
        assert!(
            matches!(config.1.check(), Err(MidiClipError::Length { .. })),
            "{length}"
        );
        refused.push((config, MidiClipError::Start));
    }
    for (config, _) in &refused {
        let mut player = ClipPlayer::new(8);
        let out = play_placed(&mut player, config, &[(0, rolling())], 0, 1_024, 256);
        assert_eq!(out, [], "{:?}", config.1);
    }
}

/// A beat is 24 000 frames, so these notes are on the frame of the split or up to two beside it.
#[test]
fn a_clip_split_beside_a_note_plays_it_once_and_on_its_frame() {
    for split in [1.0, 1.0 + 0.4 / 24_000.0] {
        for tenths in -20..=20 {
            let beat = split + f64::from(tenths) / 240_000.0;
            let whole = placed(&[(beat, on(60)), (1.5, off(60))], 0.0);
            let first = long(whole.clone(), split);
            let second = trimmed(
                (whole.0.clone(), MidiClipConfig::new(Beat::new(split))),
                split,
            );
            let [whole, first, second] =
                [whole, first, second].map(|clip| ons(&heard(&clip, &[(0, rolling())], 48_000)));
            assert_eq!(whole.len(), 1);
            assert_eq!(
                [first, second].concat(),
                whole,
                "{tenths} tenths of a frame off"
            );
        }
    }
}

#[test]
fn an_end_beat_between_two_frames_or_on_one_parts_two_clips_exactly() {
    // At 130 BPM a beat is 22 153.846 frames: beat 1 is on frame 22 154, and beat 13 on
    // frame 288 000, which a block of 64 also begins.
    let transport = playing(stopped(tempo(130.0), MeterMap::default()), 0, 0.0);
    let one = long(placed(&[(0.0, on(60)), (2.0, off(60))], 0.0), 1.0);
    let out = heard(&one, &[(0, transport.clone())], 50_000);
    assert_eq!(ons(&out), [(0, 60)]);
    assert_eq!(offs(&out), [(22_153, 60)]);

    let notes = [(0.0, control(7, 40)), (12.0, on(60)), (14.0, off(60))];
    let first = long(placed(&notes, 0.0), 13.0);
    let out = heard(&first, &[(0, transport.clone())], 300_000);
    assert_eq!(offs(&out), [(287_999, 60)]);
    assert_eq!(out.len(), 3, "{out:?}");

    let second = placed(&[(0.0, on(62))], 13.0);
    let out = heard(&second, &[(0, transport)], 300_000);
    assert_eq!(out, [(288_000, on(62))]);
}

/// The packets of a System Exclusive message of 7-bit bytes, three of them.
fn message() -> [Ump; 3] {
    let bytes: Vec<u8> = [0x43].into_iter().chain(1..=15).collect();
    let payload = sysex7::Payload::try_from(bytes.as_slice()).unwrap();
    let packets: Vec<Ump> = sysex7::Packets::from_payload(Group::MIN, payload).collect();
    packets.try_into().unwrap()
}

/// The packets of a System Exclusive message of 8-bit bytes, two of them.
fn wide_message() -> [Ump; 2] {
    let stream = sysex8::StreamId::new(3);
    let packets: Vec<Ump> = sysex8::Packets::new(Group::MIN, stream, &[0x90; 20]).collect();
    packets.try_into().unwrap()
}

#[test]
fn a_system_exclusive_across_the_end_of_a_clip_goes_out_whole() {
    let [start, more, end] = message();
    let [first, last] = wide_message();
    let config = long(
        placed(
            &[
                (0.9, start),
                (0.95, first),
                (1.05, more),
                (1.1, end),
                (1.2, last),
            ],
            0.0,
        ),
        1.0,
    );
    let out = heard(&config, &[(0, rolling())], 50_000);
    assert_eq!(
        out,
        [
            (21_600, start),
            (21_600, more),
            (21_600, end),
            (22_800, first),
            (22_800, last),
        ]
    );
}

#[test]
fn a_system_exclusive_begun_before_the_content_start_is_not_continued() {
    let [start, more, end] = message();
    let config = trimmed(
        placed(
            &[(0.9, start), (1.05, more), (1.1, end), (1.2, on(60))],
            0.0,
        ),
        1.0,
    );
    let out = heard(&config, &[(0, rolling())], 10_000);
    assert_eq!(out, [(4_800, on(60))]);
}

#[test]
fn a_frame_a_rounding_short_of_a_beat_is_on_it() {
    // At 130 BPM beat 117 is frame 2 592 000, where the position reads 1.4e-14 beats short.
    let transport = playing(stopped(tempo(130.0), MeterMap::default()), 0, 0.0);
    let edge = 2_592_000;
    let across = |config: &Placed| {
        let transports = [(0, transport.clone())];
        play_placed(&mut player(), config, &transports, edge - 64, edge + 64, 64)
    };
    let first = long(placed(&[(0.0, control(7, 40))], 0.0), 117.0);
    let out = across(&first);
    assert!(out.iter().all(|sent| sent.0 < edge), "{out:?}");
    let second = placed(&[(0.0, on(62))], 117.0);
    assert_eq!(across(&second), [(edge, on(62))]);
}

/// The modes of a device that is told its pedals and modes are its own.
fn plain() -> Modes {
    Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep)
}

#[test]
fn timelines_of_the_same_packets_made_for_other_modes_are_not_equal() {
    let content = clip(&[(0.0, on(60))]);
    let clone = content.clone();
    assert_eq!(content, clone);
    // Built apart, so compared packet by packet.
    assert_eq!(content, clip(&[(0.0, on(60))]));
    assert_ne!(content, clip(&[(0.0, on(61))]));
    assert_ne!(content.modes(), plain());
    assert_ne!(content, clone.with_modes(plain()));
}

#[test]
fn only_the_fields_that_changed_are_taken_over() {
    let from = MidiClipConfig::new(Beat::ZERO);
    let mut mine = from.with_length(BeatDuration::new(2.0));
    mine.start = Beat::new(4.0);
    mine.content_start = Beat::new(1.0);

    let mut kept = mine;
    kept.apply_changes(&from, &from);
    assert_eq!(kept, mine);

    let mut to = from.with_content_start(Beat::new(3.0));
    to.start = Beat::new(8.0);
    to.length = Some(BeatDuration::new(5.0));
    let mut taken = mine;
    taken.apply_changes(&from, &to);
    assert_eq!(taken, to);
}

#[test]
fn a_player_new_while_the_song_plays_comes_into_its_clip_one_frame_later() {
    // The song has played from frame 0, and the player is first called where the clip starts.
    let config = placed(&[(0.0, on(60))], 1.0);
    let out = play_placed(
        &mut player(),
        &config,
        &[(0, rolling())],
        24_000,
        25_000,
        64,
    );
    assert_eq!(out, [(24_001, on(60))]);
}

#[test]
fn a_play_from_a_stop_comes_into_a_clip_on_its_frame() {
    // A player that saw the stop, and one that is first called on the frame of the play.
    let halted = stopped(tempo(120.0), MeterMap::default());
    let config = placed(&[(0.0, on(60))], 0.0);
    let rolls = playing(halted.clone(), 700, 0.0);
    let seen = heard(&config, &[(0, halted), (700, rolls.clone())], 1_000);
    let new = play_placed(&mut player(), &config, &[(700, rolls)], 700, 1_000, 64);
    assert_eq!(seen, [(700, on(60))]);
    assert_eq!(new, seen);
}

#[test]
fn a_note_off_refused_at_a_stop_goes_on_the_first_frame_of_the_play_after_it() {
    let config = placed(&[(0.0, on(60)), (4.0, off(60))], 0.0);
    let halted = stopped(tempo(120.0), MeterMap::default());
    let mut player = player();
    play_placed(&mut player, &config, &[(0, rolling())], 0, 512, 256);
    let (notes, placement) = &config;
    player.process(
        notes,
        placement,
        &halted,
        Frame::new(512)..Frame::new(768),
        |_, _| false,
    );
    let rolls = playing(halted, 768, 8.0);
    let mut out = Vec::new();
    player.process(
        notes,
        placement,
        &rolls,
        Frame::new(768)..Frame::new(1_024),
        |at, packet| {
            out.push((at.get(), packet));
            true
        },
    );
    assert_eq!(
        out.first(),
        Some(&(768, off_as_the_player_ends(60))),
        "{out:?}"
    );
}

/// The end of a clip is the beat of its last packet in time, wherever the timeline had it.
#[test]
fn a_clip_ends_at_the_beat_of_its_last_packet() {
    let mut timeline = Timeline::default();
    timeline.packets = vec![(Beat::new(2.5), off(60)), (Beat::new(1.0), on(60))];
    let clip = ClipTimeline::try_from(&timeline).expect("a clip");
    assert_eq!(clip.end(), Beat::new(2.5));
    assert_eq!(ClipTimeline::default().end(), Beat::ZERO);
}
