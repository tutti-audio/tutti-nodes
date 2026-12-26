# tutti-nodes-soundfont

A SoundFont instrument for the tutti graph: the notes of an event input played by the regions of
a [SoundFont 2](https://github.com/tutti-audio/tutti-soundfont) bank. "SoundFont" is a trademark
registered to E-mu Systems, Inc.

| Item | What it is |
|---|---|
| `soundfont_instrument` | The node: `tutti-nodes-instrument`'s `Instrument` over a patch and voice of a bank, in stereo with its reverb and chorus sends and Master Volume and Balance, answering a tuning dump request on an event output. |
| `SoundFontPatch`, `preset` | Which regions a note starts, by General MIDI 2's program and bank rule. |
| `SoundFontVoice` | A region as an `InstrumentVoice`: the bank's modulators are the channel's laws, with what Controller Destination Setting routes added. |
| `SoundFontHandle` | What the app keeps: the level, the counts, and `set`, which gives a playing instrument another bank: new notes sound it, sounding ones keep theirs. |
| `SoundFontFeeder` | What reads a streamed bank's samples from its file while notes play. |

The notes, pedals, polyphony, stealing, bend and tuning are `tutti-voice-allocation`'s, and
the sound is `tutti-soundfont`'s. The effects are the graph's nodes, wired after the send
outputs.

## Loading

A bank is made off the audio thread, by `tutti_soundfont::BankLoader` from bytes the app has read, and
is then shared by every instrument that plays it.

## Streaming

A bank loaded with `tutti_soundfont::BankLoader::streamed` keeps in memory the start of every sample and what its loops
need to sound at once; the rest a node reads from the file while the notes play. The app runs the node's feeder
(`SoundFontHandle::feeder`) off the audio thread:

```
use std::io::Cursor;
use std::sync::Arc;
use tutti_nodes_soundfont::{StreamSettings, VoiceFilled, soundfont_instrument};
use tutti_soundfont::BankLoader;
use tutti_voice_allocation::VoiceConfig;

fn instrument(file: Arc<[u8]>) -> Result<(), Box<dyn std::error::Error>> {
    // Each call opens the file again.
    let open = move || Ok(Cursor::new(Arc::clone(&file)));
    let bank = Arc::new(BankLoader::streamed(open, StreamSettings::default()).run()?);
    let (_instrument, mut handle) = soundfont_instrument(VoiceConfig::default(), bank);
    let mut feeder = handle.feeder().expect("the first call");
    // On a thread of the app's: a step reads one page at most.
    while matches!(feeder.fill()?, VoiceFilled::Read { .. }) {}
    Ok(())
}
```

- With no late page the output is bit for bit that of the bank loaded whole.
- A page that is not there in time fades its voice to silence over 64 frames and back once it is, the voice keeping
  its time; `InstrumentReadings::missing` counts the frames. With no feeder run, notes sound what is in memory and
  then silence.
- A file that fails silences only the voices that read it past memory; `SoundFontFeeder::faults` names the sample.
- A node prepared `Offline` reads for itself as it renders, so a bounce needs no feeder and is never late.
- A compressed (SF3) bank is loaded whole.

## Another bank

`SoundFontHandle::set` gives a playing instrument another bank. New notes sound it from the start of a
block, a note that sounds keeps the one it started with, and the channels keep their program,
controllers, pedals and tuning.

**Call `SoundFontHandle::collect` regularly**, where the app calls `Graph::reclaim`. The node takes one
table of banks at a time, so a bank set before it has run since the last set waits,
and only `collect` or another `set` installs it: an app that does neither leaves it waiting,
and the node goes on with the bank before. `collect` also lets go of the banks no note sounds
any more, which otherwise stay in memory, however many are set. The
newest bank wins, and `applied` says when the node has taken it.


The `sf3` feature, off by default, decodes the Ogg Vorbis samples of a version 3 (SF3) bank when
the bank is made; a sample that cannot be decoded is listed by `Bank::unusable_samples`, and a
preset that uses it has no region for it. Without the feature a compressed sample is refused
(`BankError::CompressedSample`).

```
use std::sync::Arc;
use tutti_nodes_soundfont::soundfont_instrument;
use tutti_soundfont::{BankLoader, LoadError};
use tutti_voice_allocation::VoiceConfig;

fn instrument(file: Vec<u8>) -> Result<(), LoadError> {
    let bank = Arc::new(BankLoader::new(file).run()?);
    let (_instrument, mut handle) = soundfont_instrument(VoiceConfig::default(), bank);
    // Where the app calls `Graph::reclaim`.
    handle.collect();
    Ok(())
}
```
