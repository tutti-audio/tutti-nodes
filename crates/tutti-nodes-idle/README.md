# tutti-nodes-idle

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Lets an audio node rest while it has nothing to play, to save processor time.

- Counts how long the input has been silent.
- Waits until echoes and other ringing have died away.
- Says when the node's state is to be cleared, and how many frames it slept through.

It is for writers of nodes for [tutti-graph](https://github.com/tutti-audio/tutti-graph).

## Example

```toml
[dependencies]
tutti-nodes-idle = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A node that keeps sounding for 100 frames (samples of each channel) after its input stops:

```rust
use tutti_nodes_idle::Idle;
use tutti_units::{Samples, Tail};

fn main() {
    let mut idle = Idle::new(Tail::Finite(Samples::new(100)));
    let mut echo = [0.5f32; 100]; // the node's state
    let block = Samples::new(64);

    // Two silent blocks. The first is within the tail, the second is past it.
    assert!(!idle.rest(true, block, || echo = [0.0; 100]));
    assert!(idle.rest(true, block, || echo = [0.0; 100]));
    assert_eq!(echo[0], 0.0); // cleared: the node can report idle
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-idle/src/lib.rs) has a whole node that uses it. Build it with `cargo doc --open -p tutti-nodes-idle`.

The crate is `no_std`, needs no atomics and needs Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
