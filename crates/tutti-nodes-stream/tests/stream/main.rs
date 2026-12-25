//! The sources and the conversion: the memory source's reads, the converted audio against the
//! analytic signal at the new rate and the resampler's measured figures, what does not depend
//! on the chunk, and what a failure leaves in the sink.

mod adapters;
mod convert;
mod failure;
mod memory;
mod steps;
mod support;
