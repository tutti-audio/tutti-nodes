//! The response is a setting: a write to its cell is taken at the next grid point, reaches the
//! analytic gain of the new response, and is heard from the first call after a skip.

use crate::support::{RATE, RESPONSES, SHAPE, filter, script};
use tutti_graph_contract::{InputBlock, Instance, Source, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{amplitude, assert_near, played, played_unwired};
use tutti_nodes_filter::Response;

const CUTOFF: f64 = 1_000.0;
const Q: f64 = 2.0;

/// The gain of each response at its cutoff, from the analog prototype at `s = j`: `Q` for a low-pass,
/// a high-pass and a constant-skirt band-pass, 1 for a band-pass and an all-pass, 0 for a notch.
fn gain_at_cutoff(response: Response) -> f64 {
    match response {
        Response::LowPass | Response::HighPass | Response::ConstantSkirtBandPass => Q,
        Response::BandPass | Response::AllPass => 1.0,
        _ => 0.0,
    }
}

/// A low-pass of 1 kHz and a Q of 2 whose response is written at output frame `frame`.
fn written(response: Response, frame: u64) -> Instance<f64> {
    let (node, controls) = filter::<f64>(Response::LowPass, CUTOFF, Q);
    Instance::new(node).with_tweak_at(frame, move || controls.response.store(response))
}

#[test]
fn every_response_written_to_a_running_filter_has_its_gain_at_the_cutoff() {
    let cycles = CUTOFF / RATE;
    for to in RESPONSES {
        let out = played(
            written(to, 4_807),
            SHAPE,
            &script(96, 480, Source::Sine(cycles), Source::Silence),
        );
        assert_near(
            amplitude(&out, cycles, 4_800),
            gain_at_cutoff(to),
            1e-6,
            &format!("the gain of {to:?} at the cutoff"),
        );
    }
}

#[test]
fn a_response_written_inside_a_stretch_changes_the_output_from_the_next_grid_point() {
    // The write lands at frame 100, inside the stretch 96 to 112, and a tone of 100 Hz (a decade
    // under the cutoff) is passed by the low-pass and stopped by the high-pass.
    let cycles = 100.0 / RATE;
    let steps = script(48, 480, Source::Sine(cycles), Source::Silence);
    let (node, _) = filter::<f64>(Response::LowPass, CUTOFF, Q);
    let before = played_unwired(Instance::new(node), SHAPE, &steps);
    let after = played_unwired(written(Response::HighPass, 100), SHAPE, &steps);
    let first = before
        .iter()
        .zip(&after)
        .position(|(a, b)| a.to_bits() != b.to_bits())
        .unwrap();
    assert!((112..128).contains(&first), "first difference at {first}");
    assert_near(amplitude(&before, cycles, 4_800), 1.0, 0.02, "the low-pass");
    assert!(amplitude(&after, cycles, 4_800) < 0.02);
}

#[test]
fn a_response_written_while_the_filter_is_skipped_is_heard_from_the_first_call_after_it() {
    // The low-pass has rung out and been skipped when the write to a notch lands; the sine at the
    // cutoff that follows is stopped (to the notch's start-up from rest, under 5%), where the
    // low-pass would have given it a gain of Q.
    let cycles = CUTOFF / RATE;
    let sound = |n| vec![InputBlock::new(64, Source::Sine(cycles), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(64, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(80));
    steps.extend(sound(3));
    let at = (3 + 40) * 64;
    let make = |write: bool| {
        move || {
            if write {
                written(Response::Notch, at)
            } else {
                Instance::new(filter::<f64>(Response::LowPass, CUTOFF, Q).0)
            }
        }
    };
    let summary = idle_is_honest(make(true), SHAPE, RenderConfig::default(), &steps).unwrap();
    assert!(summary.skipped > 20, "{} blocks skipped", summary.skipped);
    // Read off renders that skip the node, which it is before the write in block 43.
    let before = render_honouring_idle(make(true)(), SHAPE, RenderConfig::default(), &steps[..43]);
    assert!(before.skipped > 0, "not skipped before the write");
    let peak = |write| {
        let rendered = render_honouring_idle(make(write)(), SHAPE, RenderConfig::default(), &steps);
        let out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
        out[out.len() - 64..]
            .iter()
            .fold(0.0, |peak: f64, y| peak.max(y.abs()))
    };
    assert!(peak(true) < 0.05, "{}", peak(true));
    assert!(peak(false) > 1.0, "{}", peak(false));
}
