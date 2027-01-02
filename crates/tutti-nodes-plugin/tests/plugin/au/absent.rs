//! A system with no Audio Units.

use tutti_plugin_db::Format;
use tutti_plugin_types::{PluginSource, Reply};

pub(crate) const FORMAT: Option<Format> = None;

pub(crate) fn register() {}

pub(crate) fn source() -> PluginSource {
    unreachable!("this system has no Audio Units")
}

/// Every plugin here is loaded when the call returns.
pub(crate) fn answer<T>(reply: Reply<T>) -> T {
    reply.wait().expect("it loads")
}

/// The component state that holds `transcript`.
pub(crate) fn state_of(_: Format, transcript: Vec<u8>) -> Vec<u8> {
    transcript
}

/// The transcript in the component state `state`.
pub(crate) fn transcript_in(state: &[u8]) -> Vec<u8> {
    state.to_vec()
}
