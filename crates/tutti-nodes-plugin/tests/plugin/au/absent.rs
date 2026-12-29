//! A system with no Audio Units.

use tutti_nodes_plugin::tutti_plugin::TryWaitError;
use tutti_nodes_plugin::tutti_plugin::in_process::Reply;
use tutti_nodes_plugin::tutti_plugin::{Error, Format, PluginSource};

pub(crate) const FORMAT: Option<Format> = None;

pub(crate) fn register() {}

pub(crate) fn source() -> PluginSource {
    unreachable!("this system has no Audio Units")
}

/// Every plugin here is loaded when the call returns.
pub(crate) fn answer<T>(mut reply: impl std::borrow::BorrowMut<Reply<T>>) -> T {
    let reply = reply.borrow_mut();
    reply.try_wait().expect("it loads")
}

/// The answer of a load that may fail.
pub(crate) fn answer_of<T>(mut reply: Reply<T>) -> Result<T, Error> {
    match reply.try_wait() {
        Ok(answer) => Ok(answer),
        Err(TryWaitError::Failed(error)) => Err(error),
        Err(TryWaitError::Pending) => panic!("no answer"),
    }
}

/// The transcript in a state the test plugin saved.
pub(crate) fn transcript(state: &[u8]) -> Vec<u8> {
    state.to_vec()
}

/// A state with `script`, in the form of `_state`.
pub(crate) fn state_like(_state: &[u8], script: Vec<u8>) -> Vec<u8> {
    script
}
