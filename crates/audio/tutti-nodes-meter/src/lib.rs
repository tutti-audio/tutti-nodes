#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-meter needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod level;
mod loudness;
mod reading;
mod stereo;
mod true_peak;

pub use level::{
    Level, LevelControls, LevelMeter, LevelReadings, MAX_TIME, PEAK_FALL_TIME, RMS_TIME,
};
pub use loudness::{LoudnessControls, LoudnessMeter, LoudnessReadings};
pub use reading::{Reading, ReadingValue, Readout, Reset};
pub use stereo::{STEREO_TIME, StereoControls, StereoMeter, StereoReadings};
pub use true_peak::{TruePeakControls, TruePeakMeter, TruePeakReadings};

// A reading is taken, and a meter cleared, from any thread.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<Readout<tutti_units::Db>>();
    shared_between_threads::<Reset>();
    shared_between_threads::<LevelReadings>();
};
