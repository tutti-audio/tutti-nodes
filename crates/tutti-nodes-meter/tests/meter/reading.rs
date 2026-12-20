//! The reading a gauge holds.

use tutti_nodes_meter::Reading;
use tutti_units::{Bipolar, Db, Frame};

/// A level is kept to 0.01 dB, with silence `-inf` and "nothing yet" apart from both.
#[test]
fn a_level_is_kept_to_a_hundredth_of_a_decibel() {
    let frame = Frame::new(123_456);
    let read = |db: f64| {
        Reading::new(frame, Some(Db::new(db)))
            .value()
            .unwrap()
            .get()
    };
    assert_eq!(read(-3.014), -3.01);
    assert_eq!(read(0.0), 0.0);
    assert_eq!(read(-120.004), -120.0);
    assert_eq!(read(f64::NEG_INFINITY), f64::NEG_INFINITY);
    assert_eq!(read(f64::NAN), f64::NEG_INFINITY);
    assert_eq!(read(-400.0), f64::NEG_INFINITY);
    assert_eq!(read(1000.0), 327.67);
    assert_eq!(Reading::<Db>::new(frame, None).value(), None);
    assert_eq!(Reading::<Db>::none().frame(), Frame::ZERO);
}

/// A correlation or a balance is kept to 1/32000 and reaches both ends.
#[test]
fn a_bipolar_value_is_kept_to_a_32000th() {
    let frame = Frame::new(1);
    let read = |x: f64| {
        Reading::new(frame, Some(Bipolar::new(x).unwrap()))
            .value()
            .unwrap()
            .get()
    };
    assert_eq!(read(1.0), 1.0);
    assert_eq!(read(-1.0), -1.0);
    assert_eq!(read(0.0), 0.0);
    assert!((read(0.3333) - 0.3333).abs() <= 1.0 / 64_000.0);
}

/// The frame has 48 bits, kept whole and saturated past them; the frame and the level do not
/// disturb each other.
#[test]
fn the_frame_has_48_bits() {
    let level = Some(Db::new(-12.34));
    for frame in [
        0,
        1,
        u64::from(u32::MAX),
        u64::from(u32::MAX) + 1,
        (1 << 48) - 1,
    ] {
        let reading = Reading::new(Frame::new(frame), level);
        assert_eq!(reading.frame(), Frame::new(frame));
        assert_eq!(reading.value(), level);
    }
    assert_eq!(
        Reading::new(Frame::new(1 << 50), level).frame(),
        Frame::new((1 << 48) - 1)
    );
    assert_eq!(
        Reading::new(Frame::new(u64::MAX), level).frame(),
        Frame::new((1 << 48) - 1)
    );
}
