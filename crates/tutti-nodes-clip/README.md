# tutti-nodes-clip

Nodes for the tutti graph that play audio: a clip placed on the transport, over audio in memory or over a source read a page at a time, and a player started by a trigger.

`Clip<F>` plays a `ClipValue`: audio at the session's rate (float, or 16-, 24- or 32-bit integers), the `SampleLayout` of `tutti-dsp-sample` it is read by, the beat it starts on, its length and its time map. Its `ClipHandle` sets the value; `set` refuses, by name, what the node cannot play, and returns a `Generation` that `applied` reaches once the node renders from it.

The place in the source is a function of the transport and the value:

- Without a map the clip plays at its own speed from the region's start. A `TimeMap<Seconds>` states the speed against the clock of the tempo map, a `TimeMap<Beat>` against its beats, so the clip follows the tempo and can be warped. Speed and pitch move together.
- A start between two frames is the next one, so a clip at speed 1 reads its samples exactly.
- A clip sounds only while the transport rolls.

`with_gain`, `with_fade_in` and `with_fade_out` scale what is read. A fade is a length in seconds and a `Law` of `tutti-dsp-interpolation`, and each frame's factor is a function of its place in the clip.

Above speed 1 the default cubic folds; `ClipInterpolation::Sinc` band-limits.

`ClipHandle::prepared` is the reading a `tutti_timeline::Locate` waits on, so that playback rolls once every clip has the new position.

Nothing is cut hard. A stop, a start, a seek, a loop's wrap, a jump of the map, an end of the window or the region, a `set` and a change of the graph's latency each crossfade over 64 frames (`CLIP_FADE`, by `tutti-dsp-splice`), and a side that starts on the sample's first frame enters at full.

`ClipHandle::fork` gives a second node with the same value, for a bounce while the first plays.

`StreamedClip<F>` is a clip of a source too long to keep in memory: a `ClipSource` of `tutti-nodes-stream`, at the
session's rate. It is read by the same processor as `Clip`, so with its pages in it renders what a `Clip` of the same
audio renders, bit for bit. `new` returns the node, a `StreamedClipHandle` that sets a `ClipValue` without audio
(`ClipValue::streamed`), and a `ClipFeeder`, which the app runs off the audio thread, one page a `fill`. The feeder
loads what the transport will read within a lookahead, its loop and the jumps of a time map with it, and what a play
would read while the transport is stopped. The pages for the start of the transport's loop, for a queued start or seek
and for the app's cues (`StreamedClipHandle::set_cues`) stay loaded however far the playhead is from them,
`StreamCapacity::margin` each, so a wrap misses nothing. A clip further off holds no pages.
`StreamedClipHandle::prepared` says when a stopped transport can roll. Where pages are not in, the clip fades out ahead
of the gap, is silent and counts it, and fades in again on time once they arrive. A source that fails leaves its feeder
faulted until a retry, and `StreamedClipHandle::fork` gives a second stream over its own source and transport.
The pages are the node's: a processor borrows them and gives them back, so nothing is freed on
the audio thread and a node prepared again reads what it had.

A clip is a node of its own. While the transport rolls, one that is not about to sound is skipped by the graph, at about
0.07 µs a block; a streamed one is called again its lookahead before it sounds. `cargo bench -p tutti-nodes-clip --bench
tracks -- <design> <workers>` measures 1 000 streamed stereo clips, 20 of them sounding, against 20 readers, one a
track, at blocks of 64 frames on one 32-core machine and one thread: 111 µs a block against 39 µs, and 2.4 ms to add a
clip and commit against 0.04 ms.

So an app with many thousands of clips keeps the list itself and puts in the graph only those near the playhead: a
sleeping clip costs about 0.07 µs a block, and a commit grows with the graph, about 2.4 ms with 1 000 streamed stereo
clips in it, 13 ms with 3 000 and 93 ms with 10 000 (`--bench tracks -- clips 0 <clips>`, the same machine).
[`examples/many_clips.rs`](examples/many_clips.rs) is that app, over a loop, a queued seek and a far one.

[`examples/record.rs`](examples/record.rs) records a take with a tap of `tutti-nodes-tap`, punched in and out over a
loop with the device's latency taken off, and places each pass as a clip.

`StretchedClip<F>` (feature `fft`, which needs `std`) is a clip whose pitch is kept at any speed from a quarter to
four: it reads its audio through the phase vocoder of `tutti-dsp-stft`, which keeps transients whole, and it has no
latency. It plays a `StretchedClipValue` and is otherwise as `Clip`. Its `VocoderSettings` take a required
`HopOffset`, which says where in each hop the vocoder works: number the clips and spread them, or they all work in one
block. Before it first sounds it primes, a step a hop: put it in the graph `VocoderSettings::lead` frames ahead, about
4 000 at the default window of 1 024. One that comes later is bridged: the source plays at its own pitch, attacks
whole, until the vocoder has primed, and `StretchedClipReadings::late_primings` counts it. A locate then a roll loses
nothing. A clip has a second vocoder for the jumps of the position known that far ahead, a queued seek, a loop's wrap
and a jump of the map, which are spliced with nothing lost; a seek for the next block, or a loop shorter than the lead
while playback wraps in it, is bridged, as is a change that moves what is read by more than the vocoder can follow:
a tempo dragged moves a clip in seconds or with no map, never one whose map is in beats. Transpose with a pitch shifter after the node. `StretchedStreamedClip<F>` is
the same over a source read a page at a time, with a `StreamedClip`'s feeder, cues and `missing`: it keeps the pages
its vocoder reads about the path, plans at least a priming ahead whatever the lookahead, and with its pages in renders
what a `StretchedClip` of the same audio renders, bit for bit.

`Player<F>` previews a `PlayerValue`, audio and its layout, off the transport: a trigger input starts it on the frame it rises, a release input lets go of a loop until release, and its speed is its `PlayerHandle`'s cell moved by a control input in octaves. It integrates its position, so the speed can be modulated at audio rate. A retrigger, a `set` and the end of the region crossfade over 64 frames, `PlayerHandle::is_playing` says whether a sound is playing, and it idles once it has ended. It renders no frames ahead of its inputs.

The `serde` feature adds `Serialize` and `Deserialize` to what a project saves of a clip: `ClipFade`, `ClipMap`,
`ClipInterpolation`, `StreamCapacity` and, without their audio, `ClipValue<F, Streamed>` and, with `fft`,
`StretchedClipValue<F, Streamed>`.

```rust
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap};
use tutti_dsp_sample::SampleLayout;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_timeline::Transport;
use tutti_nodes_clip::{Clip, ClipAudio, ClipValue, Publisher};
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Bpm, SampleRate, Samples};

let config = RenderConfig::default();
let transport = Publisher::new(Transport::new(
    TempoMap::constant(Bpm::new(120.0).unwrap()),
    Default::default(),
    SampleRate::HZ_48000,
    Samples::new(512),
));
let (mut clip, mut handle) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 48_000]));
let layout = SampleLayout::new(take.frames())?;
handle.set(ClipValue::new(ClipAudio::Float(take), layout, Beat::new(4.0)))?;
let (declaration, _processor) = prepare_alone(&mut clip, &config)?;
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), Box<dyn std::error::Error>>(())
```
