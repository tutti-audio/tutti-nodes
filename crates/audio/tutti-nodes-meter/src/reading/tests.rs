//! The cell a reading travels in.

use super::*;

/// A reading comes out bit for bit as it went in, for the values a rounding would change and the
/// frames a 48-bit field would cut.
#[test]
fn a_reading_comes_out_bit_for_bit() {
    let (mut writer, readout) = cell::<Db>();
    for value in [
        1.0 / 3.0,
        -3.014,
        -0.0,
        f64::MIN_POSITIVE / 4.0,
        f64::NEG_INFINITY,
        327.671,
        1e300,
    ] {
        for frame in [0, 1, u64::from(u32::MAX) + 1, 1 << 50, u64::MAX] {
            writer.set(Reading::new(Frame::new(frame), Some(Db::new(value))));
            let got = readout.get();
            assert_eq!(got.frame(), Frame::new(frame));
            assert_eq!(got.value().unwrap().get().to_bits(), value.to_bits());
        }
    }
    let (mut writer, readout) = cell::<Bipolar>();
    let value = Bipolar::new(0.333_333_333_333_333_3).unwrap();
    writer.set(Reading::new(Frame::new(7), Some(value)));
    assert_eq!(readout.get(), Reading::new(Frame::new(7), Some(value)));
}

/// Nothing written reads as nothing measured at frame 0, and a reading of nothing keeps its frame.
#[test]
fn nothing_measured_keeps_its_frame() {
    let (mut writer, readout) = cell::<Db>();
    assert_eq!(readout.get(), Reading::none());
    writer.set(Reading::new(Frame::new(96), None));
    assert_eq!(readout.get(), Reading::new(Frame::new(96), None));
}

/// A reader on another thread never sees a quantity with another reading's frame: the writer
/// writes the pair `(n, n)` and every read has the two equal.
#[test]
fn a_reader_never_pairs_a_quantity_with_another_frame() {
    const WRITES: u64 = 200_000;
    let (mut writer, readout) = cell::<Db>();
    let reader = std::thread::spawn(move || {
        loop {
            let reading = readout.get();
            if let Some(value) = reading.value() {
                assert_eq!(value.get(), reading.frame().get() as f64);
            }
            if reading.frame().get() == WRITES {
                return;
            }
        }
    });
    for n in 1..=WRITES {
        writer.set(Reading::new(Frame::new(n), Some(Db::new(n as f64))));
    }
    reader.join().unwrap();
}
