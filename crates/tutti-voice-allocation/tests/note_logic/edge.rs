//! The edge of an instrument's event input: which packets are its Group's and what each is, and
//! the frame clock of the Active Sensing rule.

use tutti_midi1::MidiChannel;
use tutti_midi1::system::{self, RealTime};
use tutti_ump::midi1::channel_voice;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::SampleRate;
use tutti_universal_sysex::DeviceId;
use tutti_voice_allocation::{FrameClock, Input, InputReader, Instant};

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
    assert_eq!(reader.read(note(0)), None);
    assert!(matches!(reader.read(note(1)), Some(Input::Midi1(channel, _)) if channel.get() == 3));
    assert_eq!(
        reader.read(real_time(1, RealTime::ActiveSensing)),
        Some(Input::ActiveSensing)
    );
    assert_eq!(
        reader.read(real_time(1, RealTime::Reset)),
        Some(Input::SystemReset)
    );
    assert_eq!(
        reader.read(real_time(1, RealTime::TimingClock)),
        Some(Input::Other)
    );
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
