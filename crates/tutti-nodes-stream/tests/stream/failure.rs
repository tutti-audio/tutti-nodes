//! What a failure leaves in the sink and says about it.

use std::ops::ControlFlow;

use tutti_nodes_stream::{Cause, Conversion, ConversionFailure};
use tutti_units::Samples;

use crate::support::{Broken, Full, Refusing, Script, chunk, convert, empty_sink, plane, sine};

/// A source of 20000 frames that breaks at frame 9000.
fn breaking() -> Script<f64> {
    let mut source = Script::new(&sine(1_000.0, 44_100, 20_000), 44_100);
    source.breaks_at = Some(9_000);
    source
}

#[test]
fn a_source_that_fails_leaves_the_conversion_of_what_came_before() {
    // (the sink's rate, 9000 frames at it rounded up)
    for (to, converted) in [(48_000, 9_796), (44_100, 9_000)] {
        // What a source of those 9000 frames converts to.
        let expected = convert::<f64>(&sine(1_000.0, 44_100, 9_000), 44_100, to);
        for frames in [1, 1_000, 8_999, 100_000] {
            let failed = Conversion::<f64, _, _>::new(breaking(), empty_sink(to))
                .expect("a conversion")
                .with_chunk(chunk(frames))
                .run()
                .expect_err("the source breaks");
            let ConversionFailure {
                cause,
                read,
                written,
            } = failed.failure;
            assert!(matches!(cause, Cause::Source(Broken::Read)), "{cause:?}");
            assert_eq!(read, Samples::new(9_000), "chunk {frames}");
            assert_eq!(written, Samples::new(converted), "chunk {frames}");
            assert!(plane(&failed.sink, 0) == expected, "chunk {frames} to {to}");
        }
    }
}

#[test]
fn a_source_that_ends_early_is_a_failure() {
    for (to, converted) in [(48_000, 9_796), (44_100, 9_000)] {
        let mut source = Script::<f64>::new(&sine(1_000.0, 44_100, 9_000), 44_100);
        source.frames = 20_000;
        let failed = Conversion::<f64, _, _>::new(source, empty_sink(to))
            .expect("a conversion")
            .run()
            .expect_err("the source ends");
        assert!(matches!(failed.failure.cause, Cause::SourceEndedEarly));
        assert_eq!(failed.failure.read, Samples::new(9_000));
        assert_eq!(failed.failure.written, Samples::new(converted));
        assert_eq!(failed.sink.frames(), Samples::new(converted));
    }
}

#[test]
fn a_seek_that_fails_reads_nothing() {
    let mut source = Script::<f32>::new(&[0.0; 100], 44_100);
    source.seek_breaks = true;
    let failed = Conversion::<f32, _, _>::new(source, empty_sink(48_000))
        .expect("a conversion")
        .run()
        .expect_err("the seek breaks");
    assert!(matches!(failed.failure.cause, Cause::Source(Broken::Seek)));
    assert_eq!(failed.failure.read, Samples::ZERO);
    assert_eq!(failed.failure.written, Samples::ZERO);
}

#[test]
fn a_sink_that_refuses_stops_the_conversion() {
    for to in [48_000, 44_100] {
        let source = Script::<f64>::new(&sine(1_000.0, 44_100, 20_000), 44_100);
        let failed = Conversion::<f64, _, _>::new(source, Refusing::new(to, 1))
            .expect("a conversion")
            .run()
            .expect_err("the sink refuses");
        assert!(matches!(failed.failure.cause, Cause::Sink(Full)));
        // The frames of the one write it took.
        assert!(failed.sink.frames > 0);
        assert_eq!(failed.failure.written, Samples::new(failed.sink.frames));
    }
}

#[test]
fn a_source_failure_stays_the_cause_when_the_sink_refuses_the_rest() {
    let failed = Conversion::<f64, _, _>::new(breaking(), Refusing::new(48_000, 0))
        .expect("a conversion")
        .with_chunk(chunk(100_000))
        .run();
    // The sink refuses the first block, before the source reaches the frame that breaks.
    let cause = failed.expect_err("the sink refuses").failure.cause;
    assert!(matches!(cause, Cause::Sink(Full)));
    let mut source = breaking();
    source.breaks_at = Some(100);
    let failed = Conversion::<f64, _, _>::new(source, Refusing::new(48_000, 0))
        .expect("a conversion")
        .run()
        .expect_err("both fail");
    assert!(matches!(failed.failure.cause, Cause::Source(Broken::Read)));
    assert_eq!(failed.failure.read, Samples::new(100));
    assert_eq!(failed.failure.written, Samples::ZERO);
}

#[test]
fn a_failed_conversion_takes_no_further_step() {
    let mut conversion =
        Conversion::<f64, _, _>::new(breaking(), empty_sink::<f64>(48_000)).expect("a conversion");
    let first = loop {
        match conversion.step() {
            Ok(ControlFlow::Continue(())) => {}
            Ok(ControlFlow::Break(())) => panic!("the source breaks"),
            Err(failure) => break failure,
        }
    };
    let again = conversion.step().expect_err("failed before");
    assert!(matches!(again.cause, Cause::AlreadyFailed));
    assert_eq!((again.read, again.written), (first.read, first.written));
    assert_eq!(conversion.written(), first.written);
}
