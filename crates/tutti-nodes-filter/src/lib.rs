#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod analog;
mod cut;
mod design;
mod diode;
mod ladder;
mod runner;
mod sallen_key;
mod svf;

pub use analog::AnalogControls;
pub use cut::{Cut, CutControls};
pub use design::{GRID, MAX_DRIVE, MIN_CUTOFF, Response};
pub use diode::{DiodeLadder, DiodeSaturation};
pub use ladder::{Ladder, LadderSaturation, LadderType};
pub use sallen_key::{SallenKey, SallenKeyMode, SallenKeySaturation};
pub use svf::{Svf, SvfControls};

pub use tutti_dsp_recursive_design::{
    CutAlignment, CutDesign, EllipticTolerances, FilterType, LinkwitzRileyOrder, Order,
    PassbandRipple, StopbandAttenuation,
};
