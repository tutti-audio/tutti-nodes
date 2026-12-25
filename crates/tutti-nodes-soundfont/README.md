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

The notes, pedals, polyphony, stealing, bend and tuning are `tutti-voice-allocation`'s, and
the sound is `tutti-soundfont`'s. The effects are the graph's nodes, wired after the send
outputs.

## Loading

A bank is made off the audio thread, by `tutti_soundfont::BankLoader` from bytes the app has read, and
is then shared by every instrument that plays it.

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
