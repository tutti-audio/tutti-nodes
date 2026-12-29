use std::path::PathBuf;

use tutti_midi_receiver::ChannelSettings;
use tutti_param::ParamId;
use tutti_plugin_types::tutti_plugin_db::PluginId;
use tutti_plugin_types::{Layout, PluginSource, PortConfigId, Ports, State};
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{Normalized, Semitones};

/// Everything to keep of a plugin in a project.
///
/// [`HostedPlugin::save`](crate::HostedPlugin::save) returns one. To load the plugin again as it
/// was, pass it to [`HostedPlugin::load_saved`](crate::HostedPlugin::load_saved). With the `serde`
/// feature it is written and read whole, in any format. The library puts no file beside it and
/// keeps no path of its own.
///
/// # What is in it when the plugin has ended
///
/// A plugin that has ended can still be saved. [`has_current_state`](Self::has_current_state) is
/// then `false`, and the value has the last state known, which is the one it was last saved or
/// restored with, or else loaded with, or none, and the values of the parameters as they are now.
/// What the user changed in the plugin's window after that state and that no parameter has, such as
/// a sample chosen in it, is lost.
///
/// # Examples
///
/// Loading a plugin as it was saved:
///
/// ```no_run
/// use tutti_graph::WorkQueue;
/// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, SavedPlugin};
/// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
/// use tutti_nodes_plugin::tutti_plugin::{ChildProgram, Host};
///
/// fn open(program: &ChildProgram, queue: &WorkQueue, saved: &SavedPlugin) {
///     let config = HostedConfig::new(&RenderConfig::default());
///     let host = Host::new("my app", "1.0");
///     let loading = HostedPlugin::<f32>::load_saved(program, saved, &host, config, queue);
/// }
/// ```
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct SavedPlugin {
    /// Which plugin it is.
    pub id: PluginId,
    /// The file it was loaded from, or `None` for one the system finds by its id, as it does an
    /// Audio Unit, and for one you loaded yourself and
    /// [handed over](crate::HostedPlugin::from_plugin). A CLAP or VST 3 plugin needs a path to
    /// be loaded.
    ///
    /// A path is that of one computer, and can hold the name of its user: mind that where a
    /// project is shared. For a plugin that has moved, or on another computer, look the
    /// [id](Self::id) up in your own scan and load the value [with that path](Self::with_path):
    ///
    /// ```
    /// use std::path::Path;
    /// use tutti_nodes_plugin::SavedPlugin;
    /// use tutti_nodes_plugin::tutti_plugin_types::tutti_plugin_db::PluginId;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let id: PluginId = "clap:org.example.synth".parse()?;
    /// let saved = SavedPlugin::new(id).with_path("/old/place/Synth.clap");
    /// // What your scan found for `saved.id`.
    /// let found = Path::new("/usr/lib/clap/Synth.clap");
    /// let moved = saved.with_path(found);
    /// assert_eq!(moved.path.as_deref(), Some(found));
    /// # Ok(())
    /// # }
    /// ```
    pub path: Option<PathBuf>,
    /// The plugin's name, to show while it cannot be loaded.
    pub name: String,
    /// Who made it, where the plugin says.
    pub vendor: Option<String>,
    /// The version it had when it was saved, where the plugin says.
    pub version: Option<String>,
    /// The plugin's own state, or `None` where none was ever asked of it.
    pub state: Option<State>,
    /// What the app chose of how it is loaded.
    pub settings: PluginSettings,
    /// Whether it passed its input on without processing it, or `None` to leave that as the
    /// plugin has it. A plugin that cannot be bypassed plays, whatever this says.
    pub is_bypassed: Option<bool>,
    /// Whether the state is of the moment of saving. It is `false` for a plugin that had ended.
    pub has_current_state: bool,
    /// The parameters that can be written, with their values.
    pub parameters: Vec<SavedParameter>,
    /// Its audio and event ports.
    pub ports: Ports,
}

impl SavedPlugin {
    /// Creates a value of the plugin `id` with nothing but its defaults.
    ///
    /// That is all [`load_saved`](crate::HostedPlugin::load_saved) needs for an Audio Unit. A
    /// CLAP or VST 3 plugin also needs the file it is in: give it
    /// [`with_path`](Self::with_path).
    ///
    /// Use it for a state an app kept by itself, with [`with_state`](Self::with_state). Where the
    /// project kept no id, [load](crate::HostedPlugin::load) the plugin from its file and then
    /// restore `SavedPlugin::new(plugin.plugin_id()).with_state(state)`.
    #[must_use]
    pub fn new(id: PluginId) -> Self {
        Self {
            id,
            path: None,
            name: String::new(),
            vendor: None,
            version: None,
            state: None,
            settings: PluginSettings::default(),
            is_bypassed: None,
            has_current_state: true,
            parameters: Vec::new(),
            ports: Ports::default(),
        }
    }

    /// Sets the file it is loaded from.
    #[must_use]
    pub fn with_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Sets the plugin's own state.
    #[must_use]
    pub fn with_state(mut self, state: State) -> Self {
        self.state = Some(state);
        self
    }

    /// Returns what to load it from.
    #[must_use]
    pub fn source(&self) -> PluginSource {
        match &self.path {
            Some(path) => PluginSource::new(path).with_id(self.id.clone()),
            None => PluginSource::from(self.id.clone()),
        }
    }

    /// The values that the state may not have, to write over it: all of them for a state that is
    /// not current, and else those not confirmed and those a signal moves, of which the state has
    /// the moved value.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn values_over_state(&self) -> impl Iterator<Item = (ParamId, Normalized)> + '_ {
        self.parameters
            .iter()
            .filter(|parameter| {
                !self.has_current_state || parameter.has_control_input || parameter.is_unconfirmed
            })
            .map(|parameter| (parameter.id, parameter.value))
    }
}

/// One parameter of a [`SavedPlugin`].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct SavedParameter {
    /// Which parameter it is.
    pub id: ParamId,
    /// Its name in [`PluginControls`](crate::PluginControls).
    pub name: String,
    /// The value the app set.
    pub value: Normalized,
    /// Whether the plugin hides it from its users.
    pub is_hidden: bool,
    /// Whether a node had a control input for it, so that a signal moved it from this value.
    pub has_control_input: bool,
    /// Whether the plugin had not said that it had the value, as right after you set it: the
    /// state may lack it, and a load writes it over the state.
    pub is_unconfirmed: bool,
}

/// What an app chooses of how a plugin is loaded, and keeps with its project.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PluginSettings {
    /// The port configuration, or `None` for the one the plugin starts with.
    pub port_config: Option<PortConfigId>,
    /// Which audio ports are on and their channels, or `None` for the plugin's defaults.
    pub layout: Option<Layout>,
    /// How many MIDI 2.0 groups each event input takes.
    pub groups: GroupsSpanned,
    /// How far a note's own pitch bend reaches.
    pub bend_range: Semitones,
}

impl PluginSettings {
    /// Creates the settings of a plugin with nothing chosen: its
    /// [default](Self::default) ones.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes MIDI from the first `groups` groups of each event input.
    #[must_use]
    pub fn with_groups(mut self, groups: GroupsSpanned) -> Self {
        self.groups = groups;
        self
    }

    /// Sets how far a full per-note pitch bend moves a note, until a message sets it.
    #[must_use]
    pub fn with_bend_range(mut self, range: Semitones) -> Self {
        self.bend_range = range;
        self
    }

    /// Selects the port configuration `id` before the plugin is activated.
    #[must_use]
    pub fn with_port_config(mut self, id: PortConfigId) -> Self {
        self.port_config = Some(id);
        self
    }

    /// Activates the plugin with the audio ports of `layout`.
    #[must_use]
    pub fn with_layout(mut self, layout: Layout) -> Self {
        self.layout = Some(layout);
        self
    }
}

impl Default for PluginSettings {
    /// The plugin's own ports, the first group, and a bend range of 48 semitones.
    fn default() -> Self {
        Self {
            port_config: None,
            layout: None,
            groups: GroupsSpanned::MIN,
            bend_range: ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity(),
        }
    }
}
