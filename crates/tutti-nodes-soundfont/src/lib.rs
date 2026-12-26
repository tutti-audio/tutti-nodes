#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-soundfont needs native 64-bit atomics: it is a graph node, whose \
     controls cross threads. The pure form is tutti-soundfont's voice."
);

mod banks;
mod feeder;
mod patch;
mod sound;
mod stream;
mod voice;

use std::sync::Arc;

use tutti_nodes_instrument::Instrument;
use tutti_soundfont::Bank;
use tutti_voice_allocation::VoiceConfig;

pub use banks::{BankReader, BankTable, BanksInUse, SoundFontHandle};
pub use feeder::SoundFontFeeder;
pub use patch::{SoundFontPatch, preset};
pub use tutti_nodes_stream::{Fault, FeedError, SourcePanicked, VoiceFilled};
pub use tutti_soundfont::{Lead, LeadError, OpenSampleError, StreamSettings};
pub use voice::SoundFontVoice;

/// An [`Instrument`] that plays a SoundFont bank.
pub type SoundFontInstrument = Instrument<SoundFontVoice, SoundFontPatch>;

/// Makes an instrument of `rules` that plays `bank`, and its handle, which moves its level and gives
/// it another bank while it plays.
///
/// It is [`Instrument::new`] with a [`SoundFontPatch`] of the bank and a [`SoundFontVoice`], and
/// `rules` with [`VoiceConfig::exclusive_groups`] on, which a region's exclusive class needs
/// (SoundFont 2.04 section 8.1.2, generator 57). The percussion presets sound on a Rhythm
/// Channel, which is what `rules.rhythm_channels`, a Bank Select of 78H on a switchable channel
/// or a General MIDI System On makes one.
#[must_use]
pub fn soundfont_instrument(
    rules: VoiceConfig,
    bank: Arc<Bank>,
) -> (SoundFontInstrument, SoundFontHandle) {
    let (patch, places, stream) = SoundFontPatch::new(bank, rules.polyphony);
    let (node, controls) = Instrument::new(
        rules.with_exclusive_groups(true),
        patch,
        SoundFontVoice::new(),
    );
    (node, SoundFontHandle::new(controls, places, stream))
}
