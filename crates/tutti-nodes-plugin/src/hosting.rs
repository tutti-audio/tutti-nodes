//! The two hostings of a plugin: in a server, and in the app's own process.

use std::any::Any;
use std::sync::Arc;

use tutti_buffers::Float;

use crate::hosted::Hosted;
use crate::in_process::{self, InProcessData};
use crate::in_server::{self, InServerData};

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::InServer {}
    impl Sealed for super::InProcess {}
}

/// A plugin in a server, a process of its own: a crash of it does not take your program down.
#[derive(Debug)]
pub enum InServer {}

/// A plugin in your own process, which stays on the main thread.
#[derive(Debug)]
pub enum InProcess {}

/// Where a [`HostedPlugin`](crate::HostedPlugin) runs: [`InServer`] or [`InProcess`].
///
/// It cannot be implemented outside this crate.
pub trait Hosting: sealed::Sealed + Sized + 'static {
    /// The processor of a plugin hosted so.
    #[doc(hidden)]
    type Processor<F: Float>: Hosted<F>;
    /// What a `HostedPlugin` keeps beside what its nodes borrow.
    #[doc(hidden)]
    type HostingData<F: Float>;
    /// What a node holds so that the plugin stays open while the node is there.
    #[doc(hidden)]
    fn node_keep_alive<F: Float>(
        hosting_data: &Self::HostingData<F>,
    ) -> Option<Arc<dyn Any + Send + Sync>>;
    /// A `HostedPlugin` is dropped. `close` says that the plugin is closed and gives its
    /// processor, for a hosting that closes it with its handle.
    #[doc(hidden)]
    fn drop_handle<F: Float>(
        hosting_data: &mut Self::HostingData<F>,
        close: impl FnOnce() -> Option<Self::Processor<F>>,
    );
}

impl Hosting for InServer {
    type Processor<F: Float> = in_server::Processor<F>;
    type HostingData<F: Float> = Arc<InServerData<F>>;

    fn node_keep_alive<F: Float>(
        hosting_data: &Self::HostingData<F>,
    ) -> Option<Arc<dyn Any + Send + Sync>> {
        Some(Arc::clone(hosting_data) as Arc<dyn Any + Send + Sync>)
    }

    // The last holder closes it, as it is dropped.
    fn drop_handle<F: Float>(
        _: &mut Self::HostingData<F>,
        _: impl FnOnce() -> Option<Self::Processor<F>>,
    ) {
    }
}

impl Hosting for InProcess {
    type Processor<F: Float> = in_process::Processor<F>;
    type HostingData<F: Float> = InProcessData;

    // It cannot leave the thread it was made on, so no node holds it.
    fn node_keep_alive<F: Float>(_: &Self::HostingData<F>) -> Option<Arc<dyn Any + Send + Sync>> {
        None
    }

    fn drop_handle<F: Float>(
        hosting_data: &mut Self::HostingData<F>,
        close: impl FnOnce() -> Option<Self::Processor<F>>,
    ) {
        hosting_data.close(close());
    }
}
