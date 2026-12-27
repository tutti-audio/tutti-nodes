//! [`SoundFontVoice`], a region of a bank as an instrument's voice.

use tutti_buffers::Float;
use tutti_general_midi::effect_send;
use tutti_general_midi::key_based_instrument_control::{Controls, volume_ratio};
use tutti_general_midi::pan::stereo_position_from_steps;
use tutti_nodes_instrument::{InstrumentVoice, Modulation, VoiceChannel, VoiceOutputs};
use tutti_soundfont::{
    Bank, ChannelInputs, Glide, Mix, NoteSources, Outputs, Playhead, RegionId, Strike, Voice,
    VoiceSettings, Window,
};
use tutti_soundfont_file::{SourceController, ValueGenerator};
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{U7, U14};
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, Bipolar, Cents, Db, Normalized, SampleRate, Samples, Semitones};
use tutti_voice_allocation::{
    self as allocation, ControllerState, NoteControl, NoteStart, NoteVoice, VoicePitch,
};

use crate::banks::BankTable;
use crate::sound::{Named, Offsets};

/// The most the LFO amplitude depth takes a note down either side of the middle of its swing, in
/// decibels: a depth that would take away more has a swing of the sample data's 96 dB.
const DEEPEST: f64 = 48.0;

/// A channel as a voice's generators read it: its state, with a routed Modulation Wheel or
/// Sound Controller at its default, and the Sound Controllers' offsets beside its NRPN ones.
#[derive(Clone, Copy, Debug)]
struct Unrouted<'a> {
    state: &'a ControllerState,
    routed: Option<ControllerNumber>,
    offsets: Offsets,
}

impl ChannelInputs for Unrouted<'_> {
    fn control(&self, controller: SourceController) -> U7 {
        let number = controller.get().get();
        let default = match number {
            // The Modulation Wheel rests at 0, a Sound Controller at the middle.
            1 => Some(0),
            71..=78 => Some(64),
            _ => None,
        };
        match default {
            Some(value) if self.routed.is_some_and(|routed| routed.get() == number) => {
                U7::masked(value)
            }
            _ => ChannelInputs::control(self.state, controller),
        }
    }

    fn channel_pressure(&self) -> U7 {
        ChannelInputs::channel_pressure(self.state)
    }

    fn pitch_wheel(&self) -> U14 {
        self.state.pitch_wheel()
    }

    fn pitch_wheel_sensitivity(&self) -> U7 {
        self.state.pitch_wheel_sensitivity()
    }

    fn nrpn_offset(&self, generator: ValueGenerator) -> i16 {
        let sound = self.offsets.of(generator);
        self.state.nrpn_offset(generator).saturating_add(sound)
    }
}

/// `channel` as a voice's generators read it, with `offsets`.
fn unrouted<'a>(channel: &VoiceChannel<'a>, offsets: Offsets) -> Unrouted<'a> {
    Unrouted {
        state: channel.controllers,
        routed: channel.modulation.routed,
        offsets,
    }
}

/// What of the note the voice is told, which its [`Voice`] reads when it starts.
#[derive(Clone, Copy, Debug)]
struct Note {
    pitch: VoicePitch,
    velocity: U7,
    pressure: U7,
    released: bool,
    damped: bool,
}

impl Note {
    /// What the note's tuning adds to its key's pitch.
    fn offset(&self) -> Cents {
        Cents::new(100.0 * self.pitch.key_offset().get())
    }

    /// `glide` from the pitch the note sounds at.
    fn glide(&self, glide: Option<allocation::Glide>) -> Option<Glide> {
        glide.map(|glide| Glide {
            from: Cents::new(100.0 * self.pitch.glide_offset(glide).get()),
            time: glide.time,
        })
    }
}

/// The voice of a SoundFont bank: one region sounding one note.
///
/// The sound itself is [`tutti_soundfont::Voice`]'s. This type joins it to the instrument: the
/// channel's controllers, the note's tuning and pressure, and streaming.
/// [`soundfont_instrument`](crate::soundfont_instrument) makes one for you.
///
/// # What moves the sound
///
/// The bank's *modulators* (its own rules from a controller to a setting) are the channel's laws
/// (SoundFont 2.04 sections 8.4 and 9.5), and they read the channel's controllers, pressure, wheel
/// and SoundFont NRPN offsets ([`ControllerState`]). A controller no modulator names moves nothing,
/// the Sound Controllers aside (below): the voice applies none of
/// [`ChannelStrip`](tutti_nodes_instrument::ChannelStrip)'s laws.
///
/// Beside the bank:
///
/// - The pitch is the channel's ([`Modulation::bend`]: its wheel, tuning and Pitch Control),
///   the key's tuning or per-note pitch, and a glide. The bank's tenth default modulator, pitch
///   wheel to pitch, is not read, so the wheel bends once.
/// - Key-Based Instrument Control messages (General MIDI 2 section 4.8) set a key of a Rhythm
///   Channel. Its Volume is a gain of `value / 64` over the bank's. Its Pan moves the bank's
///   position by the distance of the value from the centre. Its Reverb Send and Chorus Send, of
///   `value / 127`, replace the bank's sends.
/// - The preset Pan of General MIDI 2's Drum Set ([`VoiceChannel::key_pan`]) is not read: the
///   bank's sound has its own.
///
/// # Controller Destination Setting
///
/// What General MIDI 2 section 4.6 routes Channel Pressure and one Control Change to is added to
/// the bank's sound. The two specifications do not speak of each other, so each pairing is this
/// voice's reading:
///
/// | Destination | What it moves |
/// |---|---|
/// | Pitch Control | the channel's pitch, as above |
/// | Filter Cutoff Control | `initialFilterFc`, by its cents |
/// | Amplitude Control | the gain, by its ratio: an `initialAttenuation` offset that may also be a boost |
/// | LFO Pitch Depth | `vibLfoToPitch`, by its cents: General MIDI 2's LFO is the vibrato's |
/// | LFO Filter Depth | `modLfoToFilterFc`, by its cents |
/// | LFO Amplitude Depth | `modLfoToVolume` and the gain: the note swings between its level and `1 - depth` of it |
///
/// Each offset is added after the modulators and kept in its generator's range. The LFOs (slow
/// waves) run at the bank's rates and delays, as triangles (SoundFont 2.04 section 9.1.6). The
/// filter and the volume are moved by the modulation LFO, which is the one a bank has for them. An
/// amplitude depth swings the level evenly in decibels, no deeper than 96 dB.
///
/// # Sound Controllers
///
/// General MIDI 2 sections 3.3.11 to 3.3.18 move what the sound has, and leave the figures to
/// the instrument. Here each is an offset of a generator of the region, `x` being -1 at the
/// value 0, 0 at 64 and 1 at 127:
///
/// | CC | Generator | Offset at `x` |
/// |---|---|---|
/// | 71 | `initialFilterQ` | `240.8 x` centibels: sixteen times the peak either way |
/// | 72 | `releaseVolEnv` | `4800 x` timecents: sixteen times either way |
/// | 73 | `attackVolEnv` | as 72 |
/// | 74 | `initialFilterFc` | `4800 x` cents |
/// | 75 | `decayVolEnv` | as 72 |
/// | 76 | `freqVibLFO` | `1200 x` cents: twice or half the rate |
/// | 77 | `vibLfoToPitch` | `50 x` cents; a depth taken down stops at none |
/// | 78 | `delayVibLFO` | `4250 x` timecents below the middle, `2 x` seconds added above it |
///
/// Each is added where SoundFont's NRPN offsets are, so the two share the generator's NRPN range
/// and then its own (sections 9.6.3 and 10.5). A time that is instant stays so, and a cutoff at
/// the top of its range does not rise.
///
/// Below the middle CC 78 scales the delay the region has. Above it the controller adds a time, so
/// it delays a region with none by as much ([`Mix::vibrato_delay`]). A change moves the start of a
/// vibrato that has not started.
///
/// A controller that a modulator of the note's region reads, as a source or as an amount's, is
/// the bank's: the region gets no offset for that one. A Rhythm Channel gets none
/// ([`SoundControllers`](tutti_nodes_instrument::SoundControllers)).
///
/// A routed Control Change does what its message says alone (section 4.6.2): the channel no longer
/// gives it to the controllers the modulators read, so it moves nothing further. What the wheel or
/// a Sound Controller had moved before ends: the modulators read a routed Modulation Wheel at 0 and
/// a routed CC 71 to 78 at 64.
///
/// An unrouted Modulation Wheel moves the vibrato by the bank's modulators, not by the Modulation
/// Depth Range. Channel Pressure is read by the bank's modulators whether it is routed or not, and
/// what it is routed to adds to them (General MIDI 2 section 3.7).
///
/// # Notes
///
/// A damped note, such as one of an exclusive class, falls its whole range in 6 ms at most
/// ([`Voice::damp`]).
///
/// The damper catching a release
/// ([`VoiceConfig::redamper`](tutti_voice_allocation::VoiceConfig::redamper)) takes each layer that
/// is above its sustain level back to it, and a loop until release goes round again, as
/// [`Voice::recapture`] says. The others, and a damped note, fall on. A release velocity is not
/// read.
///
/// A releasing note moved to another key without a new attack (a legato's or a Portamento
/// Control's) leaves its release from the level it is at ([`Voice::resume`]).
///
/// # Banks
///
/// A voice sounds the bank its [`SoundFontHandle`](crate::SoundFontHandle) had set when its note
/// started, until the note ends: a legato's or a Portamento Control's new key is a region of that
/// bank too.
#[derive(Clone, Debug)]
pub struct SoundFontVoice {
    /// The place in the [`BankTable`] of the bank of the note.
    place: usize,
    voice: Voice,
    rate: SampleRate,
    note: Note,
    region: Option<RegionId>,
    /// The Sound Controllers the region's modulators read, known once the note has started.
    named: Named,
    /// The glide of a note that has been given no span yet: the voice starts with the channel
    /// the first span brings, which the note logic does not have.
    waiting: Option<Option<allocation::Glide>>,
    /// The glide of a move no frame of which has been rendered: where it starts follows what
    /// the note is told.
    pending_move_glide: Option<allocation::Glide>,
    /// The voice's number among the instrument's.
    number: usize,
    /// The frames the notes before this one missed.
    lost: Samples,
    /// The windows a streamed note reads by, for the two samples of a pair: empty but while the
    /// node's feed has lent the node's.
    windows: Windows,
}

/// The two windows of a voice. A clone has empty ones: the pages are the node's.
#[derive(Debug, Default)]
struct Windows([Box<Window>; 2]);

impl Clone for Windows {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl SoundFontVoice {
    /// Creates a voice at rest, at 48 kHz until [`InstrumentVoice::prepare`] sets the rate.
    ///
    /// It sounds the banks of the [`BankTable`] each call gives it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::InstrumentVoice;
    /// use tutti_nodes_soundfont::SoundFontVoice;
    ///
    /// assert!(SoundFontVoice::new().is_at_rest());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        let rate = SampleRate::HZ_48000;
        Self {
            place: 0,
            voice: Voice::new(VoiceSettings { sample_rate: rate }),
            rate,
            note: Note {
                pitch: VoicePitch::new(NoteNumber::MIN, Semitones::new(0.0)),
                velocity: U7::MIN,
                pressure: U7::MIN,
                released: false,
                damped: false,
            },
            region: None,
            named: Named::default(),
            waiting: None,
            pending_move_glide: None,
            number: 0,
            lost: Samples::ZERO,
            windows: Windows::default(),
        }
    }

    /// The place of the bank the voice's note sounds.
    pub(crate) fn place(&self) -> usize {
        self.place
    }

    /// The voice's number among the instrument's.
    pub(crate) fn fed_as(&self) -> usize {
        self.number
    }

    /// The windows the voice reads by.
    pub(crate) fn windows(&mut self) -> &mut [Box<Window>; 2] {
        &mut self.windows.0
    }

    /// Where each of the note's two samples is read, for those that are paged.
    pub(crate) fn playheads(&self) -> [Option<Playhead>; 2] {
        self.voice.playheads()
    }

    /// The note's level now.
    pub(crate) fn sounding(&self) -> Amplitude {
        self.voice.level()
    }

    /// The rate the voice renders at.
    pub(crate) fn output_rate(&self) -> SampleRate {
        self.rate
    }

    /// Puts the voice at rest, with nothing of the note before.
    fn silence(&mut self) {
        self.lost = InstrumentVoice::missing(self);
        self.voice = Voice::new(VoiceSettings {
            sample_rate: self.rate,
        });
        self.waiting = None;
        self.pending_move_glide = None;
    }

    /// Starts the waiting note on the channel `channel` has.
    fn start_waiting(&mut self, channel: &VoiceChannel<'_>, bank: &Bank) {
        let (Some(glide), Some(region)) = (self.waiting.take(), self.region) else {
            return;
        };
        let strike = Strike {
            region,
            key: self.note.pitch.key(),
            velocity: self.note.velocity,
            offset: self.note.offset(),
            glide: self.note.glide(glide),
        };
        self.named = Named::by(bank.region(region), self.sources());
        let offsets = self.offsets(channel, bank);
        self.voice.start(bank, strike, &unrouted(channel, offsets));
        self.voice.set_pressure(self.note.pressure);
        if self.note.damped {
            self.voice.damp();
        } else if self.note.released {
            self.voice.release();
        }
    }
}

impl SoundFontVoice {
    /// Gives the voice the note's offset. A move not yet rendered glides anew, from its source
    /// to where the note now is.
    fn apply_offset(&mut self) {
        let offset = self.note.offset();
        match self.pending_move_glide {
            Some(glide) => {
                let (key, velocity) = (self.note.pitch.key(), self.note.velocity);
                let glide = self.note.glide(Some(glide));
                self.voice.retarget(key, velocity, offset, glide);
            }
            None => self.voice.tune(offset),
        }
    }

    /// What the region's modulators may read of the note.
    fn sources(&self) -> NoteSources {
        NoteSources {
            key: self.note.pitch.key(),
            velocity: self.note.velocity,
            pressure: self.note.pressure,
        }
    }

    /// What the Sound Controllers of `channel` add to the region's generators.
    fn offsets(&self, channel: &VoiceChannel<'_>, bank: &Bank) -> Offsets {
        let mut offsets = Offsets::new(channel.modulation.sound, self.named);
        if offsets.depth < 0 {
            // A depth that is taken down goes towards none, whichever way the bank's vibrato
            // goes, and not past it.
            let last = self
                .region
                .and_then(|region| bank.region(region).layers().last());
            let depth = last.map_or(0.0, |layer| {
                let inputs = unrouted(channel, Offsets::default());
                layer.value(ValueGenerator::VibLfoToPitch, self.sources(), &inputs)
            }) + channel.modulation.routed_lfo_pitch.get();
            let taken = f64::from(-offsets.depth).min(depth.abs());
            // Within the offset it replaces.
            offsets.depth = (-taken * depth.signum()).round() as i16;
        }
        offsets
    }
}

/// What the messages of the note's key and the channel's destinations add to what the bank says.
fn mix(controls: Controls, modulation: &Modulation) -> Mix {
    let send = |value: Option<U7>| {
        value.map(|value| Normalized::clamped(effect_send::level(value.into()).get()))
    };
    let pan = controls.pan.map_or(Bipolar::NEUTRAL, |value| {
        // A 7-bit value is the 14-bit one with a zero LSB.
        let position = stereo_position_from_steps(f64::from(value.get()) * 128.0);
        Bipolar::clamped(position.get())
    });
    // The LFO swings the level either side of the middle by half of what it takes away, in
    // decibels, and the gain is moved down by as much, so the top of the swing is the note.
    let left = 1.0 - modulation.lfo_amplitude.get();
    let half = (-10.0 * left.log10()).min(DEEPEST);
    let gain = volume_ratio(controls.volume).get()
        * modulation.amplitude.get()
        * Db::new(-half).to_amplitude().get();
    Mix {
        gain: Amplitude::clamped(gain),
        pan,
        reverb: send(controls.reverb_send),
        chorus: send(controls.chorus_send),
        cutoff: modulation.filter_cutoff,
        vibrato: modulation.routed_lfo_pitch,
        // The voice adds its own, which counts frames at its rate.
        vibrato_delay: Samples::ZERO,
        filter_sweep: modulation.lfo_filter,
        tremolo: Db::new(half),
    }
}

impl NoteVoice for SoundFontVoice {
    type Context = BankTable;

    fn start(&mut self, note: &NoteStart, banks: &BankTable) {
        self.silence();
        self.note = Note {
            pitch: VoicePitch::new(note.key, note.tune),
            velocity: note.velocity.to_note_on_u7(),
            pressure: U7::MIN,
            released: false,
            damped: false,
        };
        // The patch that said what starts and this bank are one table's.
        self.place = banks.current();
        // A tag that is no region of the bank sounds nothing.
        self.region = banks
            .get(self.place)
            .and_then(|bank| bank.region_id(note.spec.tag));
        self.waiting = self.region.map(|_| note.glide);
    }

    fn retarget(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        velocity: Velocity,
        glide: Option<allocation::Glide>,
    ) {
        self.note.pitch = VoicePitch::new(key, tune);
        self.note.velocity = velocity.to_note_on_u7();
        self.note.released = false;
        if self.waiting.is_some() {
            self.waiting = Some(glide);
        } else {
            self.pending_move_glide = glide;
            let glide = self.note.glide(glide);
            self.voice
                .resume(key, self.note.velocity, self.note.offset(), glide);
        }
    }

    fn tune(&mut self, tune: Semitones) {
        self.note.pitch.set_tune(tune);
        self.apply_offset();
    }

    fn release(&mut self, _: Velocity) {
        self.note.released = true;
        self.voice.release();
    }

    fn recapture(&mut self) {
        self.voice.recapture();
    }

    fn damp(&mut self) {
        self.note.damped = true;
        self.voice.damp();
    }

    fn control(&mut self, control: NoteControl) {
        match control {
            NoteControl::Pitch(pitch) => {
                self.note.pitch.set_pitch(pitch.to_semitones());
                self.apply_offset();
            }
            NoteControl::Pressure(pressure) => {
                self.note.pressure = pressure.to_u7();
                self.voice.set_pressure(self.note.pressure);
            }
            _ => {}
        }
    }

    fn reset_controls(&mut self) {
        self.note.pitch.clear_pitch();
        self.note.pressure = U7::MIN;
        self.apply_offset();
        self.voice.set_pressure(U7::MIN);
    }

    fn level(&self) -> Amplitude {
        self.voice.level()
    }
}

impl Default for SoundFontVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl InstrumentVoice for SoundFontVoice {
    fn prepare(&mut self, rate: SampleRate) {
        self.rate = rate;
        self.silence();
    }

    fn number(&mut self, number: usize) {
        self.number = number;
    }

    fn missing(&self) -> Samples {
        Samples::new(self.lost.get().saturating_add(self.voice.missing().get()))
    }

    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        banks: &BankTable,
        out: VoiceOutputs<'_, F>,
    ) {
        // A voice at rest may name a place whose bank has gone.
        let Some(bank) = banks.get(self.place) else {
            return;
        };
        self.start_waiting(channel, bank);
        self.pending_move_glide = None;
        let offsets = self.offsets(channel, bank);
        let later = Offsets::later(channel.modulation.sound, self.named);
        // `as` saturates, and neither factor is negative.
        let later = Samples::new((later.get() * self.rate.get()).round() as usize);
        let pitch = Cents::new(100.0 * channel.modulation.bend.get());
        let [first, second] = &self.windows.0;
        self.voice.render(
            bank,
            [first, second],
            &unrouted(channel, offsets),
            pitch,
            Mix {
                vibrato_delay: later,
                ..mix(channel.key_controls, &channel.modulation)
            },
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
