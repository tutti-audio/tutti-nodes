//! The packets the helpers of `midi` write say what their names say.

use tutti_nodes_contract::midi::{control_change, first_address, midi2_ump, note_on, timed};
use tutti_ump::{Message, midi2::ChannelVoice};

#[test]
fn a_packet_carries_its_address_and_message_at_its_frame() {
    let event = timed(37, midi2_ump(first_address(), note_on(60, 40_000)));
    assert_eq!(event.offset.get(), 37);
    let Ok(Message::Midi2ChannelVoice(address, ChannelVoice::NoteOn { note, velocity, .. })) =
        event.value.decode()
    else {
        panic!("not a MIDI 2.0 Note On: {:?}", event.value);
    };
    assert_eq!(address, first_address());
    assert_eq!((note.get(), velocity.get()), (60, 40_000));
    let Ok(Message::Midi2ChannelVoice(_, ChannelVoice::ControlChange { controller, value })) =
        midi2_ump(first_address(), control_change(74, 1 << 31)).decode()
    else {
        panic!("not a Control Change");
    };
    assert_eq!((controller.get(), value.get()), (74, 1 << 31));
}
