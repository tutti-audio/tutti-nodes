# tutti-nodes-cut

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Stops a sound at once without a click, by fading out what it would have played next.

- For an instrument that takes a playing note away, to give its place to a new one.
- The place is free immediately; the old note fades in the background.
- Several fades can overlap.

## Example

```toml
[dependencies]
tutti-nodes-cut = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A note that is stopped, faded over four samples:

```rust
use tutti_nodes_cut::CutFade;
use tutti_units::Samples;

fn main() {
    let mut fade = CutFade::<f32, 1>::new(Samples::new(4));
    // The samples the stopped note would have played next.
    fade.add([&[1.0; 4]], |_, _| 1.0);

    let mut out = [0.0; 5];
    fade.mix_into([&mut out]);
    assert_eq!(out, [1.0, 0.75, 0.5, 0.25, 0.0]);
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-cut/src/lib.rs) has a whole node that uses it. Build it with `cargo doc --open -p tutti-nodes-cut`.

The crate is `no_std` with `alloc`, needs no atomics and needs Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
