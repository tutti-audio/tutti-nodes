//! A transport at another rate than the graph's: refused at `prepare`, and one published later is
//! counted and not followed, the LFO running on as it was and the automation holding its value.

use arc_lend::Publisher;
use tutti_nodes_contract::{
    assert_near, queued_changes_sound_on_their_frames, refuses_the_other_rate, rendered_publishing,
    song_at,
};
use tutti_nodes_modulation::tutti_timeline::Transport;
use tutti_nodes_modulation::{Automation, Breakpoint, BreakpointCurve, Law, Lfo, LfoWave};
use tutti_units::{Beat, BeatDuration, Losses, SampleRate};

const FRAMES: u64 = 60_000;
/// Where the transport of another rate is published, and where the next good one is.
const OTHER: u64 = 20_000;
/// A new tempo ahead of it, so that what runs on is what was last followed.
const CHANGE: u64 = 10_000;
const AGAIN: u64 = 40_000;

fn lfo(transport: &Publisher<Transport>) -> (Lfo<f64>, tutti_nodes_modulation::SyncedLfoControls) {
    Lfo::synced(LfoWave::Sine, transport, BeatDuration::new(0.5))
}

/// A rise of 1 over four beats: 1/96 000 a frame at 120 beats a minute.
fn rise() -> BreakpointCurve {
    let point = |at, value| Breakpoint {
        at: Beat::new(at),
        value,
        to_next: Law::Linear,
    };
    BreakpointCurve::try_from(vec![point(0.0, 0.0), point(4.0, 1.0)]).unwrap()
}

#[test]
fn a_transport_of_another_rate_than_the_graphs_is_refused() {
    let transport = Publisher::new(song_at(120.0, SampleRate::HZ_44100));
    refuses_the_other_rate(lfo(&transport).0);
    refuses_the_other_rate(Automation::<f64>::new(&transport, rise()).0);
}

#[test]
fn a_later_one_is_counted_and_the_lfo_runs_on_at_the_speed_it_had() {
    let render = |other: bool| {
        let transport = Publisher::new(song_at(120.0, SampleRate::HZ_48000));
        let (node, controls) = lfo(&transport);
        let wave = rendered_publishing(node, FRAMES, false, |start| {
            if start == CHANGE {
                transport.publish(song_at(100.0, SampleRate::HZ_48000));
            }
            if other && start == OTHER {
                transport.publish(song_at(90.0, SampleRate::HZ_44100));
            }
            if start == AGAIN {
                transport.publish(song_at(150.0, SampleRate::HZ_48000));
            }
        });
        (wave, controls.readings.transport_losses.get())
    };
    let (want, none) = render(false);
    let (got, one) = render(true);
    assert_eq!((none, one), (Losses::default(), Losses::refused(1)));
    for (frame, (&got, &want)) in got.iter().zip(&want).enumerate() {
        assert_near(got, want, 1e-6, &format!("frame {frame}"));
    }
}

#[test]
fn a_later_one_is_counted_and_the_automation_holds_the_value_it_had() {
    let transport = Publisher::new(song_at(120.0, SampleRate::HZ_48000));
    let (node, controls) = Automation::new(&transport, rise());
    let out = rendered_publishing(node, FRAMES, false, |start| {
        if start == OTHER {
            transport.publish(song_at(90.0, SampleRate::HZ_44100));
        }
        if start == AGAIN {
            transport.publish(song_at(120.0, SampleRate::HZ_48000));
        }
    });
    assert_eq!(controls.readings.transport_losses.get(), Losses::refused(1));
    let at = |frame: u64| frame as f64 / 96_000.0;
    for (frame, &got) in (0..).zip(&out) {
        let want = if (OTHER..AGAIN).contains(&frame) {
            at(OTHER - 1)
        } else {
            at(frame)
        };
        assert_near(got, want, 1e-9, &format!("frame {frame}"));
    }
}

#[test]
fn a_queued_change_of_the_song_sounds_on_its_frame() {
    queued_changes_sound_on_their_frames(false, |transport| lfo(transport).0);
    queued_changes_sound_on_their_frames(false, |transport| {
        Automation::<f64>::new(transport, rise()).0
    });
}
