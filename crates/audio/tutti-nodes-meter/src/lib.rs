#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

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
