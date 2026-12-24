#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod effects;
mod fade;
mod instrument;
mod modulation;
mod synth;
mod voice;

pub use effects::EffectSettings;
pub use instrument::{CUT_FADE, GAIN_RAMP, Instrument, InstrumentControls, MAX_LEVEL};
pub use modulation::Modulation;
pub use synth::{DAMP_TIME, LFO_RATE, MelodicPatch, SynthControls, SynthVoice};
pub use voice::InstrumentVoice;
