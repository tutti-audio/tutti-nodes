//! What the instrument keeps with each voice, and the fade of a note silenced at once.

use tutti_buffers::Float;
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

/// The frames still to come of the notes silenced at once, on `N` outputs: a ring as long
/// as one fade, in which fades that overlap are summed.
#[derive(Debug)]
pub(crate) struct Fade<F, const N: usize> {
    planes: [Vec<F>; N],
    /// The frame of the ring that comes out next.
    at: usize,
    /// The frames from there that hold a fade.
    left: usize,
}

impl<F: Float, const N: usize> Fade<F, N> {
    /// An empty ring of `frames` frames.
    pub(crate) fn new(frames: Samples) -> Self {
        Self {
            planes: core::array::from_fn(|_| vec![F::ZERO; frames.get()]),
            at: 0,
            left: 0,
        }
    }

    /// Adds `note`, one fade long on each output, from the next frame on: it falls in a straight
    /// line to silence, at the gain `gain` gives its output at each frame.
    pub(crate) fn add(&mut self, note: [&[F]; N], gain: impl Fn(usize, usize) -> f64) {
        let length = self.planes.first().map_or(0, Vec::len);
        for (output, (plane, note)) in self.planes.iter_mut().zip(note).enumerate() {
            for (frame, &sample) in note.iter().take(length).enumerate() {
                let fall = (length - frame) as f64 / length as f64;
                let index = (self.at + frame) % length;
                plane[index] += sample * F::from_design(gain(output, frame) * fall);
            }
        }
        self.left = length;
    }

    /// Adds the next frames of the fades to `outputs`, as many as the first of them holds.
    pub(crate) fn mix_into(&mut self, mut outputs: [&mut [F]; N]) {
        let asked = outputs.first().map_or(0, |output| output.len());
        let frames = asked.min(self.left);
        for (plane, output) in self.planes.iter_mut().zip(&mut outputs) {
            let length = plane.len();
            for (frame, sample) in output.iter_mut().take(frames).enumerate() {
                let index = (self.at + frame) % length;
                *sample += core::mem::replace(&mut plane[index], F::ZERO);
            }
        }
        if frames > 0 {
            self.at = (self.at + frames) % self.planes.first().map_or(1, Vec::len);
            self.left -= frames;
        }
    }

    /// Whether no fade is to come.
    pub(crate) fn is_empty(&self) -> bool {
        self.left == 0
    }

    /// Drops every fade.
    pub(crate) fn clear(&mut self) {
        for plane in &mut self.planes {
            plane.fill(F::ZERO);
        }
        self.left = 0;
    }
}
