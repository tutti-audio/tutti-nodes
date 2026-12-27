//! The Sound Controllers, CC 71 to 78 (General MIDI 2 sections 3.3.11 to 3.3.18), as offsets of
//! the generators a region has, beside what a bank's own modulators do with those controllers.

use core::cell::Cell;

use tutti_nodes_instrument::SoundControllers;
use tutti_soundfont::{ChannelInputs, NoteSources, Region};
use tutti_soundfont_file::{SourceController, ValueGenerator};
use tutti_ump::midi1::{U7, U14};
use tutti_units::{Bipolar, Seconds};

/// The first Sound Controller.
const FIRST_SOUND_CONTROLLER: u8 = 71;

/// How far CC 71 moves `initialFilterQ` either way, in centibels: sixteen times the height of
/// the peak, `200 log10(16)`.
const RESONANCE_RANGE: f64 = 240.823_996_531_184_96;

/// How far CC 72, 73 and 75 move the volume envelope's times, in timecents: sixteen times.
const ENVELOPE_TIME_RANGE: f64 = 4_800.0;

/// How far CC 74 moves `initialFilterFc`, in cents.
const CUTOFF_RANGE: f64 = 4_800.0;

/// How far CC 76 moves `freqVibLFO`, in cents: twice the rate.
const VIBRATO_RATE_RANGE: f64 = 1_200.0;

/// How far CC 77 moves `vibLfoToPitch`, in cents.
const VIBRATO_DEPTH_RANGE: f64 = 50.0;

/// How far CC 78 below the middle moves `delayVibLFO`, in timecents: the range SoundFont's NRPN
/// has for it (SoundFont 2.04 section 9.6.3).
const VIBRATO_DELAY_RANGE: f64 = 4_250.0;

/// The time CC 78 at the top adds to the vibrato's delay: an offset in timecents only scales the
/// region's, which by default is 1 ms.
const MOST_ADDED_DELAY: Seconds = Seconds::new(2.0);

/// The Sound Controllers that the modulators of a region read, a bit each from CC 71.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MappedControllers(u8);

impl MappedControllers {
    /// Those `region` reads for a note of `note`: the bank maps these itself.
    pub(crate) fn read_by(region: &Region, note: NoteSources) -> Self {
        let reader = RecordingChannel(Cell::new(0));
        for layer in region.layers() {
            // Any generator: every modulator of the layer is run for it.
            let _ = layer.value(ValueGenerator::Pan, note, &reader);
        }
        Self(reader.0.get())
    }

    /// `value`, where the bank leaves CC `number` alone.
    fn unless_mapped(self, number: u8, value: Bipolar) -> f64 {
        if self.0 & (1 << (number - FIRST_SOUND_CONTROLLER)) == 0 {
            value.get()
        } else {
            0.0
        }
    }
}

/// A channel that notes which Sound Controllers are read of it.
struct RecordingChannel(Cell<u8>);

impl ChannelInputs for RecordingChannel {
    fn control(&self, controller: SourceController) -> U7 {
        let number = controller.get().get();
        if (FIRST_SOUND_CONTROLLER..FIRST_SOUND_CONTROLLER + 8).contains(&number) {
            self.0
                .set(self.0.get() | 1 << (number - FIRST_SOUND_CONTROLLER));
        }
        U7::MIN
    }

    fn channel_pressure(&self) -> U7 {
        U7::MIN
    }

    fn pitch_wheel(&self) -> U14 {
        U14::CENTER
    }

    fn pitch_wheel_sensitivity(&self) -> U7 {
        U7::MIN
    }

    fn nrpn_offset(&self, _: ValueGenerator) -> i16 {
        0
    }
}

/// What the Sound Controllers add to the generators, each in its own unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Offsets {
    resonance: i16,
    release: i16,
    attack: i16,
    cutoff: i16,
    decay: i16,
    rate: i16,
    /// `vibLfoToPitch`, which also has a floor the voice gives.
    pub(crate) depth: i16,
    delay: i16,
}

impl Offsets {
    /// The offsets of `sound` for a region whose bank maps `mapped`.
    pub(crate) fn new(sound: SoundControllers, mapped: MappedControllers) -> Self {
        // Each is within an `i16`.
        let offset = |number: u8, value: Bipolar, range: f64| {
            (mapped.unless_mapped(number, value) * range).round() as i16
        };
        Self {
            resonance: offset(71, sound.resonance, RESONANCE_RANGE),
            release: offset(72, sound.release, ENVELOPE_TIME_RANGE),
            attack: offset(73, sound.attack, ENVELOPE_TIME_RANGE),
            cutoff: offset(74, sound.brightness, CUTOFF_RANGE),
            decay: offset(75, sound.decay, ENVELOPE_TIME_RANGE),
            rate: offset(76, sound.vibrato_rate, VIBRATO_RATE_RANGE),
            depth: offset(77, sound.vibrato_depth, VIBRATO_DEPTH_RANGE),
            delay: offset(78, sound.vibrato_delay, VIBRATO_DELAY_RANGE).min(0),
        }
    }

    /// The time CC 78 above the middle adds to the vibrato's delay for a region whose bank maps
    /// `mapped`.
    pub(crate) fn added_vibrato_delay(
        sound: SoundControllers,
        mapped: MappedControllers,
    ) -> Seconds {
        Seconds::new(
            MOST_ADDED_DELAY.get() * mapped.unless_mapped(78, sound.vibrato_delay).max(0.0),
        )
    }

    /// The offset of `generator`.
    pub(crate) fn get(self, generator: ValueGenerator) -> i16 {
        match generator {
            ValueGenerator::InitialFilterQ => self.resonance,
            ValueGenerator::ReleaseVolEnv => self.release,
            ValueGenerator::AttackVolEnv => self.attack,
            ValueGenerator::InitialFilterFc => self.cutoff,
            ValueGenerator::DecayVolEnv => self.decay,
            ValueGenerator::FreqVibLfo => self.rate,
            ValueGenerator::VibLfoToPitch => self.depth,
            ValueGenerator::DelayVibLfo => self.delay,
            _ => 0,
        }
    }
}
