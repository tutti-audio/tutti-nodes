//! The note logic: General MIDI 2 readings, Universal System Exclusive, MPE zones, Active Sensing and the allocation-free `receive`.

/// Inert outside `assert_no_alloc`, so every test here may also gate a
/// closure on allocating nothing.
#[global_allocator]
static A: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

mod edge;
mod gm2;
mod receive_no_alloc;
mod room;
mod support;
mod table;
mod universal;
mod zones;
