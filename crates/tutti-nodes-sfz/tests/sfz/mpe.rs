//! An MPE zone (M1-100): each Member Channel's note has its own bend, pressure and third
//! dimension, and the Manager Channel speaks for the zone. Levels are read off constant
//! samples and pitches off the ramp, in figures worked from the messages and the file.

use tutti_events::Timed;
use tutti_midi1::system::{self, RealTime};
use tutti_mpe::zone::{Configuration, Kind, MemberCount};
use tutti_mpe::{Zone, Zones};
use tutti_nodes_contract::midi::{midi2_ump, note_off, timed};
use tutti_nodes_sfz::SfzConfig;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::midi2::{BendValue, ChannelVoice, ControlValue};
use tutti_ump::{Address, Group, Message, Ump};

use crate::support::*;

/// A Lower Zone of `members`: channel 0 its Manager, `1..=members` its Members.
fn zone(members: u8) -> SfzConfig {
    let members = MemberCount::new(members).expect("a count");
    SfzConfig {
        zones: Some(Zones::from_zone(Zone::from(Configuration::new(
            Kind::Lower,
            members,
        )))),
        ..config(8)
    }
}

fn send(channel: u8, message: ChannelVoice) -> Timed<Ump> {
    let address = Address {
        group: Group::MIN,
        channel: MidiChannel::new(channel).expect("a channel"),
    };
    timed(0, midi2_ump(address, message))
}

fn up(channel: u8, key: u8) -> Timed<Ump> {
    send(channel, note_off(key))
}

fn bend(channel: u8, value: u32) -> Timed<Ump> {
    send(channel, ChannelVoice::PitchBend(BendValue::new(value)))
}

/// A quarter of the word above the centre: of a Member Channel's 48 semitones, an octave up.
const OCTAVE: u32 = 0xA000_0000;

/// Half of the upper half: of a Manager Channel's 2 semitones, one up.
const HALF_UP: u32 = 0xC000_0000;

fn pressure(channel: u8, value: u8) -> Timed<Ump> {
    let value = ControlValue::from(U7::new(value).expect("seven bits"));
    send(channel, ChannelVoice::ChannelPressure(value))
}

/// A region of every key that reads the ramp as it is at key 60, which the wheel moves two
/// semitones.
fn ramp() -> &'static str {
    "<region> sample=ramp.wav lokey=0 hikey=127 pitch_keycenter=60 amp_veltrack=0 bend_up=200"
}

/// How far from its file's own pitch the one voice of `rig` sounds, over 2000 frames that
/// start with `events`, and from then on.
fn cents(rig: &mut Rig, events: &[Timed<Ump>]) -> f64 {
    let out = rig.play(2_000, events);
    let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
    1_200.0 * rate.log2()
}

#[track_caller]
fn is(got: f64, wanted: f64) {
    assert!((got - wanted).abs() < 0.05, "{got} cents for {wanted}");
}

/// The last frame of 1000 that start with `events`.
fn last(rig: &mut Rig, events: &[Timed<Ump>]) -> f64 {
    rig.play(1_000, events)[999]
}

fn decibels(value: f64) -> f64 {
    10.0_f64.powf(value / 20.0)
}

#[test]
fn a_note_bends_by_its_own_channel_and_the_managers() {
    let mut rig = Rig::new(ramp(), zone(3));
    is(cents(&mut rig, &[on_channel(0, 1, 60)]), 0.0);
    // The file's `bend_up` of 200 cents is not the zone's sensitivity.
    is(cents(&mut rig, &[bend(1, OCTAVE)]), 1_200.0);
    is(cents(&mut rig, &[bend(0, HALF_UP)]), 1_300.0);
    is(cents(&mut rig, &[bend(2, 0x0000_0000)]), 1_300.0);
}

#[test]
fn a_channel_outside_the_zone_bends_by_the_file() {
    let mut rig = Rig::new(ramp(), zone(3));
    is(cents(&mut rig, &[on_channel(0, 9, 60)]), 0.0);
    is(cents(&mut rig, &[bend(9, HALF_UP)]), 100.0);
}

/// The manager's pedal keeps the voice sounding after its key is up, when the channel's bend
/// is the next note's.
#[test]
fn a_note_whose_key_is_up_keeps_its_channels_bend() {
    let mut rig = Rig::new(ramp(), zone(3));
    let start = [
        on_channel_control(0, 64, 127),
        on_channel(0, 1, 60),
        bend(1, OCTAVE),
    ];
    is(cents(&mut rig, &start), 1_200.0);
    is(cents(&mut rig, &[up(1, 60), bend(1, 0x8000_0000)]), 1_200.0);
    is(cents(&mut rig, &[bend(0, HALF_UP)]), 1_300.0);
}

/// The manager's pedal keeps a member's note sounding and a member's own is ignored (M1-100
/// section 2.3.1), and the manager's All Notes Off releases the zone.
#[test]
fn the_managers_pedal_and_all_notes_off_reach_the_members() {
    let text = "<region> sample=c5.wav lokey=0 hikey=127 amp_veltrack=0 ampeg_release=0";
    let mut rig = Rig::new(text, zone(3));
    let own = [on_channel_control(1, 64, 127), on_channel(0, 1, 60)];
    near(last(&mut rig, &own), level(0.5));
    near(last(&mut rig, &[up(1, 60)]), 0.0);

    let pedal = [on_channel_control(0, 64, 127), on_channel(0, 1, 62)];
    near(last(&mut rig, &pedal), level(0.5));
    near(last(&mut rig, &[up(1, 62)]), level(0.5));
    // A member's Reset All Controllers leaves the pedals, which are the manager's.
    near(last(&mut rig, &[on_channel_control(1, 121, 0)]), level(0.5));
    near(last(&mut rig, &[on_channel_control(0, 64, 0)]), 0.0);

    let two = [on_channel(0, 1, 60), on_channel(0, 2, 62)];
    near(last(&mut rig, &two), 2.0 * level(0.5));
    near(last(&mut rig, &[on_channel_control(0, 123, 0)]), 0.0);
}

/// `volume_oncc129` is Channel Pressure: each note reads the larger of its channel's and the
/// manager's.
#[test]
fn each_note_has_its_own_pressure() {
    let text = "<global> amp_veltrack=0 volume_oncc129=-12
        <region> sample=c1.wav key=60
        <region> sample=c2.wav key=62";
    let mut rig = Rig::new(text, zone(3));
    let both = [on_channel(0, 1, 60), on_channel(0, 2, 62)];
    near(last(&mut rig, &both), level(0.1) + level(0.2));
    let one = level(0.1) * decibels(-12.0);
    near(last(&mut rig, &[pressure(1, 127)]), one + level(0.2));
    let two = level(0.2) * decibels(-12.0 * 64.0 / 127.0);
    near(last(&mut rig, &[pressure(0, 64)]), one + two);
}

/// CC 74 of a note is its channel's, offset by the manager's from the centre. Until a message
/// sets it, the file's value stands.
#[test]
fn each_note_has_its_own_third_dimension() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 volume_oncc74=-12";
    let mut rig = Rig::new(text, zone(3));
    near(last(&mut rig, &[on_channel(0, 1, 60)]), level(0.5));
    let member = level(0.5) * decibels(-12.0 * 100.0 / 127.0);
    near(last(&mut rig, &[on_channel_control(1, 74, 100)]), member);
    let both = level(0.5) * decibels(-12.0 * 126.0 / 127.0);
    near(last(&mut rig, &[on_channel_control(0, 74, 90)]), both);

    let text =
        "<control> set_cc74=127 <region> sample=c5.wav key=60 amp_veltrack=0 volume_oncc74=-12";
    let mut rig = Rig::new(text, zone(3));
    near(
        last(&mut rig, &[on_channel(0, 1, 60)]),
        level(0.5) * decibels(-12.0),
    );
}

#[test]
fn a_region_is_chosen_by_the_notes_third_dimension() {
    let text = "<global> key=60 amp_veltrack=0
        <region> sample=c1.wav locc74=0 hicc74=63
        <region> sample=c2.wav locc74=64 hicc74=127";
    let mut rig = Rig::new(text, zone(3));
    // 100 on the member and 10 on the manager: 100 + 10 - 64 = 46.
    let start = [
        on_channel_control(1, 74, 100),
        on_channel_control(0, 74, 10),
        on_channel(0, 1, 60),
    ];
    near(last(&mut rig, &start), level(0.1));
}

/// A controller and Channel Fine Tuning of the manager are the zone's (M1-100 section 2.3).
#[test]
fn the_managers_controllers_and_tuning_reach_the_members() {
    let text = format!("{} volume_oncc20=-12", ramp());
    let mut rig = Rig::new(&text, zone(3));
    let tune = [
        on_channel_control(0, 101, 0),
        on_channel_control(0, 100, 1),
        on_channel_control(0, 6, 96),
        on_channel(0, 1, 60),
    ];
    is(cents(&mut rig, &tune), 50.0);

    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 volume_oncc20=-12";
    let mut rig = Rig::new(text, zone(3));
    near(last(&mut rig, &[on_channel(0, 1, 60)]), level(0.5));
    near(
        last(&mut rig, &[on_channel_control(0, 20, 127)]),
        level(0.5) * decibels(-12.0),
    );
}

/// The MPE Configuration Message on channel 0: a Lower Zone of `members`.
fn configure(members: u8) -> [Timed<Ump>; 3] {
    [
        on_channel_control(0, 101, 0),
        on_channel_control(0, 100, 6),
        on_channel_control(0, 6, members),
    ]
}

/// The message makes a zone and takes it away, and each stops the notes of the channels that
/// change (M1-100 section 2.2.3).
#[test]
fn a_configuration_message_sets_the_zone_and_stops_its_notes() {
    // A release long enough that only a voice cut is silent.
    let mut rig = Rig::new(&format!("{} ampeg_release=30", ramp()), config(8));
    is(
        cents(&mut rig, &[on_channel(0, 1, 60), bend(1, HALF_UP)]),
        100.0,
    );
    near(last(&mut rig, &configure(3)), 0.0);
    is(cents(&mut rig, &[on_channel(0, 1, 60)]), 0.0);
    is(cents(&mut rig, &[bend(1, OCTAVE)]), 1_200.0);
    near(last(&mut rig, &configure(0)), 0.0);
    // Out of the zone again, the wheel is at its centre and bends by the file.
    is(cents(&mut rig, &[on_channel(0, 1, 60)]), 0.0);
    is(cents(&mut rig, &[bend(1, HALF_UP)]), 100.0);
}

#[test]
fn a_channel_that_joins_the_zone_takes_what_its_manager_was_told() {
    let text = "<region> sample=c5.wav lokey=0 hikey=127 amp_veltrack=0 volume_oncc20=-12 \
                ampeg_release=0";
    let mut rig = Rig::new(text, zone(1));
    let told = [
        on_channel_control(0, 20, 127),
        on_channel_control(0, 64, 127),
    ];
    near(last(&mut rig, &told), 0.0);
    near(last(&mut rig, &configure(3)), 0.0);
    let quiet = level(0.5) * decibels(-12.0);
    near(last(&mut rig, &[on_channel(0, 3, 60)]), quiet);
    near(last(&mut rig, &[up(3, 60)]), quiet);
    near(last(&mut rig, &[on_channel_control(0, 64, 0)]), 0.0);
}

/// Mono mode on a Member Channel (M1-100 section 2.2.4.2): its new note stops the older one.
#[test]
fn a_monophonic_member_channel_stops_its_older_note() {
    let text =
        "<global> amp_veltrack=0 <region> sample=c1.wav key=60 <region> sample=c2.wav key=62";
    let mut rig = Rig::new(text, zone(3));
    let notes = [
        on_channel_control(1, 126, 1),
        on_channel(0, 1, 60),
        on_channel(0, 1, 62),
    ];
    near(last(&mut rig, &notes), level(0.2));
}

/// A System Reset returns to the zones the node was built with.
#[test]
fn a_reset_returns_to_the_configured_zone() {
    let mut rig = Rig::new(ramp(), zone(3));
    near(last(&mut rig, &configure(0)), 0.0);
    let reset = system::Message::RealTime(RealTime::Reset);
    near(
        last(
            &mut rig,
            &[timed(0, Message::System(Group::MIN, reset).into())],
        ),
        0.0,
    );
    is(cents(&mut rig, &[on_channel(0, 1, 60)]), 0.0);
    is(cents(&mut rig, &[bend(1, OCTAVE)]), 1_200.0);
}

#[test]
fn a_channel_that_joins_the_zone_takes_its_managers_tuning() {
    let mut rig = Rig::new(ramp(), zone(1));
    let tune = [
        on_channel_control(0, 101, 0),
        on_channel_control(0, 100, 1),
        on_channel_control(0, 6, 96),
    ];
    near(last(&mut rig, &tune), 0.0);
    near(last(&mut rig, &configure(3)), 0.0);
    is(cents(&mut rig, &[on_channel(0, 3, 60)]), 50.0);
}

/// The keys of a channel that changes come up with its notes: a later Note Off of one is of
/// no key, and starts no release sample.
#[test]
fn a_channel_that_changes_has_no_key_down() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 trigger=release rt_dead=on";
    let mut rig = Rig::new(text, config(8));
    near(last(&mut rig, &[on_channel(0, 1, 60)]), 0.0);
    near(last(&mut rig, &configure(3)), 0.0);
    near(last(&mut rig, &[up(1, 60)]), 0.0);
}

/// When Active Sensing stops, a zone's notes are released, and keep their channel's pressure
/// as at a Note Off.
#[test]
fn a_note_released_by_silence_keeps_its_pressure() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 volume_oncc129=-12 ampeg_release=30";
    let mut rig = Rig::new(text, zone(3));
    let sensing = system::Message::RealTime(RealTime::ActiveSensing);
    let sensing = timed(0, Message::System(Group::MIN, sensing).into());
    rig.play(1_000, &[sensing, on_channel(0, 1, 60)]);
    // Past the 330 ms a receiver waits.
    let before = rig.play(20_000, &[])[19_999];
    assert!(before > 0.0);
    let after = last(&mut rig, &[pressure(1, 127)]);
    assert!((after / before - 1.0).abs() < 0.05, "{before} then {after}");
}

/// The wheel a channel had is at its centre where the channel enters a zone: a note of the
/// Manager Channel reads it by the file's range.
#[test]
fn a_channel_that_enters_a_zone_has_its_wheel_at_the_centre() {
    let mut rig = Rig::new(ramp(), config(8));
    near(last(&mut rig, &[bend(0, HALF_UP)]), 0.0);
    near(last(&mut rig, &configure(3)), 0.0);
    is(cents(&mut rig, &[on_channel(0, 0, 60)]), 0.0);
}

/// A pedal a channel had down before it joined the zone is not down there: the manager's
/// Sostenuto takes its note afterwards.
#[test]
fn a_joined_channels_pedals_are_its_managers() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 ampeg_release=0";
    let mut rig = Rig::new(text, config(8));
    near(last(&mut rig, &[on_channel_control(3, 66, 127)]), 0.0);
    near(last(&mut rig, &configure(3)), 0.0);
    let taken = [on_channel(0, 3, 60), on_channel_control(0, 66, 127)];
    near(last(&mut rig, &taken), level(0.5));
    near(last(&mut rig, &[up(3, 60)]), level(0.5));
    near(last(&mut rig, &[on_channel_control(0, 66, 0)]), 0.0);
}

/// A Control Change 74 at the centre moves no value of a note that stands there, and still takes
/// the place of the file's own: from a Member Channel, and from the Manager Channel.
#[test]
fn a_third_dimension_at_the_centre_takes_the_files_place() {
    let text =
        "<control> set_cc74=127 <region> sample=c5.wav key=60 amp_veltrack=0 volume_oncc74=-12";
    for channel in [1, 0] {
        let mut rig = Rig::new(text, zone(3));
        let file = level(0.5) * decibels(-12.0);
        near(last(&mut rig, &[on_channel(0, 1, 60)]), file);
        let centre = level(0.5) * decibels(-12.0 * 64.0 / 127.0);
        near(
            last(&mut rig, &[on_channel_control(channel, 74, 64)]),
            centre,
        );
    }
}

/// A channel that joins a zone has what the Manager Channel was told (M1-100 section 2.3.1), so
/// the Manager's next message of the same value is a repeat on it too: a Sostenuto pedal that
/// was down does not go down again and catch the note struck since.
#[test]
fn a_channel_that_joins_a_zone_has_the_managers_pedal_down_already() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 sostenuto_cc=67";
    let mut rig = Rig::new(text, zone(1));
    rig.play(1_000, &[on_channel_control(0, 67, 127)]);
    rig.play(1_000, &configure(2));
    near(last(&mut rig, &[on_channel(0, 2, 60)]), level(0.5));
    rig.play(1_000, &[on_channel_control(0, 67, 127)]);
    near(last(&mut rig, &[off_channel(2, 60)]), 0.0);
}

/// A controller the Member Channel got from its Manager on joining starts nothing when the
/// Member Channel sends the value it then has.
#[test]
fn a_channel_that_joins_a_zone_has_the_managers_controllers_already() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 on_locc1=127 on_hicc1=127";
    let mut rig = Rig::new(text, zone(1));
    near(last(&mut rig, &[on_channel_control(0, 1, 127)]), level(0.5));
    rig.play(1_000, &configure(2));
    near(last(&mut rig, &[on_channel_control(2, 1, 127)]), level(0.5));
}

/// A channel that joins a zone starts from its Manager Channel's values, so a pedal it had down
/// and its Manager never had is up: the Manager's press is a press on it.
#[test]
fn a_channel_that_joins_a_zone_has_its_own_pedal_up() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 sostenuto_cc=67";
    let mut rig = Rig::new(text, zone(1));
    rig.play(1_000, &[on_channel_control(2, 67, 127)]);
    rig.play(1_000, &configure(2));
    near(last(&mut rig, &[on_channel(0, 2, 60)]), level(0.5));
    rig.play(1_000, &[on_channel_control(0, 67, 127)]);
    near(last(&mut rig, &[off_channel(2, 60)]), level(0.5));
}

/// A channel that leaves a zone has its own values again, so what its Manager Channel had down is
/// up on it: its own next press is a press.
#[test]
fn a_channel_that_leaves_a_zone_has_the_managers_pedal_up() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 sostenuto_cc=67";
    let mut rig = Rig::new(text, zone(2));
    rig.play(1_000, &[on_channel_control(0, 67, 127)]);
    rig.play(1_000, &configure(1));
    near(last(&mut rig, &[on_channel(0, 2, 60)]), level(0.5));
    rig.play(1_000, &[on_channel_control(2, 67, 127)]);
    near(last(&mut rig, &[off_channel(2, 60)]), level(0.5));
}
