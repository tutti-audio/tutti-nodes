//! [`SfzControllers`], the knobs an instrument's file defines for itself.

use std::sync::Arc;

use tutti_param::{Controls, Param, ParamList};
use tutti_rt_lock::Mutex;
use tutti_sfz_file::SourceNumber;
use tutti_units::Normalized;

use crate::follow::move_start;
use crate::load::LoadedSfz;
use crate::version::Version;

/// A controller's cell for the life of its node, and where the last file that had the controller
/// started it.
#[derive(Debug, Clone)]
pub(crate) struct Knob {
    pub(crate) number: SourceNumber,
    pub(crate) cell: Param<Normalized>,
    pub(crate) start: Normalized,
}

/// What the lock of an [`SfzControllers`] covers.
#[derive(Debug, Default)]
struct KnobList {
    /// Every controller an instrument of the node has had, by number.
    all: Vec<Knob>,
    /// Those of the instrument set last, by number, each with its label.
    of_last: Vec<(SourceNumber, Option<String>)>,
}

impl KnobList {
    fn find(&self, number: SourceNumber) -> Result<usize, usize> {
        self.all.binary_search_by_key(&number, |knob| knob.number)
    }

    fn cell_of_last(&self, number: SourceNumber) -> Option<Param<Normalized>> {
        self.of_last
            .binary_search_by_key(&number, |(number, _)| *number)
            .ok()?;
        let at = self.find(number).ok()?;
        Some(self.all[at].cell.clone())
    }

    fn number_of(&self, label: &str) -> Option<SourceNumber> {
        let mut of_last = self.of_last.iter();
        of_last
            .find(|(_, of)| of.as_deref() == Some(label))
            .map(|&(number, _)| number)
    }
}

/// The knobs an instrument's file defines for itself, each a cell you read and write.
///
/// They are the file's own controllers, above 137
/// ([`Bank::instrument_controllers`](tutti_sfz::Bank::instrument_controllers)): no MIDI message
/// carries them. A file names one with `set_ccN`, which also says where it starts, and can give it
/// a label with `label_ccN`. The methods answer for the instrument
/// [set](crate::SfzControls::set) last, whether or not the node has taken it, and what they return
/// is yours: a later `set` does not change it. A clone is of the same knobs.
///
/// # A knob's cell
///
/// A controller has one cell for the life of the node, so a [`Param`] you got goes on moving its
/// number after a `set`. While the instrument set last has no such controller the cell does
/// nothing, and it works again once a later file has the number.
///
/// The node takes a value at the start of its next block, before the block's events, as a
/// controller's message: it can start `on_loccN` regions and stop `stop_loccN` ones. Of several
/// writes within a block the last is taken, and writing the value it has is no message. A value
/// written before the node is in a graph starts nothing, and a reset keeps it. A control input
/// can add a signal to the knob's value
/// ([`SfzConfig::control_inputs`](crate::SfzConfig::control_inputs)).
///
/// On a [`set`](crate::SfzControls::set), a knob that stands where the last file started it takes
/// the new file's start. One you have moved keeps your value. Moving it back to that start counts
/// as not moved. Notes of the file before go on with the value they had where the knob took a new
/// start, and follow no later write of that knob; where it kept its value, they follow it as
/// before.
///
/// A knob you made follow a parameter of a [`bank`](tutti_param::bank())
/// ([`Param::share_with`]) is yours too: a `set` leaves it at the bank's value.
///
/// # Saving
///
/// The knobs are [`Controls`], each listed by its number as SFZ writes it, `cc200`: never by its
/// label, which two knobs may share and a later version of the file may change. In
/// [`SfzControls`](crate::SfzControls) they are below `controllers`.
///
/// # Examples
///
/// ```
/// use tutti_nodes_sfz::{SfzConfig, SfzNode};
/// use tutti_sfz_file::SourceNumber;
/// use tutti_units::Normalized;
/// # use tutti_sfz::SampleSource;
/// # use tutti_sfz_file::{Limits, NoIncludes, Text};
/// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
/// # struct NoFiles;
/// # impl SampleSource for NoFiles {
/// #     type Reader<'a> = std::io::Empty;
/// #     type Error = std::io::Error;
/// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
/// #         Err(std::io::ErrorKind::NotFound.into())
/// #     }
/// # }
/// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
/// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
/// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
/// # }
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
///
/// // Controller 200 is the file's own: it turns the volume up to 6 dB.
/// let text = "<control> label_cc200=Boost\n<region> sample=*sine volume_oncc200=6";
/// let (_node, controls) = SfzNode::new(load(text)?, SfzConfig::default());
/// let boost = controls.controllers.find("Boost").ok_or("the file has it")?;
/// boost.store(Normalized::MAX);
/// assert_eq!(controls.controllers.find_number("Boost"), Some(SourceNumber::new(200)));
/// // CC 7 is MIDI's, not the file's own.
/// assert!(controls.controllers.find_by_number(SourceNumber::new(7)).is_none());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct SfzControllers {
    /// Only the controls lock it: the processor has each version's cells to itself.
    list: Arc<Mutex<KnobList>>,
}

impl SfzControllers {
    /// The knobs of a node whose first instrument is `loaded`, after those it already has.
    pub(crate) fn new<F>(loaded: &LoadedSfz<F>, knobs: Vec<Knob>) -> Self {
        let controllers = Self {
            list: Arc::new(Mutex::new(KnobList {
                all: knobs,
                of_last: Vec::new(),
            })),
        };
        controllers.take_file(loaded, &[]);
        controllers
    }

    /// Makes these the knobs of `loaded`. `before` are the instruments that may still sound, or
    /// wait to: a knob that takes a new start is theirs to follow no longer.
    pub(crate) fn take_file<F>(&self, loaded: &LoadedSfz<F>, before: &[Arc<Version<F>>]) {
        let bank = &loaded.bank;
        let mut list = self.list.lock();
        let mut of_last = Vec::new();
        for &number in bank.instrument_controllers() {
            let start = bank
                .initial_controllers()
                .iter()
                .find(|initial| initial.number == number)
                .map_or(Normalized::MIN, |initial| initial.value);
            match list.find(number) {
                Ok(at) => {
                    let knob = &mut list.all[at];
                    if knob.start != start {
                        let cell = knob.cell.to_cell();
                        let before = before.iter().filter_map(|version| version.follows(number));
                        move_start(&cell, knob.start.get(), start.get(), before);
                        knob.start = start;
                    }
                }
                Err(at) => list.all.insert(
                    at,
                    Knob {
                        number,
                        cell: Param::new(start),
                        start,
                    },
                ),
            }
            of_last.push((number, loaded.label(number).map(str::to_owned)));
        }
        of_last.sort_by_key(|&(number, _)| number);
        list.of_last = of_last;
    }

    /// Returns every knob the node has had, with where it stands and where its file started it,
    /// in cells of their own: what a fork starts with.
    pub(crate) fn unshared(&self) -> Vec<Knob> {
        let list = self.list.lock();
        list.all
            .iter()
            .map(|knob| Knob {
                number: knob.number,
                cell: Param::new(knob.cell.load()),
                start: knob.start,
            })
            .collect()
    }

    /// Returns the cell of the controller `number`, making one at the lowest value where the
    /// node has had no file with it: a control input names a number before any file may.
    pub(crate) fn cell_for_input(&self, number: SourceNumber) -> Param<Normalized> {
        let mut list = self.list.lock();
        let at = list.find(number).unwrap_or_else(|at| {
            let knob = Knob {
                number,
                cell: Param::new(Normalized::MIN),
                start: Normalized::MIN,
            };
            list.all.insert(at, knob);
            at
        });
        list.all[at].cell.clone()
    }

    /// Returns the cell of the controller `number`, which [`Version::new`] puts in a version.
    pub(crate) fn cell(&self, number: SourceNumber) -> Option<Param<Normalized>> {
        let list = self.list.lock();
        let at = list.find(number).ok()?;
        Some(list.all[at].cell.clone())
    }

    /// Returns the cell of the first knob, by number, labelled `label`.
    ///
    /// See [`SfzControllers`](Self#examples) for an example.
    #[must_use]
    pub fn find(&self, label: &str) -> Option<Param<Normalized>> {
        let list = self.list.lock();
        list.cell_of_last(list.number_of(label)?)
    }

    /// Returns the cell of the controller `number`.
    ///
    /// See [`SfzControllers`](Self#examples) for an example.
    #[must_use]
    pub fn find_by_number(&self, number: SourceNumber) -> Option<Param<Normalized>> {
        self.list.lock().cell_of_last(number)
    }

    /// Returns the number of the first knob labelled `label`.
    ///
    /// See [`SfzControllers`](Self#examples) for an example.
    #[must_use]
    pub fn find_number(&self, label: &str) -> Option<SourceNumber> {
        self.list.lock().number_of(label)
    }

    /// Returns the label of the controller `number`, where the file gives it one.
    ///
    /// A label that is not UTF-8 has `U+FFFD` for what is not.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::SfzControllers;
    /// use tutti_sfz_file::SourceNumber;
    ///
    /// /// What to write under the knob of `number`.
    /// fn caption(controllers: &SfzControllers, number: SourceNumber) -> String {
    ///     let label = controllers.find_label(number);
    ///     label.unwrap_or_else(|| format!("CC {}", number.get()))
    /// }
    /// ```
    #[must_use]
    pub fn find_label(&self, number: SourceNumber) -> Option<String> {
        let list = self.list.lock();
        let at = list
            .of_last
            .binary_search_by_key(&number, |(number, _)| *number)
            .ok()?;
        list.of_last[at].1.clone()
    }

    /// Returns every knob, in the order of the numbers: its number, its label and its cell.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::SfzControllers;
    /// use tutti_units::Normalized;
    ///
    /// fn all_down(controllers: &SfzControllers) {
    ///     for (_, _, cell) in controllers.iter() {
    ///         cell.store(Normalized::MIN);
    ///     }
    /// }
    /// ```
    pub fn iter(
        &self,
    ) -> impl Iterator<Item = (SourceNumber, Option<String>, Param<Normalized>)> + use<> {
        let list = self.list.lock();
        let knobs: Vec<_> = list
            .of_last
            .iter()
            .filter_map(|(number, label)| {
                let at = list.find(*number).ok()?;
                Some((*number, label.clone(), list.all[at].cell.clone()))
            })
            .collect();
        knobs.into_iter()
    }

    /// Returns the number of knobs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.list.lock().of_last.len()
    }

    /// Returns whether the file defines no knob.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Controls for SfzControllers {
    fn list(&self, list: &mut ParamList) {
        for (number, _, cell) in self.iter() {
            list.field(&format!("cc{}", number.get()), &cell);
        }
    }
}
