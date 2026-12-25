//! The table of every node of the repository, with the latency each states, and the checks each
//! entry runs (N111). `docs/check-nodes.sh` refuses a node the table lacks.
//!
//! An entry runs, at f32 and at f64: the node declares the stated latency; for an entry whose path
//! is [`Path::Impulse`], an impulse comes out that many frames late, and for one whose path is
//! [`Path::GroupDelay`], a tone's fundamental is delayed by that many; a node with audio outputs
//! writes every sample; a node with any output gives the same stream however it is cut into blocks,
//! and the same at both widths within the stated bound; and no call allocates. A sink, a node with
//! no output, gives the same checks of its readings: the same however the stream is cut and with or
//! without its idle reports, the same at both widths within the bound, and finite after a block of
//! non-finite input.

mod row;
mod sinks;
mod table;

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;
