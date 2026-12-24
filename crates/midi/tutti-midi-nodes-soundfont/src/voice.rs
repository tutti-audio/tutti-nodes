//! [`SoundFontVoice`], a region of a bank as an instrument's voice.

use std::sync::Arc;

use tutti_buffers::Float;
use tutti_general_midi::key_based_instrument_control::{Controls, volume_ratio};
use tutti_general_midi::pan::stereo_position_from_steps;
use tutti_midi_nodes_synth::{InstrumentVoice, VoiceChannel, VoiceOutputs};
use tutti_soundfont::{Bank, Glide, Mix, Outputs, RegionId, Strike, Voice, VoiceSettings};
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, Bipolar, Cents, Normalized, SampleRate, Semitones};
use tutti_voice_allocation::{self as allocation, NoteControl, NoteStart, NoteVoice};

/// What of the note the voice is told, which its [`Voice`] reads when it starts.
#[derive(Clone, Copy, Debug)]
struct Note {
    key: NoteNumber,
    velocity: U7,
    /// The key's tuning (MIDI Tuning), in semitones.
    tune: f64,
    /// A per-note pitch in semitones, which replaces `key + tune`.
    told: Option<f64>,
    pressure: U7,
    released: bool,
    damped: bool,
}

impl Note {
    /// What the note's tuning adds to its key's pitch.
    fn offset(&self) -> Cents {
        let semitones = self
            .told
            .map_or(self.tune, |told| told - f64::from(self.key.get()));
        Cents::new(100.0 * semitones)
    }

    /// `glide` from the pitch the note sounds at.
    fn glide(&self, glide: Option<allocation::Glide>) -> Option<Glide> {
        glide.map(|glide| {
            let from = f64::from(glide.from.get()) + glide.from_tune.get();
            let to = f64::from(self.key.get()) + self.tune;
            Glide {
                from: Cents::new(100.0 * (from - to)),
                time: glide.time,
            }
        })
    }
}

/// A voice of a SoundFont bank: one region sounding one note, as [`tutti_soundfont::Voice`] has
/// it.
///
/// # What moves the sound
///
/// The bank's modulators are the channel's laws (SoundFont 2.04 sections 8.4 and 9.5), and they
/// read the channel's controllers, pressure, wheel and SoundFont NRPN offsets
/// ([`ControllerState`](tutti_voice_allocation::ControllerState)). A controller no modulator
/// names moves nothing: the voice applies no General MIDI 2 law of its own, and so none of
/// [`ChannelStrip`](tutti_midi_nodes_synth::ChannelStrip)'s, and nothing of what Controller
/// Destination Setting routes to the filter, amplitude or LFOs.
///
/// Beside the bank:
///
/// - The pitch is the channel's ([`Modulation::bend`](tutti_midi_nodes_synth::Modulation): its
///   wheel, tuning and Pitch Control), the key's tuning or per-note pitch, and a glide. The
///   bank's tenth default modulator, pitch wheel to pitch, is not read, so the wheel bends once.
/// - A key that Key-Based Instrument Control messages have set (General MIDI 2 section 4.8; a
///   Rhythm Channel's) has its Volume as a gain of `value / 64` over the bank's, its Pan as a
///   move of the bank's position by the distance the value is from the centre, and its Reverb
///   Send and Chorus Send of `value / 127` in place of the bank's sends.
/// - The preset Pan of General MIDI 2's Drum Set ([`VoiceChannel::key_pan`]) is not read: the
///   bank's sound has its own.
///
/// # Notes
///
/// A damped note, such as one of an exclusive class, falls its whole range in 6 ms at most
/// ([`Voice::damp`]). The damper catching a release leaves it releasing. A release velocity is
/// not read.
///
/// A releasing note moved to another key without a new attack (a Portamento Control's) starts
/// its region again, with the glide: [`Voice`] has no way to leave a release.
#[derive(Clone, Debug)]
pub struct SoundFontVoice {
    bank: Arc<Bank>,
    voice: Voice,
    rate: SampleRate,
    note: Note,
    region: Option<RegionId>,
    /// The glide of a note that has been given no span yet: the voice starts with the channel
    /// the first span brings, which the note logic does not have.
    waiting: Option<Option<Glide>>,
}

impl SoundFontVoice {
    /// A voice of `bank` at rest, at 48 kHz until [`InstrumentVoice::prepare`] sets the rate.
    #[must_use]
    pub fn new(bank: Arc<Bank>) -> Self {
        let rate = SampleRate::HZ_48000;
        Self {
            bank,
            voice: Voice::new(VoiceSettings { rate }),
            rate,
            note: Note {
                key: NoteNumber::MIN,
                velocity: U7::MIN,
                tune: 0.0,
                told: None,
                pressure: U7::MIN,
                released: false,
                damped: false,
            },
            region: None,
            waiting: None,
        }
    }

    /// Puts the voice at rest, with nothing of the note before.
    fn silence(&mut self) {
        self.voice = Voice::new(VoiceSettings { rate: self.rate });
        self.waiting = None;
    }

    /// Starts the waiting note on the channel `channel` has.
    fn start_waiting(&mut self, channel: &VoiceChannel<'_>) {
        let (Some(glide), Some(region)) = (self.waiting.take(), self.region) else {
            return;
        };
        let strike = Strike {
            region,
            key: self.note.key,
            velocity: self.note.velocity,
            offset: self.note.offset(),
            glide,
        };
        self.voice.start(&self.bank, strike, channel.controllers);
        self.voice.set_pressure(self.note.pressure);
        if self.note.damped {
            self.voice.damp();
        } else if self.note.released {
            self.voice.release();
        }
    }
}

/// What the messages of the note's key add to what the bank says.
fn mix(controls: Controls) -> Mix {
    let send =
        |value: Option<U7>| value.map(|value| Normalized::clamped(f64::from(value.get()) / 127.0));
    let pan = controls.pan.map_or(Bipolar::NEUTRAL, |value| {
        // A 7-bit value is the 14-bit one with a zero LSB.
        let position = stereo_position_from_steps(f64::from(value.get()) * 128.0);
        Bipolar::clamped(position.get())
    });
    Mix {
        gain: volume_ratio(controls.volume),
        pan,
        reverb: send(controls.reverb_send),
        chorus: send(controls.chorus_send),
    }
}

impl NoteVoice for SoundFontVoice {
    type Context = ();

    fn start(&mut self, note: &NoteStart, (): &()) {
        self.silence();
        self.note = Note {
            key: note.key,
            velocity: note.velocity.to_note_on_u7(),
            tune: note.tune.get(),
            told: None,
            pressure: U7::MIN,
            released: false,
            damped: false,
        };
        // A tag that is no region of the bank sounds nothing.
        self.region = self.bank.region_id(note.spec.tag);
        self.waiting = self.region.map(|_| self.note.glide(note.glide));
    }

    fn retarget(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        velocity: Velocity,
        glide: Option<allocation::Glide>,
    ) {
        self.note.key = key;
        self.note.tune = tune.get();
        self.note.told = None;
        self.note.velocity = velocity.to_note_on_u7();
        let glide = self.note.glide(glide);
        if core::mem::replace(&mut self.note.released, false) && !self.note.damped {
            self.silence();
            self.waiting = self.region.map(|_| glide);
        } else if self.waiting.is_some() {
            self.waiting = Some(glide);
        } else {
            self.voice
                .retarget(key, self.note.velocity, self.note.offset(), glide);
        }
    }

    fn tune(&mut self, tune: Semitones) {
        self.note.tune = tune.get();
        self.voice.tune(self.note.offset());
    }

    fn release(&mut self, _: Velocity) {
        self.note.released = true;
        self.voice.release();
    }

    fn damp(&mut self) {
        self.note.damped = true;
        self.voice.damp();
    }

    fn control(&mut self, control: NoteControl) {
        match control {
            NoteControl::Pitch(pitch) => {
                self.note.told = Some(pitch.to_semitones().get());
                self.voice.tune(self.note.offset());
            }
            NoteControl::Pressure(pressure) => {
                self.note.pressure = pressure.to_u7();
                self.voice.set_pressure(self.note.pressure);
            }
            _ => {}
        }
    }

    fn reset_controls(&mut self) {
        self.note.told = None;
        self.note.pressure = U7::MIN;
        self.voice.tune(self.note.offset());
        self.voice.set_pressure(U7::MIN);
    }

    fn level(&self) -> Amplitude {
        self.voice.level()
    }
}

impl InstrumentVoice for SoundFontVoice {
    fn prepare(&mut self, rate: SampleRate) {
        self.rate = rate;
        self.silence();
    }

    fn render<F: Float>(&mut self, channel: &VoiceChannel<'_>, out: VoiceOutputs<'_, F>) {
        self.start_waiting(channel);
        let pitch = Cents::new(100.0 * channel.modulation.bend.get());
        self.voice.render(
            &self.bank,
            channel.controllers,
            pitch,
            mix(channel.key_controls),
            Outputs {
                dry: out.main,
                reverb: out.reverb,
                chorus: out.chorus,
            },
        );
    }

    fn is_at_rest(&self) -> bool {
        self.waiting.is_none() && self.voice.is_ended()
    }
}
