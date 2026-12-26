//! A transport's place on its grid and the cycles passed there, playing and stopped, at analytic points.

use arc_lend::{Collector, Publisher};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_music::MeterMap;
use tutti_nodes_control::SyncedTransport;
use tutti_nodes_control::{transport_grid_cycles, transport_grid_position};
use tutti_rt_metrics::{SharedCounter, shared_counter};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, GridPosition, Machine, Playback, Transport};
use tutti_units::Losses;
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples};

const BEAT: BeatDuration = BeatDuration::new(1.0);

/// A transport at 130 BPM and 48 kHz: 288 000 / 13 frames a beat, so lines fall between frames.
fn transport(playback: Playback) -> Transport {
    Transport::new(
        TempoMap::constant(Bpm::new(130.0).unwrap()),
        MeterMap::default(),
        SampleRate::HZ_48000,
        Samples::new(4096),
    )
    .with_playback(playback)
    .unwrap()
}

#[test]
fn a_playing_transports_place_is_the_frames_and_whole_on_a_lines_frame() {
    let playing = transport(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    });
    let at = |frame| transport_grid_position(&playing, BEAT, Frame::new(frame)).unwrap();
    let inside = at(11_000);
    assert_eq!(inside.index, 0);
    assert!((inside.fraction - 11_000.0 * 13.0 / 288_000.0).abs() < 1e-12);
    // Line 1 is at frame 22 153.85, so frame 22 154 is the line's: its beat is past the line, the
    // reading is not.
    assert_eq!(
        at(22_154),
        GridPosition {
            index: 1,
            fraction: 0.0
        }
    );
}

#[test]
fn a_stopped_transports_place_is_its_beats_at_every_frame() {
    let stopped = transport(Playback::Stopped {
        beat: Beat::new(2.25),
    });
    for frame in [0, 11_000, 96_000] {
        assert_eq!(
            transport_grid_position(&stopped, BEAT, Frame::new(frame)),
            Some(GridPosition {
                index: 2,
                fraction: 0.25
            }),
            "frame {frame}"
        );
    }
}

#[test]
fn the_cycles_of_a_length_pass_at_the_tempo_while_playing_and_stand_while_stopped() {
    let half = BeatDuration::new(0.5);
    let playing = transport(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    });
    let (cycles, rate) = transport_grid_cycles(&playing, half, Frame::new(33_000));
    assert!((cycles - 33_000.0 * 13.0 / 288_000.0 / 0.5).abs() < 1e-12);
    // 130 beats a minute, two cycles a beat.
    assert!((rate.get() - 130.0 / 30.0).abs() < 1e-12);

    let stopped = transport(Playback::Stopped {
        beat: Beat::new(2.25),
    });
    assert_eq!(
        transport_grid_cycles(&stopped, half, Frame::new(33_000)),
        (4.5, Hz::ZERO)
    );
    assert_eq!(
        transport_grid_cycles(&playing, BeatDuration::new(0.0), Frame::new(33_000)),
        (0.0, Hz::ZERO)
    );
}

// One publication at another rate is one refusal, however often it is read, and the next one at
// the graph's rate is followed.
#[test]
fn a_transport_of_another_rate_is_counted_once_a_publication_and_not_given() {
    let at = |rate| {
        let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
        Transport::new(tempo, MeterMap::default(), rate, Samples::new(512))
    };
    let publisher = Publisher::new(at(SampleRate::HZ_48000));
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let (counter, count) = shared_counter();
    let mut synced = SyncedTransport::new(&publisher, counter, &mut cx).unwrap();
    let mut given = || {
        synced.read(Frame::ZERO..Frame::new(64), |t| {
            t.map(Transport::sample_rate)
        })
    };
    for refused in 1..=2 {
        publisher.publish(at(SampleRate::HZ_44100));
        assert_eq!([given(), given()], [None, None]);
        assert_eq!(count.get(), Losses::refused(refused));
    }
    publisher.publish(at(SampleRate::HZ_48000));
    assert_eq!(given(), Some(SampleRate::HZ_48000));
    assert_eq!(count.get(), Losses::refused(2));
}

/// A stopped song at 48 kHz, and the reader of it with its count.
fn synced(transport: &Transport) -> (Publisher<Transport>, SyncedTransport, SharedCounter<Losses>) {
    let publisher = Publisher::new(transport.clone());
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let (counter, count) = shared_counter();
    let synced = SyncedTransport::new(&publisher, counter, &mut cx).unwrap();
    (publisher, synced, count)
}

#[test]
fn a_change_published_after_its_frame_was_rendered_is_counted_once() {
    let mut machine = Machine::new(transport(Playback::Stopped { beat: Beat::ZERO }));
    let (publisher, mut synced, count) = synced(machine.transport());
    let block = |start| Frame::new(start)..Frame::new(start + 100);
    synced.read(block(0), |_| ());
    let at = |frame| At::Frame(Frame::new(frame));
    // Frames 0 to 99 are rendered: a play on 100 is in time, and one on 50 is not.
    for (on, lost) in [(100, 0), (150, 1)] {
        let command = match on {
            100 => Command::Play { at: at(on) },
            _ => Command::Seek {
                to: Beat::new(8.0),
                at: at(on),
            },
        };
        machine.command(command, Frame::ZERO).unwrap();
        if on == 150 {
            // The node went on before this one came.
            synced.read(block(100), |_| ());
        }
        publisher.publish(machine.transport().clone());
        synced.read(block(on.max(100) / 100 * 100), |_| ());
        synced.read(block(200), |_| ());
        assert_eq!(count.get(), Losses::lost(lost), "the change on {on}");
        // That the past is forgotten is no change.
        machine.advance(Frame::new(on)).unwrap();
        publisher.publish(machine.transport().clone());
        synced.read(block(200), |_| ());
        assert_eq!(
            count.get(),
            Losses::lost(lost),
            "the change on {on}, forgotten"
        );
    }
}

/// An app that gives a command from the frames rendered, and then forgets what is before them, as it
/// does after every block: a change on the first frame of the next one is in time. One a block late
/// is lost, also when it is forgotten at once.
#[test]
fn a_change_on_the_first_frame_not_rendered_is_in_time() {
    const BLOCK: u64 = 480;
    for (given, on, lost) in [
        (BLOCK, At::NextBlock, 0),
        (BLOCK, At::Frame(Frame::new(BLOCK)), 0),
        (0, At::Frame(Frame::new(2 * BLOCK)), 0),
        (0, At::NextBlock, 1),
        (0, At::Frame(Frame::new(BLOCK - 1)), 1),
    ] {
        let mut machine = Machine::new(transport(Playback::Stopped { beat: Beat::ZERO }));
        let (publisher, mut synced, count) = synced(machine.transport());
        synced.read(Frame::ZERO..Frame::new(BLOCK), |_| ());
        machine
            .command(Command::Play { at: on }, Frame::new(given))
            .unwrap();
        for start in [BLOCK, 2 * BLOCK, 3 * BLOCK] {
            machine.advance(Frame::new(start));
            publisher.publish(machine.transport().clone());
            synced.read(Frame::new(start)..Frame::new(start + BLOCK), |_| ());
        }
        assert_eq!(count.get(), Losses::lost(lost), "{on:?} from {given}");
    }
}

#[test]
fn a_skipped_node_wakes_in_the_block_of_a_queued_change() {
    let mut machine = Machine::new(transport(Playback::Stopped { beat: Beat::ZERO }));
    let play = Command::Play {
        at: At::Frame(Frame::new(250)),
    };
    machine.command(play, Frame::ZERO).unwrap();
    let (publisher, mut synced, count) = synced(machine.transport());
    let mut wakes = |start| synced.wakes(Frame::new(start), Samples::new(100));
    assert_eq!(
        [0, 100, 200, 300].map(&mut wakes),
        [false, false, true, true]
    );
    synced.read(Frame::new(300)..Frame::new(400), |_| ());
    assert!(!synced.wakes(Frame::new(400), Samples::new(100)));
    publisher.publish(machine.transport().clone());
    assert!(synced.wakes(Frame::new(500), Samples::new(100)));
    assert_eq!(count.get(), Losses::ZERO);
}
