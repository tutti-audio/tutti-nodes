//! What a note's channel does to it while it sounds, as the voice renders it.

use tutti_general_midi::modulation_depth_range::modulation_depth;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_units::{Amplitude, Bipolar, Cents, Normalized, RoundFrom, Semitones};
use tutti_voice_allocation::VoiceAllocator;

/// The Modulation Wheel's controller number.
const MODULATION_WHEEL: u8 = 1;

/// Where a note's channel has the Sound Controllers, CC 71 to 78 (General MIDI 2 sections
/// 3.3.11 to 3.3.18, RP-021): each is relative to the sound's preset, 0 at the value 64 for no
/// change, -1 at 0 and 1 at 127. What each changes, and by how much, is the voice's.
///
/// A controller that Controller Destination Setting routes reads 0 here, since it does only what
/// that message says (section 4.6.2). So does every one on a Rhythm Channel that does not respond
/// to them.
///
/// General MIDI 2 system messages and System Reset return them to 0. Reset All Controllers
/// leaves them (RP-015: "Do NOT reset Sound Controllers (#70-#79)").
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SoundControllers {
    /// CC 71, Timbre/Harmonic Intensity: the filter's resonance.
    pub resonance: Bipolar,
    /// CC 72, the envelope's release time.
    pub release: Bipolar,
    /// CC 73, the envelope's attack time.
    pub attack: Bipolar,
    /// CC 74, Brightness: the filter's cutoff frequency.
    pub brightness: Bipolar,
    /// CC 75, the envelope's decay time.
    pub decay: Bipolar,
    /// CC 76, the vibrato's rate.
    pub vibrato_rate: Bipolar,
    /// CC 77, the vibrato's depth.
    pub vibrato_depth: Bipolar,
    /// CC 78, the time before the vibrato begins.
    pub vibrato_delay: Bipolar,
}

/// What a note's channel has done to its pitch and timbre, which a voice reads from its
/// [`VoiceChannel`](crate::VoiceChannel). The default does nothing.
///
/// # Controller Destination Setting
///
/// General MIDI 2 section 4.6 has a Channel's Channel Pressure (section 4.6.1) and one Control
/// Change (section 4.6.2) each routed to any of six parameters, with a range for each: what the
/// source reaches at its full value. The specification gives no law between none and that; it
/// is linear in the source here, in the parameter's own unit (semitones, cents, percent), as
/// the allocator takes Pitch Control. Where both sources reach one parameter the two amounts are
/// added (section 3.7 has the amount added to what the timbre does by itself). Nothing is routed
/// at first, and a Rhythm Channel that does not respond has nothing.
///
/// A Control Change that a message routes does only what that message says (section 4.6.2), so
/// a Modulation Wheel routed elsewhere moves no vibrato until another controller takes the
/// routing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Modulation {
    /// The channel's pitch: its bend and tuning, and the Pitch Control of its destinations.
    pub bend: Semitones,
    /// How far the voice's LFO moves the pitch either side: the Modulation Depth (CC 1) over
    /// the Modulation Depth Range (RPN 5), linear in cents (sections 3.3.2 and 3.4.4), and the
    /// LFO Pitch Depth of the destinations, up to 600 cents each.
    pub lfo_pitch: Cents,
    /// The Filter Cutoff Control: how far the cutoff is moved, -9600 to +9450 cents.
    pub filter_cutoff: Cents,
    /// The Amplitude Control: the gain on the note, 1 where none, up to 127/64 from one
    /// source.
    pub amplitude: Amplitude,
    /// The LFO Filter Depth: how far the LFO moves the cutoff either side, up to 2400 cents
    /// from one source.
    pub lfo_filter: Cents,
    /// The LFO Amplitude Depth: the part of the amplitude the LFO takes away at the bottom of
    /// its wave.
    pub lfo_amplitude: Normalized,
    /// The channel's Sound Controllers.
    pub sound: SoundControllers,
    /// The part of [`lfo_pitch`](Self::lfo_pitch) that the destinations give, without the
    /// Modulation Wheel's vibrato: what a voice adds whose own sound already follows the wheel.
    pub routed_lfo_pitch: Cents,
    /// The Control Change that Controller Destination Setting routes: a voice whose own sound
    /// reads controllers ends by it what that one had moved before (section 4.6.2).
    pub routed: Option<ControllerNumber>,
}

impl Default for Modulation {
    fn default() -> Self {
        Self {
            bend: Semitones::new(0.0),
            lfo_pitch: Cents::new(0.0),
            filter_cutoff: Cents::new(0.0),
            amplitude: Amplitude::UNITY,
            lfo_filter: Cents::new(0.0),
            lfo_amplitude: Normalized::MIN,
            sound: SoundControllers::default(),
            routed_lfo_pitch: Cents::new(0.0),
            routed: None,
        }
    }
}

impl Modulation {
    /// What `channel` does to its notes now.
    pub(crate) fn from_channel(allocator: &VoiceAllocator, channel: MidiChannel) -> Self {
        let state = allocator.channel(channel);
        let routing = allocator.controller_destinations(channel);
        let routed = routing.control_change;
        let mut lfo_pitch = 0.0;
        if routed.is_none_or(|to| to.controller.get() != MODULATION_WHEEL) {
            lfo_pitch = modulation_depth(state.modulation(), state.modulation_range()).get();
        }
        let wheel = lfo_pitch;
        let (mut cutoff, mut amplitude, mut lfo_filter, mut lfo_amplitude) = (0.0, 1.0, 0.0, 0.0);
        let pressure = (routing.channel_pressure, state.pressure().get());
        let control = routed.map(|to| (to.ranges, Normalized::round_from(to.position).get()));
        for (ranges, at) in [Some(pressure), control].into_iter().flatten() {
            cutoff += ranges.filter_cutoff_offset().get() * at;
            amplitude += (ranges.amplitude_ratio().get() - 1.0) * at;
            lfo_pitch += ranges.lfo_pitch().get() * at;
            lfo_filter += ranges.lfo_filter().get() * at;
            lfo_amplitude += ranges.lfo_amplitude().get() * at;
        }
        let routed_controller = routed.map(|to| to.controller.get());
        let sound = |controller: ControllerNumber| {
            state
                .sound_controller(controller)
                .filter(|_| routed_controller != Some(controller.get()))
                .unwrap_or_default()
        };
        let sound = SoundControllers {
            resonance: sound(ControllerNumber::SOUND_CONTROLLER_2),
            release: sound(ControllerNumber::SOUND_CONTROLLER_3),
            attack: sound(ControllerNumber::SOUND_CONTROLLER_4),
            brightness: sound(ControllerNumber::SOUND_CONTROLLER_5),
            decay: sound(ControllerNumber::SOUND_CONTROLLER_6),
            vibrato_rate: sound(ControllerNumber::SOUND_CONTROLLER_7),
            vibrato_depth: sound(ControllerNumber::SOUND_CONTROLLER_8),
            vibrato_delay: sound(ControllerNumber::SOUND_CONTROLLER_9),
        };
        Self {
            sound,
            bend: allocator.channel_pitch(channel),
            lfo_pitch: Cents::new(lfo_pitch),
            filter_cutoff: Cents::new(cutoff),
            amplitude: Amplitude::clamped(amplitude),
            lfo_filter: Cents::new(lfo_filter),
            lfo_amplitude: Normalized::clamped(lfo_amplitude),
            routed_lfo_pitch: Cents::new(lfo_pitch - wheel),
            routed: routed_controller.and_then(ControllerNumber::new),
        }
    }
}
