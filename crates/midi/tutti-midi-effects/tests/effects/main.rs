//! The effects over hand-built packets, with no graph. Every call of an effect goes through
//! [`common::Out`], which makes it under the allocation gate.

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

mod common;
mod schedule;
mod transpose;
