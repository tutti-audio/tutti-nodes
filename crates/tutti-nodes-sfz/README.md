# tutti-nodes-sfz

An SFZ instrument for the tutti graph: the notes of an event input played by the regions of an
[SFZ](https://sfzformat.com) file.

| Item | What it is |
|---|---|
| `SfzNode`, `SfzConfig` | The node: an event input's notes on voices of [`tutti-sfz`](https://github.com/tutti-audio/tutti-sfz), on stereo outputs and four sends. |
| `Outputs` | How many stereo outputs a node has. |
| `CUT_FADE` | The frames over which a voice silenced at once fades. |
| `GAIN_RAMP` | How long a change of Master Volume or Balance takes to reach what sounds. |
| `MAX_LEVEL` | The largest level a node plays. |
| `SfzHandle` | What the app keeps of a node: its level, the instrument's own controllers, what it plays and what it has done. |
| `ControllerError` | Why a controller could not be set or read. |
| `SfzFeeder`, `VoiceFilled`, `Fault` | What reads the samples of a streamed instrument off the audio thread while its notes play, what one step of it did, and how a file failed. |
| `StreamSettings`, `Lead` | How much of each sample a streamed load keeps in memory, and how many files it keeps open. |
| `LoadSfz`, `LoadedSfz` | An instrument's text and its samples, made ready when the app runs it, at once or a step at a time. |
| `EffectPlan`, `EffectBus` | The effects the file asks for after the node, by bus, and the gains between them and the output. |

Which regions a note starts, releases and turns off, and how a region sounds, are
`tutti-sfz`'s, whose documentation states how the format is read. The node keeps each channel's
controllers and the voices.

The `serde` feature adds `Serialize` and `Deserialize` to `SfzConfig` and its `Outputs`.

## Streaming

A load asked to stream (`LoadSfz::streamed`) keeps in memory the start of every sample and what its loops and offsets
need to sound at once; the rest a node reads from the files while the notes play. The app runs the node's feeder
(`SfzHandle::feeder`) off the audio thread. Streaming is there with any `decode-*` feature:

```
# #[cfg(any(feature = "decode-wav", feature = "decode-aiff", feature = "decode-flac", feature = "decode-vorbis", feature = "decode-mp3"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use tutti_nodes_sfz::{LoadSfz, SfzConfig, SfzNode, StreamSettings, VoiceFilled};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};

/// A source that another thread can open again: here of no files.
#[derive(Clone)]
struct NoFiles;

impl SampleSource for NoFiles {
    type Reader<'a> = std::io::Empty;
    type Error = std::io::Error;

    fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

let sfz = tutti_sfz_file::parse(b"<region> sample=*sine", &mut NoIncludes, &Limits::default())?;
let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles)
    .streamed(StreamSettings::default())
    .run()?;
let (_node, mut handle) = SfzNode::new(loaded, SfzConfig::default());
let mut feeder = handle.feeder().expect("the first call");
// On a thread of the app's: a step reads one page at most.
while matches!(feeder.fill()?, VoiceFilled::Read { .. }) {}
# Ok(())
# }
# #[cfg(not(any(feature = "decode-wav", feature = "decode-aiff", feature = "decode-flac", feature = "decode-vorbis", feature = "decode-mp3")))]
# fn main() {}
```

- With no late page the output is bit for bit that of the instrument loaded whole.
- A page that is not there in time fades its voice to silence over 64 frames and back once it is, the voice keeping
  its time; `SfzReadings::missing` counts the frames. With no feeder run, notes sound what is in memory and then
  silence.
- A file that fails silences only the voices that read it past memory; `SfzFeeder::faults` names it.
- A node prepared `Offline` reads for itself as it renders, so a bounce needs no feeder and is never late.

## Outputs, level and controllers

A node has one stereo output, or as many as its config asks for, and after them the four sends
of `effect1` to `effect4`, which the app wires to effect nodes. The level of its handle and
control input, Master Volume and Master Balance are over all of them.

A controller above 137 that a file names is the instrument's own: no MIDI message carries it,
and the app sets it on the handle. A host automating one by MIDI is not covered.

## Tuning

A note's pitch is the file's, moved by what the device says: MIDI Tuning (single note and
scale/octave tunings, the tuning program and bank), Channel Fine and Coarse Tuning, Master
Fine and Coarse Tuning, a MIDI 2.0 Per-Note Pitch Bend, and a note's own pitch (Registered
Per-Note Controller #3 or the Pitch 7.9 attribute), which stands for its key and its tuning.
A retuned key is still a key: how far its pitch is from it goes through the region's
`pitch_keytrack`, and the bends and the Channel and Master Tunings are added as they are.
The specification says nothing of a device's tuning; `sfizz` retunes the key before
`pitch_keytrack` too. A sounding note moves when its tuning changes. A release region that a
pedal delays sounds at its note's pitch; the node keeps a note past its voices for as long
as fewer than 256 more than its voices have been struck since, and then that region takes
its key's tuning. The pitch wheel bends by the region's `bend_up` and `bend_down`.

## MPE

With [`SfzConfig::zones`], or after an MPE Configuration Message, the node reads the zones of
MPE 1.1 (M1-100) with `tutti-mpe`'s receiver. In a zone:

- A note's pitch is bent by its Member Channel's Pitch Bend and its Manager Channel's, each over
  the zone's sensitivity, on top of what tuning gives any note of its key. The region's
  `bend_up` and `bend_down` are of channels in no zone.
- Its Channel Pressure (`cc129`) is the larger of the two channels', and its `cc74` is its
  channel's offset by the manager's from the centre; a region is chosen, and a voice sounds, by
  these. Until a message sets `cc74`, the file's value stands. After its Note Off a note keeps
  its Member Channel's part.
- Every other message of the Manager Channel is read on each channel of the zone, pedals,
  controllers, Program Change and Channel Tuning among them. What M1-100 has a receiver ignore
  on a Member Channel is ignored there. A Member Channel's Reset All Controllers leaves the
  pedals.
- In Mono mode a Member Channel's new note stops the older one.
- A channel that enters or leaves a zone has its keys up and its voices cut, and its wheel,
  pressure and `cc74` reset. One that joins as a member takes what its Manager Channel was
  told.

SFZ says nothing of MPE.

## A new file

`SfzHandle::set` hands a playing node another instrument. New notes sound it from the start of
the next block, and a note that sounds goes on with the file it started with, which still hears
note-offs, pedals and controllers and takes no note-on. One file before is kept: a third cuts
the voices of the first. Call `SfzHandle::collect` where the app calls `Graph::reclaim`; it
gives back each instrument no voice sounds any more. A bounce takes its own node from
`SfzHandle::fork`. The newest file wins where one is set before the node has taken the last, and
`SfzHandle::applied` says when it has taken it.

## Effects

The node makes no effects. `LoadedSfz::effects` says what the file asks for after it: the
effects of the `main` bus and of `fx1` to `fx4`, the settings each states, and `directtomain`,
`fxNtomain` and `fxNtomix`. The app wires them from other nodes, after the specification's
routing graph: the first output through the main bus, each send through its bus, and every bus
to the output at its gain. The other outputs pass all of it: the specification has one set of
buses, where `sfizz` has one for each output. What a controller makes of a setting is
`Bank::effect_value`. The `effects` example does this with a delay and a reverb, and moves the
delay's feedback with a controller.

## Loading

An instrument is loaded off the audio thread, from text the app has parsed with
`tutti-sfz-file`, and is then shared by every node that plays it. The sample formats are
features, `decode-wav`, `decode-aiff`, `decode-flac`, `decode-vorbis` and `decode-mp3`, none on
by default: a region whose sample cannot be decoded is left out and listed by `Bank::skipped`.

```
use tutti_nodes_sfz::{LoadSfz, SfzConfig, SfzNode};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};

/// Where the sample files are: here nowhere, the instrument being of a generator.
struct NoFiles;

impl SampleSource for NoFiles {
    type Reader<'a> = std::io::Empty;
    type Error = std::io::Error;

    fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

let text = b"<region> sample=*sine ampeg_release=0.1";
let sfz = tutti_sfz_file::parse(text, &mut NoIncludes, &Limits::default())?;
let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles).run()?;
let (_node, handle) = SfzNode::new(loaded, SfzConfig::default());
assert_eq!(handle.readings.sounding.get(), 0);
# Ok::<(), Box<dyn std::error::Error>>(())
```
