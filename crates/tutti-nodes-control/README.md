# tutti-nodes-control

How a control of a tutti node is read.

A control of a node is a cell the node owns and an app writes (a `tutti_param::Param<U>`, a value in the control's own unit) and a mono audio input that the node always adds to its declaration, the control input. The value read off the control input is an offset added to the cell, in the control's own unit, so an unwired input (silence, the offset 0) adds nothing and the node never needs to know whether anything is wired. A modulation source (an LFO, an envelope, an automation curve) reaches a control by a wire to its control input, several sources into one input sum as audio does, and the input is audio-rate, so a source at audio rate is frequency modulation.

A node being prepared builds its declaration on a `Ports`, which dereferences to a `Declaration` and records the cells the node's processor reads. `Control::declare(&mut ports, cell, offset, range)` adds the control input to it and returns the `Control`, which keeps the port the declaration returned, so the node names the port once. `control.value_at(&inputs, frame)` is the cell moved by the input at a frame and kept inside the range; a silent input reads as the cell without being read.

A choice or a switch (a `tutti_param::Stepped` value: a `bool`, an enum with `#[derive(Stepped)]`) has no control input, since an offset to a choice means nothing: `ports.setting(cell)` is the cell alone, a node reads `value()` where it reads its controls, and records `step()` in the same `DesignedValues`, so a write is taken at the next grid point and the first call after a skip takes it with the controls.

How the input moves the cell is a `tutti_dsp_interpolation::Offset`, which `declare` takes: `Linear` adds it (a mix, a pan, a time, a resonance), `Octaves` scales by two to it (a frequency) and `Decibels` by ten to a twentieth of it (a gain). An offset that is not finite moves nothing. The range of a control is the node's to give, since only the node knows it (a cutoff stays under Nyquist at the rate it is prepared for), and it is applied after the offset.

A runner that takes a signal per frame is given the input itself: `control.modulation(&inputs, frames)` is the input's own plane over those frames with the control's `Offset`, a `tutti_dsp_interpolation::Modulation`, and `control.value()` is the base the runner is retargeted to.

A node whose runner is aimed at a design reads its controls on a `Grid`: the points are the multiples of a step counted from frame 0 of the graph's outputs, so the output does not depend on where the renderer cut the stream, and a block that starts between two points begins with a partial stretch that keeps the previous target. `DesignedValues` records the values a design was last made for, so the design is made again only when one moved. `Grid::reads` is the same walk for a node whose `ControlInputs` may be silent: then only a cell can move, and the block is read once, at its first grid point, so a cell written while a block renders is heard from the next block on. `run_range` runs a processor over one stretch and leaves silence in it if the processor refuses.

`ports.finish(processor)` gives the processor a `Processor::wakes` that compares every cell made on the ports with the value last read of it, so a write wakes a node that reported idle and no node lists its cells.

A value an app publishes through an `arc_lend::Publisher` (a setting that is no number, or the transport a synced node follows) is read with `Published`: one lend a block, and `written()` is what such a node's `Processor::wakes` answers. Where a synced node is on the transport's grid is `transport_grid_position`: the frame's place while playing, and the beat's while stopped. `transport_grid_cycles` is that place as the cycles passed, with the rate they pass at (0 while stopped). A node whose wave or sweep has its speed from a cell in hertz or from the song takes both from `sync`: `sync::Rate` is what the node was built with, and `sync::Song` gives the `sync::Place` of the wave or sweep on each frame.

The transport of a synced node comes from a `TransportSource`, which its constructor takes as `impl Into<TransportSource>`: the `Publisher<Transport>` of an app, or the `source()` of a `HostTransportWriter`, for a graph inside a plugin, whose host says where it is at the start of each block. The node reads both through `SyncedTransport`.

A value that voices sound, such as a bank of samples, is replaced under a playing node through `PlaceSource`, which gives the node's processor its `PlaceReader` and the app its `Replacer`. The reader reads a `PlaceTable` once a block, a voice keeps the place of the value it started with, and the processor reports the places that sound, so that a value is let go only once no voice sounds it, and the audio thread clones and frees nothing.

What a node's processors share one after another, such as the writing end of a ring an app drains, is a `Handoff`: the node keeps it, each `prepare` lends it to the new processor, and the processor's drop gives it back, so a node prepared again goes on with it. A `prepare` while the processor of an earlier one is alive is refused.

A node declares its controls on the ports and reads them in its processor:

```rust
use tutti_dsp_interpolation::Offset;
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::Hz;

let mut ports = Ports::new();
let cell = Param::new(Hz::new(1_000.0));
let cutoff = Control::declare(
    &mut ports,
    cell.clone(),
    Offset::Octaves,
    Hz::new(20.0)..=Hz::new(20_000.0),
);
assert_eq!(ports.audio_inputs().len(), 1);
assert_eq!(cutoff.value(), 1_000.0);
// An app writes the cell, from any thread.
cell.store(Hz::new(2_000.0));
assert_eq!(cutoff.value(), 2_000.0);
```

The crate is std and depends on the node interface (`tutti-graph-node`), `tutti-param`, `tutti-buffers`, `tutti-units`, `tutti-timeline`, `tutti-dsp-interpolation`, `arc-lend`, `tutti-rt-metrics`, `tutti-rt-seqlock` and `tutti-rt-slot`.
