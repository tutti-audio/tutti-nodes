//! The parameters of a plugin as cells: what the app writes, what goes to the plugin, and what
//! comes back from it.
//!
//! # Who wrote a value last
//!
//! **The newest writer of a value wins, the app or the plugin, and a value is written over a
//! plugin's state only if it was still on its way to the plugin when the state was taken.**
//!
//! What a controller was given, the plugin has, as far as this crate goes: the client or host in
//! front of it answers with that value when asked, and puts it in a state it saves. So a value is
//! on its way only while it is in its cell or in a block, and one value is in one of four states:
//!
//! | state | what says so | on its way |
//! |---|---|---|
//! | at rest: the plugin has it | neither of those below | no |
//! | written | the cell is written ([`ParamWrites::is_written`]) | yes |
//! | taken by a block that has not run | [`TAKEN`] | yes |
//! | refused by the plugin with its block, to give again | [`REFUSED`] | yes |
//!
//! What each event does:
//!
//! | event | at rest | written | taken | refused |
//! |---|---|---|---|---|
//! | the app writes it | written | written, the later value | written | written |
//! | a block takes it | | taken | | taken, given again |
//! | that block runs | | | at rest | |
//! | the plugin refuses that block | | | refused | |
//! | with no block, the work, `try_next_event` or a save gives it to the controller | | at rest | | |
//! | the plugin says that it changed it | the cell follows | the app's stays: it reaches the plugin later | the app's stays | the cell follows, and it is at rest |
//! | the plugin is read for any other reason | the cell follows, if not written since the question | stays | stays, read again | stays, read again |
//! | a save | the state has it | first given to the controller, so the state has it | written over the state | written over the state |
//! | a restore, from the call on | the saved value | forgotten | forgotten | forgotten |
//! | a write after that call | written | written | written | written |
//! | a later restore, before that one has run | the later one's, and what is written after its call wins over both | | | |
//! | a restore that fails, or is never made | written: every value, as part of the state may have been taken | | | |
//! | a preset is loaded from the app | the preset's | given to the controller first, and replaced | as taken | given to the controller first, and replaced |
//! | the plugin edits it, before a restore loads the state | the state replaces it | | | |
//! | the plugin edits it, while it loads the state | the edit beats the state, and a value written over the state beats the edit | | | |
//! | the plugin edits it during a restore that fails, or that says nothing of it | the edit stands | | | |
//! | a restart, of the same plugin | stays | stays | stays | stays |
//! | a reload, into a new instance | has it from the state | written | written | written |
//! | a write while a reload is under way, also one the old instance took | written | written | written | written |
//! | a restore while a reload is under way | the saved value, as after any restore | | | |
//! | the plugin's server ends | the cell stays, and a save writes every cell over the last state known | | | |
//!
//! A value written over a state (the `values_over_state` of a `SavedPlugin`) is stored in its cell,
//! so it is written and follows this table from there. A saved state that is not of the moment of
//! its save has every value over it.
//!
//! A cell under a control input is read from the plugin only after a restore: else the plugin has
//! the value with the signal on it. An edit in the plugin's window moves it all the same.
//!
//! What a plugin in your process changes by itself reaches its cell and its blocks when the app
//! next calls `try_next_event`.
//!
//! The bypass of a CLAP or VST 3 plugin is one of these values, that of its bypass parameter:
//! `set_bypass` writes its cell, and what a restore or a load says of the bypass is written after
//! every other value. An Audio Unit's bypass is no parameter: the unit is given it during the
//! call, and it is kept beside its state. A preset replaces a bypass that had not reached the
//! plugin, as it does any value.
//!
//! # What has a stamp
//!
//! A value the plugin gives may be older than one the app wrote after the question. [`Asked`] is
//! taken as the plugin is asked, and [`ParamCells::follow`] refuses a value that was written
//! since, or was in a block then or is now.

use crate::saved::SavedPlugin;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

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
    pub(crate) writes: Mutex<ParamWrites>,
    /// Where each value is after a block took it: [`NOT_IN_A_BLOCK`], [`TAKEN`] or [`REFUSED`].
    in_block: Box<[AtomicU8]>,
    /// The index of the bypass parameter, or [`NO_PARAMETER`].
    bypass: AtomicUsize,
}

/// No block has the value: it is written, or the plugin has it.
const NOT_IN_A_BLOCK: u8 = 0;
/// A block took the value and has not run.
const TAKEN: u8 = 1;
/// The plugin refused the block the value was in: it is to be given again.
const REFUSED: u8 = 2;
const NO_PARAMETER: usize = usize::MAX;

/// What a value of the plugin's answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Question {
    /// The plugin said that it changed values.
    Change,
    /// Anything else it is read for.
    Read,
    /// A state was just restored.
    Restore,
}

/// The moment the plugin was asked for values, or said that it changed them.
#[derive(Debug)]
pub(crate) struct Asked {
    since: Stamp,
    /// The values a block had then, in order: what the plugin answers may be from before it.
    in_blocks: Box<[usize]>,
    question: Question,
}

impl Asked {
    pub(crate) fn question(&self) -> Question {
        self.question
    }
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
        let in_block = parameters.iter().map(|_| AtomicU8::new(NOT_IN_A_BLOCK));
        Self {
            in_block: in_block.collect(),
            parameters: parameters.into(),
            bank,
            writes: Mutex::new(writes),
            bypass: AtomicUsize::new(NO_PARAMETER),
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

    /// Whether the value of the cell `index` is still on its way to the plugin, whose lock of
    /// the writes is `writes`.
    pub(crate) fn is_on_its_way(&self, writes: &ParamWrites, index: usize) -> bool {
        writes.is_written(index) || self.in_block[index].load(Ordering::Acquire) != NOT_IN_A_BLOCK
    }

    /// The moment to give [`follow`](Self::follow) with what the plugin answers from here on.
    pub(crate) fn ask(&self, question: Question) -> Asked {
        let since = self.writes.lock().stamp();
        let taken = |(index, in_block): (usize, &AtomicU8)| {
            (in_block.load(Ordering::Acquire) == TAKEN).then_some(index)
        };
        Asked {
            since,
            in_blocks: self.in_block.iter().enumerate().filter_map(taken).collect(),
            question,
        }
    }

    /// Puts into the cell `index` a value the plugin answered. Returns `false`, and leaves the
    /// cell, where the app's value is newer or may be.
    pub(crate) fn follow(&self, index: usize, value: Normalized, asked: &Asked) -> bool {
        if asked.in_blocks.binary_search(&index).is_ok() {
            return false;
        }
        let mut writes = self.writes.lock();
        // Under this lock no block takes a value.
        let in_block = self.in_block[index].load(Ordering::Acquire);
        if in_block == TAKEN || (in_block == REFUSED && asked.question != Question::Change) {
            return false;
        }
        let is_followed = writes.follow(index, value.get(), asked.since);
        if is_followed {
            self.in_block[index].store(NOT_IN_A_BLOCK, Ordering::Release);
        }
        is_followed
    }

    /// Says that a block took the value of the cell `index`. Under the lock of the writes.
    pub(crate) fn take_into_block(&self, index: usize) {
        self.in_block[index].store(TAKEN, Ordering::Release);
    }

    /// Says that the block with the value of the cell `index` ran.
    pub(crate) fn leave_block(&self, index: usize) {
        // One written over by a restore meanwhile is in no block already.
        let order = (Ordering::AcqRel, Ordering::Relaxed);
        let _ = self.in_block[index].compare_exchange(TAKEN, NOT_IN_A_BLOCK, order.0, order.1);
    }

    /// Says that the block with the value of the cell `index` was refused, so that it is given
    /// again, and returns whether it is to be: not where it was replaced meanwhile.
    pub(crate) fn refuse(&self, index: usize) -> bool {
        let order = (Ordering::AcqRel, Ordering::Relaxed);
        let taken = self.in_block[index].compare_exchange(TAKEN, REFUSED, order.0, order.1);
        taken.is_ok()
    }

    /// Says that the plugin does not have the value of the cell `index`, which no block took:
    /// its control input is gone.
    pub(crate) fn give_back(&self, index: usize) {
        self.in_block[index].store(REFUSED, Ordering::Release);
    }

    /// Has the refused value of the cell `index` written again, unless something newer replaced
    /// it.
    pub(crate) fn give_again(&self, writes: &mut ParamWrites, index: usize) {
        if self.in_block[index].load(Ordering::Acquire) == REFUSED {
            self.in_block[index].store(NOT_IN_A_BLOCK, Ordering::Release);
            writes.resend(index);
        }
    }

    /// Has every refused value written again, for what gives the plugin all that is written.
    pub(crate) fn give_all_again(&self) {
        let mut writes = self.writes.lock();
        for index in 0..self.len() {
            self.give_again(&mut writes, index);
        }
    }

    /// Has every value written again.
    pub(crate) fn give_every_value_again(&self, writes: &mut ParamWrites) {
        for index in 0..self.len() {
            writes.resend(index);
        }
    }

    /// Has written what a plugin that was just given `saved` does not have: what blocks have,
    /// what was written since `since`, the stamp from before `saved` was taken, and what `saved`
    /// has beside its state. The others it has from the state, where the plugin's may be newer
    /// than the cell's.
    ///
    /// Where `is_replaced` says that a restore has been asked for since the save, only what is on
    /// its way is written: the restore is to replace the rest, and it sees for itself to what was
    /// written after it was asked for.
    pub(crate) fn write_over_state(
        &self,
        saved: &SavedPlugin,
        since: Stamp,
        is_replaced: impl FnOnce() -> bool,
    ) {
        let mut writes = self.writes.lock();
        let is_replaced = is_replaced();
        for index in 0..self.len() {
            // One written since the save may have gone to the plugin that is replaced.
            let value = self.cell(index).load().get();
            if self.is_on_its_way(&writes, index)
                || (!is_replaced && !writes.follow(index, value, since))
            {
                writes.resend(index);
            }
        }
        let over = (!is_replaced).then(|| saved.values_over_state());
        for (id, _) in over.into_iter().flatten() {
            if let Some(index) = self.find_index(id) {
                writes.resend(index);
            }
        }
        self.forget_blocks();
    }

    /// Forgets the values blocks have: they are about to be replaced.
    pub(crate) fn forget_blocks(&self) {
        for in_block in &self.in_block {
            in_block.store(NOT_IN_A_BLOCK, Ordering::Release);
        }
    }

    /// Says which parameter bypasses the plugin, as each activation finds it.
    pub(crate) fn set_bypass_param(&self, id: Option<ParamId>) {
        let index = id.and_then(|id| self.find_index(id));
        let index = index.filter(|&at| self.parameters[at].write_route != WriteRoute::NotTaken);
        self.bypass
            .store(index.unwrap_or(NO_PARAMETER), Ordering::Release);
    }

    /// The index of the parameter that bypasses the plugin.
    pub(crate) fn bypass_index(&self) -> Option<usize> {
        let index = self.bypass.load(Ordering::Acquire);
        (index != NO_PARAMETER).then_some(index)
    }

    /// Writes the bypass, as the app turning its parameter does. Returns whether the plugin has
    /// such a parameter.
    pub(crate) fn write_bypass(&self, is_bypassed: bool) -> bool {
        let Some(index) = self.bypass_index() else {
            return false;
        };
        let value = if is_bypassed {
            Normalized::MAX
        } else {
            Normalized::MIN
        };
        self.cell(index).store(value);
        true
    }

    /// What the bypass cell says.
    pub(crate) fn bypass_value(&self) -> Option<bool> {
        let index = self.bypass_index()?;
        Some(self.cell(index).load().get() >= 0.5)
    }

    /// What the bypass cell says, where its value is still on its way to the plugin.
    pub(crate) fn bypass_on_its_way(&self) -> Option<bool> {
        let index = self.bypass_index()?;
        let is_on_its_way = self.is_on_its_way(&self.writes.lock(), index);
        is_on_its_way.then(|| self.bypass_value()).flatten()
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

        // The plugin's value is asked for, and the app writes before it comes.
        let asked = cells.ask(Question::Change);
        cell.store(of_app);
        assert!(!cells.follow(0, of_plugin, &asked));
        assert_eq!(cell.load(), of_app);

        // A block takes it: what is asked meanwhile may be older, also after the block ran.
        cells.writes.lock().drain(|_, _| true);
        cells.take_into_block(0);
        let asked = cells.ask(Question::Change);
        assert!(!cells.follow(0, of_plugin, &asked));
        cells.leave_block(0);
        assert!(!cells.follow(0, of_plugin, &asked));

        // Asked for after that, the plugin's is the newer one.
        assert!(cells.follow(0, of_plugin, &cells.ask(Question::Read)));
        assert_eq!(cell.load(), of_plugin);

        // A refused value stays over a reading, and a change of the plugin's replaces it.
        cell.store(of_app);
        cells.writes.lock().drain(|_, _| true);
        cells.take_into_block(0);
        assert!(cells.refuse(0));
        assert!(!cells.follow(0, of_plugin, &cells.ask(Question::Read)));
        assert!(cells.follow(0, of_plugin, &cells.ask(Question::Change)));
        assert!(!cells.is_on_its_way(&cells.writes.lock(), 0));
    }
}
