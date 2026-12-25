//! A note's pitch in semitones, MIDI note numbers and fractions of them: its key and tuning or
//! its per-note pitch, and a glide.

use tutti_dsp_interpolation::Ramp;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_units::{SampleRate, Samples, Semitones};
use tutti_voice_allocation::Glide;

/// The frequency in hertz of `pitch` in equal temperament with A4 (note 69) at 440 Hz.
pub(crate) fn hertz(pitch: f64) -> f64 {
    440.0 * ((pitch - 69.0) / 12.0).exp2()
}

/// Where a note's pitch comes from, apart from its channel.
#[derive(Clone, Debug)]
pub(crate) struct NotePitch {
    /// The key and its tuning, in semitones.
    key: f64,
    tune: f64,
    /// A per-note pitch, which replaces `key + tune`.
    told: Option<f64>,
    /// The semitones the glide still has to go, moving to 0.
    pub(crate) glide: Ramp<f64>,
}

impl NotePitch {
    /// A4, not gliding.
    pub(crate) fn new() -> Self {
        Self {
            key: 69.0,
            tune: 0.0,
            told: None,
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
        self.key = f64::from(key.get());
        self.tune = tune.get();
        self.told = None;
        let (from, time) = glide.map_or((0.0, 0.0), |glide| {
            let from = f64::from(glide.from.get()) + glide.from_tune.get();
            (from - self.key - self.tune, glide.time.get())
        });
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((time * rate.get()).round() as usize);
        self.glide = Ramp::new(from).with_steps(steps);
        self.glide.retarget(0.0);
    }

    /// Takes the key's new tuning.
    pub(crate) fn tune(&mut self, tune: Semitones) {
        self.tune = tune.get();
    }

    /// Takes a per-note pitch.
    pub(crate) fn tell(&mut self, pitch: Semitones) {
        self.told = Some(pitch.get());
    }

    /// Drops the per-note pitch.
    pub(crate) fn forget(&mut self) {
        self.told = None;
    }

    /// The note's pitch where its glide ends.
    pub(crate) fn pitch(&self) -> f64 {
        self.told.unwrap_or(self.key + self.tune)
    }
}
