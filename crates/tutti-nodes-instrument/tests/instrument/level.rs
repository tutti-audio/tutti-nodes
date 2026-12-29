//! How a change of the instrument's level is reached.

use crate::support::{Level, centred, control, instrument_and_controls, off, on};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, EventInput, OutputFrame, RenderConfig,
};
use tutti_nodes_instrument::{CUT_FADE, InstrumentControls, MAX_LEVEL};
use tutti_ump::Ump;
use tutti_units::{Amplitude, Frame, Samples};

/// The frames of `GAIN_RAMP`, 5 ms, at 48 kHz.
const GLIDE: usize = 240;

/// An instrument that is skipped where the graph would skip it.
struct Rig {
    rig: NodeRig<f64>,
    events: EventInput,
    level: AudioInput,
    left: AudioOutput,
    /// What the level input holds, in decibels; it is silent without it.
    offset: Option<f64>,
    frame: u64,
    controls: InstrumentControls,
}

impl Rig {
    fn new() -> Self {
        Self::with_voice(Level::default())
    }

    fn with_voice(voice: Level) -> Self {
        let (mut node, controls) = instrument_and_controls(8, voice);
        let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("prepares");
        rig.honour_idle(true);
        let declaration = rig.declaration();
        let [events] = declaration.event_inputs().indices().expect("one input");
        let [level] = declaration.audio_inputs().indices().expect("one input");
        let left = declaration
            .audio_outputs()
            .iter()
            .map(|(port, _)| port)
            .next()
            .expect("an output");
        Self {
            rig,
            events,
            level,
            left,
            offset: None,
            frame: 0,
            controls,
        }
    }

    fn set(&self, gain: f64) {
        self.controls.level.store(Amplitude::clamped(gain));
    }

    /// The left output of the next `frames` frames in blocks of `block`, given `events`, whose
    /// frames count from the first of them.
    fn play(&mut self, block: usize, frames: usize, events: &[Timed<Ump>]) -> Vec<f64> {
        let mut out = Vec::new();
        while out.len() < frames {
            let from = out.len();
            let length = block.min(frames - from);
            let slots = self.rig.event_input_mut(self.events);
            slots.clear();
            let mut slots = slots.events_mut(Samples::new(length));
            for event in events {
                let at = event.offset.get();
                if (from..from + length).contains(&at) {
                    slots
                        .push(Timed {
                            offset: Samples::new(at - from),
                            value: event.value,
                        })
                        .expect("room");
                }
            }
            match self.offset {
                Some(offset) => {
                    self.rig.audio_input_mut(self.level).plane_mut(0)[..length].fill(offset);
                }
                None => self.rig.silence_audio_input(self.level),
            }
            let at = OutputFrame::new(
                Frame::new(self.frame),
                Alignment::new(Samples::ZERO),
                Arrival::new(Samples::ZERO),
            );
            self.rig.run(Samples::new(length), at).expect("a block");
            out.extend_from_slice(&self.rig.audio_output(self.left).plane(0)[..length]);
            self.frame += length as u64;
        }
        out
    }
}

/// The gain at frame `k` of a straight line from `from` to `to`, taken from frame 0 on.
fn line(from: f64, to: f64, k: usize) -> f64 {
    from + (to - from) * ((k + 1).min(GLIDE) as f64 / GLIDE as f64)
}

#[track_caller]
fn assert_from(stream: &[f64], first: usize, want: impl Fn(usize) -> f64) {
    for (k, &got) in stream.iter().enumerate() {
        let want = want(first + k);
        assert!(
            (got - want).abs() < 1e-12,
            "{got} for {want} at frame {}",
            first + k
        );
    }
}

/// A new level is reached in a straight line over `GAIN_RAMP`, so no two frames of a steady
/// signal differ by more than the change over 240, in any block length.
#[test]
fn a_new_level_is_reached_in_a_straight_line() {
    let full = centred(&[60]);
    for block in [1, 7, 64, 512] {
        let mut rig = Rig::new();
        let before = rig.play(block, 300, &[on(0, 60)]);
        rig.set(0.25);
        let after = rig.play(block, 512, &[]);
        assert_from(&after, 0, |k| full * line(1.0, 0.25, k));
        let largest = before[299..]
            .iter()
            .chain(&after)
            .zip(&after)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        assert!(largest <= full * 0.75 / GLIDE as f64 + 1e-12, "{largest}");
    }
}

/// The offset of the level input, -20 dB here, is over the glide of the level.
#[test]
fn the_level_input_is_added_to_the_gliding_level() {
    let full = centred(&[60]);
    let mut rig = Rig::new();
    rig.offset = Some(-20.0);
    rig.play(64, 300, &[on(0, 60)]);
    rig.set(0.25);
    let after = rig.play(64, 512, &[]);
    assert_from(&after, 0, |k| full * 0.1 * line(1.0, 0.25, k));
}

/// A level set before the first block, or while no note sounds, is there from the first frame.
#[test]
fn a_level_set_with_nothing_sounding_has_no_glide() {
    let full = centred(&[60]);
    let mut rig = Rig::new();
    rig.set(0.25);
    let first = rig.play(64, 100, &[on(0, 60)]);
    assert_from(&first, 0, |_| full * 0.25);
    rig.play(64, 100, &[off(0, 60)]);
    rig.set(0.5);
    let again = rig.play(64, 100, &[on(0, 60)]);
    assert_from(&again, 0, |_| full * 0.5);
}

/// A glide begun under a note goes on when the note ends: the node does not rest, and a note
/// that starts before the glide is over is on the line.
#[test]
fn a_glide_goes_on_past_the_end_of_its_note() {
    let full = centred(&[60]);
    for block in [1, 64, 512] {
        let mut rig = Rig::new();
        rig.play(block, 300, &[on(0, 60)]);
        rig.set(0.25);
        rig.play(block, 64, &[off(32, 60)]);
        let after = rig.play(block, 300, &[on(64, 60)]);
        assert_from(&after[..64], 0, |_| 0.0);
        assert_from(&after[64..], 64 + 64, |k| full * line(1.0, 0.25, k));
    }
}

/// The fade of a note silenced at once is sound still to come, though no note is left: a new level
/// is reached in a line under it.
#[test]
fn a_new_level_under_a_fading_note_is_reached_in_a_straight_line() {
    let full = centred(&[60]);
    let fade = CUT_FADE.get();
    let mut rig = Rig::new();
    rig.play(64, 128, &[on(0, 60), control(100, 120, 0)]);
    rig.set(0.25);
    let after = rig.play(64, 64, &[]);
    assert_from(&after, 0, |k| {
        let left = fade.saturating_sub(128 - 100 + k) as f64 / fade as f64;
        full * left * line(1.0, 0.25, k)
    });
}

/// A node does not rest while a note silenced at once still fades, even through a block in which
/// the fade is silent: what it holds further on is heard.
#[test]
fn a_node_does_not_rest_before_its_fades_are_over() {
    let full = centred(&[60]);
    let fade = CUT_FADE.get();
    // Silent for 130 frames: the fade begun at frame 70 is silent to the end of its block.
    let mut rig = Rig::with_voice(Level::delayed(130));
    let out = rig.play(64, 192, &[on(0, 60), control(70, 120, 0)]);
    assert_from(&out, 0, |k| {
        if (130..70 + fade).contains(&k) {
            full * (70 + fade - k) as f64 / fade as f64
        } else {
            0.0
        }
    });
}

/// [`MAX_LEVEL`] bounds what the level input adds to.
#[test]
fn a_level_past_the_largest_counts_as_the_largest_before_the_input() {
    let full = centred(&[60]);
    let mut rig = Rig::new();
    rig.offset = Some(-20.0);
    rig.set(MAX_LEVEL * 100.0);
    let out = rig.play(64, 100, &[on(0, 60)]);
    assert!(
        (out[99] / MAX_LEVEL - full * 0.1).abs() < 1e-12,
        "{}",
        out[99]
    );
}
