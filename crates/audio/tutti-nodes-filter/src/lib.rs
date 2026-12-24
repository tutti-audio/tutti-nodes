#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-filter needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod analog;
mod bell;
mod comb;
mod crossover;
mod cut;
mod dc_blocker;
mod design;
mod diode;
mod eq;
mod eq_band;
mod graphic;
mod ladder;
mod runner;
mod sallen_key;
mod slew;
mod svf;
mod tilt;

pub use analog::AnalogControls;
pub use bell::Bell;
pub use comb::{Comb, CombControls, CombForm};
pub use crossover::{Crossover, CrossoverControls, SplitCountError};
pub use cut::{Cut, CutControls};
pub use dc_blocker::{DcBlocker, DcBlockerControls};
pub use design::{GRID, MIN_CUTOFF, Response};
pub use diode::{DiodeLadder, DiodeSaturation};
pub use eq::EqControls;
pub use eq_band::{BandShape, EqBand};
pub use graphic::{GraphicBands, GraphicControls, GraphicEq};
pub use ladder::{Ladder, LadderSaturation, LadderType};
pub use sallen_key::{SallenKey, SallenKeyMode, SallenKeySaturation};
pub use slew::{Slew, SlewControls};
pub use svf::{Svf, SvfControls};
pub use tilt::{Tilt, TiltControls};

pub use tutti_dsp_analog_filter::{MAX_DRIVE, MIN_DRIVE};
pub use tutti_dsp_recursive_design::{
    CutAlignment, CutDesign, EllipticTolerances, FilterType, LinkwitzRileyOrder, Order,
    PassbandRipple, StopbandAttenuation,
};
