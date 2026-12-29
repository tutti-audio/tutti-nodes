//! Which audio ports the app asked for, and how a change of them is made.

use tutti_plugin::{Layout, PortConfig, PortConfigId};

/// The audio ports the app asked for.
#[derive(Clone, Debug, Default)]
pub(crate) struct PortChoice {
    /// The configuration to select on a new instance of the plugin.
    pub(crate) config: Option<PortConfigId>,
    /// The layout to activate with, or the plugin's default.
    pub(crate) layout: Option<Layout>,
}

/// The port configurations of a plugin, as read before it was last activated.
#[derive(Clone, Debug, Default)]
pub(crate) struct PortConfigs {
    pub(crate) offered: Vec<PortConfig>,
    pub(crate) current: Option<PortConfigId>,
}

/// What a plugin is deactivated and activated again for.
#[derive(Debug)]
pub(crate) enum PortChange {
    /// The plugin asked for it.
    Unchanged,
    Select(PortConfigId),
    Layout(Layout),
    /// The ports of a saved value.
    Saved {
        config: Option<PortConfigId>,
        layout: Option<Layout>,
    },
}

impl PortChange {
    /// What to activate with, where the app had asked for `before`.
    pub(crate) fn choice_to_try(&self, before: &PortChoice) -> PortChoice {
        let (config, layout) = match self {
            // The instance keeps the configuration it has.
            Self::Unchanged => (None, before.layout.clone()),
            Self::Select(id) => (Some(*id), None),
            Self::Layout(layout) => (None, Some(layout.clone())),
            Self::Saved { config, layout } => (*config, layout.clone()),
        };
        PortChoice { config, layout }
    }

    /// What to activate with if `wanted` fails: what it had, in the configuration `current`.
    pub(crate) fn choice_if_refused(
        &self,
        before: &PortChoice,
        current: Option<PortConfigId>,
    ) -> PortChoice {
        match self {
            // The plugin changed, and the layout may not fit it any more.
            Self::Unchanged => PortChoice::default(),
            Self::Select(_) | Self::Layout(_) | Self::Saved { .. } => PortChoice {
                config: current,
                layout: before.layout.clone(),
            },
        }
    }

    /// What the app has asked for once `wanted` worked.
    pub(crate) fn choice_once_changed(self, before: PortChoice) -> PortChoice {
        match self {
            Self::Unchanged => before,
            Self::Select(id) => PortChoice {
                config: Some(id),
                layout: None,
            },
            Self::Layout(layout) => PortChoice {
                config: before.config,
                layout: Some(layout),
            },
            Self::Saved { config, layout } => PortChoice {
                config: config.or(before.config),
                layout,
            },
        }
    }
}
