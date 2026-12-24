//! The preset a program selects, and a file that is no bank.

use tutti_general_midi::channel::Role;
use tutti_general_midi::receiver::Program;
use tutti_midi_nodes_soundfont::preset as selected;
use tutti_soundfont::Bank;
use tutti_ump::midi1::U7;
use tutti_ump::midi2::Bank as MidiBank;

use crate::support::{HALF, file, load, preset, zone};

/// The `wBank` and `wPreset` of the preset `bank` gives for `lsb` and `number`.
fn chosen(bank: &Bank, role: Role, lsb: u8, number: u8) -> Option<(u16, u16)> {
    let program = Program {
        bank: MidiBank {
            msb: U7::new(0x79).unwrap(),
            lsb: U7::new(lsb).unwrap(),
        },
        number: U7::new(number).unwrap(),
    };
    let id = selected(bank, program, role)?;
    let found = bank.presets().find(|preset| preset.id == id).unwrap();
    Some((found.bank, found.number))
}

fn bank_of(presets: &[(u16, u16)]) -> std::sync::Arc<Bank> {
    let presets = presets
        .iter()
        .map(|&(bank, number)| preset(bank, number, 0))
        .collect();
    load(&file(presets, vec![vec![zone((0, 127), HALF, &[])]]))
}

#[test]
fn a_melody_channel_takes_wbank_as_the_bank_lsb_then_bank_0() {
    let bank = bank_of(&[(0, 0), (0, 5), (3, 5), (128, 0), (128, 8)]);
    let melody = |lsb, number| chosen(&bank, Role::Melody, lsb, number);
    assert_eq!(melody(3, 5), Some((3, 5)));
    assert_eq!(melody(0, 5), Some((0, 5)));
    assert_eq!(melody(2, 5), Some((0, 5)), "bank 2 has none: bank 0's");
    assert_eq!(melody(3, 0), Some((0, 0)), "bank 3 has no program 0");
    assert_eq!(melody(0, 9), None, "a program no bank has is silent");
    assert_eq!(melody(3, 8), None, "percussion is no melodic fallback");
}

#[test]
fn a_rhythm_channel_takes_bank_128_and_the_drum_set_then_the_standard_set() {
    let bank = bank_of(&[(0, 0), (0, 9), (128, 0), (128, 8)]);
    let rhythm = |lsb, number| chosen(&bank, Role::Rhythm, lsb, number);
    assert_eq!(rhythm(0, 8), Some((128, 8)));
    assert_eq!(rhythm(0, 9), Some((128, 0)), "no such Drum Set");
    assert_eq!(rhythm(3, 8), Some((128, 8)), "the LSB names no Drum Set");
    let melodic = bank_of(&[(0, 0), (0, 8)]);
    assert_eq!(chosen(&melodic, Role::Rhythm, 0, 8), None, "no percussion");
}

#[cfg(not(feature = "sf3"))]
#[test]
fn a_bank_with_a_compressed_sample_is_refused_by_name() {
    use tutti_midi_nodes_soundfont::{LoadBank, LoadError};
    use tutti_soundfont::BankError;
    use tutti_soundfont_file_testing as testing;

    let refused = LoadBank::new(testing::Bank::compressed().bytes()).run();
    assert!(
        matches!(
            refused,
            Err(LoadError::Bank(BankError::CompressedSample { sample: 0 }))
        ),
        "{refused:?}"
    );
}
