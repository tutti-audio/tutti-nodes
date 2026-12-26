# tutti-nodes-control

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Helpers for writing an audio node with knobs that your program and other signals can turn.

- Give a node a knob and a *control input*: a signal wired there is added to the knob's value.
- Wake a sleeping node when a knob changes.
- Follow the tempo and position of a song.
- Replace what an instrument plays while notes are sounding.

The graph that runs the nodes is [tutti-graph](https://github.com/tutti-audio/tutti-graph).

## Example

```toml
[dependencies]
tutti-nodes-control = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-dsp-interpolation = { git = "https://github.com/tutti-audio/tutti-dsp", rev = "619fb36814a7db73c835db5a59451022f4d164bc" }
tutti-param = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A node with one control, run in a graph:

```rust
use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
use tutti_dsp_interpolation::Offset;
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::Gain;

/// Puts out the level of its knob, moved by its control input.
struct Level(Param<Gain>);

struct LevelProcessor {
    level: Control<Gain>,
    output: AudioOutput,
}

impl Node<f32> for Level {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        // `Ports` is a `Declaration` that also notes which knobs the node reads.
        let mut ports = Ports::new();
        // Adds the control input. The level stays from 0 to 1, whatever comes in.
        let range = Gain::new(0.0)..=Gain::new(1.0);
        let level = Control::declare(&mut ports, self.0.clone(), Offset::Linear, range);
        let output = ports.audio_output(ChannelMap::MONO);
        // Boxes the processor, and has a change of the knob wake it.
        Ok(ports.finish(LevelProcessor { level, output }))
    }
}

impl Processor<f32> for LevelProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let (inputs, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.output);
        for (frame, sample) in output.plane_mut(0).iter_mut().enumerate() {
            // The knob, plus what the control input carries on this frame.
            *sample = self.level.value_at(&inputs, frame) as f32;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let knob = Param::new(Gain::new(0.25));
    let key = NodeKey::new(1);
    let [out] = graph.add(key, Level(knob.clone()))?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(key, out), speaker))?;
    graph.commit()?;

    // From any thread: turn the knob.
    knob.store(Gain::new(0.5));
    renderer.render(Samples::new(64), |_, _, planes| assert_eq!(planes.plane(0)[63], 0.5));
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-control/src/lib.rs) wires a signal into the control input, and says which type to use for what. Build it with `cargo doc --open -p tutti-nodes-control`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
