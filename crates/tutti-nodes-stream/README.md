# tutti-nodes-stream

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Recorded audio for an audio graph: long files read a page at a time, and sample-rate conversion.

- Play a recording too long to keep in memory, reading only the part that is needed.
- Read WAV, AIFF, FLAC, MP3 and Ogg Vorbis files.
- Convert a file to your program's sample rate, with a progress bar if you like.

**This crate has no node.** A node is a part of an audio graph that makes or changes sound. The
players are built on this crate:

- [`tutti-nodes-clip`](https://github.com/tutti-audio/tutti-nodes/tree/main/crates/tutti-nodes-clip)
  plays a long recording placed on a timeline.
- `tutti-nodes-sfz` and `tutti-nodes-soundfont` play the samples of an instrument's notes.

## Example

```toml
[dependencies]
tutti-nodes-stream = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Ten seconds of audio are read a page at a time, only where they are needed:

```rust
use std::num::NonZeroUsize;
use tutti_buffers::AudioBuf;
use tutti_nodes_stream::tutti_dsp_sample::FrameAccess;
use tutti_nodes_stream::{Feeder, Filled, MemorySource, Wanted};
use tutti_units::{SampleRate, Samples};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Frame `n` of this recording has the value `n`. In a program it is a file.
    let audio: Vec<f32> = (0..480_000).map(|n| n as f32).collect();
    let source = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_48000, &audio));

    // Pages of 4096 frames, and four slots to keep them in.
    let page = NonZeroUsize::new(4096).unwrap();
    let slots = NonZeroUsize::new(4).unwrap();
    let (mut feeder, mut pages) = Feeder::<f32, _>::new(source, page, slots, 0)?;

    // Loading side: ask for the frames about to be played. Each call reads one page at most.
    let soon = [Samples::new(0)..Samples::new(8192)];
    while feeder.fill(&mut Wanted::new(&soon), &mut [])? == Filled::More {}

    // Audio side: take in what has arrived, then read channel 0.
    pages.drain();
    assert_eq!(pages.slots().get(0, 5000), Some(5000.0));
    assert_eq!(pages.slots().get(0, 100_000), None); // never asked for, so not loaded
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-stream/src/lib.rs) converts a file to another sample rate, and says which type to use for what. Build it with `cargo doc --open -p tutti-nodes-stream --all-features`.

The features `wav`, `aiff`, `flac`, `mp3` and `vorbis` add the reader for that format, and `serde` saves and loads settings. All are off by default. The crate needs the standard library and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
