# tutti-nodes-stream

Recorded audio for the players of the tutti graph. It holds no node.

| Item | What it is |
|---|---|
| `ClipSource<F>` | Recorded audio of a stated length, read by position: a spec, a length, a seek and a read into interleaved frames. |
| `MemorySource<S>` | A `ClipSource` over an `AudioBuf` it shares. |
| `ClipSink<F>` | Where converted audio goes. An `AudioBuf` is the sink in memory, `WavSink` (feature `wav`) the one over a file. |
| `Conversion<F, S, K>` | One source written to one sink at the sink's sample rate, once, by the app. |
| `WavSource`, `AiffSource`, `FlacSource`, `Mp3Source`, `VorbisSource` | A `ClipSource` over a file in any seekable reader, each behind the feature of its format (`wav`, `aiff`, `flac`, `mp3`, `vorbis`; none by default). |
| `Feeder<F, T>`, `Pages<F>` | A source too long to keep in memory: the side that reads it a page at a time, and the slots an audio thread reads. |
| `VoiceFeeder<S>`, `VoicePages<V>`, `VoiceSource` | The samples of an instrument's voices, too long to keep in memory: the side that reads them a page at a time, and the window each voice reads. |

## Files

The app opens the file and names the format; nothing here opens a path or guesses a format.

- Integer samples are read by full scale, as `f32` or `f64`.
- Floats are not converted between widths. A 32-bit float WAV or AIFF file, and every MP3 and Ogg Vorbis file, whose
  decoders compute in `f32`, feeds no `f64` source; a 64-bit float file feeds no `f32` one.
- A file that states no length is refused: a truncated WAV, AIFF, MP3 or Vorbis file states none. A truncated FLAC
  file states its length, so it is read up to the fault, where the read fails.
- A file with a later part (a second stream of a chain, or a change of rate or channels) is refused at open where
  the decoder reports one, since a source states one length and reads any place of it.
- A read that fails keeps the frames before it, and `position` says how many they are.
- `with_reader` opens another source of the same file without reading its header or indexing it again.

`WavSink` is the sink over a file: the copy converted to the session's rate is written to a float WAV and streamed by a
`WavSource` of the same float, frame for frame. `finish` writes its header.

## Pages

`Feeder::new(source, page, ahead, pinned)` makes the two sides of a source too long to keep in memory. The pages, the
slots and the choice of what to load are `tutti-dsp-paging`'s; here are the source read into them and the two rings a
swap and its answer cross threads on.

- The app runs `fill` off the audio thread: one bounded step, at most one page read. It starts no thread, and it blocks
  only in the source. It is given the stored frames that are wanted, the most urgent first, and marks what did not fit.
- The audio side calls `Pages::drain`, which allocates, frees, locks and waits for nothing, then reads
  `Pages::slots`. A frame whose page is in no slot is absent. Drain before reading what the loader was told of.
- At most one page buffer a slot and two more are alive, and none once nothing is wanted and the answers are in.
- A read that fails, ends before the stated length or panics faults the feeder. The frames before it are sent, and
  every later `fill` says so until `retry`. After a panic the source's state is unknown, so `retry` is refused.

## Voices

`VoiceFeeder::new(source, voices)` makes the two sides of an instrument whose samples are read while its notes play. The
instrument is a `VoiceSource`: what a voice states as plain data, the frames it reads in its next few leads, and the
files. A lead is the time a voice's first page may take.

- At the end of each block the audio side states what each voice reads (`VoicePages::state`), and before it renders it
  takes what has arrived (`VoicePages::install`). Neither allocates, frees, locks or waits.
- The app runs `VoiceFeeder::fill` off the audio thread: at most one page read, for the voice that would go short
  first, the louder of two that are as urgent. Each voice has two leads of frames in its own window of 32 pages.
- At most `open_files` files are open. A file that does not open, does not read, ends early or panics is faulted: no
  more of it is read until `retry`, a panicked one never, and the others go on. `faults` names each.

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

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes.
