# tutti-nodes-instrument

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Synthesizer instruments for an audio graph: send it MIDI notes and it plays them in stereo.

- Play chords, with sustain pedals, pitch bend and other tunings.
- Choose a small synthesizer voice, a larger one with two oscillators, or write your own.
- Feed a reverb and a chorus from each note.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as this one, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-instrument = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-inlet = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Press one key and compute a second of its sound:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_inlet::EventInlet;
use tutti_nodes_instrument::tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_nodes_instrument::tutti_ump::midi1::{MidiChannel, U7};
use tutti_nodes_instrument::tutti_ump::{Address, Group, Message, Ump};
use tutti_nodes_instrument::tutti_units::Frame;
use tutti_nodes_instrument::tutti_voice_allocation::VoiceConfig;
use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The inlet brings your messages into the graph. The instrument plays them.
    let (inlet, mut midi) = EventInlet::new(16);
    let (voice, _sound) = SynthVoice::new();
    let (instrument, _volume) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
    let (inlet_key, instrument_key) = (NodeKey::new(1), NodeKey::new(2));
    let [midi_out] = graph.add(inlet_key, inlet)?.event_outputs().indices()?;
    let ports = graph.add(instrument_key, instrument)?;
    let [midi_in] = ports.event_inputs().indices()?;
    let [notes, ..] = ports.audio_outputs().indices::<8>()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
    let from = Port::new(inlet_key, midi_out);
    graph.connect(Wire::event(from, Port::new(instrument_key, midi_in)))?;
    graph.connect(Wire::audio(Port::new(instrument_key, notes), speaker))?;
    graph.commit()?;

    // Press A4 (key 69, 440 Hz) at the first frame.
    let channel = Address { group: Group::MIN, channel: MidiChannel::new(0).unwrap() };
    let press = channel_voice::Message::note_on(NoteNumber::new(69).unwrap(), U7::new(100).unwrap());
    midi.push(Frame::new(0), Ump::from(Message::midi1(channel, press)))?;

    // On the audio thread: compute one second.
    let mut left = Vec::new();
    renderer.render(Samples::new(48_000), |_, _, planes| left.extend_from_slice(planes.plane(0)));
    assert!(left.iter().any(|&x| x != 0.0));
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-instrument/src/lib.rs) shows each voice and every control. Build it with `cargo doc --open -p tutti-nodes-instrument`.

The optional `serde` feature saves and loads the settings of a sound. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
