//! The test plugin as an Audio Unit.

use objc2_foundation::{NSDate, NSRunLoop};
use tutti_plugin_db::{Format, PluginId};
use tutti_plugin_types::{PluginSource, Reply, TryWaitError};

use crate::app::LIMIT;

pub(crate) const FORMAT: Option<Format> = Some(Format::Au);

/// Makes the test plugin known in this process, which a server has to do itself.
pub(crate) fn register() {
    tutti_shared_plugin::register_au();
}

pub(crate) fn source() -> PluginSource {
    let id: PluginId = "au:aumf/shrd/Ttti".parse().expect("an id");
    id.into()
}

/// The answer of `reply`. A unit in this process is loaded while the main thread's run loop turns,
/// so that is run, and nothing waits.
pub(crate) fn answer<T>(mut reply: Reply<T>) -> T {
    let end = NSDate::dateWithTimeIntervalSinceNow(LIMIT.as_secs_f64());
    loop {
        match reply.try_wait() {
            Ok(answer) => return answer,
            Err(TryWaitError::Failed(error)) => panic!("it does not load: {error}"),
            Err(TryWaitError::Pending) => {
                assert!(end.timeIntervalSinceNow() > 0.0, "no answer");
                let soon = NSDate::dateWithTimeIntervalSinceNow(0.002);
                NSRunLoop::currentRunLoop().runUntilDate(&soon);
            }
        }
    }
}

/// The component state that holds `transcript`: that of an Audio Unit is a property list with it.
pub(crate) fn state_of(format: Format, transcript: Vec<u8>) -> Vec<u8> {
    match format {
        Format::Au => tutti_shared_plugin::state_property_list(&transcript),
        _ => transcript,
    }
}

/// The transcript in the component state `state`.
pub(crate) fn transcript_in(state: &[u8]) -> Vec<u8> {
    tutti_shared_plugin::transcript_blob(state).unwrap_or_else(|| state.to_vec())
}
