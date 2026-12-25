//! `ChannelStrip::apply_stereo`: a stereo voice's two sides at `sqrt(2)` times RP-036's gains,
//! and the sends from them (General MIDI 2 sections 3.3.4, 3.3.6, 3.3.19 and 3.3.20).

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_4, SQRT_2};

use crate::support::{One, control, every_stream, on, rules};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_nodes_contract::Instance;
use tutti_nodes_instrument::{
    ChannelStrip, Instrument, InstrumentVoice, VoiceChannel, VoiceOutputs,
};
use tutti_ump::Ump;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::Velocity;
use tutti_units::{Amplitude, SampleRate, Semitones};
use tutti_voice_allocation::{Glide, NoteStart, NoteVoice};

/// A voice of two constant sides while its note is on, placed by
/// [`ChannelStrip::apply_stereo`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Sides {
    sides: [f64; 2],
    on: bool,
    strip: ChannelStrip,
}

impl Sides {
    pub(crate) fn new(left: f64, right: f64) -> Self {
        Self {
            sides: [left, right],
            ..Self::default()
        }
    }
}

impl NoteVoice for Sides {
    type Context = ();

    fn start(&mut self, _: &NoteStart, (): &()) {
        self.on = true;
        self.strip.restart();
    }

    fn retarget(&mut self, _: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) {}

    fn tune(&mut self, _: Semitones) {}

    fn release(&mut self, _: Velocity) {
        self.on = false;
    }

    fn damp(&mut self) {
        self.on = false;
    }

    fn level(&self) -> Amplitude {
        Amplitude::UNITY
    }
}

impl InstrumentVoice for Sides {
    fn prepare(&mut self, rate: SampleRate) {
        self.on = false;
        self.strip = ChannelStrip::new(rate);
    }

    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        (): &(),
        mut out: VoiceOutputs<'_, F>,
    ) {
        if self.on {
            for (plane, side) in out.main.iter_mut().zip(self.sides) {
                plane.fill(F::from_design(side));
            }
        }
        self.strip.apply_stereo(channel, &mut out);
    }

    fn is_at_rest(&self) -> bool {
        !self.on
    }
}

/// The level of a channel at its initial Volume and Expression, 100 and 127, by the square law:
/// a 7-bit value is the 14-bit one with a zero LSB.
fn initial() -> f64 {
    let of = |value: u8| f64::from(value) * 128.0 / 16_383.0;
    (of(100) * of(127)).powi(2)
}

/// RP-036's gains for the Pan value `pan`: values 0 and 1 are hard left, 64 the centre, 127 hard
/// right.
fn gains(pan: u8) -> [f64; 2] {
    let position = 2.0 * f64::from(pan.saturating_sub(1)) / 126.0 - 1.0;
    let angle = (position + 1.0) * FRAC_PI_4;
    [angle.cos(), angle.sin()]
}

fn played(voice: Sides, events: Vec<Timed<Ump>>, blocks: usize) -> [Vec<f64>; 6] {
    let (node, _) = Instrument::new(rules(1), One, voice);
    every_stream::<f64>(Instance::new(node).with_events(0, events), blocks)
}

#[track_caller]
fn near(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-9, "got {got}, want {want}");
}

/// A part in the middle of the voice comes out of a centred channel as one signal through
/// `ChannelStrip::apply` does: `level cos(pi/4)` of it on each side.
#[test]
fn a_centred_part_of_a_stereo_voice_comes_out_as_one_signal_does() {
    let voice = Sides::new(FRAC_1_SQRT_2, FRAC_1_SQRT_2);
    let out = played(voice, vec![on(0, 60)], 2);
    for plane in &out[..2] {
        near(plane[100], initial() * FRAC_1_SQRT_2);
    }
}

#[test]
fn a_stereo_voice_is_scaled_side_by_side_by_level_pan_and_sends() {
    // Values to 64, and 127, which a MIDI 1.0 message carries exactly into 14 bits.
    for pan in [0, 1, 30, 64, 127] {
        let events = vec![control(0, 10, pan), control(0, 93, 50), on(1, 60)];
        let out = played(Sides::new(0.5, -0.25), events, 2);
        let [left, right] = gains(pan);
        let want = [
            0.5 * SQRT_2 * left * initial(),
            -0.25 * SQRT_2 * right * initial(),
        ];
        for side in 0..2 {
            near(out[side][100], want[side]);
            // The initial Reverb Send Level is 40.
            near(out[2 + side][100], want[side] * 40.0 / 127.0);
            near(out[4 + side][100], want[side] * 50.0 / 127.0);
        }
    }
}

/// A Pan sent under a note moves each side in a straight line over `GAIN_RAMP`, 240 frames at
/// 48 kHz, and the sends move with it.
#[test]
fn a_pan_sent_under_a_stereo_note_moves_in_a_straight_line() {
    let events = vec![on(0, 60), control(640, 10, 127)];
    let out = played(Sides::new(0.5, 0.5), events, 16);
    let [start_left, start_right] = gains(64).map(|gain| 0.5 * SQRT_2 * gain * initial());
    let ends = [0.0, 0.5 * SQRT_2 * initial()];
    for (side, (start, end)) in [start_left, start_right].into_iter().zip(ends).enumerate() {
        let step = (end - start) / 240.0;
        near(out[side][639], start);
        near(out[side][880], end);
        for frame in 641..880 {
            near(out[side][frame] - out[side][frame - 1], step);
            near(out[2 + side][frame], out[side][frame] * 40.0 / 127.0);
        }
    }
}
