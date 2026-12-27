//! The two hostings of a plugin: in a server, and in the app's own process.

use tutti_buffers::Float;
use tutti_plugin::{in_process, server};

use crate::hosted::Hosted;
use crate::in_process::InProcessData;
use crate::in_server::InServerData;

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
    /// Closes the plugin, off the audio thread.
    #[doc(hidden)]
    fn close<F: Float>(
        hosting_data: &mut Self::HostingData<F>,
        processor: Option<Self::Processor<F>>,
    );
}

impl Hosting for InServer {
    type Processor<F: Float> = server::Processor<F>;
    type HostingData<F: Float> = InServerData<F>;

    fn close<F: Float>(
        hosting_data: &mut Self::HostingData<F>,
        processor: Option<Self::Processor<F>>,
    ) {
        hosting_data.close(processor);
    }
}

impl Hosting for InProcess {
    type Processor<F: Float> = in_process::Processor<F>;
    type HostingData<F: Float> = InProcessData;

    fn close<F: Float>(
        hosting_data: &mut Self::HostingData<F>,
        processor: Option<Self::Processor<F>>,
    ) {
        hosting_data.close(processor);
    }
}
