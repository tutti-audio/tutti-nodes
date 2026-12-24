# tutti-nodes-soundfont

A SoundFont instrument for the tutti graph: the notes of an event input played by the regions of
a [SoundFont 2](https://github.com/tutti-audio/tutti-soundfont) bank. "SoundFont" is a trademark
registered to E-mu Systems, Inc.

| Item | What it is |
|---|---|
| `soundfont_instrument` | The node: `tutti-nodes-instrument`'s `Instrument` over a patch and voice of one bank, in stereo with its reverb and chorus sends and Master Volume, answering a tuning dump request on an event output. |
| `SoundFontPatch`, `preset` | Which regions a note starts, by General MIDI 2's program and bank rule. |
| `SoundFontVoice` | A region as an `InstrumentVoice`: the bank's modulators are the channel's laws, with what Controller Destination Setting routes added. |
| `LoadBank` | The bytes of a file, made a bank when the app runs it. |

The notes, pedals, polyphony, stealing, bend and tuning are `tutti-voice-allocation`'s, and
the sound is `tutti-soundfont`'s. The effects are the graph's nodes, wired after the send
outputs.

## Loading

A bank is made off the audio thread, from bytes the app has read, and is then shared by every
instrument that plays it. An
instrument plays the bank it was made with: another bank is another node.

The `sf3` feature, off by default, decodes the Ogg Vorbis samples of a version 3 (SF3) bank when
the bank is made; a sample that cannot be decoded is listed by `Bank::unusable_samples`, and a
preset that uses it has no region for it. Without the feature a compressed sample is refused
(`BankError::CompressedSample`).

```
use tutti_nodes_soundfont::{LoadBank, LoadError, soundfont_instrument};
use tutti_voice_allocation::VoiceConfig;

fn instrument(file: Vec<u8>) -> Result<(), LoadError> {
    let bank = LoadBank::new(file).run()?;
    let (_instrument, _controls) = soundfont_instrument(VoiceConfig::default(), bank);
    Ok(())
}
```
