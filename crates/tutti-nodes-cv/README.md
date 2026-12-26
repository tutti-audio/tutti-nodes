# tutti-nodes-cv

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Play a synthesizer from a MIDI keyboard: turn notes and knobs into the signals that drive oscillators and filters.

- One note at a time, or up to 16 voices, each with its own gate and pitch.
- Pedals, pitch bend, glide and tunings behave as on an instrument.
- Knobs, pressure and per-note expression become signals too.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-cv = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-inlet = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-ump = { git = "https://github.com/tutti-audio/tutti-midi-spec", rev = "d361eac8f261bba60dfaf7f31cbbe60b7934d824" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A note is played into a graph, and its gate and pitch come out:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_cv::NoteToCv;
use tutti_nodes_inlet::EventInlet;
use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::{Message, Ump};
use tutti_units::Frame;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The inlet plays what you write into it. Note 69 is pitch 0.
    let (inlet, mut keyboard) = EventInlet::new(16);
    let notes = NoteToCv::mono(NoteNumber::new(69).unwrap());

    let (inlet_key, notes_key) = (NodeKey::new(1), NodeKey::new(2));
    let [events_out] = graph.add(inlet_key, inlet)?.event_outputs().indices()?;
    let ports = graph.add(notes_key, notes)?;
    let [events_in] = ports.event_inputs().indices()?;
    let [gate, _trigger, pitch, _velocity] = ports.audio_outputs().indices()?;
    let gate_out = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    let pitch_out = graph.add_output(NodeKey::new(4), ChannelMap::MONO)?;

    graph.connect(Wire::event(Port::new(inlet_key, events_out), Port::new(notes_key, events_in)))?;
    graph.connect(Wire::audio(Port::new(notes_key, gate), gate_out))?;
    graph.connect(Wire::audio(Port::new(notes_key, pitch), pitch_out))?;
    graph.commit()?;

    // From any thread: press note 81, an octave above note 69.
    let note = ChannelVoice::note_on(NoteNumber::new(81).unwrap(), Velocity::MAX);
    keyboard.push(Frame::ZERO, Ump::from(Message::midi2(MidiChannel::MIN, note)))?;

    // On the audio thread.
    let (mut up, mut octaves) = (0.0, 0.0);
    renderer.render(Samples::new(64), |_, key, planes| {
        let last = planes.plane(0)[63];
        if key == NodeKey::new(3) { up = last } else { octaves = last }
    });
    assert_eq!((up, octaves), (1.0, 1.0)); // the gate is up, one octave above
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-cv/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-cv`.

The optional `serde` feature saves and loads which signals to play. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
