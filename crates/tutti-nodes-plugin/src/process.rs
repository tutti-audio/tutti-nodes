use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};

use tutti_plugin::server::{Plugin, Reply, Reports, Server, Timeouts};
use tutti_plugin::{ChildProgram, Error, Host, PluginSource};
use tutti_plugin_types::hosting;

/// Where a plugin of a server runs: in a process of its own, or in a server you give.
///
/// [`HostedPlugin::load`](crate::HostedPlugin::load) and
/// [`HostedPlugin::reload`](crate::HostedPlugin::reload) take one. A process of its own is the
/// choice to make unless you have a reason for another: a plugin that crashes or hangs then ends
/// no other. Plugins that share a server take less memory, and end together.
///
/// From a [`ChildProgram`] it is a new process with the default [`Timeouts`], and from a
/// [`Server`] it is that server. [`new`](Self::new) takes both a program of your own and the
/// limits.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
/// use tutti_nodes_plugin::PluginProcess;
/// use tutti_nodes_plugin::tutti_plugin::server::Timeouts;
///
/// let timeouts = Timeouts::new().with_block(Duration::from_secs(2));
/// let process = PluginProcess::new("/usr/lib/my-app/plugin-server", timeouts);
/// ```
#[derive(Clone)]
pub struct PluginProcess(ServerChoice);

#[derive(Clone)]
enum ServerChoice {
    NewProcess(PathBuf, Timeouts),
    SharedServer(Server),
}

/// A plugin loaded in a server, with that server.
pub(crate) type LoadedInServer = (Server, Plugin, Reports);

impl PluginProcess {
    /// Creates a process of its own that runs `program`, a program that calls
    /// [`ChildProgram::init`], with the limits of `timeouts`.
    #[must_use]
    pub fn new(program: impl AsRef<Path>, timeouts: Timeouts) -> Self {
        Self(ServerChoice::NewProcess(
            program.as_ref().to_path_buf(),
            timeouts,
        ))
    }

    /// Starts the server if it is a new one, and loads `source` in it.
    pub(crate) fn load(self, source: PluginSource, host: &Host) -> Reply<LoadedInServer> {
        match self.0 {
            ServerChoice::SharedServer(server) => {
                // Asked for at once, and not at the first look at the reply.
                let loading = server.load(source, host);
                let mut loading = Box::pin(async move {
                    let (plugin, reports) = loading.await?;
                    Ok::<_, Error>((server, plugin, reports))
                });
                hosting::from_poll(move |cx| loading.as_mut().poll(cx))
            }
            ServerChoice::NewProcess(program, timeouts) => {
                let spawning = Server::spawn(program, timeouts);
                let host = host.clone();
                let mut loading = Box::pin(async move {
                    let server = spawning.await?;
                    let (plugin, reports) = server.load(source, &host).await?;
                    Ok::<_, Error>((server, plugin, reports))
                });
                hosting::from_poll(move |cx| loading.as_mut().poll(cx))
            }
        }
    }
}

impl From<&ChildProgram> for PluginProcess {
    fn from(program: &ChildProgram) -> Self {
        Self::new(program, Timeouts::new())
    }
}

impl From<&Server> for PluginProcess {
    fn from(server: &Server) -> Self {
        Self(ServerChoice::SharedServer(server.clone()))
    }
}

impl fmt::Debug for PluginProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            ServerChoice::NewProcess(program, _) => {
                f.debug_tuple("PluginProcess").field(program).finish()
            }
            ServerChoice::SharedServer(_) => f.write_str("PluginProcess(a shared server)"),
        }
    }
}
