//! The fade of voices cut at once, against its straight line. The fades are added and mixed
//! under `assert_no_alloc`.

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use tutti_nodes_cut::CutFade;
use tutti_units::Samples;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

fn fade<const N: usize>() -> CutFade<f64, N> {
    CutFade::new(Samples::new(4))
}

#[test]
fn a_voice_falls_in_a_straight_line_on_top_of_what_the_output_holds() {
    let mut fade = fade::<1>();
    let voice = [8.0, 8.0, -4.0, 4.0, 100.0];
    let mut out = [1.0; 6];
    assert!(fade.is_empty());
    assert_no_alloc(|| fade.add([&voice], |_, _| 1.0));
    assert!(!fade.is_empty());
    assert_no_alloc(|| fade.mix_into([&mut out]));
    // The voice's frames by 1, 3/4, 1/2 and 1/4; its fifth is past the fade.
    assert_eq!(out, [9.0, 7.0, -1.0, 2.0, 1.0, 1.0]);
    assert!(fade.is_empty());
}

#[test]
fn each_output_takes_its_gain_at_each_frame() {
    let mut fade = fade::<2>();
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
    fade.add([&[8.0; 4], &[16.0; 4]], |output, frame| {
        if output == 0 { 2.0 } else { frame as f64 }
    });
    fade.mix_into([&mut left, &mut right]);
    assert_eq!(left, [16.0, 12.0, 8.0, 4.0]);
    assert_eq!(right, [0.0, 12.0, 16.0, 12.0]);
}

#[test]
fn fades_that_overlap_are_summed_however_the_frames_are_cut() {
    let mut fade = fade::<1>();
    let voice = [8.0; 4];
    let mut out = [0.0; 8];
    let (first, rest) = out.split_at_mut(2);
    assert_no_alloc(|| {
        fade.add([&voice], |_, _| 1.0);
        fade.mix_into([first]);
        fade.add([&voice], |_, _| 1.0);
    });
    let (second, third) = rest.split_at_mut(3);
    assert_no_alloc(|| {
        fade.mix_into([second]);
        fade.mix_into([third]);
    });
    // 8, 6, 4, 2 from frame 0 and again from frame 2.
    assert_eq!(out, [8.0, 6.0, 12.0, 8.0, 4.0, 2.0, 0.0, 0.0]);
    assert!(fade.is_empty());
}

#[test]
fn clear_drops_every_fade() {
    let mut fade = fade::<1>();
    fade.add([&[8.0; 4]], |_, _| 1.0);
    assert_no_alloc(|| fade.clear());
    assert!(fade.is_empty());
    // Nothing of the dropped fade comes back under the next one.
    fade.add([&[0.0; 4]], |_, _| 1.0);
    let mut out = [0.0; 4];
    fade.mix_into([&mut out]);
    assert_eq!(out, [0.0; 4]);
}

/// A frame the call passes is over on every channel: one given a shorter slice than the first
/// loses what it had no room for, and no later fade hears it.
#[test]
fn a_shorter_channel_leaves_nothing_in_the_fade() {
    let mut fade = CutFade::<f64, 2>::new(Samples::new(4));
    fade.add([&[1.0; 4], &[1.0; 4]], |_, _| 1.0);
    fade.mix_into([&mut [0.0; 4], &mut [0.0; 2]]);
    assert!(fade.is_empty());

    fade.add([&[0.0; 4], &[0.0; 4]], |_, _| 1.0);
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
    fade.mix_into([&mut left, &mut right]);
    assert_eq!((left, right), ([0.0; 4], [0.0; 4]));
}
