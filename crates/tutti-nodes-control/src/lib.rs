#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-control needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod control;
mod designed_values;
mod grid;
mod handoff;
mod places;
mod ports;
mod published;
mod setting;
mod song_lock;
pub mod sync;
mod transport_source;

pub use control::{Control, control_label};
pub use designed_values::DesignedValues;
pub use grid::{ControlInputs, Grid, GridCell, run_range};
pub use handoff::{Handoff, ProcessorAlive};
pub use places::{PlaceReader, PlaceSource, PlaceTable, ReaderInUse, Replacer};
pub use ports::Ports;
pub use published::{
    Published, SyncedTransport, TransportRateError, TransportReadings, transport_grid_cycles,
    transport_grid_position,
};
pub use setting::Setting;
pub use song_lock::{SongLock, transport_runs_evenly};
pub use transport_source::{HostTransportWriter, TransportSource};
