//! A transport at another rate than the graph's: refused at `prepare`, and one published later is
//! counted and not followed, the node doing what it does at a stop.

use arc_lend::Publisher;
use tutti_graph_node::Node;
use tutti_nodes_contract::{
    heard_publishing, queued_changes_are_sent_on_their_frames, refuses_the_other_rate, song_at,
};
use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
use tutti_nodes_midi::tutti_universal_sysex::mtc::{Rate, TimeCode};
use tutti_nodes_midi::{Arpeggiator, ClockOut, MidiClip, MidiDelay, MtcOut, NoteRepeat};
use tutti_rt_metrics::SharedCounter;
use tutti_ump::Ump;
use tutti_units::{Beat, BeatDuration, Losses, SampleRate};

use crate::midi_clip::{at_beats, placed};
use crate::support::{off, on};

const FRAMES: u64 = 90_000;
/// Where the transport of another rate is published, and where the next good one is.
const OTHER: u64 = 30_000;
const AGAIN: u64 = 60_000;

type Made = (Box<dyn Node<f64>>, Box<dyn Fn() -> Losses>);

/// Reads a node's count of the transports it did not follow.
fn reads(counter: SharedCounter<Losses>) -> Box<dyn Fn() -> Losses> {
    Box::new(move || counter.get())
}

fn arpeggiator(transport: &Publisher<Transport>) -> Made {
    let (node, controls) = Arpeggiator::synced(transport, BeatDuration::new(0.25), 7);
    (Box::new(node), reads(controls.readings.transport_losses))
}

fn note_repeat(transport: &Publisher<Transport>) -> Made {
    let (node, controls) = NoteRepeat::synced(transport, BeatDuration::new(0.25));
    (Box::new(node), reads(controls.readings.transport_losses))
}

fn midi_delay(transport: &Publisher<Transport>) -> Made {
    let (node, controls) = MidiDelay::synced(transport, BeatDuration::new(0.25));
    (Box::new(node), reads(controls.readings.transport_losses))
}

fn midi_clip(transport: &Publisher<Transport>) -> Made {
    // A note that sounds across `OTHER`, at 24 000 frames a beat, and one after `AGAIN`.
    // The other notes are where the song of the queued changes goes.
    let clip = at_beats([
        (0.1, on(72, 100)),
        (0.35, off(72)),
        (0.5, on(60, 100)),
        (2.0, off(60)),
        (2.1, on(74, 100)),
        (2.2, off(74)),
        (3.0, on(64, 100)),
        (3.5, off(64)),
        (5.3, on(76, 100)),
        (5.4, off(76)),
    ]);
    let (node, controls) = MidiClip::new(transport, clip, placed()).expect("a clip");
    let losses = Box::new(move || controls.losses().transport);
    (Box::new(node), losses)
}

fn clock_out(transport: &Publisher<Transport>) -> Made {
    let (node, readings) = ClockOut::new(transport);
    (Box::new(node), reads(readings.transport_losses))
}

fn mtc_out(transport: &Publisher<Transport>) -> Made {
    let origin = TimeCode::from_frame_count(0, Rate::Fps25);
    let (node, readings) = MtcOut::new(transport, origin);
    (Box::new(node), reads(readings.transport_losses))
}

/// Makes a node that reads `transport`.
type Make = fn(&Publisher<Transport>) -> Made;

const NODES: [(&str, Make); 6] = [
    ("arpeggiator", arpeggiator),
    ("note repeat", note_repeat),
    ("midi delay", midi_delay),
    ("midi clip", midi_clip),
    ("clock out", clock_out),
    ("mtc out", mtc_out),
];

#[test]
fn a_transport_of_another_rate_than_the_graphs_is_refused() {
    for (_, make) in NODES {
        let transport = Publisher::new(song_at(120.0, SampleRate::HZ_44100));
        refuses_the_other_rate(make(&transport).0);
    }
}

// What each node gives at a stop is pinned by its own tests, so a stop is the oracle: the same
// frames, the same messages.
#[test]
fn a_later_one_is_counted_and_gives_what_a_stop_gives() {
    let keys: Vec<(u64, Ump)> = vec![(0, on(60, 100)), (80_000, off(60))];
    for (name, make) in NODES {
        let render = |other: bool| {
            let good = song_at(120.0, SampleRate::HZ_48000);
            let transport = Publisher::new(good.clone());
            let (node, count) = make(&transport);
            let heard = heard_publishing(node, FRAMES, &keys, |start| {
                if start == OTHER {
                    transport.publish(if other {
                        song_at(90.0, SampleRate::HZ_44100)
                    } else {
                        good.clone()
                            .with_playback(Playback::Stopped { beat: Beat::ZERO })
                            .unwrap()
                    });
                }
                if start == AGAIN {
                    transport.publish(good.clone());
                }
            });
            (heard, count())
        };
        let (want, none) = render(false);
        let (got, one) = render(true);
        assert_eq!(
            (none, one),
            (Losses::default(), Losses::refused(1)),
            "{name}"
        );
        assert_eq!(got, want, "{name}");
        let some = |from: u64, to: u64| got.iter().any(|&(at, _)| (from..to).contains(&at));
        assert!(some(0, OTHER) && some(AGAIN, FRAMES), "{name}: {got:?}");
    }
}

#[test]
fn a_queued_change_of_the_song_is_sent_on_its_frame() {
    let keys = [
        (0, on(60, 100)),
        (9_000, on(64, 100)),
        (9_500, off(64)),
        (45_000, off(60)),
    ];
    for (name, make) in NODES {
        println!("{name}");
        queued_changes_are_sent_on_their_frames(&keys, |transport| make(transport).0);
    }
}
