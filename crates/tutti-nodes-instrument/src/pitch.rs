//! A voice's pitch in semitones, MIDI note numbers and fractions of them: the note's
//! ([`VoicePitch`]) and a glide.

use tutti_dsp_interpolation::Ramp;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_units::{SampleRate, Samples, Semitones};
use tutti_voice_allocation::{Glide, VoicePitch};

/// The frequency in hertz of `pitch` in equal temperament with A4 (note 69) at 440 Hz.
pub(crate) fn hertz(pitch: f64) -> f64 {
    440.0 * ((pitch - 69.0) / 12.0).exp2()
}

/// A note's pitch and the glide towards it.
#[derive(Clone, Debug)]
pub(crate) struct GlidingPitch {
    note: VoicePitch,
    /// The semitones the glide still has to go, moving to 0.
    glide: Ramp<f64>,
}

impl GlidingPitch {
    /// A4, not gliding.
    pub(crate) fn new() -> Self {
        // A4 is note 69.
        let a4 = NoteNumber::masked(69);
        Self {
            note: VoicePitch::new(a4, Semitones::new(0.0)),
            glide: Ramp::new(0.0),
        }
    }

    /// Takes a note of `pitch`, and glides to it from where `glide` says, or is there.
    pub(crate) fn note(&mut self, pitch: VoicePitch, glide: Option<Glide>, rate: SampleRate) {
        self.note = pitch;
        let Some(glide) = glide else {
            self.glide = Ramp::new(0.0);
            return;
        };
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((glide.time.get() * rate.get()).round() as usize);
        self.glide = Ramp::new(pitch.glide_offset(glide).get()).with_steps(steps);
        self.glide.retarget(0.0);
    }

    /// The glide, to render by.
    pub(crate) fn glide_mut(&mut self) -> &mut Ramp<f64> {
        &mut self.glide
    }

    /// Takes the key's new tuning.
    pub(crate) fn set_tune(&mut self, tune: Semitones) {
        self.note.set_tune(tune);
    }

    /// Takes a per-note pitch.
    pub(crate) fn set_pitch(&mut self, pitch: Semitones) {
        self.note.set_pitch(pitch);
    }

    /// The note's pitch where its glide ends.
    pub(crate) fn pitch(&self) -> f64 {
        self.note.pitch().get()
    }
}
