//! A transport at another rate than the graph's: refused at `prepare`, and one published later is
//! counted and not followed, the wave running on as it was.

use arc_lend::Publisher;
use tutti_buffers::ChannelMap;
use tutti_graph_node::Node;
use tutti_nodes_contract::{
    assert_near, queued_changes_sound_on_their_frames, refuses_the_other_rate, rendered_publishing,
    song_at,
};
use tutti_nodes_modulator::tutti_timeline::Transport;
use tutti_nodes_modulator::{AutoPan, LfoWave, Tremolo};
use tutti_rt_metrics::SharedCounter;
use tutti_units::{BeatDuration, Bipolar, Losses, SampleRate};

const FRAMES: u64 = 60_000;
/// Where the transport of another rate is published, and where the next good one is.
const OTHER: u64 = 20_000;
/// A new tempo ahead of it, so that what runs on is what was last followed.
const CHANGE: u64 = 10_000;
const AGAIN: u64 = 40_000;

type Made = (Box<dyn Node<f64>>, SharedCounter<Losses>);

fn tremolo(transport: &Publisher<Transport>) -> Made {
    let (node, controls) = Tremolo::synced(
        ChannelMap::MONO,
        LfoWave::Sine,
        transport,
        BeatDuration::new(0.5),
        Bipolar::MAX,
    );
    (Box::new(node), controls.readings.transport_losses)
}

fn pan(transport: &Publisher<Transport>) -> Made {
    let (node, controls) = AutoPan::synced(
        LfoWave::Sine,
        transport,
        BeatDuration::new(0.5),
        Bipolar::MAX,
    );
    (Box::new(node), controls.readings.transport_losses)
}

/// Makes a node that reads `transport`.
type Make = fn(&Publisher<Transport>) -> Made;

const NODES: [(&str, Make); 2] = [("tremolo", tremolo), ("auto pan", pan)];

#[test]
fn a_transport_of_another_rate_than_the_graphs_is_refused() {
    for (_, make) in NODES {
        let transport = Publisher::new(song_at(120.0, SampleRate::HZ_44100));
        refuses_the_other_rate(make(&transport).0);
    }
}

// The node is rendered twice, to a transport at 150 beats a minute from `AGAIN`: once with nothing
// else published, and once with a transport of another rate, at another tempo, from `OTHER`.
#[test]
fn a_later_one_is_counted_and_the_wave_runs_on_as_it_was() {
    for (name, make) in NODES {
        let render = |other: bool| {
            let transport = Publisher::new(song_at(120.0, SampleRate::HZ_48000));
            let (node, count) = make(&transport);
            let samples = rendered_publishing(node, FRAMES, true, |start| {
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
            (samples, count.get())
        };
        let (want, none) = render(false);
        let (got, one) = render(true);
        assert_eq!(
            (none, one),
            (Losses::default(), Losses::refused(1)),
            "{name}"
        );
        for (frame, (&got, &want)) in got.iter().zip(&want).enumerate() {
            assert_near(got, want, 1e-6, &format!("{name}, frame {frame}"));
        }
    }
}

#[test]
fn a_queued_change_of_the_song_sounds_on_its_frame() {
    for (name, make) in NODES {
        println!("{name}");
        queued_changes_sound_on_their_frames(true, |transport| make(transport).0);
    }
}
