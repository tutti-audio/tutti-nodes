//! The sources and the conversion: the memory source's reads, the converted audio against the
//! analytic signal at the new rate and the resampler's measured figures, what does not depend
//! on the chunk, what a failure leaves in the sink, and the voice feeder.

mod adapters;
mod convert;
mod failure;
mod feeder;
mod memory;
mod resampled;
mod steps;
mod support;
mod voice;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
