//! A conversion in steps: what the chunk bounds, what it does not change, and what a
//! conversion given up leaves.

use std::ops::ControlFlow;

use tutti_nodes_stream::{ClipSource, Conversion, DEFAULT_CHUNK};
use tutti_units::Frame;

use crate::support::{Script, chunk, empty_sink, plane, sine, sine_at};

/// The bits of the conversion of `source`, stepped with `frames` at most a step.
fn stepped(source: Script<f64>, to: u32, frames: usize) -> Vec<u64> {
    let conversion = Conversion::<f64, _, _>::new(source, empty_sink(to)).expect("a conversion");
    let out = conversion
        .with_chunk(chunk(frames))
        .run()
        .expect("the conversion runs");
    plane(&out, 0).iter().map(|x| x.to_bits()).collect()
}

#[test]
fn the_samples_do_not_depend_on_the_chunk_or_the_reads() {
    let signal = sine(997.0, 44_100, 20_000);
    for to in [48_000, 22_050, 44_100] {
        let source = || Script::<f64>::new(&signal, 44_100);
        let whole = stepped(source(), to, DEFAULT_CHUNK.get());
        for frames in [1, 7, 1_000, 4_116, usize::MAX] {
            assert!(
                stepped(source(), to, frames) == whole,
                "chunk {frames} to {to}"
            );
        }
        let mut short = source();
        short.per_read = 13;
        assert!(
            stepped(short, to, DEFAULT_CHUNK.get()) == whole,
            "short reads to {to}"
        );
    }
}

#[test]
fn a_step_reads_at_most_a_chunk_and_progress_reaches_the_length() {
    for to in [48_000, 44_100] {
        let source = Script::<f32>::new(&sine(440.0, 44_100, 10_000), 44_100);
        let mut conversion = Conversion::<f32, _, _>::new(source, empty_sink(to))
            .expect("a conversion")
            .with_chunk(chunk(3_000));
        let length = conversion.length();
        let mut written = Vec::new();
        while conversion.step().expect("a step") == ControlFlow::Continue(()) {
            written.push(conversion.written());
        }
        assert_eq!(
            written.len(),
            3,
            "three steps of 3000 frames, then the last 1000"
        );
        assert!(written.windows(2).all(|w| w[0] < w[1]), "{written:?}");
        assert!(written[2] < length);
        assert_eq!(conversion.written(), length);
        assert_eq!(
            conversion.step().expect("done stays done"),
            ControlFlow::Break(())
        );
        let (source, out) = conversion.into_parts();
        assert_eq!(out.frames(), length);
        assert_eq!(source.most_asked, 3_000);
    }
}

#[test]
fn a_conversion_given_up_leaves_the_first_part() {
    let mut out = empty_sink::<f64>(48_000);
    let source = Script::<f64>::new(&sine(1_000.0, 44_100, 44_100), 44_100);
    let mut conversion = Conversion::<f64, _, _>::new(source, &mut out)
        .expect("a conversion")
        .with_chunk(chunk(10_000));
    assert_eq!(
        conversion.step().expect("a step"),
        ControlFlow::Continue(())
    );
    assert_eq!(
        conversion.step().expect("a step"),
        ControlFlow::Continue(())
    );
    let written = conversion.written().get();
    drop(conversion);
    assert_eq!(out.frames().get(), written);
    // Two blocks of 4116 frames short of the 20000 read at most, less the delay.
    assert!(written > 15_000 && written < 21_769, "{written}");
    for (i, y) in plane(&out, 0).into_iter().enumerate().skip(6_000) {
        assert!((y - sine_at(1_000.0, 48_000, i)).abs() < 2e-9, "frame {i}");
    }
}

#[test]
fn a_source_read_before_is_converted_from_its_start() {
    let mut source = Script::<f64>::new(&[0.5, -0.5, 0.25], 48_000);
    source.position = 2;
    assert_eq!(ClipSource::<f64>::position(&source), Frame::new(2));
    let out = Conversion::<f64, _, _>::new(source, empty_sink(48_000))
        .expect("a conversion")
        .run()
        .expect("the conversion runs");
    assert_eq!(plane(&out, 0), [0.5, -0.5, 0.25]);
}
