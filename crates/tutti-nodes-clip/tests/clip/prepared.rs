//! Locate, then roll, for a streamed clip: what it reports prepared, and what it plays then. A
//! [`Machine`] makes the transports. At 120 BPM a beat is 24 000 frames.

use crate::clip_test_setup::*;
use crate::drive::ClipValue;
use crate::not_loaded::{on_time, run, whole};
use crate::streamed::*;
use tutti_buffers::ChannelMap;
use tutti_dsp_sample::SampleLayout;
use tutti_nodes_clip::StreamCapacity;
use tutti_nodes_clip::tutti_stream::MemorySource;
use tutti_timeline::{At, Command, LocateId, Machine, StopMode};
use tutti_units::{Beat, Frame, Samples, Seconds};

/// A streamed clip of a long ramp from beat 0, on a transport stopped there.
fn at_the_head(capacity: StreamCapacity) -> (Streaming, Machine) {
    let machine = Machine::new(stopped(0.0));
    let source = MemorySource::new(ramps(LONG, 1));
    let transport = machine.transport().clone();
    let streamed = streaming_with(ChannelMap::MONO, source, capacity, transport);
    streamed.handle.set(whole(LONG)).unwrap();
    (streamed, machine)
}

/// Gives `command` to the machine at frame `now`, publishes what it makes, and returns the
/// id of the last move.
fn give(streamed: &mut Streaming, machine: &mut Machine, now: usize, command: Command) -> LocateId {
    let now = Frame::new(now as u64);
    if let Some(transport) = machine.command(command, now).unwrap().transport {
        streamed.transport.publish(transport.clone());
    }
    machine.advance(now);
    let transport = machine.transport().clone();
    let id = transport.locate_id();
    streamed.transport.publish(transport);
    id
}

fn seek(to: f64) -> Command {
    Command::Seek {
        to: Beat::new(to),
        at: At::NextBlock,
    }
}

/// A seek into what is not loaded: not prepared until the feeder has sent the pages there and a
/// block has taken them in; a play then has every frame from the first.
#[test]
fn a_located_clip_is_prepared_once_its_pages_are_in() {
    // A margin of three pages.
    let capacity = StreamCapacity {
        margin: Seconds::new(0.05),
        ..short_sighted()
    };
    let (mut streamed, mut machine) = at_the_head(capacity);
    let mut out = Rendering::over(&mut streamed.node);
    assert_eq!(streamed.handle.prepared(), None);
    load(&mut streamed.feeder);
    out.block(64);
    assert_eq!(
        streamed.handle.prepared(),
        Some(machine.transport().locate_id())
    );

    let id = give(&mut streamed, &mut machine, 64, seek(5.0));
    out.block(64);
    assert_eq!(streamed.handle.prepared(), None, "nothing is loaded there");
    streamed.feeder.fill().unwrap();
    out.block(64);
    assert_eq!(streamed.handle.prepared(), None, "one page is not all");
    load(&mut streamed.feeder);
    assert_eq!(streamed.handle.prepared(), None, "sent is not taken in");
    out.block(64);
    assert_eq!(streamed.handle.prepared(), Some(id));

    let at = out.frame();
    give(
        &mut streamed,
        &mut machine,
        at,
        Command::Play { at: At::NextBlock },
    );
    run(&mut out, &mut streamed, at + 2_048, false);
    on_time(&out.out[0], at + 64..at + 2_048, at.wrapping_sub(120_000));
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
    assert_eq!(streamed.handle.prepared(), Some(id), "rolling");
}

/// The margin is what a locate waits for, not the lookahead.
#[test]
fn a_clip_is_prepared_with_its_margin_in() {
    let capacity = StreamCapacity {
        page: short_sighted().page,
        margin: Seconds::new(0.05),
        ..StreamCapacity::default()
    };
    let (mut streamed, machine) = at_the_head(capacity);
    let mut out = Rendering::over(&mut streamed.node);
    // 2 592 frames: the first three pages.
    for _ in 0..3 {
        streamed.feeder.fill().unwrap();
    }
    out.block(64);
    assert_eq!(
        streamed.handle.prepared(),
        Some(machine.transport().locate_id())
    );
}

/// Where the lookahead is shorter than the margin, it is what a locate waits for: the slots are
/// for no more.
#[test]
fn a_clip_with_a_short_lookahead_is_prepared_with_that_in() {
    let capacity = StreamCapacity {
        // Ten pages, where the lookahead has slots for seven.
        margin: Seconds::new(0.2),
        ..short_sighted()
    };
    let (mut streamed, machine) = at_the_head(capacity);
    let mut out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    out.block(64);
    assert_eq!(
        streamed.handle.prepared(),
        Some(machine.transport().locate_id())
    );
}

/// A value set while stopped that reads elsewhere is prepared once those pages are in.
#[test]
fn a_set_while_stopped_prepares_a_streamed_clip_again() {
    let (mut streamed, machine) = at_the_head(short_sighted());
    let id = machine.transport().locate_id();
    let mut out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    out.block(64);
    let layout = SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_region(Samples::new(100_000)..Samples::new(LONG))
        .unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    out.block(64);
    assert_eq!(streamed.handle.prepared(), None);
    load(&mut streamed.feeder);
    out.block(64);
    assert_eq!(streamed.handle.prepared(), Some(id));
}

/// Rolling, a seek to where nothing is loaded is not prepared until the pages have arrived, and
/// a clip that sounds nowhere near is prepared with no page.
#[test]
fn rolling_it_is_prepared_while_the_frames_ahead_have_their_pages() {
    let (mut streamed, mut machine) = at_the_head(short_sighted());
    let mut out = Rendering::over(&mut streamed.node);
    give(
        &mut streamed,
        &mut machine,
        0,
        Command::Play { at: At::NextBlock },
    );
    run(&mut out, &mut streamed, 1_024, true);
    let id = machine.transport().locate_id();
    assert_eq!(streamed.handle.prepared(), Some(id));
    let id = give(&mut streamed, &mut machine, 1_024, seek(5.0));
    out.block(64);
    assert_eq!(streamed.handle.prepared(), None);
    load(&mut streamed.feeder);
    out.block(64);
    assert_eq!(streamed.handle.prepared(), Some(id));

    let source = MemorySource::new(ramps(LONG, 1));
    let transport = stopped(0.0);
    let mut empty = streaming_with(ChannelMap::MONO, source, short_sighted(), transport);
    let mut out = Rendering::over(&mut empty.node);
    load(&mut empty.feeder);
    out.block(64);
    assert!(empty.handle.prepared().is_some(), "nowhere near");
    assert_eq!(empty.feeder.buffers(), 0);
    let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
    empty
        .handle
        .set(ClipValue::streamed(layout, Beat::new(8.0)))
        .unwrap();
    load(&mut empty.feeder);
    out.block(64);
    assert!(empty.handle.prepared().is_some(), "far off");
    assert_eq!(empty.feeder.buffers(), 0);
}

/// A clip that was ready for one machine's song is not ready for another's until a block has read
/// it, though both machines have had as many changes.
#[test]
fn a_clip_is_not_ready_for_another_machines_song() {
    let (mut streamed, first) = at_the_head(short_sighted());
    let mut out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    out.block(64);
    assert!(streamed.handle.controls.is_ready());

    let other = Machine::new(stopped(2.0));
    assert_eq!(
        first.transport().change_count(),
        other.transport().change_count()
    );
    streamed.transport.publish(other.transport().clone());
    assert!(!streamed.handle.controls.is_ready());
    out.block(64);
    load(&mut streamed.feeder);
    out.block(64);
    assert!(streamed.handle.controls.is_ready());
}

/// Pages that come late in a song that plays are counted as lost, and take nothing of the
/// readiness that was told: waiting cannot bring back what is not heard.
#[test]
fn late_pages_do_not_take_readiness_back_while_the_song_plays() {
    let (mut streamed, mut machine) = at_the_head(short_sighted());
    let mut out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    out.block(64);
    give(
        &mut streamed,
        &mut machine,
        64,
        Command::Play { at: At::NextBlock },
    );
    load(&mut streamed.feeder);
    run(&mut out, &mut streamed, 4_096, true);
    assert!(streamed.handle.controls.is_ready());
    run(&mut out, &mut streamed, 48_000, false);
    assert!(
        streamed.handle.readings.missing.get().lost > 0,
        "pages ran out"
    );
    assert!(streamed.handle.controls.is_ready());
}

/// A stop that waits for its frame is heard of when it is given, so its coming due changes no
/// answer. Where it went back to what is no longer loaded, the play given after it asks anew, and
/// has every frame once the clip says ready.
#[test]
fn a_queued_stop_that_comes_due_changes_no_answer() {
    let (mut streamed, mut machine) = at_the_head(short_sighted());
    let mut out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    out.block(64);
    give(
        &mut streamed,
        &mut machine,
        64,
        Command::Play { at: At::NextBlock },
    );
    load(&mut streamed.feeder);
    run(&mut out, &mut streamed, 24_000, true);
    let due = 48_000;
    let stop = Command::Stop {
        at: At::Frame(Frame::new(due as u64)),
        mode: StopMode::Stop,
    };
    let now = out.frame();
    give(&mut streamed, &mut machine, now, stop);
    run(&mut out, &mut streamed, now + 512, true);
    assert!(streamed.handle.controls.is_ready(), "the stop waits");
    run(&mut out, &mut streamed, due - 512, true);
    assert!(streamed.handle.controls.is_ready(), "the stop still waits");
    run(&mut out, &mut streamed, due + 1_024, false);
    assert!(streamed.handle.controls.is_ready(), "it came due");

    let missing = streamed.handle.readings.missing.get().lost;
    let unprepared = streamed.handle.readings.unprepared_starts.get().lost;
    let now = out.frame();
    give(
        &mut streamed,
        &mut machine,
        now,
        Command::Play { at: At::NextBlock },
    );
    assert!(
        !streamed.handle.controls.is_ready(),
        "a play is a new request"
    );
    load(&mut streamed.feeder);
    let now = out.frame();
    run(&mut out, &mut streamed, now + 4_096, true);
    assert_eq!(streamed.handle.readings.missing.get().lost, missing);
    assert_eq!(
        streamed.handle.readings.unprepared_starts.get().lost,
        unprepared
    );
}
