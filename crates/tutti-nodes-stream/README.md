# tutti-nodes-stream

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

The background work that loads what an audio graph's voices play.

**This crate has no node.** A node is a part of an audio graph that makes or changes sound. A node that plays samples too long to keep in memory has them read a page at a time, off the audio thread:
[`tutti-stream`](https://github.com/tutti-audio/tutti-stream) does the reading, and this crate runs it as the node's background work. `tutti-nodes-sfz` and `tutti-nodes-soundfont` are built on it.

To read, convert or page audio in a program without a graph, use `tutti-stream`.

```toml
[dependencies]
tutti-nodes-stream = { git = "https://github.com/tutti-audio/tutti-nodes" }
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-stream/src/work.rs) has an example. The crate needs the standard library and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
