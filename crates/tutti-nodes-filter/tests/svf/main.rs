//! The state-variable filter node: the checks every node passes, the analytic response of each
//! of its responses, the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod figures;
mod idle;
#[path = "../common/measure.rs"]
mod measure;
mod modulation;
mod precision;
mod support;
