# tutti-nodes-cut

The fade of a voice that is cut at once.

A voice an instrument takes from its note with no release (stolen for another note, choked, muted by All Sound Off) would step to silence. Instead the node renders the frames that voice would have given next, hands them to a `CutFade`, and frees the voice at once. The fade falls from them in a straight line to silence over the length the `CutFade` was built with, and fades that overlap are summed.

```rust
use tutti_nodes_cut::CutFade;
use tutti_units::Samples;

let mut fade = CutFade::<f32, 1>::new(Samples::new(4));
fade.add([&[1.0; 4]], |_, _| 1.0);
let mut out = [0.0; 5];
fade.mix_into([&mut out]);
assert_eq!(out, [1.0, 0.75, 0.5, 0.25, 0.0]);
assert!(fade.is_empty());
```

`new` allocates; no other call does. The crate is `no_std` (with `alloc`) and depends on `tutti-buffers` and `tutti-units`.
