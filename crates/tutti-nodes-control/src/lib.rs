#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod aimed;
mod control;
mod grid;
mod setting;

pub use aimed::Aimed;
pub use control::Control;
pub use grid::{Grid, GridCell, run_range};
pub use setting::Setting;
