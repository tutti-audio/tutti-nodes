#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-soundfont needs native 64-bit atomics: it is a graph node, whose \
     controls cross threads. The pure form is tutti-soundfont's voice."
);

mod load;
mod patch;
mod sound;
mod voice;

use std::sync::Arc;

use tutti_nodes_instrument::{Instrument, InstrumentControls};
use tutti_soundfont::Bank;
use tutti_voice_allocation::VoiceConfig;

pub use load::{LoadBank, LoadError};
pub use patch::{SoundFontPatch, preset};
pub use voice::SoundFontVoice;

/// An [`Instrument`] that plays a SoundFont bank.
pub type SoundFontInstrument = Instrument<SoundFontVoice, SoundFontPatch>;

/// An instrument of `rules` that plays `bank`, and the cells that move it.
///
/// It is [`Instrument::new`] with a [`SoundFontPatch`] and a [`SoundFontVoice`] of the bank, and
/// `rules` with [`VoiceConfig::exclusive_groups`] on, which a region's exclusive class needs
/// (SoundFont 2.04 section 8.1.2, generator 57). The percussion presets sound on a Rhythm
/// Channel, which is what `rules.rhythm_channels`, a Bank Select of 78H on a switchable channel
/// or a General MIDI System On makes one.
#[must_use]
pub fn soundfont_instrument(
    rules: VoiceConfig,
    bank: Arc<Bank>,
) -> (SoundFontInstrument, InstrumentControls) {
    Instrument::new(
        rules.with_exclusive_groups(true),
        SoundFontPatch::new(Arc::clone(&bank)),
        SoundFontVoice::new(bank),
    )
}
