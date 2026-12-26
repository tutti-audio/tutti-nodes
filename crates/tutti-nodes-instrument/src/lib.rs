#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-instrument needs native 64-bit atomics: it is a graph node, whose \
     controls cross threads. The pure forms are tutti-voice-allocation and the tutti-dsp \
     crates."
);

mod channel;
mod channel_ramps;
mod effects;
mod envelope;
mod instrument;
mod level;
mod modulation;
mod patch;
mod pitch;
mod played;
mod strip;
mod subtractive;
mod synth;
mod vibrato;
mod voice;

pub use channel::VoiceChannel;
pub use effects::EffectSettings;
pub use instrument::{
    CUT_FADE, GAIN_RAMP, Instrument, InstrumentControls, InstrumentReadings, MAX_LEVEL,
    REPLIES_PER_BLOCK,
};
pub use modulation::{Modulation, SoundControllers};
pub use patch::{InstrumentPatch, PatchReader, VoiceFeed};
pub use strip::ChannelStrip;
pub use subtractive::{
    EnvelopeControls, LadderCells, LadderFilter, LadderSaturation, LadderType, LfoShape,
    NoiseColour, SubtractiveControls, SubtractiveVoice, SvfCells, SvfFilter, SvfResponse, Unison,
    UnisonCopies, VoiceFilter, Wave,
};
pub use synth::{DAMP_TIME, LFO_RATE, MelodicPatch, SynthControls, SynthVoice};
pub use voice::{InstrumentVoice, VoiceOutputs};
