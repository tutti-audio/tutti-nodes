//! What a clip says it is ready for: the song, the config and the retries as they are now. The
//! answer is `false` from the call that changes one of them, stays once it is `true` until the next
//! such call, and whoever waits on the graph is notified.

use crate::controls::*;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use tutti_buffers::MaxBlock;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_clip::{Clip, ClipConfig, ClipControls, StreamCapacity, TransportPublisher};
use tutti_rt_notify::{Listener, Notifiers};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, LoopRegion, StopMode};
use tutti_units::{Beat, Bpm, Frame, Gain, Latency, SampleRate, Samples};

/// A failed clip whose source works again, with no retry yet: stopped, playing with nothing left
/// to sound, or playing with what was read before the failure still to sound.
fn failed_clip(case: &str) -> (App, ClipControls, Arc<Switch>) {
    let (mut app, mut transport, controls, switch) = app();
    if case != "stopped" {
        app.send(&mut transport, play());
    }
    app.run(40);
    switch.broken.store(true, SeqCst);
    if case == "stopped" {
        app.send(&mut transport, seek(8.0, At::NextBlock));
    }
    for _ in 0..600 {
        app.run(1);
        if controls.fault().is_some() && (case != "silent" || app.last_block_is_silent()) {
            break;
        }
    }
    if case != "sounding" {
        app.run(10);
    }
    assert!(controls.fault().is_some(), "{case}");
    assert!(controls.is_ready(), "{case}: nothing to wait for");
    switch.broken.store(false, SeqCst);
    (app, controls, switch)
}

/// From the call of `retry` on, a failed clip is not ready until the work has tried again and a
/// block has looked at what it read, also when the work has finished before that block.
#[test]
fn a_retry_is_not_ready_from_the_call_on() {
    for case in ["stopped", "silent", "sounding"] {
        for is_looked_at_first in [true, false] {
            let (mut app, controls, _switch) = failed_clip(case);
            controls.retry();
            assert!(!controls.is_ready(), "{case}: asked");
            assert!(!app.graph.is_ready(), "{case}: asked");
            if is_looked_at_first {
                app.block();
                assert!(!controls.is_ready(), "{case}: not tried again");
            }
            app.serve();
            assert!(!controls.is_ready(), "{case}: tried, not looked at");
            for _ in 0..8 {
                app.block();
                app.serve();
            }
            assert!(controls.is_ready(), "{case}: looked at");
        }
    }
}

/// A failure at a cue leaves all that a stopped clip starts with in its pages. A retry is still not
/// ready before the work has taken it.
#[test]
fn a_retry_is_not_ready_before_the_work_has_taken_it() {
    let mut app = App::new(RenderMode::Realtime);
    let transport = TransportPublisher::new(transport());
    let (sound, switch) = streamed();
    let sound = sound.with_capacity(StreamCapacity {
        cues: 1,
        ..StreamCapacity::default()
    });
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    app.run(10);
    switch.broken.store(true, SeqCst);
    controls.set_cues(&[Beat::new(8.0)]).unwrap();
    app.run(10);
    assert!(controls.fault().is_some(), "the cue's pages failed");
    switch.broken.store(false, SeqCst);
    controls.retry();
    for _ in 0..3 {
        app.block();
        assert!(!controls.is_ready(), "not taken");
    }
    app.serve();
    app.block();
    assert!(controls.is_ready(), "taken and looked at");
}

/// While the song plays, a seek that waits is ready once the pages of its place are in, and then
/// loses nothing when it comes, though no work is served in between. The answer does not change
/// when it comes.
#[test]
fn a_waiting_seek_is_ready_once_its_place_is_read() {
    for publishes in [false, true] {
        let (mut app, mut transport, controls, _) = app();
        app.send(&mut transport, play());
        app.run(20);
        let due = app.now().get() + 48 * BLOCK as u64;
        app.send(&mut transport, seek(8.0, At::Frame(Frame::new(due))));
        // A page at a time, and no more once it says it is ready.
        let mut steps = 0;
        loop {
            app.block();
            if controls.is_ready() {
                break;
            }
            app.step();
            steps += 1;
            assert!(steps < 40, "read");
        }
        assert!(steps > 1, "its place was not read when it was given");
        let lost = controls.losses();
        while app.now().get() < due + 4 * BLOCK as u64 {
            app.block();
            if publishes {
                transport.advance(app.now());
            }
            assert!(controls.is_ready(), "nothing was asked anew");
        }
        assert_eq!(controls.losses().not_loaded, lost.not_loaded);
    }
}

/// A loop that waits is ready once its start is read, so its first wrap loses nothing, though no
/// work is served in between.
#[test]
fn a_waiting_loop_is_ready_once_its_start_is_read() {
    for (from, to) in [(4.0, 17.5), (0.0, 18.0)] {
        let (mut app, mut transport, controls, _) = app();
        app.send(&mut transport, seek(16.0, At::NextBlock));
        app.send(&mut transport, play());
        app.run(20);
        let due = app.now().get() + 48 * BLOCK as u64;
        app.send(&mut transport, looped(from, to, At::Frame(Frame::new(due))));
        // A page at a time, and no more once it says it is ready.
        for step in 0.. {
            app.block();
            if controls.is_ready() {
                break;
            }
            app.step();
            assert!(step < 40, "{from}..{to}: read");
        }
        let lost = controls.losses();
        while app.now().get() < due + 40 * BLOCK as u64 {
            app.block();
            transport.advance(app.now());
        }
        assert_eq!(
            controls.losses().not_loaded,
            lost.not_loaded,
            "{from}..{to}"
        );
    }
}

/// A clip over loaded audio that follows the speed is ready whatever is asked of it.
#[test]
fn a_loaded_clip_has_nothing_to_wait_for() {
    let mut app = App::new(RenderMode::Realtime);
    let mut transport = TransportPublisher::new(transport());
    let (clip, controls) = Clip::new(&transport, audio(), ClipConfig::new(Beat::ZERO)).unwrap();
    assert!(controls.is_ready(), "before it is in a graph");
    app.add(clip);
    for command in [
        play(),
        seek(2.0, At::NextBlock),
        tempo(90.0),
        looped(0.0, 8.0, At::NextBlock),
    ] {
        app.send(&mut transport, command);
        assert!(controls.is_ready());
        assert!(app.graph.is_ready());
        app.block();
    }
    controls
        .set(controls.config().with_gain(Gain::new(0.5)))
        .unwrap();
    assert!(controls.is_ready());
}

fn tempo(bpm: f64) -> Command {
    Command::Tempo {
        map: TempoMap::constant(Bpm::new(bpm).unwrap()),
        at: At::NextBlock,
    }
}

fn looped(from: f64, to: f64, at: At) -> Command {
    Command::Loop {
        region: Some(LoopRegion::new(Beat::new(from), Beat::new(to)).unwrap()),
        at,
    }
}

/// Whether the listener has been notified since it was last asked.
fn is_notified(listener: &mut Listener) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    std::pin::pin!(listener.notified()).poll(&mut cx).is_ready()
}

/// Looks at the clip, and again only when notified, while the graph renders and serves. What the
/// request itself notified is heard before any block, so only what comes later can tell of what a
/// block did. Whether it has learnt that the clip is ready.
fn is_notified_ready(app: &mut App, controls: &ClipControls, listener: &mut Listener) -> bool {
    let mut ready = controls.is_ready();
    for _ in 0..200 {
        app.serve();
        if is_notified(listener) {
            ready = controls.is_ready();
        }
        if ready {
            break;
        }
        app.block();
    }
    ready
}

/// A waiter on the graph's change notifier learns of a clip that has become ready for another
/// config, and for another song: a streamed clip and, with `fft`, one that keeps its pitch, in a
/// graph that plays live and in one that renders offline.
#[test]
fn a_waiter_is_notified_of_every_new_request() {
    let mut clips = vec![("streamed", false, false)];
    if cfg!(feature = "fft") {
        clips.push(("loaded, pitch kept", true, false));
        clips.push(("streamed, pitch kept", true, true));
    }
    for (name, is_kept, is_streamed) in clips {
        for (playing, mode) in [false, true].into_iter().flat_map(|playing| {
            [RenderMode::Realtime, RenderMode::Offline].map(|mode| (playing, mode))
        }) {
            let mut app = App::new(mode);
            let mut transport = TransportPublisher::new(transport());
            let mut config = ClipConfig::new(Beat::ZERO);
            if is_kept {
                config = kept(config);
            }
            let (clip, controls) = if is_streamed || !is_kept {
                Clip::new(&transport, streamed().0, config).unwrap()
            } else {
                Clip::new(&transport, audio(), config).unwrap()
            };
            app.add(clip);
            if playing {
                app.send(&mut transport, play());
            }
            app.run(60);
            assert!(controls.is_ready(), "{name}");
            let (notifiers, _tick) = Notifiers::new();
            let (notifier, mut listener) = notifiers.notifier();
            app.graph.add_change_notifier(notifier);
            app.run(3);
            let _ = is_notified(&mut listener);
            controls
                .set(controls.config().with_gain(Gain::new(0.5)))
                .unwrap();
            assert!(!controls.is_ready(), "{name}: set");
            // Looked at before any block: what comes after has to be notified.
            assert!(
                is_notified_ready(&mut app, &controls, &mut listener),
                "{name}, playing {playing}, {mode:?}: a config"
            );
            app.run(3);
            let _ = is_notified(&mut listener);
            app.send(&mut transport, seek(2.0, At::NextBlock));
            assert!(!controls.is_ready(), "{name}: sought");
            assert!(
                is_notified_ready(&mut app, &controls, &mut listener),
                "{name}, playing {playing}, {mode:?}: a song"
            );
        }
    }
}

/// Offline only the node's processor sees a source fail, and a waiter is notified of it.
#[test]
fn offline_a_waiter_is_notified_of_a_failure() {
    let mut app = App::new(RenderMode::Offline);
    let mut transport = TransportPublisher::new(transport());
    let (sound, switch) = streamed();
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    app.run(10);
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    app.graph.add_change_notifier(notifier);
    app.run(3);
    let _ = is_notified(&mut listener);
    switch.broken.store(true, SeqCst);
    app.send(&mut transport, seek(8.0, At::NextBlock));
    assert!(!controls.is_ready());
    assert!(is_notified_ready(&mut app, &controls, &mut listener));
    assert!(controls.fault().is_some());
}

/// Under a transport at another rate than the graph's a clip is silent, which waiting does not
/// change: it is ready, whoever waits is notified, and back at the graph's rate it is asked anew. A
/// bare publisher wakes nobody, so the clip looks by itself, and soonest while the song plays.
#[test]
fn a_transport_of_another_rate_leaves_nothing_to_wait_for() {
    let mut clips = vec![("streamed", false)];
    if cfg!(feature = "fft") {
        clips.push(("loaded, pitch kept", true));
    }
    for (name, is_kept) in clips {
        let publisher = arc_lend::Publisher::new(transport());
        let config = ClipConfig::new(Beat::ZERO);
        let (clip, controls) = if is_kept {
            Clip::new(&publisher, audio(), kept(config)).unwrap()
        } else {
            Clip::new(&publisher, streamed().0, config).unwrap()
        };
        let mut app = App::new(RenderMode::Realtime);
        app.add(clip);
        app.run(60);
        let (notifiers, _tick) = Notifiers::new();
        let (notifier, mut listener) = notifiers.notifier();
        app.graph.add_change_notifier(notifier);
        app.run(3);
        let _ = is_notified(&mut listener);
        // Asked for through the publisher too, so that nothing but the node notifies the waiter.
        let playing = tutti_timeline::Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        };
        publisher.publish(transport().with_playback(playing).unwrap());
        assert!(!controls.is_ready(), "{name}: played");
        let other = tutti_timeline::Transport::new(
            TempoMap::constant(Bpm::new(120.0).unwrap()),
            Default::default(),
            SampleRate::HZ_44100,
            Samples::new(512),
        );
        publisher.publish(other.with_playback(playing).unwrap());
        assert!(controls.is_ready(), "{name}: nothing to wait for");
        let is_heard = (0..200).any(|_| {
            app.serve();
            app.block();
            app.serve();
            is_notified(&mut listener)
        });
        assert!(is_heard, "{name}");
        assert!(controls.is_ready(), "{name}");
        assert!(controls.losses().other_rate.get() > 0, "{name}");
        publisher.publish(transport());
        assert!(!controls.is_ready(), "{name}: back, not looked at");
        // By its next look, in wall time.
        let start = Instant::now();
        let mut is_ready = false;
        while !is_ready && start.elapsed() < Duration::from_secs(20) {
            app.serve();
            app.block();
            if is_notified(&mut listener) {
                is_ready = controls.is_ready();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(is_ready, "{name}: back");
    }
}

#[cfg(feature = "fft")]
fn kept(config: ClipConfig) -> ClipConfig {
    config.with_pitch(tutti_nodes_clip::ClipPitch::Kept(Default::default()))
}

#[cfg(not(feature = "fft"))]
fn kept(config: ClipConfig) -> ClipConfig {
    config
}

/// A clip that keeps its pitch gets ready under a stopped song wherever the song stands: the pages
/// its priming reads are read, however far off it starts, also past a loop that never comes
/// there.
#[cfg(feature = "fft")]
#[test]
fn a_stopped_song_reads_what_a_priming_reads_however_far_off_the_clip_is() {
    let cases: [(&str, f64, Vec<Command>); 6] = [
        ("past the lookahead", 8.0, vec![]),
        ("far past it", 64.0, vec![]),
        ("at a slow tempo", 2.0, vec![tempo(60.0)]),
        (
            "past a short loop",
            0.25,
            vec![looped(0.0, 0.2, At::NextBlock)],
        ),
        ("past a loop", 24.0, vec![looped(0.0, 8.0, At::NextBlock)]),
        (
            "sought far ahead of it",
            24.0,
            vec![seek(4.0, At::NextBlock)],
        ),
    ];
    for streamed_clip in [true, false] {
        for (name, start, commands) in &cases {
            let mut app = App::new(RenderMode::Realtime);
            let mut transport = TransportPublisher::new(transport());
            let config = kept(ClipConfig::new(Beat::new(*start)));
            let (clip, controls) = if streamed_clip {
                Clip::new(&transport, streamed().0, config).unwrap()
            } else {
                Clip::new(&transport, audio(), config).unwrap()
            };
            app.add(clip);
            for command in commands {
                app.send(&mut transport, command.clone());
                app.block();
                transport.advance(app.now());
            }
            app.run(60);
            assert!(controls.is_ready(), "{name}, streamed {streamed_clip}");
        }
    }
}

/// While the song plays too, a clip that keeps its pitch is ready for a seek long before it
/// sounds.
#[cfg(feature = "fft")]
#[test]
fn a_playing_song_reads_what_a_priming_reads_long_before_it_is_needed() {
    for streamed_clip in [true, false] {
        let mut app = App::new(RenderMode::Realtime);
        let mut transport = TransportPublisher::new(transport());
        let config = kept(ClipConfig::new(Beat::new(16.0)));
        let (clip, controls) = if streamed_clip {
            Clip::new(&transport, streamed().0, config).unwrap()
        } else {
            Clip::new(&transport, audio(), config).unwrap()
        };
        app.add(clip);
        app.send(&mut transport, play());
        app.run(10);
        app.send(&mut transport, seek(2.0, At::NextBlock));
        assert!(!controls.is_ready());
        app.run(40);
        assert!(controls.is_ready(), "streamed {streamed_clip}");
    }
}

/// A vocoder primed for a place where the clip then sounds no longer, as under a slower tempo
/// that has run its audio out, waits for nothing.
#[cfg(feature = "fft")]
#[test]
fn a_tempo_that_runs_the_audio_out_leaves_nothing_to_wait_for() {
    for streamed_clip in [true, false] {
        let mut app = App::new(RenderMode::Realtime);
        let mut transport = TransportPublisher::new(transport());
        let config = kept(ClipConfig::new(Beat::ZERO));
        let (clip, controls) = if streamed_clip {
            Clip::new(&transport, streamed().0, config).unwrap()
        } else {
            Clip::new(&transport, audio(), config).unwrap()
        };
        app.add(clip);
        app.run(40);
        // The priming for 5 s starts, and the tempo changes before its pages are read.
        app.send(&mut transport, seek(10.5, At::NextBlock));
        app.block();
        transport.advance(app.now());
        app.send(&mut transport, tempo(60.0));
        app.run(40);
        assert!(
            controls.is_ready(),
            "streamed {streamed_clip}: past the end"
        );
    }
}

/// A clip taken out and put back has a new processor, which is ready for nothing until it has
/// looked, though nothing else has changed.
#[test]
fn a_clip_put_back_is_asked_anew() {
    let (sound, _) = streamed();
    let transport = TransportPublisher::new(transport());
    let (mut clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    let max_block = MaxBlock::new(Samples::new(64)).unwrap();
    let offline = RenderConfig::new(SampleRate::HZ_48000, max_block, RenderMode::Offline);
    for round in 0..2 {
        let mut rig = NodeRig::prepare(&mut clip, offline).unwrap();
        assert!(!controls.is_ready(), "round {round}: not looked");
        let at = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
        rig.run(Samples::new(64), at).unwrap();
        assert!(controls.is_ready(), "round {round}: looked");
        drop(rig);
        assert!(controls.is_ready(), "round {round}: out of every graph");
    }
}

/// A node that only delays, committed beside a playing clip, asks nothing anew: the answer stays
/// and nothing is lost.
#[test]
fn a_patch_beside_a_clip_asks_nothing_anew() {
    let (mut app, mut transport, controls, _) = app();
    app.send(&mut transport, play());
    app.run(20);
    let lost = controls.losses();
    app.add(crate::graph::Late(Latency::new(Samples::new(100)).unwrap()));
    assert!(controls.is_ready());
    app.run(20);
    assert!(controls.is_ready());
    assert_eq!(controls.losses().not_loaded, lost.not_loaded);
}

/// Offline the node reads for itself: it is ready after the block that looked.
#[test]
fn offline_it_is_ready_after_a_block() {
    let mut app = App::new(RenderMode::Offline);
    let mut transport = TransportPublisher::new(transport());
    let (sound, _) = streamed();
    let (clip, controls) =
        Clip::new(&transport, sound, kept(ClipConfig::new(Beat::new(8.0)))).unwrap();
    app.add(clip);
    for _ in 0..40 {
        app.block();
    }
    assert!(controls.is_ready(), "stopped");
    app.send(&mut transport, play());
    assert!(!controls.is_ready());
    for _ in 0..40 {
        app.block();
    }
    assert!(controls.is_ready(), "playing");
}

/// A song that comes back, as the one a host restores does, is asked anew.
#[test]
fn a_song_that_comes_back_is_asked_anew() {
    let (sound, _) = streamed();
    let mut there = tutti_timeline::Machine::new(transport());
    let first = there.transport().clone();
    let now = Frame::ZERO;
    let publisher = arc_lend::Publisher::new(first.clone());
    let (clip, controls) = Clip::new(&publisher, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    let mut app = App::new(RenderMode::Realtime);
    app.add(clip);
    app.run(10);
    assert!(controls.is_ready());
    there.command(seek(12.0, At::NextBlock), now).unwrap();
    there.advance(now);
    publisher.publish(there.transport().clone());
    app.block();
    assert!(!controls.is_ready(), "the other place is not read");
    publisher.publish(first);
    assert!(!controls.is_ready(), "back, not looked at");
}

/// Numbers that look random and are the same in every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// A clip in an app, with what is done to it.
struct Driven {
    app: App,
    transport: TransportPublisher,
    controls: ClipControls,
    switch: Arc<Switch>,
    done: Vec<String>,
}

impl Driven {
    fn new(numbers: &mut Numbers) -> Self {
        let mut app = App::new(RenderMode::Realtime);
        let transport = TransportPublisher::new(transport());
        let mut config =
            ClipConfig::new(Beat::new([0.0, 0.25, 6.0, 40.0][numbers.below(4) as usize]));
        let is_kept = numbers.below(2) == 0;
        if is_kept {
            config = kept(config);
        }
        let (sound, switch) = streamed();
        let (clip, controls) = Clip::new(&transport, sound, config).unwrap();
        app.add(clip);
        let done = vec![format!("kept {is_kept}")];
        Self {
            app,
            transport,
            controls,
            switch,
            done,
        }
    }

    fn render(&mut self, blocks: u64, is_served: bool) {
        for _ in 0..blocks {
            if is_served {
                self.app.serve();
            }
            self.app.block();
            self.transport.advance(self.app.now());
        }
    }

    /// One thing done to the clip or its song. Whatever asks anew is not ready from that call on.
    fn act(&mut self, numbers: &mut Numbers) {
        let now = self.app.now();
        let later = At::Frame(Frame::new(
            now.get() + BLOCK as u64 * (1 + numbers.below(60)),
        ));
        let at = if numbers.below(2) == 0 {
            later
        } else {
            At::NextBlock
        };
        let beat = numbers.below(16) as f64;
        let command = match numbers.below(10) {
            0 => Some(play()),
            1 => Some(Command::Stop {
                at,
                mode: StopMode::Stop,
            }),
            2 => Some(seek(beat, at)),
            3 => Some(looped(
                beat,
                beat + [0.2, 0.7, 8.0][numbers.below(3) as usize],
                at,
            )),
            4 => Some(tempo([60.0, 181.0][numbers.below(2) as usize])),
            _ => None,
        };
        if let Some(command) = command {
            let before = self.transport.transport().revision();
            self.done.push(format!("@{} {command:?}", now.get()));
            let _ = self.transport.command(command, now);
            if self.transport.transport().revision() != before {
                assert!(
                    !self.controls.is_ready() || self.controls.fault().is_some(),
                    "a song: {:#?}",
                    self.done
                );
            }
            return;
        }
        match numbers.below(3) {
            0 => {
                let gain = Gain::new([0.25, 0.5][numbers.below(2) as usize]);
                self.done.push("gain".into());
                self.controls
                    .set(self.controls.config().with_gain(gain))
                    .unwrap();
                assert!(!self.controls.is_ready(), "a config: {:#?}", self.done);
            }
            1 => {
                self.done.push("a failure and a retry".into());
                self.switch.broken.store(true, SeqCst);
                let _ = self.transport.command(seek(beat + 0.5, At::NextBlock), now);
                self.render(12, true);
                self.switch.broken.store(false, SeqCst);
                if self.controls.fault().is_some() {
                    self.controls.retry();
                    assert!(!self.controls.is_ready(), "a retry: {:#?}", self.done);
                }
            }
            _ => {
                let (blocks, is_served) = (1 + numbers.below(30), numbers.below(3) != 0);
                self.done
                    .push(format!("{blocks} blocks, served {is_served}"));
                self.render(blocks, is_served);
            }
        }
    }
}

/// Random songs, configs and retries, some waiting for their frames: waiting always ends, the
/// answer then stays for as long as nothing is asked, and a stopped clip that says ready loses no
/// more when it plays than one that was given longer.
#[test]
fn whatever_is_asked_waiting_ends_and_the_answer_stays() {
    for seed in 1..=60u64 {
        let drive = || {
            let mut numbers = Numbers(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut driven = Driven::new(&mut numbers);
            for _ in 0..1 + numbers.below(6) {
                driven.act(&mut numbers);
            }
            let is_stopped = numbers.below(2) == 0;
            if is_stopped {
                let _ = driven.transport.cancel_if(driven.app.now(), |_, _| true);
                let stop = Command::Stop {
                    at: At::NextBlock,
                    mode: StopMode::Pause,
                };
                let _ = driven.transport.command(stop, driven.app.now());
            }
            let mut turns = 0;
            while !driven.controls.is_ready() {
                driven.render(1, true);
                turns += 1;
                assert!(turns < 600, "seed {seed} never ready: {:#?}", driven.done);
            }
            (driven, is_stopped)
        };
        let (mut driven, is_stopped) = drive();
        for _ in 0..80 {
            driven.render(1, true);
            assert!(
                driven.controls.is_ready(),
                "seed {seed}: {:#?}",
                driven.done
            );
        }
        if !is_stopped {
            continue;
        }
        // The same again, one of them given those 80 blocks and one not.
        let (mut at_once, _) = drive();
        at_once.render(2, true);
        driven.render(2, true);
        let play_on = |driven: &mut Driven| {
            let before = driven.controls.losses();
            driven.app.send(&mut driven.transport, play());
            driven.render(40, true);
            let after = driven.controls.losses();
            (
                after.not_loaded.get() - before.not_loaded.get(),
                after.unprepared_starts.lost - before.unprepared_starts.lost,
            )
        };
        let (lost, patient) = (play_on(&mut at_once), play_on(&mut driven));
        assert!(
            lost.0 <= patient.0 && lost.1 <= patient.1,
            "seed {seed} lost {lost:?} where {patient:?}: {:#?}",
            at_once.done
        );
    }
}
