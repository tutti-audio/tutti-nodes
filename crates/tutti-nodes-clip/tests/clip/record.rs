//! The recording example, frame for frame: what a tap took comes out of clips on the frames it
//! went in.

#[path = "../../examples/record.rs"]
mod app;

use tutti_units::Samples;

/// Beat 2 at 120 beats a minute, and beat 1.5 of the loop's second lap, which starts on frame
/// 72 000: none of the three is on a block's edge.
const FROM: u64 = 48_000;
const TO: u64 = 84_000;

#[test]
fn a_take_over_a_loop_comes_out_where_it_was_played() {
    for frame in [FROM, 72_000, TO] {
        assert_ne!(frame % app::BLOCK as u64, 0);
    }
    let played = app::record_and_play(Samples::new(8 * app::BLOCK), 4).unwrap();
    assert_eq!((played.from, played.to), (FROM, TO));
    assert_eq!(played.lost, Samples::ZERO);
    for frame in FROM..TO {
        let expected = [app::performed(frame, 0), app::performed(frame, 1)];
        assert_eq!(played.out[frame as usize], expected, "frame {frame}");
    }
    // Nothing of the take before the punch in or past the punch out.
    for frame in (FROM - 64..FROM).chain(TO..TO + 64) {
        assert_eq!(played.out[frame as usize], [0.0; 2], "frame {frame}");
    }
}

#[test]
fn a_full_tap_counts_its_losses_and_keeps_the_rest_in_place() {
    // A ring of 4 blocks drained every 6 loses 2 blocks in 6.
    let played = app::record_and_play(Samples::new(4 * app::BLOCK), 6).unwrap();
    let mut silent = 0;
    for frame in played.from..played.to {
        let expected = [app::performed(frame, 0), app::performed(frame, 1)];
        match played.out[frame as usize] {
            [0.0, 0.0] => silent += 1,
            got => assert_eq!(got, expected, "frame {frame}"),
        }
    }
    assert!(silent > 0, "nothing was lost");
    assert!(
        silent <= played.lost.get(),
        "{silent} silent frames uncounted"
    );
}

/// The example's own `main` runs.
#[test]
fn the_example_runs() {
    app::main().unwrap();
}
