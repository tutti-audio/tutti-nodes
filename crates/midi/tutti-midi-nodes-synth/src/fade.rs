//! What a stolen voice needs: whether it has sounded, and the fade of the note it played.

use tutti_buffers::Float;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, Samples, Semitones};
use tutti_voice_allocation::{Glide, NoteControl, NoteStart, NoteVoice};

/// A voice and whether the note it plays has given a frame, which says whether there is anything
/// to fade when another note takes it.
#[derive(Clone, Debug)]
pub(crate) struct Played<V> {
    pub(crate) voice: V,
    pub(crate) heard: bool,
}

impl<V> Played<V> {
    pub(crate) const fn new(voice: V) -> Self {
        Self {
            voice,
            heard: false,
        }
    }
}

impl<V: NoteVoice> NoteVoice for Played<V> {
    type Context = V::Context;

    fn start(&mut self, note: &NoteStart, context: &V::Context) {
        self.heard = false;
        self.voice.start(note, context);
    }

    fn retarget(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        velocity: Velocity,
        glide: Option<Glide>,
    ) {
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

/// The frames still to come of the notes stolen voices played, on `N` outputs: a ring as long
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

    /// Adds `note`, one fade long, from the next frame on: it falls in a straight line to
    /// silence, and each output takes it at the gain `gains` gives at that frame.
    pub(crate) fn add(&mut self, note: &[F], gains: impl Fn(usize) -> [f64; N]) {
        let length = self.planes.first().map_or(0, Vec::len);
        for (frame, &sample) in note.iter().take(length).enumerate() {
            let fall = (length - frame) as f64 / length as f64;
            let index = (self.at + frame) % length;
            for (plane, gain) in self.planes.iter_mut().zip(gains(frame)) {
                plane[index] += sample * F::from_design(gain * fall);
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
