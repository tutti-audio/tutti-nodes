# tutti-nodes-spectral

Spectral nodes for the tutti graph, over the short-time Fourier transform of `tutti-dsp-stft`. They need the feature `fft` (off by default).

`PitchShifter<F>` (`fft`) moves the pitch of every channel by up to two octaves either way without changing its duration, and blends the shifted signal with the input, which it delays by the same latency. It takes its width, a `ChannelMap`, and its window and hop when it is built. The shift in semitones and the mix are cells (`PitchShifterControls`), each with a control input. The declared latency is the dsp shifter's.

```rust
# #[cfg(feature = "fft")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
use tutti_units::{Mix, Samples, Semitones};

let (mut shifter, controls) = PitchShifter::<f32>::new(
    ChannelMap::STEREO,
    WindowLength::new(Samples::new(1_024)).ok_or("a window")?,
    HopSize::new(Samples::new(256)).ok_or("a hop")?,
    Semitones::new(7.0),
    Mix::WET,
)?;
controls.semitones.store(Semitones::new(12.0));

let (declaration, _processor) = prepare_alone(&mut shifter, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert!(declaration.latency().get().get() > 1_024);
# Ok(())
# }
# #[cfg(not(feature = "fft"))]
# fn main() {}
```

`Denoiser<F, R>` (`fft`) scales each bin of a frame by the gain a rule of `tutti-dsp-spectral-mask` (`SpectralSubtraction`, `Wiener` or `LogSpectralAmplitude`) gives against the noise: a `NoiseProfile` the app captures and can replace while the node plays (`ProfileCell`), or, built with `Denoiser::tracking`, a tracker that follows the noise of the input. The rule's settings (over-subtraction or smoothing, and the floor) are controls, with control inputs (`SubtractionControls`, `SmoothedControls`). The declared latency is the window.

`Hpss<F>` (`fft`) separates the harmonic part of a signal from the percussive part by the median filtering of `tutti-dsp-spectral-mask`, on two outputs, from one analysis. It starts at an `HpssConfig`; the mask rule (`MaskKind`, margin and power) and the windows of both medians are controls (`HpssControls`), the one along time up to a longest window fixed at construction, since that sets latency. The declared latency is the window and the lookahead of the longest median along time.

`CrossSynthesizer<F>` (`fft`) is a vocoder over the cross-synthesis of `tutti-dsp-spectral-mask`: it gives a carrier the spectral envelope of a modulator, on a second input of the same map, smoothed by a `Lifter`, a control (`CrossSynthesizerControls`): a cutoff that does not fit the window is refused and counted. The declared latency is the window.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes, with `fft`.
