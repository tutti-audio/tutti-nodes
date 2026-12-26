//! The node's outputs and sends, and what is over all of them: the level, Master Volume and
//! Master Balance.

use tutti_nodes_sfz::{MAX_LEVEL, Outputs, SfzConfig};
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::{Group, Message};
use tutti_units::Amplitude;
use tutti_universal_sysex::DeviceId;

use crate::support::*;

fn outputs(count: usize) -> SfzConfig {
    SfzConfig {
        outputs: Outputs::new(count).expect("a count of outputs"),
        ..config(8)
    }
}

/// A constant half that sends a quarter of itself to `fx1` and a half to `fx4`, into the second
/// of two outputs.
const SENDING: &str = "<region> sample=c5.wav key=60 amp_veltrack=0 output=1 effect1=25 effect4=50";

/// The left side of each bus of [`SENDING`] in two outputs, in units of the voice's level.
const SHARES: [f64; 6] = [0.0, 1.0, 0.25, 0.0, 0.0, 0.5];

/// Every bus of [`SENDING`] at `frame`, both sides `gain` of the voice's level times its share.
#[track_caller]
fn sends_at(buses: &[[Vec<f64>; 2]], frame: usize, gain: f64) {
    assert_eq!(buses.len(), SHARES.len());
    for (bus, share) in buses.iter().zip(SHARES) {
        near(bus[0][frame], level(0.5) * share * gain);
        near(bus[1][frame], level(0.5) * share * gain);
    }
}

#[test]
fn outputs_are_1_to_16() {
    assert_eq!(Outputs::new(0), None);
    assert_eq!(Outputs::new(17), None);
    assert_eq!(Outputs::new(16).map(Outputs::get), Some(16));
    assert_eq!(Outputs::default().get(), 1);
}

#[test]
fn a_region_adds_its_effect_levels_to_the_sends() {
    let mut rig = Rig::new(SENDING, outputs(2));
    sends_at(&rig.buses(300, &[on(0, 60)]), 299, 1.0);
}

/// `output=5` of three outputs is the third: 5 = 3 + 2.
#[test]
fn a_region_past_the_last_output_goes_round() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 output=1\n\
                <region> sample=c3.wav key=62 amp_veltrack=0 output=5";
    let mut rig = Rig::new(text, outputs(3));
    let buses = rig.buses(300, &[on(0, 60), on(0, 62)]);
    assert_eq!(buses.len(), 3 + 4);
    near(buses[0][0][299], 0.0);
    near(buses[1][0][299], level(0.5));
    near(buses[2][0][299], level(0.3));
}

/// A cut voice fades where it sounded: its output and its sends.
#[test]
fn a_cut_fades_every_bus() {
    let mut rig = Rig::new(SENDING, outputs(2));
    rig.play(300, &[]);
    let buses = rig.buses(300, &[on(0, 60), control(100, 120, 0)]);
    sends_at(&buses, 99, 1.0);
    // Half way through the 64 frames.
    sends_at(&buses, 132, 0.5);
    sends_at(&buses, 164, 0.0);
}

#[test]
fn the_level_is_over_every_output_and_send() {
    let mut rig = Rig::new(SENDING, outputs(2));
    rig.handle.level.store(Amplitude::clamped(0.5));
    sends_at(&rig.buses(300, &[on(0, 60)]), 299, 0.5);
    rig.handle.level.store(Amplitude::clamped(1.0e9));
    let buses = rig.buses(300, &[]);
    near(buses[1][0][299] / MAX_LEVEL, level(0.5));
}

/// A new level is reached in a straight line over `GAIN_RAMP`, 240 frames at 48 kHz, so no two
/// frames of a steady signal differ by more than the change over 240, in any block length.
#[test]
fn a_new_level_glides_over_every_output_and_send() {
    for block in [1, 7, 256] {
        let mut rig = Rig::new(SENDING, outputs(2));
        rig.buses_in(block, 300, &[on(0, 60)]);
        rig.handle.level.store(Amplitude::clamped(0.25));
        let buses = rig.buses_in(block, 512, &[]);
        for frame in 0..512 {
            let line = 1.0 - 0.75 * ((frame + 1).min(240) as f64 / 240.0);
            sends_at(&buses, frame, line);
        }
    }
}

/// A glide begun under a note goes on when the note is cut: the node does not rest, and a note
/// that starts before the glide is over is on the line.
#[test]
fn a_glide_of_the_level_goes_on_past_the_end_of_its_notes() {
    for block in [1, 16, 256] {
        let mut rig = Rig::new(SENDING, outputs(2));
        rig.honour_idle();
        rig.buses_in(block, 300, &[on(0, 60)]);
        rig.handle.level.store(Amplitude::clamped(0.25));
        // All Sound Off: the voice fades over 64 frames.
        rig.buses_in(block, 128, &[control(0, 120, 0)]);
        let buses = rig.buses_in(block, 200, &[on(16, 60)]);
        for frame in 16..200 {
            let line = 1.0 - 0.75 * ((128 + frame + 1).min(240) as f64 / 240.0);
            sends_at(&buses, frame, line);
        }
    }
}

/// A level set while no note sounds is there from the first frame of the next note.
#[test]
fn a_level_set_with_nothing_sounding_has_no_glide() {
    let mut rig = Rig::new(SENDING, outputs(2));
    rig.play(300, &[]);
    rig.handle.level.store(Amplitude::clamped(0.25));
    sends_at(&rig.buses(64, &[on(0, 60)]), 0, 0.25);
}

/// The control input is an offset in decibels of each frame.
#[test]
fn the_level_input_is_an_offset_in_decibels() {
    let mut rig = Rig::new(SENDING, outputs(2));
    rig.handle.level.store(Amplitude::clamped(0.5));
    rig.offset = Some(|frame| if frame < 150 { -20.0 } else { 0.0 });
    let buses = rig.buses(300, &[on(0, 60)]);
    sends_at(&buses, 149, 0.05);
    sends_at(&buses, 150, 0.5);
}

/// A Universal Real Time Device Control message of `value`, to all devices.
fn device_control(frame: u64, number: u8, value: u16) -> Vec<tutti_events::Timed<tutti_ump::Ump>> {
    let (low, high) = ((value & 0x7F) as u8, (value >> 7) as u8);
    sysex(frame, &[0xF0, 0x7F, 0x7F, 0x04, number, low, high, 0xF7])
}

fn volume(frame: u64, value: u16) -> Vec<tutti_events::Timed<tutti_ump::Ump>> {
    device_control(frame, 0x01, value)
}

fn balance(frame: u64, value: u16) -> Vec<tutti_events::Timed<tutti_ump::Ump>> {
    device_control(frame, 0x02, value)
}

/// General MIDI 2's square law: the square of the value's share of the largest.
fn square(value: u16) -> f64 {
    (f64::from(value) / 16_383.0).powi(2)
}

/// A change takes 5 ms to reach what sounds, 240 frames.
#[test]
fn master_volume_reaches_every_bus_in_a_ramp() {
    let mut rig = Rig::new(SENDING, outputs(2));
    rig.play(300, &[]);
    let mut events = vec![on(0, 60)];
    events.extend(volume(100, 0x2000));
    let buses = rig.buses(600, &events);
    sends_at(&buses, 99, 1.0);
    let half_way = buses[1][0][219] / level(0.5);
    let wanted = (1.0 + square(0x2000)) / 2.0;
    assert!((half_way - wanted).abs() < 0.01, "{half_way} for {wanted}");
    sends_at(&buses, 340, square(0x2000));
    sends_at(&buses, 599, square(0x2000));
}

/// With nothing sounding there is nothing to ramp: a note starts at the gain.
#[test]
fn a_silent_node_is_at_the_master_volume_at_once() {
    let mut rig = Rig::new(SENDING, outputs(2));
    let mut events = volume(0, 0x2000);
    events.push(on(0, 60));
    sends_at(&rig.buses(10, &events), 0, square(0x2000));
}

/// Below the centre the right side gets quieter, by the square of its share of the way there,
/// and above it the left.
#[test]
fn master_balance_takes_from_the_far_side() {
    let played = |value: u16| {
        let mut rig = Rig::new(SENDING, outputs(2));
        let mut events = balance(0, value);
        events.push(on(0, 60));
        let buses = rig.buses(10, &events);
        [1, 5].map(|bus| [buses[bus][0][9], buses[bus][1][9]])
    };
    for (value, [left, right]) in [
        (0, [1.0, 0.0]),
        (0x1000, [1.0, 0.25]),
        (0x2000, [1.0, 1.0]),
        (0x3FFF, [0.0, 1.0]),
    ] {
        let [main, send] = played(value);
        near(main[0], level(0.5) * left);
        near(main[1], level(0.5) * right);
        near(send[0], level(0.25) * left);
        near(send[1], level(0.25) * right);
    }
}

#[test]
fn a_reset_puts_master_volume_and_balance_back() {
    let reset = system::Message::RealTime(RealTime::Reset);
    let reset = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, reset).into());
    let general_midi_on = sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]);
    for message in [vec![reset], general_midi_on] {
        let mut rig = Rig::new(SENDING, outputs(2));
        let mut events = volume(0, 0x1000);
        events.extend(balance(0, 0));
        rig.play(10, &events);
        rig.play(10, &message);
        sends_at(&rig.buses(10, &[on(0, 60)]), 9, 1.0);
    }
}

/// A device keeps the volume sent to all devices apart from the one sent to its own number, which
/// is its knob's: a General MIDI reset returns only the first (MIDI 1.0 p.57).
#[test]
fn a_reset_leaves_the_master_volume_of_this_devices_own_number() {
    let reset = system::Message::RealTime(RealTime::Reset);
    let reset = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, reset).into());
    let general_midi_on = sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]);
    let own = DeviceId::DEFAULT.get();
    for message in [vec![reset], general_midi_on] {
        let mut rig = Rig::new(SENDING, outputs(2));
        let mut events = sysex(0, &[0xF0, 0x7F, own, 0x04, 0x01, 0x00, 0x40, 0xF7]);
        events.extend(volume(0, 0x1000));
        rig.play(10, &events);
        rig.play(10, &message);
        sends_at(&rig.buses(10, &[on(0, 60)]), 9, square(0x2000));
    }
}
