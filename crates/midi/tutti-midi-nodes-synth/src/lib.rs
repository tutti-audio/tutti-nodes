#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod effects;
mod fade;
mod instrument;
mod synth;
mod voice;

pub use effects::EffectSettings;
pub use instrument::{GAIN_RAMP, Instrument, InstrumentControls, MAX_LEVEL, STEAL_FADE};
pub use synth::{DAMP_TIME, MelodicPatch, SynthControls, SynthVoice};
pub use voice::InstrumentVoice;
