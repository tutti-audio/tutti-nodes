# tutti-nodes

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](Cargo.toml)

Ready-made parts for an audio program: instruments, effects, mixers, meters and players, to wire together and change while they play.

- Play SoundFont and SFZ instruments, plugins, synthesizers and recorded clips.
- Shape sound with filters, compressors, distortion, delays and reverbs.
- Move any control by hand or by another signal, without clicks.
- Turn notes and controllers from MIDI into sound, or into other MIDI.
- Each family is its own crate, so you take only what you need.

A part is called a *node*. Nodes live in an audio graph, from [tutti-graph](https://github.com/tutti-audio/tutti-graph), which joins them with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-gain = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "0e9f2ef5e1da08c09cb8df512241a353c3b526db" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "24ba525b9a434a57e5b8e8b2bfd4e7b78acabacd" }
```

Each `rev` must be the one in this repository's [`Cargo.toml`](Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A 440 Hz tone goes through a volume control to a speaker:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
use tutti_nodes_gain::Gain;
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Db, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Add two nodes and a speaker, each under a key you choose.
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let (gain, _volume) = Gain::new(ChannelMap::MONO, Db::new(-6.0));
    let (tone_key, gain_key) = (NodeKey::new(1), NodeKey::new(2));
    graph.add(tone_key, tone)?;
    graph.add(gain_key, gain)?;
    let speaker = NodeKey::new(3);
    graph.add_output(speaker, ChannelMap::MONO)?;

    // Wire them: tone to gain, gain to speaker.
    graph.connect_audio(tone_key, gain_key)?;
    graph.connect_audio(gain_key, speaker)?;
    graph.commit()?;

    // On the audio thread: compute 480 samples, 10 ms.
    let mut peak = 0.0f32;
    renderer.render(Samples::new(480), |_, _, planes| {
        peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
    });
    assert!((peak - 0.5).abs() < 0.01); // -6 dB is about half as large
    Ok(())
}
```

The [documentation of `tutti-nodes-gain`](crates/tutti-nodes-gain/src/lib.rs) goes on from here and turns the volume down while the tone plays. To hear a graph on a sound card, use [tutti-cpal](https://github.com/tutti-audio/tutti-audio-device/tree/main/crates/tutti-cpal).

## The crates

### Instruments and players

| Looking for | Use |
|---|---|
| Playing SoundFont (`.sf2`, `.sf3`) instruments | [`tutti-nodes-soundfont`](crates/tutti-nodes-soundfont) |
| Playing SFZ instruments | [`tutti-nodes-sfz`](crates/tutti-nodes-sfz) |
| An instrument from your own synthesizer voice, and a subtractive synth | [`tutti-nodes-instrument`](crates/tutti-nodes-instrument) |
| CLAP, VST 3 and Audio Unit plugins | [`tutti-nodes-plugin`](crates/tutti-nodes-plugin) |
| Recordings placed on a timeline, from memory or streamed from disk | [`tutti-nodes-clip`](crates/tutti-nodes-clip) |
| Tones, noise and chaos | [`tutti-nodes-oscillator`](crates/tutti-nodes-oscillator) |
| FM, additive, vowel and grain synthesis | [`tutti-nodes-synthesis`](crates/tutti-nodes-synthesis) |
| A metronome click | [`tutti-nodes-metronome`](crates/tutti-nodes-metronome) |

### Effects

| Looking for | Use |
|---|---|
| Volume, mixing, fades and crossfades | [`tutti-nodes-gain`](crates/tutti-nodes-gain) |
| Filters, equalizers and crossovers | [`tutti-nodes-filter`](crates/tutti-nodes-filter) |
| Compressors, limiters and gates | [`tutti-nodes-dynamics`](crates/tutti-nodes-dynamics) |
| Echo, chorus, flanger, vibrato and phaser | [`tutti-nodes-delay`](crates/tutti-nodes-delay) |
| Reverbs | [`tutti-nodes-reverb`](crates/tutti-nodes-reverb) |
| The recorded sound of a room or a guitar cabinet | [`tutti-nodes-convolution`](crates/tutti-nodes-convolution) |
| Distortion and saturation | [`tutti-nodes-distortion`](crates/tutti-nodes-distortion) |
| Tremolo, auto-pan, ring modulation and frequency shifting | [`tutti-nodes-modulator`](crates/tutti-nodes-modulator) |
| Pitch shifting, noise removal and splitting tones from drums | [`tutti-nodes-spectral`](crates/tutti-nodes-spectral) |
| Panning, stereo width, surround and headphone sound | [`tutti-nodes-spatial`](crates/tutti-nodes-spatial) |
| Ringing objects and vowels driven by a signal | [`tutti-nodes-resonator`](crates/tutti-nodes-resonator) |

### Control signals and MIDI

| Looking for | Use |
|---|---|
| Slow waves, envelopes and followers that move controls | [`tutti-nodes-modulation`](crates/tutti-nodes-modulation) |
| Notes and controllers as control signals | [`tutti-nodes-cv`](crates/tutti-nodes-cv) |
| Transposing, arpeggios, note repeat and other MIDI effects | [`tutti-nodes-midi`](crates/tutti-nodes-midi) |

### In and out of the graph

| Looking for | Use |
|---|---|
| Level, loudness, peak and stereo meters | [`tutti-nodes-meter`](crates/tutti-nodes-meter) |
| Recording, or reading a signal out of the graph | [`tutti-nodes-tap`](crates/tutti-nodes-tap) |
| Bringing audio from another thread or device in | [`tutti-nodes-inlet`](crates/tutti-nodes-inlet) |
| Sending a signal back to an earlier point of the graph | [`tutti-nodes-feedback`](crates/tutti-nodes-feedback) |

### For writing your own nodes

| Looking for | Use |
|---|---|
| Reading files a piece at a time, and converting their sample rate, with or without a graph | [`tutti-stream`](https://github.com/tutti-audio/tutti-stream) |
| Writing an effect of your own from its controls and its sound | [`tutti-nodes-effect`](crates/tutti-nodes-effect) |
| Controls that a program and a signal can both move | [`tutti-graph-controls`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph-controls) |
| Following the tempo and position of a song | [`tutti-graph-transport`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph-transport) |
| Resting while there is nothing to play | [`tutti-graph-idle`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph-idle) |
| Stopping a voice at once without a click | [`tutti-dsp-splice`](https://github.com/tutti-audio/tutti-dsp/tree/main/crates/tutti-dsp-splice) |
| Which voice of an instrument plays which note | [`tutti-voice-allocation`](https://github.com/tutti-audio/tutti-midi-effects/tree/main/crates/tutti-voice-allocation) |
| MIDI effects without a graph | [`tutti-midi-effects`](https://github.com/tutti-audio/tutti-midi-effects) |

## Good to know

The sound itself is computed by the crates of [tutti-dsp](https://github.com/tutti-audio/tutti-dsp), which you can also use without a graph.

Nodes need the standard library and 64-bit atomics. Every crate builds for WebAssembly.

What every node promises is in [the reference](docs/reference/src/README.md). The crates are not on crates.io yet. They need Rust 1.100 or later; that minimum is raised only in a minor release. To work on this repository, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
