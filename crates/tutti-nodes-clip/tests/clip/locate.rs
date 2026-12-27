//! Locate, then roll: what a clip reports, and what it plays once playback rolls. A [`Machine`]
//! makes the transports, as an app's would. At 120 BPM a beat is 24 000 frames.

use crate::clip_test_setup::*;
use crate::drive::{Built, ClipValue, memory_clip};
use arc_lend::Publisher;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::NodeRig;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Locate, Machine, Roll};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// A machine and the clips that follow it, each in its own setup.
struct Session {
    machine: Machine,
    clips: Vec<ClipTestSetup<f32>>,
}

impl Session {
    fn new(machine: Machine, values: Vec<ClipValue>) -> Self {
        let clips = values
            .into_iter()
            .map(|value| ClipTestSetup::mono(machine.transport().clone(), value))
            .collect();
        Self { machine, clips }
    }

    fn now(&self) -> Frame {
        Frame::new(self.clips[0].frame() as u64)
    }

    fn give(&mut self, command: Command) {
        let now = self.now();
        if let Some(transport) = self.machine.command(command, now).unwrap().transport {
            for setup in &mut self.clips {
                setup.publish(transport.clone());
            }
        }
    }

    /// Renders every clip up to frame `to`, cutting a block where the machine has a change due.
    fn to(&mut self, to: usize) {
        while self.clips[0].frame() < to {
            let now = self.now();
            if let Some(transport) = self.machine.advance(now) {
                for setup in &mut self.clips {
                    setup.publish(transport.clone());
                }
            }
            let due = self
                .machine
                .deadline()
                .map_or(to, |frame| frame.get() as usize);
            let frames = 64.min(to.min(due) - self.clips[0].frame());
            for setup in &mut self.clips {
                setup.block(frames);
            }
        }
    }

    fn report(&self, locate: &mut Locate) {
        for (index, setup) in self.clips.iter().enumerate() {
            locate.report(index, setup.handle.prepared()).unwrap();
        }
    }
}

fn seek(to: f64) -> Command {
    Command::Seek {
        to: Beat::new(to),
        at: At::NextBlock,
    }
}

/// Before a node has rendered it is prepared for nothing; then for the locate count of the
/// transport it rendered under, and again for each further locate. A node that idles wakes for
/// one.
#[test]
fn prepared_reaches_the_locate_count() {
    let mut session = Session::new(Machine::new(stopped(0.0)), vec![ramp_clip(0.0)]);
    let count = session.machine.transport().locates();
    assert_eq!(session.clips[0].handle.prepared(), None);
    session.to(64);
    assert_eq!(session.clips[0].handle.prepared(), Some(count));

    session.clips[0].node.honour_idle(true);
    session.to(192);
    assert!(session.clips[0].node.is_skipped());
    for to in [1.0, 2.0] {
        session.give(seek(to));
        let frame = session.clips[0].frame();
        session.to(frame + 64);
        let count = session.machine.transport().locates();
        assert_eq!(session.clips[0].handle.prepared(), Some(count), "beat {to}");
        session.to(frame + 192);
    }
}

/// A value set is not prepared until the node has rendered from it.
#[test]
fn a_set_while_stopped_prepares_again() {
    let mut session = Session::new(Machine::new(stopped(0.0)), vec![ramp_clip(0.0)]);
    session.to(64);
    let count = session.machine.transport().locates();
    session.clips[0].handle.set(ramp_clip(1.0)).unwrap();
    assert_eq!(session.clips[0].handle.prepared(), None);
    session.to(128);
    assert_eq!(session.clips[0].handle.prepared(), Some(count));
}

/// A node prepared again is prepared for nothing until it renders, and one under a transport of
/// another rate is not prepared.
#[test]
fn a_node_that_cannot_play_is_not_prepared() {
    let config = RenderConfig::default();
    let transport = Publisher::new(stopped(0.0));
    let (mut node, handle) =
        memory_clip(tutti_buffers::ChannelMap::MONO, &transport, Built::Direct);
    handle.set(ramp_clip(0.0)).unwrap();
    let mut first = ClipTestSetup::over(&mut node, handle, transport);
    first.block(64);
    assert!(first.handle.prepared().is_some());
    let ClipTestSetup {
        node: processor,
        handle,
        ..
    } = first;
    drop(processor);
    let _again = NodeRig::prepare(&mut node, config).unwrap();
    assert_eq!(handle.prepared(), None);

    let mut session = Session::new(Machine::new(stopped(0.0)), vec![ramp_clip(0.0)]);
    session.to(64);
    let other = tutti_timeline::Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_44100,
        Samples::new(512),
    );
    session.clips[0].publish(other);
    session.clips[0].block(64);
    assert_eq!(session.clips[0].handle.prepared(), None);
}

/// A locate waits for every clip, and playback then rolls on the frame it was asked for, where
/// each clip is at the located beat: one that starts there at its first sample, and one a beat
/// into its audio fading in.
#[test]
fn a_locate_rolls_once_every_clip_is_prepared_and_lands_on_its_frame() {
    let values = vec![ramp_clip(0.0), ramp_clip(1.0)];
    let mut session = Session::new(Machine::new(stopped(0.0)), values);
    session.to(64);
    session.give(seek(1.0));
    let now = session.now();
    let count = session.machine.advance(now).unwrap().locates();
    let transport = session.machine.transport().clone();
    for setup in &mut session.clips {
        setup.publish(transport.clone());
    }
    let bound = Some(Samples::new(48_000));
    let mut locate = Locate::new(count, Beat::new(1.0), 2, now, bound);
    session.report(&mut locate);
    assert_eq!(
        locate.poll(now),
        None,
        "no clip has rendered since the seek"
    );
    session.clips[0].block(64);
    session.report(&mut locate);
    assert_eq!(locate.poll(now), None, "one clip has not");
    session.clips[1].block(64);
    session.report(&mut locate);
    assert_eq!(locate.poll(now), Some(Roll::Ready));

    session.give(Command::Play {
        at: At::Frame(Frame::new(500)),
    });
    session.to(700);
    let (first, second) = (session.clips[0].mono_out(), session.clips[1].mono_out());
    check(first, 0..500, |_| 0.0);
    check(second, 0..500, |_| 0.0);
    check(first, 500..700, |n| {
        mix(0.0, ramp(24_000 + n - 500, 0), n - 500)
    });
    check(second, 500..700, |n| ramp(n - 500, 0));
}

/// The output from the frame playback rolls on has the same bits after 1 stopped block and after
/// 100, in a tempo ramp too.
#[test]
fn how_long_the_locate_took_changes_no_bit() {
    let render = |blocks: usize| {
        // A beat map, whose places are read along the ramp's beats.
        let value = ramp_clip(0.25).with_map(beat_map(0.3));
        let mut session = Session::new(Machine::new(ramped()), vec![value]);
        session.give(seek(0.125));
        session.to(17 * blocks);
        let roll = session.clips[0].frame();
        session.give(Command::Play { at: At::NextBlock });
        session.to(roll + 20_000);
        session.clips[0].mono_out()[roll..].to_vec()
    };
    let (once, long) = (render(1), render(100));
    assert!(once[19_000] > 0.0);
    assert_eq!(once.iter().zip(&long).position(|(a, b)| a != b), None);
}

/// A seek and a tempo change queued on one frame: what the pending jump's runs could not show,
/// the snapshot of that frame does, and the clip plays from it under the new tempo, crossfaded
/// from where it was. It stays prepared: the seek's count is what it reports.
#[test]
fn a_tempo_change_on_the_frame_of_a_jump_is_what_the_clip_plays() {
    // Half a second of source a beat: at its own speed at 120 BPM, at half speed at 60.
    let value = ramp_clip(0.0).with_map(beat_map(0.5));
    let mut session = Session::new(Machine::new(playing(0, 0.0)), vec![value]);
    let at = At::Frame(Frame::new(1_000));
    session.give(Command::Seek {
        to: Beat::new(1.0),
        at,
    });
    session.give(Command::Tempo {
        map: TempoMap::constant(Bpm::new(60.0).unwrap()),
        at,
    });
    session.to(1_200);
    // Beat 1 is half a second of source, frame 24 000, and each output frame then half a frame.
    let after =
        |n: usize| 0.5 * (ramp(24_000 + (n - 1_000) / 2, 0) + ramp(24_000 + (n - 999) / 2, 0));
    let out = session.clips[0].mono_out();
    check(out, 0..1_000, |n| ramp(n, 0));
    check(out, 1_000..1_200, |n| mix(ramp(n, 0), after(n), n - 1_000));
    let count = session.machine.transport().locates();
    assert_eq!(session.clips[0].handle.prepared(), Some(count));
}
