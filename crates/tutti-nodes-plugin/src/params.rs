//! The parameters of a plugin as cells: what the app writes, what goes to the plugin, and what
//! comes back from it.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_param::{Controls, Param, ParamBank, ParamList, ParamWrites, Stamp, bank};
use tutti_plugin::param::ParamId;
use tutti_plugin_types::{ParamFlags, ParamInfo};
use tutti_rt_lock::Mutex;
use tutti_units::Normalized;

/// How a written value gets to the plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteRoute {
    /// Pushed to a block, at its frame.
    IntoBlock,
    /// Set on the plugin, as one that takes no automation is.
    ByController,
    /// The plugin takes none.
    NotTaken,
}

/// One parameter.
#[derive(Debug)]
pub(crate) struct Parameter {
    pub(crate) id: ParamId,
    pub(crate) name: Box<str>,
    pub(crate) write_route: WriteRoute,
    pub(crate) is_hidden: bool,
}

impl Parameter {
    /// Whether the app can change it and is to show and save it.
    pub(crate) fn is_listed(&self) -> bool {
        self.write_route != WriteRoute::NotTaken && !self.is_hidden
    }
}

/// What one parameter's cell is made from.
#[derive(Debug)]
pub(crate) struct NewParameter {
    pub(crate) id: ParamId,
    /// With the names of its groups before it.
    pub(crate) name: String,
    pub(crate) value: Normalized,
    pub(crate) write_route: WriteRoute,
    pub(crate) is_hidden: bool,
}

/// The cells of a plugin's parameters.
pub(crate) struct ParamCells {
    /// Sorted by id.
    pub(crate) parameters: Box<[Parameter]>,
    bank: ParamBank,
    /// The reader of the cells' writes. The audio thread only tries it. No other lock is taken
    /// while it is held.
    pub(crate) write_reader: Mutex<WriteReader>,
    /// The values a block took and the plugin has not processed: set by the node as it takes one,
    /// and cleared when a block with it has run.
    pub(crate) is_unprocessed: Box<[AtomicBool]>,
}

/// The one reader of the writes, and how far the plugin is known to have them.
#[derive(Debug)]
pub(crate) struct WriteReader {
    pub(crate) writes: ParamWrites,
    /// The last values given to the plugin in a block that ran.
    pub(crate) sent_stamp: Stamp,
    /// What the plugin is known to have: a value it gives unasked is newer than these.
    pub(crate) processed_stamp: Stamp,
}

impl ParamCells {
    /// The cells of `parameters`, each with its value now and how a write gets to the plugin.
    /// The cells of the parameters as the plugin describes them.
    pub(crate) fn new(parameters: Vec<(&ParamInfo, Normalized, WriteRoute)>) -> Self {
        let parameters = parameters
            .into_iter()
            .map(|(info, value, write_route)| {
                let mut name = String::new();
                for group in info.group() {
                    name.push_str(group);
                    name.push('.');
                }
                name.push_str(info.name());
                let read_only = info.flags().contains(ParamFlags::READ_ONLY);
                NewParameter {
                    id: info.id(),
                    name,
                    value,
                    write_route: if read_only {
                        WriteRoute::NotTaken
                    } else {
                        write_route
                    },
                    is_hidden: info.flags().contains(ParamFlags::HIDDEN),
                }
            })
            .collect();
        Self::from_parameters(parameters)
    }

    /// The cells of `parameters`. A name that another has too is given the parameter's id after
    /// it, such as `Gain#7`: the listed parameter with the lowest id keeps the plain name.
    pub(crate) fn from_parameters(mut parameters: Vec<NewParameter>) -> Self {
        parameters.sort_by_key(|parameter| parameter.id);
        let (bank, writes) = bank(parameters.iter().map(|parameter| parameter.value.get()));
        let mut parameters: Vec<_> = parameters
            .into_iter()
            .map(|parameter| Parameter {
                id: parameter.id,
                name: parameter.name.into(),
                write_route: parameter.write_route,
                is_hidden: parameter.is_hidden,
            })
            .collect();
        make_names_unique(&mut parameters);
        let stamp = writes.stamp();
        let is_unprocessed = parameters.iter().map(|_| AtomicBool::new(false)).collect();
        Self {
            is_unprocessed,
            parameters: parameters.into(),
            bank,
            write_reader: Mutex::new(WriteReader {
                writes,
                sent_stamp: stamp,
                processed_stamp: stamp,
            }),
        }
    }

    pub(crate) fn find_index(&self, id: ParamId) -> Option<usize> {
        self.parameters
            .binary_search_by_key(&id, |parameter| parameter.id)
            .ok()
    }

    pub(crate) fn len(&self) -> usize {
        self.parameters.len()
    }

    /// The cell at `index`, which must be below [`len`](Self::len).
    pub(crate) fn cell(&self, index: usize) -> Param<Normalized> {
        self.bank.param(index).expect("an index of a parameter")
    }

    pub(crate) fn has_writes(&self) -> bool {
        self.bank.has_writes()
    }

    /// Whether the plugin may not have the value of the cell `index`: it was written and not
    /// taken, a block with it has not run, or the plugin has not said that it has it.
    pub(crate) fn is_unconfirmed(&self, reader: &mut WriteReader, index: usize) -> bool {
        let since = reader.processed_stamp;
        // It refuses where the app's value is newer than what the plugin is known to have. Where
        // it follows, the cell gets the value it has.
        self.is_unprocessed[index].load(Ordering::Acquire)
            || !reader.follow(index, self.cell(index).load(), since)
    }
}

fn make_names_unique(parameters: &mut [Parameter]) {
    let mut taken = HashSet::new();
    // The listed ones take their names first: they are the ones a name is used for.
    for is_listed in [true, false] {
        let of_this_kind = parameters
            .iter_mut()
            .filter(|parameter| parameter.is_listed() == is_listed);
        for parameter in of_this_kind {
            while !taken.insert(parameter.name.clone()) {
                parameter.name = format!("{}#{}", parameter.name, parameter.id.get()).into();
            }
        }
    }
}

impl WriteReader {
    /// Puts into the cell `index` a value the plugin has, seen after all up to `since` had gone to
    /// it. Returns `false` if the app's value wins.
    pub(crate) fn follow(&mut self, index: usize, value: Normalized, since: Stamp) -> bool {
        self.writes.follow(index, value.get(), since)
    }
}

impl fmt::Debug for ParamCells {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParamCells")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

/// The parameters of a [`HostedPlugin`](crate::HostedPlugin), each a value you read and write.
///
/// A *parameter* is one knob of the plugin. Its value is a [`Param`] between 0 and 1, like that
/// behind any other knob: write it to turn the knob, read it to draw the knob. A write reaches the
/// plugin with the next block of its node. With no node it reaches the plugin by itself. While a
/// node is in a graph that is not being rendered, it waits for the next block; a
/// [`save`](crate::HostedPlugin::save) has it all the same. When your user turns the knob in
/// the plugin's window, or the plugin loads a preset, the value follows. A write to a parameter the
/// plugin takes no value for is dropped, and the value stays the one you set.
///
/// A clone is of the same values. The names are those of the plugin when it was loaded, with its
/// groups before them, such as `Filter.Cutoff`. A name that two parameters have is followed by the
/// id of all but one of them, such as `Gain#7`, so that each name finds one parameter.
///
/// # Which parameters are listed
///
/// [`Controls::list`] has what an app shows and saves: the parameters that can be written and that
/// the plugin does not hide. [`iter`](Self::iter) and [`find_by_id`](Self::find_by_id) reach the
/// others too, such as a meter.
///
/// # Examples
///
/// ```no_run
/// use tutti_nodes_plugin::PluginControls;
/// use tutti_units::Normalized;
///
/// fn open(controls: &PluginControls) -> Option<()> {
///     let cutoff = controls.find("Filter.Cutoff")?;
///     cutoff.store(Normalized::MAX);
///     Some(())
/// }
/// ```
#[derive(Clone, Debug)]
pub struct PluginControls {
    pub(crate) cells: Arc<ParamCells>,
}

impl PluginControls {
    /// Returns the value of the first parameter named `name`.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<Param<Normalized>> {
        let mut parameters = self.cells.parameters.iter();
        let index = parameters.position(|parameter| &*parameter.name == name)?;
        Some(self.cells.cell(index))
    }

    /// Returns the value of the parameter `id`.
    #[must_use]
    pub fn find_by_id(&self, id: ParamId) -> Option<Param<Normalized>> {
        self.cells
            .find_index(id)
            .map(|index| self.cells.cell(index))
    }

    /// Returns the id of the parameter called `name`.
    #[must_use]
    pub fn find_id(&self, name: &str) -> Option<ParamId> {
        let mut parameters = self.cells.parameters.iter();
        parameters
            .find(|parameter| &*parameter.name == name)
            .map(|parameter| parameter.id)
    }

    /// Returns the name of the parameter `id`.
    #[must_use]
    pub fn find_name(&self, id: ParamId) -> Option<&str> {
        let index = self.cells.find_index(id)?;
        Some(&self.cells.parameters[index].name)
    }

    /// Returns every parameter, in the order of their ids: its id, name and value.
    pub fn iter(&self) -> impl Iterator<Item = (ParamId, &str, Param<Normalized>)> {
        let parameters = self.cells.parameters.iter().enumerate();
        parameters
            .map(|(index, parameter)| (parameter.id, &*parameter.name, self.cells.cell(index)))
    }

    /// Returns the number of parameters.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Returns whether the plugin has no parameters.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells.len() == 0
    }
}

impl Controls for PluginControls {
    fn list(&self, list: &mut ParamList) {
        for (index, parameter) in self.cells.parameters.iter().enumerate() {
            if parameter.is_listed() {
                list.field(&parameter.name, &self.cells.cell(index));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tutti_plugin_types::ParamRange;

    use super::*;

    #[test]
    fn a_name_that_two_parameters_have_is_told_apart_by_the_id() {
        let parameter = |id, name: &str, write_route| NewParameter {
            id: ParamId::new(id),
            name: name.to_owned(),
            value: Normalized::MIN,
            write_route,
            is_hidden: false,
        };
        let cells = ParamCells::from_parameters(vec![
            parameter(9, "Gain", WriteRoute::IntoBlock),
            parameter(7, "Gain", WriteRoute::IntoBlock),
            // A meter does not take the plain name from a knob, whatever its id.
            parameter(1, "Gain", WriteRoute::NotTaken),
        ]);
        let controls = PluginControls {
            cells: Arc::new(cells),
        };
        let names: Vec<_> = controls
            .iter()
            .map(|(id, name, _)| (id.get(), name))
            .collect();
        assert_eq!(names, [(1, "Gain#1"), (7, "Gain"), (9, "Gain#9")]);
        let listed: Vec<_> = controls.params();
        let listed: Vec<_> = listed.iter().map(|param| param.name()).collect();
        assert_eq!(listed, ["Gain", "Gain#9"]);
        assert_eq!(controls.find_id("Gain"), Some(ParamId::new(7)));
    }

    #[test]
    fn a_value_written_after_the_plugins_was_asked_for_is_kept() {
        let range = ParamRange::new(0.0..=1.0).expect("a range");
        let info = ParamInfo::new(
            ParamId::new(0),
            "knob",
            Vec::new(),
            range,
            0.0,
            ParamFlags::AUTOMATABLE,
        );
        let info = info.expect("a parameter");
        let cells = ParamCells::new(vec![(&info, Normalized::MIN, WriteRoute::IntoBlock)]);
        let cell = cells.cell(0);
        let (of_app, of_plugin) = (Normalized::clamped(0.25), Normalized::clamped(0.75));
        let mut reader = cells.write_reader.lock();

        // The plugin's value is asked for, and the app writes before it comes.
        let since = reader.writes.stamp();
        cell.store(of_app);
        assert!(!reader.follow(0, of_plugin, since));
        assert_eq!(cell.load(), of_app);

        // Asked for after that write, the plugin's is the newer one.
        reader.writes.drain(|_, _| true);
        let since = reader.writes.stamp();
        assert!(reader.follow(0, of_plugin, since));
        assert_eq!(cell.load(), of_plugin);
    }
}
