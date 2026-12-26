//! What the instrument keeps with each voice.

use tutti_dsp_interpolation::Ramp;
use tutti_general_midi::key_based_instrument_control::Controls;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, Samples, Semitones};
use tutti_voice_allocation::{Glide, NoteControl, NoteStart, NoteVoice};

/// A voice, the channel and key of its note, and what the instrument keeps of them.
#[derive(Clone, Debug)]
pub(crate) struct Played<V> {
    pub(crate) voice: V,
    pub(crate) channel: MidiChannel,
    pub(crate) key: NoteNumber,
    /// Whether the note has given a frame: until then Master Volume and Balance are taken at
    /// once, and there is nothing to fade when another note takes the voice.
    pub(crate) heard: bool,
    /// The gains of Master Volume and Balance on the note's left and right planes.
    pub(crate) master: [Ramp<f64>; 2],
    /// The key's controls and Pan when the channel was last read for the note, which a fade of
    /// it renders with.
    pub(crate) key_controls: Controls,
    pub(crate) key_pan: Option<U7>,
    /// The voice's [`missing`](crate::InstrumentVoice::missing) as last added to the node's.
    pub(crate) missing: Samples,
}

impl<V> Played<V> {
    /// An idle `voice`, whose master gains move over `ramp` frames.
    pub(crate) fn new(voice: V, ramp: Samples) -> Self {
        Self {
            voice,
            channel: MidiChannel::MIN,
            key: NoteNumber::MIN,
            heard: false,
            master: core::array::from_fn(|_| Ramp::new(0.0).with_steps(ramp)),
            key_controls: Controls::PRESET,
            key_pan: None,
            missing: Samples::ZERO,
        }
    }

    /// Aims the master gains at `targets`, left and right: a sounding note moves there, a new
    /// one is there at once.
    pub(crate) fn aim(&mut self, targets: [f64; 2]) {
        for (side, target) in self.master.iter_mut().zip(targets) {
            side.retarget(target);
            if !self.heard {
                side.jump_to_target();
            }
        }
    }
}

impl<V: NoteVoice> NoteVoice for Played<V> {
    type Context = V::Context;

    fn start(&mut self, note: &NoteStart, context: &V::Context) {
        self.heard = false;
        self.channel = note.channel;
        self.key = note.key;
        self.voice.start(note, context);
    }

    fn retarget(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        velocity: Velocity,
        glide: Option<Glide>,
    ) {
        self.key = key;
        self.voice.retarget(key, tune, velocity, glide);
    }

    fn tune(&mut self, tune: Semitones) {
        self.voice.tune(tune);
    }

    fn release(&mut self, velocity: Velocity) {
        self.voice.release(velocity);
    }

    fn damp(&mut self) {
        self.voice.damp();
    }

    fn recapture(&mut self) {
        self.voice.recapture();
    }

    fn control(&mut self, control: NoteControl) {
        self.voice.control(control);
    }

    fn reset_controls(&mut self) {
        self.voice.reset_controls();
    }

    fn level(&self) -> Amplitude {
        self.voice.level()
    }
}
