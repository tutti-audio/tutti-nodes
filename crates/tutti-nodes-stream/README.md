# tutti-nodes-stream

Recorded audio for the players of the tutti graph. It holds no node.

| Item | What it is |
|---|---|
| `ClipSource<F>` | Recorded audio of a stated length, read by position: a spec, a length, a seek and a read into interleaved frames. |
| `MemorySource<S>` | A `ClipSource` over an `AudioBuf` it shares. |
| `ClipSink<F>` | Where converted audio goes. An `AudioBuf` is the sink in memory. |
| `Conversion<F, S, K>` | One source written to one sink at the sink's sample rate, once, by the app. |

A clip plays audio at the session's sample rate. A source at another rate is converted before it plays, so that playing reads
it frame for frame:

```rust
use tutti_buffers::{AudioBuf, SignalSpec};
use tutti_nodes_stream::{Conversion, MemorySource};
use tutti_units::SampleRate;

let file = AudioBuf::<f32>::from_mono(SampleRate::HZ_44100, &[0.0; 4_410]);
let spec = SignalSpec::new(file.spec().channels, SampleRate::HZ_48000);
let converted = Conversion::<f32, _, _>::new(
    MemorySource::new(file),
    AudioBuf::with_spec(spec, tutti_buffers::Origin::Guessed),
)?
.run()?;
assert_eq!(converted.frames().get(), 4_800);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The conversion is a value: `run` does all of it, and `step` does one bounded part, for an app that shows progress or lets its
user give up. It starts no thread, blocks only in the source and the sink, and reports by value. It allocates, so it is never
run on the audio thread.

The crate needs `std` (`rubato` does).
