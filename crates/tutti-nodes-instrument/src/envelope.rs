//! A note's envelope: an ADSR with straight segments, its times moved by the Sound Controllers,
//! damped and recaptured as the pedals say.

use tutti_dsp_synthesis::{Envelope, EnvelopeDesign, EnvelopeStage, EnvelopeStages};
use tutti_units::{Amplitude, Bipolar, Normalized, SampleRate, Samples, Seconds};

use crate::channel_ramps::SHAPE_OCTAVES;
use crate::modulation::SoundControllers;
use crate::synth::DAMP_TIME;

/// What an app's cells say of an envelope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stages {
    pub(crate) attack: Seconds,
    pub(crate) decay: Seconds,
    pub(crate) sustain: Normalized,
    pub(crate) release: Seconds,
}

/// The Sound Controllers that move the envelope's times.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Times {
    attack: Bipolar,
    decay: Bipolar,
    release: Bipolar,
}

impl From<SoundControllers> for Times {
    fn from(sound: SoundControllers) -> Self {
        Self {
            attack: sound.attack,
            decay: sound.decay,
            release: sound.release,
        }
    }
}

impl Stages {
    /// The envelope of these stages at `rate`, each time moved by `times`.
    pub(crate) fn design(&self, times: Times, rate: SampleRate) -> EnvelopeDesign {
        let scaled = |time: Seconds, by: Bipolar| {
            Seconds::new(time.get() * (SHAPE_OCTAVES * by.get()).exp2())
        };
        let stages = EnvelopeStages::new(
            scaled(self.attack, times.attack),
            scaled(self.decay, times.decay),
            self.sustain,
            scaled(self.release, times.release),
        );
        EnvelopeDesign::new(&stages, rate)
    }
}

/// The envelope of one note.
#[derive(Clone, Debug)]
pub(crate) struct NoteEnvelope {
    envelope: Envelope,
    /// Whether the note has been damped, which bounds its release whatever the cell says.
    damped: bool,
}

impl NoteEnvelope {
    /// At rest, with `design`.
    pub(crate) fn new(design: EnvelopeDesign) -> Self {
        Self {
            envelope: Envelope::new(design),
            damped: false,
        }
    }

    /// Starts a new note.
    pub(crate) fn start(&mut self, design: EnvelopeDesign) {
        self.damped = false;
        self.envelope.start(design);
    }

    /// Takes a new `design` under the note, where its stage stands. A note that has given no
    /// frame (`fresh`) starts on it, unless it has been released.
    pub(crate) fn follow(&mut self, design: EnvelopeDesign, fresh: bool) {
        let design = if self.damped {
            design.with_release_within(DAMP_TIME)
        } else {
            design
        };
        if fresh && self.envelope.stage() != EnvelopeStage::Release {
            // A retarget would not let a stage move faster than the whole scale in 5 ms.
            self.envelope.start(design);
        } else {
            self.envelope.retarget(design);
        }
    }

    /// Releases the note.
    pub(crate) fn release(&mut self) {
        self.envelope.release();
    }

    /// Takes a released note that goes on to another key out of its release.
    pub(crate) fn retrigger(&mut self) {
        if self.envelope.stage() == EnvelopeStage::Release {
            self.envelope.retrigger();
        }
    }

    /// The damper catching the release, unless the note was damped.
    pub(crate) fn recapture(&mut self) {
        if !self.damped {
            self.envelope.recapture();
        }
    }

    /// Releases the note within [`DAMP_TIME`].
    pub(crate) fn damp(&mut self) {
        self.damped = true;
        self.envelope.release_within(DAMP_TIME);
        self.envelope.release();
    }

    pub(crate) fn level(&self) -> Amplitude {
        self.envelope.level()
    }

    pub(crate) fn advance(&mut self, frames: Samples) {
        self.envelope.advance(frames);
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.envelope.is_idle()
    }
}
