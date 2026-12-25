//! A transport at another rate than the graph's: refused at `prepare`, and one published later is
//! counted and not followed, with no click for as long as it is in force.

use tutti_nodes_contract::{refuses_the_other_rate, rendered_publishing, song_at};
use tutti_nodes_metronome::tutti_timeline::Playback;
use tutti_nodes_metronome::{Metronome, Publisher};
use tutti_units::{Beat, Losses, SampleRate};

const FRAMES: u64 = 120_000;
/// Where the transport of another rate is published, which is inside the click of the second beat,
/// and where the next good one is.
const OTHER: u64 = 24_500;
const AGAIN: u64 = 72_000;

#[test]
fn a_transport_of_another_rate_than_the_graphs_is_refused() {
    let transport = Publisher::new(song_at(120.0, SampleRate::HZ_44100));
    refuses_the_other_rate(Metronome::new(&transport).0);
}

// A stop is what the metronome already gives no beats for, so its output is the oracle.
#[test]
fn a_later_one_is_counted_and_gives_the_clicks_a_stop_gives() {
    let render = |other: bool| {
        let transport = Publisher::new(song_at(120.0, SampleRate::HZ_48000));
        let (node, controls) = Metronome::new(&transport);
        let out = rendered_publishing(node, FRAMES, false, |start| {
            if start == OTHER {
                transport.publish(if other {
                    song_at(90.0, SampleRate::HZ_44100)
                } else {
                    song_at(120.0, SampleRate::HZ_48000)
                        .with_playback(Playback::Stopped { beat: Beat::ZERO })
                        .unwrap()
                });
            }
            if start == AGAIN {
                transport.publish(song_at(120.0, SampleRate::HZ_48000));
            }
        });
        (out, controls.other_rate.get())
    };
    let (want, none) = render(false);
    let (got, one) = render(true);
    assert_eq!((none, one), (Losses::default(), Losses::refused(1)));
    assert_eq!(got, want);
    let sounds = |from: u64, to: u64| got[from as usize..to as usize].iter().any(|&y| y != 0.0);
    assert!(
        sounds(OTHER, OTHER + 500),
        "the click that was sounding rings on"
    );
    assert!(!sounds(30_000, AGAIN), "no click while it is not followed");
    assert!(sounds(AGAIN, FRAMES), "the clicks come back");
}
