//! [`SoundFontPatch`], which voices a note of a bank starts.

use core::num::{NonZeroU16, NonZeroUsize};
use std::sync::Arc;

use tutti_general_midi::channel::Role;
use tutti_general_midi::receiver::Program;
use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_nodes_control::Replacer;
use tutti_nodes_instrument::InstrumentPatch;
use tutti_soundfont::{Bank, PresetBank, PresetId};
use tutti_ump::midi1::U7;
use tutti_voice_allocation::{Strike, VoiceSpec};

use crate::banks::{BankReader, Source};
use crate::stream::{HandleStream, sides};
use crate::voice::SoundFontVoice;

/// Returns the preset of `bank` that a channel of `role` plays at `program`, or `None` for silence.
///
/// A SoundFont preset has two numbers, `wBank` and `wPreset`. General MIDI 2's rule (sections 2.4,
/// 3.2 and 3.3.1) picks by them:
///
/// - A Melody Channel takes `wBank` as the Bank Select LSB and `wPreset` as the program. A bank
///   with no such preset gives the one of bank 0, the base of the set of sounds.
/// - A Rhythm Channel takes bank 128, percussion's, and the Drum Set number as `wPreset`. A Drum
///   Set the file does not have gives program 0 of bank 128, the Standard Set.
///
/// The Bank Select MSB is the role's, 79H or 78H, and names nothing in a SoundFont.
///
/// # Examples
///
/// ```
/// use tutti_general_midi::channel::Role;
/// use tutti_general_midi::receiver::Program;
/// use tutti_nodes_soundfont::preset;
/// use tutti_ump::midi1::U7;
/// use tutti_ump::midi2::Bank;
/// # use tutti_soundfont::BankLoader;
/// # /// The bytes of an `.sf2` file with one preset: a square wave, 440 Hz on A4.
/// # fn square_wave_file() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
/// #     use tutti_soundfont_file::{
/// #         Bank, Content, InfoText, Instrument, InstrumentZone, Name, Pcm, Preset, PresetZone,
/// #         Sample, SampleGenerators, SampleMode,
/// #     };
/// #     use tutti_ump::midi1::channel_voice::NoteNumber;
/// #     let mut file = Bank::new(InfoText::new("Squares")?);
/// #     let points = (0..200).map(|n| if n % 100 < 50 { 8000 } else { -8000 }).collect::<Vec<i16>>();
/// #     let sample = file.push_sample(Sample {
/// #         name: Name::new("square")?,
/// #         content: Content::Pcm(Pcm::new(points)?.looped(50..150)?),
/// #         sample_rate: 44_000.try_into()?, // 100 points a cycle: 440 Hz
/// #         original_key: NoteNumber::new(69),
/// #         correction: 0,
/// #     })?;
/// #     let instrument = file.push_instrument(Instrument {
/// #         name: Name::new("square")?,
/// #         global: None,
/// #         zones: vec![InstrumentZone {
/// #             keys: None,
/// #             velocities: None,
/// #             generators: Default::default(),
/// #             sample_generators: SampleGenerators {
/// #                 mode: Some(SampleMode::Continuous),
/// #                 ..Default::default()
/// #             },
/// #             modulators: Vec::new(),
/// #             sample,
/// #         }],
/// #     })?;
/// #     let mut preset = Preset::new(Name::new("Square")?, 0, 0);
/// #     preset.zones.push(PresetZone {
/// #         keys: None,
/// #         velocities: None,
/// #         generators: Default::default(),
/// #         modulators: Vec::new(),
/// #         instrument,
/// #     });
/// #     file.push_preset(preset)?;
/// #     Ok(file.to_vec()?.0)
/// # }
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
///
/// // A file with one preset: bank 0, program 0.
/// let file = BankLoader::new(square_wave_file()?).run()?;
/// let program = |lsb, number| Program {
///     bank: Bank { msb: U7::new(0x79).unwrap(), lsb: U7::new(lsb).unwrap() },
///     number: U7::new(number).unwrap(),
/// };
/// let first = preset(&file, program(0, 0), Role::Melody);
/// assert!(first.is_some());
/// // Bank 3 has no program 0, so bank 0's is played.
/// assert_eq!(preset(&file, program(3, 0), Role::Melody), first);
/// // No bank has program 9, and the file has no drums.
/// assert_eq!(preset(&file, program(0, 9), Role::Melody), None);
/// assert_eq!(preset(&file, program(0, 0), Role::Rhythm), None);
/// # Ok(())
/// # }
/// ```
#[must_use]
pub fn preset(bank: &Bank, program: Program, role: Role) -> Option<PresetId> {
    select(bank, program, role).map(|(preset, _)| preset)
}

/// [`preset`], with a number that names the preset among the bank's: the pair it was found by,
/// which is the first preset with that pair and so the only one a message can select.
fn select(bank: &Bank, program: Program, role: Role) -> Option<(PresetId, u32)> {
    let at = |wbank: PresetBank, number: U7| {
        let scope = u32::from(wbank.get()) << 8 | u32::from(number.get());
        bank.preset(wbank, number).map(|preset| (preset, scope))
    };
    match role {
        Role::Melody => {
            let number = program.number;
            PresetBank::new(program.bank.lsb.get())
                .and_then(|lsb| at(lsb, number))
                .or_else(|| at(PresetBank::new(0)?, number))
        }
        Role::Rhythm => at(PresetBank::PERCUSSION, program.number)
            .or_else(|| at(PresetBank::PERCUSSION, U7::MIN)),
    }
}

/// The patch of a SoundFont instrument: it says which voices a note starts.
///
/// A note starts one voice for each region (a recording with its settings) of its channel's
/// [`preset`] that sounds for its key at its velocity, up to the allocator's 32. The bank is the
/// one [set](crate::SoundFontHandle::set) last.
/// [`soundfont_instrument`](crate::soundfont_instrument) makes one for you.
///
/// A voice's `tag` is its region, its `group` the region's exclusive class and its `scope` the
/// preset's two numbers. So a note of a class ends the preset's other notes of that class on any
/// channel (SoundFont 2.04 section 8.1.2, generator 57), when the instrument's rules have
/// [`exclusive_groups`](tutti_voice_allocation::VoiceConfig::exclusive_groups). That holds across a
/// change of bank: the numbers are the same, so a note of the new bank ends one of the old.
#[derive(Clone)]
pub struct SoundFontPatch {
    banks: Source,
}

impl core::fmt::Debug for SoundFontPatch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SoundFontPatch").finish_non_exhaustive()
    }
}

impl SoundFontPatch {
    /// The patch of `bank` for a node of `polyphony` voices, what gives it another, and the
    /// handle's side of its streaming.
    pub(crate) fn new(
        bank: Arc<Bank>,
        polyphony: NonZeroUsize,
    ) -> (Self, Replacer<Bank>, HandleStream) {
        let (node, handle) = sides(&bank, polyphony);
        let (banks, places) = Source::new(bank, node);
        (Self { banks }, places, handle)
    }
}

impl InstrumentPatch<SoundFontVoice> for SoundFontPatch {
    type Reader = BankReader;

    fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<BankReader, PrepareError> {
        self.banks.reader(cx, polyphony)
    }
}

/// Calls `spec` for each voice a note of `strike` starts of `bank`.
pub(crate) fn voices(bank: &Bank, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    let Some((preset, scope)) = select(bank, strike.program, strike.role) else {
        return;
    };
    let velocity = strike.velocity.to_note_on_u7();
    for region in bank.regions(preset, strike.key, velocity) {
        let class = bank.region(region).exclusive_class();
        spec(VoiceSpec {
            group: class.and_then(|class| NonZeroU16::new(u16::from(class.get()))),
            scope,
            tag: region.into(),
        });
    }
}
