# tutti-nodes-soundfont

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

A SoundFont instrument for an audio graph: send it MIDI notes and it plays the recorded sounds of an `.sf2` file.

- Play the presets of a SoundFont, drum kits included.
- Change the volume or the file while it plays.
- Play large files straight from disk.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as this one, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-soundfont = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-inlet = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-voice-allocation = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-soundfont = { git = "https://github.com/tutti-audio/tutti-soundfont", rev = "3c42d355fc81ac0080e1730eab11e79d32729cbe" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-ump = { git = "https://github.com/tutti-audio/tutti-midi-spec", rev = "d361eac8f261bba60dfaf7f31cbbe60b7934d824" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Load a file, press one key and compute a second of its sound:

```rust,no_run
use std::sync::Arc;
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_inlet::EventInlet;
use tutti_nodes_soundfont::soundfont_instrument;
use tutti_soundfont::BankLoader;
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::Frame;
use tutti_voice_allocation::VoiceConfig;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bank = Arc::new(BankLoader::new(std::fs::read("piano.sf2")?).run()?);
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The inlet brings your messages into the graph. The instrument plays them.
    let (inlet, mut midi) = EventInlet::new(16);
    let (instrument, _handle) = soundfont_instrument(VoiceConfig::default(), bank);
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

    // Press A4 (key 69) at the first frame.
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

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-soundfont/src/lib.rs) streams a file from disk and changes it while it plays. Build it with `cargo doc --open -p tutti-nodes-soundfont`.

The optional `sf3` feature plays compressed `.sf3` files. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

"SoundFont" is a trademark registered to E-mu Systems, Inc.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
