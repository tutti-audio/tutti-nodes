//! The packets the helpers of `midi` write say what their names say.

use tutti_nodes_contract::midi::{at, control, first, note_on, voice};
use tutti_ump::{Message, midi2::ChannelVoice};

#[test]
fn a_packet_carries_its_address_and_message_at_its_frame() {
    let event = at(37, voice(first(), note_on(60, 40_000)));
    assert_eq!(event.offset.get(), 37);
    let Ok(Message::Midi2ChannelVoice(address, ChannelVoice::NoteOn { note, velocity, .. })) =
        event.value.decode()
    else {
        panic!("not a MIDI 2.0 Note On: {:?}", event.value);
    };
    assert_eq!(address, first());
    assert_eq!((note.get(), velocity.get()), (60, 40_000));
    let Ok(Message::Midi2ChannelVoice(_, ChannelVoice::ControlChange { controller, value })) =
        voice(first(), control(74, 1 << 31)).decode()
    else {
        panic!("not a Control Change");
    };
    assert_eq!((controller.get(), value.get()), (74, 1 << 31));
}
