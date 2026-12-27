# tutti-nodes-feedback

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Sends a signal back to an earlier point of an audio graph, to build a feedback loop.

- Echoes whose repeats pass through a filter, a distortion or any other effect.
- The signal comes back a fixed time later, at least one block of audio.
- The graph, [tutti-graph](https://github.com/tutti-audio/tutti-graph), refuses wires in a circle: these two nodes close the loop without one.

## Example

```toml
[dependencies]
tutti-nodes-feedback = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "931da07d314fe4f5bd58fb7eaa06af9b9ae859f9" }
```

The `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A click that echoes every 512 samples. `Click` is a small node that plays it:

```rust
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
    PrepareError, Processor, Samples, Wire,
};
use tutti_nodes_feedback::feedback;

/// One click: 1.0 on the first frame it plays, then silence.
struct Click;

struct ClickProcessor {
    output: AudioOutput,
    done: bool,
}

impl Node<f32> for Click {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(ClickProcessor { output, done: false })))
    }
}

impl Processor<f32> for ClickProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let (_, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.output);
        let samples = output.plane_mut(0);
        samples.fill(0.0);
        if !self.done {
            samples[0] = 1.0;
            self.done = true;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The two ends of the loop, 512 frames apart.
    let (send, back) = feedback(ChannelMap::MONO, Samples::new(512))?;
    let (click_key, send_key, back_key) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
    let [click] = graph.add(click_key, Click)?.audio_outputs().indices()?;
    let [send_in] = graph.add(send_key, send)?.audio_inputs().indices()?;
    let [back_out] = graph.add(back_key, back)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(4), ChannelMap::MONO)?;

    // The click goes into the loop. What comes back is heard, and goes round again.
    let into_send = Port::new(send_key, send_in);
    graph.connect(Wire::audio(Port::new(click_key, click), into_send))?;
    graph.connect(Wire::audio(Port::new(back_key, back_out), into_send))?;
    graph.connect(Wire::audio(Port::new(back_key, back_out), speaker))?;
    graph.commit()?; // both ends in one commit

    let mut heard = Vec::new();
    renderer.render(Samples::new(1536), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    let echoes: Vec<usize> = (0..heard.len()).filter(|&at| heard[at] != 0.0).collect();
    assert_eq!(echoes, [512, 1024]); // an echo every 512 frames
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-feedback/src/lib.rs) says what keeps the two ends in step. Build it with `cargo doc --open -p tutti-nodes-feedback`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
