//! [`Version`], one instrument on its way to the node or played by it: what the two sides share
//! of a file.

use std::sync::Arc;

use atomic_refcell::AtomicRefCell;
use tutti_param::Param;
use tutti_sfz::Selector;
use tutti_sfz_file::SourceNumber;
use tutti_units::Normalized;

use crate::load::LoadedSfz;

/// One of the instrument's own controllers.
#[derive(Debug)]
pub(crate) struct Own {
    pub(crate) number: SourceNumber,
    /// What the app set, else what the file sets.
    pub(crate) cell: Param<Normalized>,
}

/// An instrument with the selection state for it, made on the control side so that the node
/// takes both at once and allocates nothing.
#[derive(Debug)]
pub(crate) struct Version<F> {
    pub(crate) loaded: Arc<LoadedSfz<F>>,
    /// By number.
    pub(crate) own: Box<[Own]>,
    /// The processor's. Only the one processor that reads this version borrows it, which the
    /// places the version travels by see to, so a borrow never fails.
    pub(crate) audio: AtomicRefCell<Audio>,
}

/// What the processor changes of a version.
#[derive(Debug)]
pub(crate) struct Audio {
    pub(crate) selector: Selector,
    /// The value of each own controller the selector has.
    pub(crate) applied: Box<[Normalized]>,
    /// [`Selector::overflows`] as last counted.
    pub(crate) overflows: u64,
}

impl<F> Version<F> {
    /// A version of `loaded`, its own controllers at what `set` gives them and else at the
    /// file's values.
    pub(crate) fn new(
        loaded: Arc<LoadedSfz<F>>,
        seed: u64,
        set: &[(SourceNumber, Normalized)],
    ) -> Arc<Self> {
        let bank = &loaded.bank;
        let own: Box<[Own]> = bank
            .instrument_controllers()
            .iter()
            .map(|&number| {
                let initial = bank
                    .initial_controllers()
                    .iter()
                    .find(|initial| initial.number == number)
                    .map_or(Normalized::MIN, |initial| initial.value);
                let value = set
                    .iter()
                    .find(|(set, _)| *set == number)
                    .map_or(initial, |&(_, value)| value);
                Own {
                    number,
                    cell: Param::new(value),
                }
            })
            .collect();
        let audio = AtomicRefCell::new(Audio::new(&loaded, seed, &own));
        Arc::new(Self { loaded, own, audio })
    }

    /// The cell of the controller `number`, if the file has it.
    pub(crate) fn cell(&self, number: SourceNumber) -> Option<&Param<Normalized>> {
        let own = self.own.iter().find(|own| own.number == number)?;
        Some(&own.cell)
    }
}

impl Audio {
    /// The state of an instrument that has heard nothing, with what the app has set.
    pub(crate) fn new<F>(loaded: &LoadedSfz<F>, seed: u64, own: &[Own]) -> Self {
        let mut audio = Self {
            selector: Selector::new(&loaded.bank, seed),
            applied: own.iter().map(|own| own.cell.load()).collect(),
            overflows: 0,
        };
        audio.restore(loaded, own);
        audio
    }

    /// Gives the selector the value the app has set of each own controller, as no message:
    /// nothing starts or stops by it.
    pub(crate) fn restore<F>(&mut self, loaded: &LoadedSfz<F>, own: &[Own]) {
        for (own, &value) in own.iter().zip(&self.applied) {
            // The number is the bank's own, and the bank the selector's.
            let _ = self
                .selector
                .restore_instrument_controller(&loaded.bank, own.number, value);
        }
    }
}
