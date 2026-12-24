//! [`SoundFontPatch`], which voices a note of a bank starts.

use core::num::NonZeroU16;
use std::sync::Arc;

use tutti_general_midi::channel::Role;
use tutti_general_midi::receiver::Program;
use tutti_soundfont::{Bank, PresetBank, PresetId};
use tutti_ump::midi1::U7;
use tutti_voice_allocation::{Patch, Strike, VoiceSpec};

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

/// The patch of a SoundFont bank: a note starts one voice for each region of its channel's
/// [`preset`] that sounds for its key at its velocity, up to the allocator's 32.
///
/// A voice's `tag` is its region, its `group` the region's exclusive class and its `scope` the
/// preset, so a note of a class ends the preset's other notes of that class on any channel
/// (SoundFont 2.04 section 8.1.2, generator 57), when the instrument's rules have
/// [`exclusive_groups`](tutti_voice_allocation::VoiceConfig::exclusive_groups).
#[derive(Clone, Debug)]
pub struct SoundFontPatch {
    bank: Arc<Bank>,
}

impl SoundFontPatch {
    /// The patch of `bank`.
    #[must_use]
    pub fn new(bank: Arc<Bank>) -> Self {
        Self { bank }
    }
}

impl Patch for SoundFontPatch {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        let Some((preset, scope)) = select(&self.bank, strike.program, strike.role) else {
            return;
        };
        let velocity = strike.velocity.to_note_on_u7();
        for region in self.bank.regions(preset, strike.key, velocity) {
            let class = self.bank.region(region).exclusive_class();
            spec(VoiceSpec {
                group: class.and_then(|class| NonZeroU16::new(u16::from(class.get()))),
                scope,
                tag: region.into(),
            });
        }
    }
}
