# tutti-nodes-sfz

An SFZ instrument for the tutti graph: the notes of an event input played by the regions of an
[SFZ](https://sfzformat.com) file.

| Item | What it is |
|---|---|
| `SfzNode`, `SfzConfig` | The node: an event input's notes on voices of [`tutti-sfz`](https://github.com/tutti-audio/tutti-sfz), in stereo. |
| `CUT_FADE` | The frames over which a voice silenced at once fades. |
| `SfzHandle` | What the app keeps of a node: what it plays and what it has done. |
| `LoadSfz`, `LoadedSfz` | An instrument's text and its samples, made ready when the app runs it. |

Which regions a note starts, releases and turns off, and how a region sounds, are
`tutti-sfz`'s, whose documentation states how the format is read. The node keeps each channel's
controllers and the voices.

## Loading

An instrument is loaded off the audio thread, from text the app has parsed with
`tutti-sfz-file`, and is then shared by every node that plays it. The sample formats are
features, `decode-wav`, `decode-aiff`, `decode-flac`, `decode-vorbis` and `decode-mp3`, none on
by default: a region whose sample cannot be decoded is left out and listed by `Bank::skipped`.

```
use std::borrow::Cow;
use tutti_nodes_sfz::{LoadSfz, SfzConfig, SfzNode};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};

/// Where the sample files are: here nowhere, the instrument being of a generator.
struct NoFiles;

impl SampleSource for NoFiles {
    type Error = std::io::Error;

    fn sample(&mut self, _: &Text) -> Result<Cow<'_, [u8]>, Self::Error> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

let text = b"<region> sample=*sine ampeg_release=0.1";
let sfz = tutti_sfz_file::parse(text, &mut NoIncludes, &Limits::default())?;
let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles).run()?;
let (_node, handle) = SfzNode::new(loaded, SfzConfig::default());
assert_eq!(handle.sounding(), 0);
# Ok::<(), Box<dyn std::error::Error>>(())
```
