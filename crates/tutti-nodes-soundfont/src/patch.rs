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

/// The preset of `bank` a channel of `role` plays at `program`, by General MIDI 2's rule
/// (sections 2.4, 3.2 and 3.3.1) over the two numbers a SoundFont preset has, its `wBank` and
/// `wPreset`.
///
/// - A Melody Channel takes `wBank` as the Bank Select LSB and `wPreset` as the program. A bank
///   that has no such preset gives the one of bank 0, the base of the sound set.
/// - A Rhythm Channel takes bank 128, percussion's, and the Drum Set number as `wPreset`. A
///   Drum Set the bank does not have gives program 0 of bank 128, the Standard Set.
/// - Anything else is silent: `None`.
///
/// The Bank Select MSB is the role's, 79H or 78H, and names nothing in a SoundFont.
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

/// The patch of a SoundFont instrument: a note starts one voice for each region of its channel's
/// [`preset`] that sounds for its key at its velocity, up to the allocator's 32, of the bank
/// [set](crate::SoundFontHandle::set) last.
///
/// A voice's `tag` is its region, its `group` the region's exclusive class and its `scope` the
/// preset's two numbers, so a note of a class ends the preset's other notes of that class on any
/// channel (SoundFont 2.04 section 8.1.2, generator 57), when the instrument's rules have
/// [`exclusive_groups`](tutti_voice_allocation::VoiceConfig::exclusive_groups). That holds
/// across a change of bank: the numbers are the same, so a note of the new bank ends one of the
/// old.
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
