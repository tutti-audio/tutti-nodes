//! The edge of an instrument's event input: which packets are its Group's and what each is, and
//! the frame clock of the Active Sensing rule.

use tutti_midi1::MidiChannel;
use tutti_midi1::system::{self, RealTime};
use tutti_ump::midi1::channel_voice;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::SampleRate;
use tutti_universal_sysex::DeviceId;
use tutti_voice_allocation::{FrameClock, Input, InputReader, Instant, ReadPacket};

fn group(number: u8) -> Group {
    Group::new(number).unwrap()
}

fn real_time(on: u8, message: RealTime) -> Ump {
    Message::System(group(on), system::Message::RealTime(message)).into()
}

fn note(on: u8) -> Ump {
    let address = Address {
        group: group(on),
        channel: MidiChannel::new(3).unwrap(),
    };
    let message = channel_voice::Message::NoteOn {
        note: channel_voice::NoteNumber::new(60).unwrap(),
        velocity: tutti_midi1::U7::new(1).unwrap(),
    };
    Message::midi1(address, message).into()
}

#[test]
fn a_reader_reads_its_group_alone_and_tells_each_packet_apart() {
    let mut reader = InputReader::new(group(1), DeviceId::DEFAULT);
    let now = Instant::from_micros(0);
    let expected = |input| {
        Some(ReadPacket {
            timed_out: false,
            input,
        })
    };
    assert_eq!(reader.read(note(0), now), None);
    assert!(matches!(
        reader.read(note(1), now),
        Some(ReadPacket { input: Input::Midi1(channel, _), .. }) if channel.get() == 3
    ));
    assert_eq!(
        reader.read(real_time(1, RealTime::ActiveSensing), now),
        expected(Input::Other)
    );
    assert_eq!(
        reader.read(real_time(1, RealTime::Reset), now),
        expected(Input::SystemReset)
    );
    assert_eq!(
        reader.read(real_time(1, RealTime::TimingClock), now),
        expected(Input::Other)
    );
}

/// The packet `reader` of Group 0 reads at `at` microseconds: whether it came too late.
fn read_timed_out(reader: &mut InputReader, ump: Ump, at: u64) -> bool {
    reader
        .read(ump, Instant::from_micros(at))
        .expect("a packet of the Group")
        .timed_out
}

/// MIDI 1.0: until Active Sensing has arrived no silence counts; after it, input of the Group
/// must follow within 330 ms, and a later packet says it came too late, once.
#[test]
fn a_reader_times_the_input_out_330_ms_after_active_sensing() {
    let sensing = real_time(0, RealTime::ActiveSensing);
    let other = real_time(0, RealTime::TimingClock);
    let mut reader = InputReader::new(group(0), DeviceId::DEFAULT);
    assert!(!read_timed_out(&mut reader, other, 0));
    assert!(!read_timed_out(&mut reader, other, 5_000_000));
    assert_eq!(reader.deadline(), None);

    assert!(!read_timed_out(&mut reader, sensing, 0));
    assert_eq!(reader.deadline(), Some(Instant::from_micros(330_001)));
    assert!(!read_timed_out(&mut reader, other, 200_000));
    assert_eq!(reader.deadline(), Some(Instant::from_micros(530_001)));
    // Another Group's packet moves nothing and tells nothing.
    assert_eq!(reader.read(note(1), Instant::from_micros(400_000)), None);
    assert_eq!(reader.deadline(), Some(Instant::from_micros(530_001)));
    assert!(!reader.on_timeout(Instant::from_micros(530_000)));
    assert!(reader.on_timeout(Instant::from_micros(530_001)));
    assert_eq!(reader.deadline(), None);
    assert!(!read_timed_out(&mut reader, other, 2_000_000));

    // A packet that is late says so, and Active Sensing that is late starts the time again.
    for late in [other, sensing] {
        assert!(!read_timed_out(&mut reader, sensing, 0));
        assert!(read_timed_out(&mut reader, late, 330_001));
    }
    assert_eq!(reader.deadline(), Some(Instant::from_micros(660_002)));
}

/// A System Reset ends Active Sensing: the power-up condition has had none.
#[test]
fn a_system_reset_ends_the_readers_active_sensing() {
    let mut reader = InputReader::new(group(0), DeviceId::DEFAULT);
    assert!(!read_timed_out(
        &mut reader,
        real_time(0, RealTime::ActiveSensing),
        0
    ));
    assert!(!read_timed_out(
        &mut reader,
        real_time(0, RealTime::Reset),
        100
    ));
    assert_eq!(reader.deadline(), None);
}

/// The first frame at or after an instant: MIDI 1.0 p.32's 330 ms is frame 15840 at 48 kHz,
/// and a frame between two microseconds is not a frame early.
#[test]
fn a_frame_clock_gives_the_first_frame_at_or_after_an_instant() {
    let clock = FrameClock::new(SampleRate::HZ_48000);
    assert_eq!(clock.instant(48_000), Instant::from_micros(1_000_000));
    assert_eq!(clock.frame(Instant::from_micros(330_000)), 15_840);
    // Frame 1 is at 20.8 us, so its instant is 20 us; 21 us is past it.
    assert_eq!(clock.frame(Instant::from_micros(20)), 1);
    assert_eq!(clock.frame(Instant::from_micros(21)), 2);
}
