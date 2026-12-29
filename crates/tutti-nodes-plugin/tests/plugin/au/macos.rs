//! The test plugin as an Audio Unit.

use objc2_foundation::{NSDate, NSRunLoop};
use tutti_nodes_plugin::tutti_plugin::in_process::Reply;
use tutti_nodes_plugin::tutti_plugin::{Error, Format, PluginId, PluginSource, TryWaitError};

use crate::app::LIMIT;

pub(crate) const FORMAT: Option<Format> = Some(Format::Au);

/// Makes the test plugin known in this process.
pub(crate) fn register() {
    tutti_shared_plugin::register_au();
}

pub(crate) fn source() -> PluginSource {
    let id: PluginId = "au:aumf/shrd/Ttti".parse().expect("an id");
    id.into()
}

/// Runs this thread's event loop until the plugin is loaded, as an app's does.
pub(crate) fn answer<T>(mut reply: impl std::borrow::BorrowMut<Reply<T>>) -> T {
    answer_of(reply.borrow_mut()).unwrap_or_else(|error| panic!("it does not load: {error}"))
}

/// The answer of a load that may fail.
pub(crate) fn answer_of<T>(mut reply: impl std::borrow::BorrowMut<Reply<T>>) -> Result<T, Error> {
    let reply = reply.borrow_mut();
    let end = NSDate::dateWithTimeIntervalSinceNow(LIMIT.as_secs_f64());
    loop {
        match reply.try_wait() {
            Ok(answer) => return Ok(answer),
            Err(TryWaitError::Failed(error)) => return Err(error),
            Err(TryWaitError::Pending) => {
                assert!(end.timeIntervalSinceNow() > 0.0, "no answer");
                let soon = NSDate::dateWithTimeIntervalSinceNow(0.002);
                NSRunLoop::currentRunLoop().runUntilDate(&soon);
            }
        }
    }
}

/// The transcript in a state the test plugin saved: that of an Audio Unit is a property list with it.
pub(crate) fn transcript(state: &[u8]) -> Vec<u8> {
    tutti_shared_plugin::transcript_blob(state).unwrap_or_else(|| state.to_vec())
}

/// A state with `script`, in the form of `state`.
pub(crate) fn state_like(state: &[u8], script: Vec<u8>) -> Vec<u8> {
    if tutti_shared_plugin::transcript_blob(state).is_some() {
        tutti_shared_plugin::state_property_list(&script)
    } else {
        script
    }
}
