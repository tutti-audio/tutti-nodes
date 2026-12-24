# tutti-nodes-metronome

A metronome node for the tutti graph, over the click voice of `tutti-dsp-synthesis`.

`Metronome<F>` reads a published transport (`tutti_timeline::Transport`) and writes a mono audio signal with a click that starts on the frame of each beat of the transport's meter: an accent on the first beat of each bar and a normal click on the others. A beat is the meter's, so a bar of 7/8 has seven clicks an eighth apart. A change of tempo or meter, a loop wrap and a seek move the clicks with the song. A stopped transport gives no click, and a click sounding when it stops rings to its end. The level is a cell in decibels (`MetronomeControls`) with a control input, and the tones and lengths of the two clicks are the dsp's `ClickControls`.

The node reports idle once the transport has been stopped for the length of a click, and a publication wakes it.

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_metronome::tutti_timeline::Transport;
use tutti_nodes_metronome::{Metronome, Publisher};
use tutti_tempo::TempoMap;
use tutti_units::{Bpm, Db, SampleRate, Samples};

let transport = Publisher::new(Transport::new(
    TempoMap::constant(Bpm::new(120.0).unwrap()),
    Default::default(),
    SampleRate::HZ_48000,
    Samples::new(512),
));
let (mut metronome, controls) = Metronome::<f32>::new(&transport);
controls.level.store(Db::new(-6.0));
let (declaration, _processor) = prepare_alone(&mut metronome, &RenderConfig::default())?;
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```
