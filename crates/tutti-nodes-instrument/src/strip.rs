//! [`ChannelStrip`], General MIDI 2's level, pan and send laws for a voice of one signal.

use core::f64::consts::SQRT_2;
use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_general_midi::{channel_volume, effect_send, key_based_instrument_control, pan};
use tutti_ump::midi1::U7;
use tutti_units::{Pan, SampleRate, Samples};

use crate::channel::VoiceChannel;
use crate::instrument::GAIN_RAMP;
use crate::voice::VoiceOutputs;

/// The volume, pan and send controls of a MIDI channel, for a voice that has none of its own.
///
/// It takes the voice's signal and writes the six outputs of [`VoiceOutputs`] as the channel's
/// controllers say. [`SynthVoice`](crate::SynthVoice) uses one. See
/// [`InstrumentVoice`](crate::InstrumentVoice) for an example.
///
/// # What each controller does
///
/// General MIDI 2 gives the laws:
///
/// - Volume (CC 7) and Expression (CC 11) each by the square law (sections 3.3.4 and 3.3.6).
/// - Pan (CC 10) at constant power by RP-036, so a centred signal is `cos(pi/4)` on each side.
/// - Reverb Send Level (CC 91, section 3.3.19, 40 at first) and Chorus Send Level (CC 93, section
///   3.3.20, 0 at first), each linear in amplitude: a send is the signal as the main output has it,
///   times the level.
///
/// A change reaches a sounding note in a straight line over [`GAIN_RAMP`]. A new note is at the
/// channel's values at once. Master Volume and the level control belong to the instrument, over
/// every voice.
///
/// # A stereo voice
///
/// [`apply_stereo`](Self::apply_stereo) is for a voice whose sound has a left and a right of its
/// own.
///
/// Each of its parts is placed by RP-036's law, so a part in the middle has `cos(pi/4)` of its
/// amplitude on each side. Each side is then scaled by `sqrt(2)` times the law's gain at the
/// channel's position: `sqrt(2) cos` on the left and `sqrt(2) sin` on the right.
///
/// In the middle both are 1, so a centred part comes out as [`apply`](Self::apply) gives that of
/// one signal. The channel's Pan moves the balance of the two sides and mixes neither into the
/// other. At an end of its travel the far side is silent and the near one is `sqrt(2)` times what
/// the voice gave. A send is its side of the main output times the level.
///
/// # Drum keys
///
/// Key-Based Instrument Control (CA-023; General MIDI 2 section 4.8) sets four values of one key of
/// a Rhythm Channel. They act on a sounding note too:
///
/// - Volume scales the note by `value / 64`, so 64 leaves the key as it was.
/// - Pan places the key; without a message it is the Drum Set's preset (Appendix B). The channel's
///   Pan moves it from there: the two positions, each from -1 to 1, are added and kept in that
///   range.
/// - Reverb Send and Chorus Send stand for the key's preset send, which here is the whole of the
///   channel's level: the send is the channel's level times `value / 127`.
///
/// The specification gives the key's values in place of its presets and names no law for the two
/// together. This strip's reading is that the channel's Pan and send levels act over the whole kit,
/// with the key's values inside them.
#[derive(Clone, Debug)]
pub struct ChannelStrip {
    /// The left and right gains of the main output, and the reverb and chorus sends from it.
    gains: [Ramp<f64>; 4],
    /// Whether the note has given no frame: it takes its channel's gains at once.
    fresh: bool,
}

impl Default for ChannelStrip {
    /// Creates a strip at 48 kHz.
    fn default() -> Self {
        Self::new(SampleRate::HZ_48000)
    }
}

impl ChannelStrip {
    /// Creates a strip for a voice that renders at `rate`.
    ///
    /// See [`InstrumentVoice`](crate::InstrumentVoice) for an example.
    #[must_use]
    pub fn new(rate: SampleRate) -> Self {
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        Self {
            gains: [Ramp::new(0.0).with_steps(steps); 4],
            fresh: true,
        }
    }

    /// Starts a new note, which is at the channel's values from its first frame.
    ///
    /// Call it from [`NoteVoice::start`](tutti_voice_allocation::NoteVoice::start). A note moved to
    /// another key without a new attack keeps going, so it glides to the new key's values.
    pub fn restart(&mut self) {
        self.fresh = true;
    }

    /// Takes the voice's signal from the left of `out.main`, and writes all six outputs.
    ///
    /// The signal is placed by the channel's volume, pan and sends. See
    /// [`InstrumentVoice`](crate::InstrumentVoice) for an example.
    pub fn apply<F: Float>(&mut self, channel: &VoiceChannel<'_>, out: &mut VoiceOutputs<'_, F>) {
        let frames = out.len();
        self.retarget_gains(channel, frames);
        let [left, right, reverb, chorus] = self
            .gains
            .each_mut()
            .map(|ramp| ramp.block(Samples::new(frames)));
        let [main_left, main_right] = &mut out.main;
        let [reverb_left, reverb_right] = &mut out.reverb;
        let [chorus_left, chorus_right] = &mut out.chorus;
        // The frames a gain is still on its way over, each at its own gains; then the rest, one
        // loop a plane with a gain that stands.
        let moving = [&left, &right, &reverb, &chorus]
            .iter()
            .fold(0, |most, ramp| most.max(ramp.blended().get()))
            .min(frames);
        for frame in 0..moving {
            let sample = main_left[frame];
            let (left, right) = (left.value_at(frame), right.value_at(frame));
            let (reverb, chorus) = (reverb.value_at(frame), chorus.value_at(frame));
            main_left[frame] = sample * F::from_design(left);
            main_right[frame] = sample * F::from_design(right);
            reverb_left[frame] = sample * F::from_design(left * reverb);
            reverb_right[frame] = sample * F::from_design(right * reverb);
            chorus_left[frame] = sample * F::from_design(left * chorus);
            chorus_right[frame] = sample * F::from_design(right * chorus);
        }
        let (left, right) = (left.target(), right.target());
        let (reverb, chorus) = (reverb.target(), chorus.target());
        let source = &mut main_left[moving..frames];
        for (plane, gain) in [
            (main_right, right),
            (reverb_left, left * reverb),
            (reverb_right, right * reverb),
            (chorus_left, left * chorus),
            (chorus_right, right * chorus),
        ] {
            let gain = F::from_design(gain);
            for (to, &sample) in plane[moving..frames].iter_mut().zip(&*source) {
                *to = sample * gain;
            }
        }
        let gain = F::from_design(left);
        for sample in source {
            *sample *= gain;
        }
    }

    /// Takes a stereo signal from `out.main`, and writes all six outputs.
    ///
    /// The channel's Pan moves the balance of the two sides, as
    /// [A stereo voice](Self#a-stereo-voice) says. [`apply`](Self::apply) is for a signal of one
    /// channel. See [`InstrumentVoice`](crate::InstrumentVoice) for how a voice calls either.
    pub fn apply_stereo<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        out: &mut VoiceOutputs<'_, F>,
    ) {
        let frames = out.len();
        self.retarget_gains(channel, frames);
        let [left, right, reverb, chorus] = self
            .gains
            .each_mut()
            .map(|ramp| ramp.block(Samples::new(frames)));
        let moving = [&left, &right, &reverb, &chorus]
            .iter()
            .fold(0, |most, ramp| most.max(ramp.blended().get()))
            .min(frames);
        let [main_left, main_right] = &mut out.main;
        let [reverb_left, reverb_right] = &mut out.reverb;
        let [chorus_left, chorus_right] = &mut out.chorus;
        for (side, main, to_reverb, to_chorus) in [
            (&left, main_left, reverb_left, chorus_left),
            (&right, main_right, reverb_right, chorus_right),
        ] {
            let main = &mut main[..frames];
            for (frame, sample) in main[..moving].iter_mut().enumerate() {
                *sample *= F::from_design(SQRT_2 * side.value_at(frame));
                to_reverb[frame] = *sample * F::from_design(reverb.value_at(frame));
                to_chorus[frame] = *sample * F::from_design(chorus.value_at(frame));
            }
            let gain = F::from_design(SQRT_2 * side.target());
            let reverb = F::from_design(reverb.target());
            let chorus = F::from_design(chorus.target());
            let sends = to_reverb[moving..frames]
                .iter_mut()
                .zip(&mut to_chorus[moving..frames]);
            for (sample, (to_reverb, to_chorus)) in main[moving..].iter_mut().zip(sends) {
                *sample *= gain;
                *to_reverb = *sample * reverb;
                *to_chorus = *sample * chorus;
            }
        }
    }

    /// Retargets the gains to what `channel` gives, at once for a note that has given no frame, and
    /// counts the `frames` about to be written.
    fn retarget_gains(&mut self, channel: &VoiceChannel<'_>, frames: usize) {
        for (ramp, target) in self.gains.iter_mut().zip(targets(channel)) {
            ramp.retarget(target);
            if self.fresh {
                ramp.jump_to_target();
            }
        }
        self.fresh &= frames == 0;
    }
}

/// The gains of a note on `channel`: left and right of the main output, and the reverb and
/// chorus sends from it.
fn targets(channel: &VoiceChannel<'_>) -> [f64; 4] {
    let state = channel.controllers;
    let controls = channel.key_controls;
    let level = channel_volume::gain(state.volume(), state.expression()).get()
        * key_based_instrument_control::volume_ratio(controls.volume).get();
    let mut position = pan::stereo_position_from_steps(state.pan_steps()).get();
    if let Some(key_pan) = channel.key_pan {
        // A 7-bit value is the 14-bit one with a zero LSB.
        let own = pan::stereo_position_from_steps(f64::from(key_pan.get()) * 128.0);
        position += own.get();
    }
    let (left, right) = pan_gains::<f64>(Pan::clamped(position), PanLaw::Sine);
    let key_send =
        |value: Option<U7>| value.map_or(1.0, |value| effect_send::level(value.into()).get());
    [
        level * left,
        level * right,
        effect_send::level(state.reverb_send()).get() * key_send(controls.reverb_send),
        effect_send::level(state.chorus_send()).get() * key_send(controls.chorus_send),
    ]
}
