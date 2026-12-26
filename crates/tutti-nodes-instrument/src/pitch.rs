//! A voice's pitch in semitones, MIDI note numbers and fractions of them: the note's
//! ([`NotePitch`]) and a glide.

use tutti_dsp_interpolation::Ramp;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_units::{SampleRate, Samples, Semitones};
use tutti_voice_allocation::{Glide, NotePitch};

/// The frequency in hertz of `pitch` in equal temperament with A4 (note 69) at 440 Hz.
pub(crate) fn hertz(pitch: f64) -> f64 {
    440.0 * ((pitch - 69.0) / 12.0).exp2()
}

/// A note's pitch and the glide towards it.
#[derive(Clone, Debug)]
pub(crate) struct GlidingPitch {
    note: NotePitch,
    /// The glide, and the rate, of a note no frame of which has been rendered: where it starts
    /// follows what the note is told.
    starting: Option<(Glide, SampleRate)>,
    /// The semitones the glide still has to go, moving to 0.
    glide: Ramp<f64>,
}

impl GlidingPitch {
    /// A4, not gliding.
    pub(crate) fn new() -> Self {
        // A4 is note 69.
        let a4 = NoteNumber::masked(69);
        Self {
            note: NotePitch::new(a4, Semitones::new(0.0)),
            starting: None,
            glide: Ramp::new(0.0),
        }
    }

    /// Takes a note of `key` and `tune`, with no per-note pitch, and glides to it from where
    /// `glide` says, or is there.
    pub(crate) fn note(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        glide: Option<Glide>,
        rate: SampleRate,
    ) {
        self.note = NotePitch::new(key, tune);
        self.starting = glide.map(|glide| (glide, rate));
        self.glide = Ramp::new(0.0);
        self.aim();
    }

    /// Starts the glide of a note not yet rendered where its source is from the note's pitch.
    fn aim(&mut self) {
        let Some((glide, rate)) = self.starting else {
            return;
        };
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((glide.time.get() * rate.get()).round() as usize);
        self.glide = Ramp::new(self.note.glide_offset(glide).get()).with_steps(steps);
        self.glide.retarget(0.0);
    }

    /// The glide, to render by: where it starts no longer moves.
    pub(crate) fn glide(&mut self) -> &mut Ramp<f64> {
        self.starting = None;
        &mut self.glide
    }

    /// Takes the key's new tuning.
    pub(crate) fn tune(&mut self, tune: Semitones) {
        self.note.tune(tune);
        self.aim();
    }

    /// Takes a per-note pitch.
    pub(crate) fn tell(&mut self, pitch: Semitones) {
        self.note.tell(pitch);
        self.aim();
    }

    /// Drops the per-note pitch.
    pub(crate) fn forget(&mut self) {
        self.note.forget();
        self.aim();
    }

    /// The note's pitch where its glide ends.
    pub(crate) fn pitch(&self) -> f64 {
        self.note.semitones().get()
    }
}
