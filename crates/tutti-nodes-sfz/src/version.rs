//! [`Version`], one instrument on its way to the node or played by it: what the two sides share
//! of a file.

use std::sync::Arc;

use atomic_float::AtomicF64;
use atomic_refcell::AtomicRefCell;
use tutti_sfz::Selector;
use tutti_sfz_file::SourceNumber;
use tutti_units::Normalized;

use crate::controllers::SfzControllers;
use crate::follow::{FollowsCell, SharedCell};
use crate::load::LoadedSfz;

/// One of the instrument's own controllers.
#[derive(Debug)]
pub(crate) struct Own {
    pub(crate) number: SourceNumber,
    /// The node's cell of the controller, which every version that has the number shares.
    cell: Arc<AtomicF64>,
    follows: FollowsCell,
    /// The first of the node's control inputs that moves this controller, if one does.
    pub(crate) input: Option<usize>,
}

impl Own {
    /// Returns the cell's value where this version is to take it.
    pub(crate) fn read_followed(&self) -> Option<Normalized> {
        let value = self.follows.read_followed(&*self.cell)?;
        Some(Normalized::clamped(value))
    }
}

/// An instrument with the selection state for it, made on the control side so that the node
/// takes both at once and allocates nothing.
#[derive(Debug)]
pub(crate) struct Version<F> {
    pub(crate) loaded: Arc<LoadedSfz<F>>,
    /// By number.
    pub(crate) own: Box<[Own]>,
    /// The places in `own` of the controllers a control input moves.
    pub(crate) driven: Box<[usize]>,
    /// The processor's. Only the one processor that reads this version borrows it, which the
    /// places the version travels by see to, so a borrow never fails.
    pub(crate) audio: AtomicRefCell<Audio>,
}

/// What the processor changes of a version.
#[derive(Debug)]
pub(crate) struct Audio {
    pub(crate) selector: Selector,
    /// The value of each own controller's cell the instrument last took.
    pub(crate) cells: Box<[Normalized]>,
    /// The value of each own controller the selector has.
    pub(crate) applied: Box<[Normalized]>,
    /// [`Selector::overflows`] as last counted.
    pub(crate) overflows: u64,
}

impl<F> Version<F> {
    /// A version of `loaded`, its own controllers at what their cells in `controllers` have, and
    /// moved by those of the node's `inputs` that name them.
    pub(crate) fn new(
        loaded: Arc<LoadedSfz<F>>,
        seed: u64,
        controllers: &SfzControllers,
        inputs: &[SourceNumber],
    ) -> Arc<Self> {
        let own: Box<[Own]> = loaded
            .bank
            .instrument_controllers()
            .iter()
            .filter_map(|&number| {
                // There is one: the knobs take a file before a version of it is made.
                let cell = controllers.cell(number)?;
                Some(Own {
                    number,
                    cell: cell.to_cell().into(),
                    follows: FollowsCell::new(),
                    input: inputs.iter().position(|&of| of == number),
                })
            })
            .collect();
        let starts: Box<[Normalized]> = own
            .iter()
            .map(|own| Normalized::clamped(own.cell.read()))
            .collect();
        let audio = AtomicRefCell::new(Audio::new(&loaded, seed, &own, &starts));
        let driven = (0..own.len())
            .filter(|&at| own[at].input.is_some())
            .collect();
        Arc::new(Self {
            loaded,
            own,
            driven,
            audio,
        })
    }

    /// Whether this version follows the cell of the controller `number`, if the file has it.
    pub(crate) fn follows(&self, number: SourceNumber) -> Option<&FollowsCell> {
        let own = self.own.iter().find(|own| own.number == number)?;
        Some(&own.follows)
    }
}

impl Audio {
    /// The state of an instrument that has heard nothing. Each own controller is at its cell's
    /// value, or, where the version follows that no longer, at what `before` has of it.
    pub(crate) fn new<F>(
        loaded: &LoadedSfz<F>,
        seed: u64,
        own: &[Own],
        before: &[Normalized],
    ) -> Self {
        let cells: Box<[Normalized]> = own
            .iter()
            .zip(before)
            .map(|(own, &before)| own.read_followed().unwrap_or(before))
            .collect();
        let mut audio = Self {
            selector: Selector::new(&loaded.bank, seed),
            applied: cells.clone(),
            cells,
            overflows: 0,
        };
        audio.restore(loaded, own);
        audio
    }

    /// Gives the selector the value of each own controller it last took, as no message: nothing
    /// starts or stops by it.
    pub(crate) fn restore<F>(&mut self, loaded: &LoadedSfz<F>, own: &[Own]) {
        for (own, &value) in own.iter().zip(&self.applied) {
            // The number is the bank's own, and the bank the selector's.
            let _ = self
                .selector
                .restore_instrument_controller(&loaded.bank, own.number, value);
        }
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use tutti_sfz::SampleSource;
    use tutti_sfz_file::{Limits, NoIncludes, Text};

    use super::*;

    /// No recordings: the regions here are tones the crate makes.
    struct NoRecordings;

    impl SampleSource for NoRecordings {
        type Reader<'a> = std::io::Empty;
        type Error = std::io::Error;

        fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
            Err(std::io::ErrorKind::NotFound.into())
        }
    }

    fn loaded(start: &str) -> Arc<LoadedSfz<f32>> {
        let text =
            format!("<control> set_hdcc200={start}\n<region> sample=*sine amplitude_oncc200=100");
        let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
            .expect("a text that parses");
        crate::LoadSfz::new(sfz, NoRecordings)
            .run()
            .expect("an instrument")
    }

    /// A processor made while a later file is set: `set` can mark the version and move the cell
    /// between the processor finding the version and reading it. The version keeps what it had.
    #[test]
    fn a_version_followed_no_longer_is_prepared_with_what_it_had() {
        let first = loaded("0.25");
        let controllers = SfzControllers::new(&first, Vec::new());
        let version = Version::new(first, 0, &controllers, &[]);
        controllers.take_file(&loaded("1"), core::slice::from_ref(&version));
        let audio = version.audio.borrow();
        let again = Audio::new(&version.loaded, 0, &version.own, &audio.cells);
        assert_eq!(again.applied, audio.applied);
        assert_eq!(again.applied.first(), Normalized::new(0.25).as_ref());
    }
}
