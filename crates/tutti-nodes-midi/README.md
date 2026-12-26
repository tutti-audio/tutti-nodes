# tutti-nodes-midi

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Change what a MIDI keyboard says on its way to an instrument: transpose it, split it, arpeggiate it or echo it.

- Transpose, split, move channels and shape how hard keys feel.
- Arpeggiate, repeat and echo notes, at your own speed or in time with a song.
- Play clips, send clock and time code, and translate between MIDI 1.0 and 2.0.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-midi = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-inlet = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-tap = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-ump = { git = "https://github.com/tutti-audio/tutti-midi-spec", rev = "d361eac8f261bba60dfaf7f31cbbe60b7934d824" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A key goes into a transposer and comes out an octave higher:

```rust
use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_inlet::EventInlet;
use tutti_nodes_midi::Transpose;
use tutti_nodes_tap::{EventTap, Pull};
use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::{Message, Ump};
use tutti_units::{Frame, Semitones};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The inlet plays what you write into it, and the tap lets you read what arrives.
    let (inlet, mut keyboard) = EventInlet::new(16);
    let (up, _controls) = Transpose::new(Semitones::new(12.0));
    let (tap, mut heard) = EventTap::<f32>::new(16);

    let keys = [NodeKey::new(1), NodeKey::new(2), NodeKey::new(3)];
    let [from_inlet] = graph.add(keys[0], inlet)?.event_outputs().indices()?;
    let ports = graph.add(keys[1], up)?;
    let [into_up] = ports.event_inputs().indices()?;
    let [from_up] = ports.event_outputs().indices()?;
    let [into_tap] = graph.add(keys[2], tap)?.event_inputs().indices()?;

    graph.connect(Wire::event(Port::new(keys[0], from_inlet), Port::new(keys[1], into_up)))?;
    graph.connect(Wire::event(Port::new(keys[1], from_up), Port::new(keys[2], into_tap)))?;
    graph.commit()?;

    // From any thread: press middle C.
    let middle_c = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::MAX);
    keyboard.push(Frame::ZERO, Ump::from(Message::midi2(MidiChannel::MIN, middle_c)))?;

    // On the audio thread.
    renderer.render(Samples::new(64), |_, _, _| {});

    let Pull::Ready(event) = heard.pull() else { panic!("nothing came out") };
    let (_address, note) = event.event.decode()?.started_note().unwrap();
    assert_eq!(note.get(), 72); // an octave up
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-midi/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-midi`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
