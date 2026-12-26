# tutti-nodes-convolution

Convolution nodes for the tutti graph, over the partitioned FFT convolver of `tutti-dsp-fir`.

- `Convolver`: each channel of the signal convolved with its own impulse response, or all with one
  shared: cabinets, filters, linear- and minimum-phase equalizers.
- `MatrixConvolver`: a matrix of responses, `inputs` channels in and `outputs` out: true stereo,
  the decoding of ambisonics to the ears, a crosstalk canceller.

A response is built on the control side from the taps (`tutti_buffers::Planes`), the sample rate
they were made at and a `Partitioning` (512 frames with a direct head, so no latency, by default).
The graph must run at that rate: nothing is resampled. A node takes new responses while it
renders, through its `ResponseHandle`, with a linear crossfade; the audio thread neither allocates
nor frees. A reverb with a pre-delay, a width and wet and dry levels is
`tutti_nodes_reverb::ConvolutionReverb`.

```rust
use tutti_buffers::{ChannelMap, Planes};
use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, Swap};
use tutti_units::SampleRate;

let taps = [1.0f32, 0.0, 0.5];
let response =
    ImpulseResponse::new(&Planes::mono(&taps), SampleRate::HZ_48000, Partitioning::default())?;
let (node, handle) = Convolver::<f32>::new(ChannelMap::STEREO, response, Swap::default())?;
# let _ = (node, handle);
# Ok::<(), tutti_nodes_convolution::ResponseError>(())
```

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Head`, `Partitioning` and `Swap`.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
