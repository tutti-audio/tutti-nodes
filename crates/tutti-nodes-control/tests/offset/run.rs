//! A range a processor refuses is silent, and the frames around it are left alone.

use tutti_buffers::{BlockMismatch, ChannelCount, Planes, PlanesMut};
use tutti_nodes_control::run_range;

#[test]
fn a_processor_that_refuses_leaves_silence_in_the_range_and_nothing_outside_it() {
    let input = [1.0f32; 8];
    let mut output = [9.0f32; 8];
    let mut planes = PlanesMut::new(&mut output, ChannelCount::MONO).unwrap();
    run_range(
        &Planes::new(&input, ChannelCount::MONO).unwrap(),
        &mut planes,
        2..6,
        |_| {
            Err(BlockMismatch::Output {
                expected: ChannelCount::MONO,
                found: ChannelCount::STEREO,
            })
        },
    );
    assert_eq!(output, [9.0, 9.0, 0.0, 0.0, 0.0, 0.0, 9.0, 9.0]);
}

#[test]
fn a_processor_that_accepts_writes_its_range() {
    let input = [1.0f32; 8];
    let mut output = [9.0f32; 8];
    let mut planes = PlanesMut::new(&mut output, ChannelCount::MONO).unwrap();
    run_range(
        &Planes::new(&input, ChannelCount::MONO).unwrap(),
        &mut planes,
        2..6,
        |block| {
            let (input, mut output) = block.split();
            output.plane_mut(0).copy_from_slice(input.plane(0));
            Ok(())
        },
    );
    assert_eq!(output, [9.0, 9.0, 1.0, 1.0, 1.0, 1.0, 9.0, 9.0]);
}
