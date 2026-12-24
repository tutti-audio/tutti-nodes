#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod channel;
mod effects;
mod fade;
mod instrument;
mod modulation;
mod strip;
mod synth;
mod voice;

pub use channel::VoiceChannel;
pub use effects::EffectSettings;
pub use instrument::{CUT_FADE, GAIN_RAMP, Instrument, InstrumentControls, MAX_LEVEL};
pub use modulation::{Modulation, SoundControllers};
pub use strip::ChannelStrip;
pub use synth::{DAMP_TIME, LFO_RATE, MelodicPatch, SynthControls, SynthVoice};
pub use voice::{InstrumentVoice, VoiceOutputs};
