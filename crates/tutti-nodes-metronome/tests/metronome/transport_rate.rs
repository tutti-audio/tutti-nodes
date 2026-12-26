//! A transport at another rate than the graph's: refused at `prepare`, and one published later is
//! counted and not followed, with no click for as long as it is in force.

use arc_lend::Publisher;
use tutti_nodes_contract::{
    queued_changes_sound_on_their_frames, refuses_the_other_rate, rendered_publishing, song_at,
};
use tutti_nodes_metronome::Metronome;
use tutti_nodes_metronome::tutti_timeline::{At, Command, Machine, Playback, StopMode};
use tutti_units::{Beat, Frame, Losses, SampleRate};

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
        (out, controls.readings.transport_losses.get())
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

#[test]
fn a_queued_change_of_the_song_sounds_on_its_frame() {
    queued_changes_sound_on_their_frames(false, |transport| Metronome::<f64>::new(transport).0);
}

/// A click given on the frame before a queued stop sounds to its end, as one before a stop that comes
/// on the first frame of a block does.
#[test]
fn a_queued_stop_inside_a_block_lets_the_click_ring_out() {
    let playing = song_at(120.0, SampleRate::HZ_48000)
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::new(1.0 - 499.0 / 24_000.0),
        })
        .unwrap();
    let render = |transport| {
        let publisher = Publisher::new(transport);
        rendered_publishing(Metronome::<f64>::new(&publisher).0, 3_000, false, |_| {})
    };
    let mut machine = Machine::new(playing.clone());
    let stop = Command::Stop {
        mode: StopMode::Pause,
        at: At::Frame(Frame::new(500)),
    };
    machine.command(stop, Frame::ZERO).unwrap();
    let got = render(machine.transport().clone());
    assert_eq!(got, render(playing));
}
