//! An instrument in small: it plays a recorded sound, and you give it another while notes ring.
//!
//! The node brings its own background work, which lets the new sound in and drops the old one once
//! its last note has ended. The program only calls `set`.
//!
//! ```text
//! cargo run -p tutti-nodes-control --example instrument
//! ```

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port,
    PrepareContext, PrepareError, Processor, Samples, Wire,
};
use tutti_music::MeterMap;
use tutti_nodes_control::{PlaceReader, PlaceSource, TransportPublisher};
use tutti_tempo::TempoMap;
use tutti_timeline::Transport;
use tutti_units::{Bpm, Frame, SampleRate};

/// The most notes that ring at once.
const VOICES: usize = 4;

/// A recorded sound.
type Sound = Vec<f32>;

/// Starts a note of its sound each time `strikes` goes up.
struct Instrument {
    sounds: PlaceSource<Sound>,
    strikes: Arc<AtomicU32>,
}

/// One ringing note: which sound it plays, and how far it has played it. It keeps the sound's
/// place, never the sound.
#[derive(Clone, Copy)]
struct Voice {
    place: usize,
    position: usize,
}

struct InstrumentProcessor {
    sounds: PlaceReader<Sound>,
    strikes: Arc<AtomicU32>,
    struck: u32,
    voices: [Option<Voice>; VOICES],
    output: AudioOutput,
}

impl Node<f32> for Instrument {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let voices = NonZeroUsize::new(VOICES).expect("more than none");
        let sounds = self
            .sounds
            .reader(cx, voices)
            .map_err(PrepareError::failed)?;
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        let processor = InstrumentProcessor {
            sounds,
            strikes: Arc::clone(&self.strikes),
            struck: self.strikes.load(Ordering::Acquire),
            voices: [None; VOICES],
            output,
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Some(Box::new(self.sounds.work()))
    }
}

impl Processor<f32> for InstrumentProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let first = io.output_frame();
        let strikes = self.strikes.load(Ordering::Acquire);
        let is_struck = strikes != self.struck;
        self.struck = strikes;
        let mut output = io.audio_output(self.output);
        let frames = output.plane_mut(0);
        frames.fill(0.0);
        let voices = &mut self.voices;
        self.sounds.read(first, |table| {
            // A note that starts now plays the newest sound.
            if is_struck && let Some(voice) = voices.iter_mut().find(|voice| voice.is_none()) {
                *voice = Some(Voice {
                    place: table.current(),
                    position: 0,
                });
            }
            for slot in voices.iter_mut() {
                let Some(voice) = slot else {
                    continue;
                };
                // A note that started earlier plays the sound it started with.
                let sound = table.get(voice.place).map_or(&[][..], |sound| sound);
                let rest = sound.get(voice.position..).unwrap_or_default();
                for (frame, sample) in frames.iter_mut().zip(rest) {
                    *frame += sample;
                }
                voice.position += frames.len();
                if voice.position >= sound.len() {
                    *slot = None;
                }
            }
        });
        // Every ringing note, on every block: a sound no note rings on may be dropped.
        let places = self.voices.iter().flatten().map(|voice| voice.place);
        self.sounds.report(places);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().workers(0).build()?;
    let (mut graph, mut renderer, work) = (parts.graph, parts.renderer, parts.work);

    // A constant level each, so that the output says which sounds are ringing.
    let piano: Arc<Sound> = Arc::new(vec![0.25; 256]);
    let organ: Arc<Sound> = Arc::new(vec![0.5; 256]);
    let (sounds, replacer) = PlaceSource::new(Arc::clone(&piano));
    let strikes = Arc::new(AtomicU32::new(0));

    let key = NodeKey::new(1);
    let node = Instrument {
        sounds,
        strikes: Arc::clone(&strikes),
    };
    let [out] = graph.add(key, node)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(key, out), speaker))?;

    // Each change of the graph is committed through the transport, which then knows how late the
    // graph is. This instrument adds no latency.
    let tempo = TempoMap::constant(Bpm::new(120.0).ok_or("not a tempo")?);
    let block = Samples::new(64);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut transport = TransportPublisher::new(start);
    // The latency of the graph as edited: `output_latency` still says that of the last commit.
    let latency = graph.topology().timing().alignment().get();
    transport.change_latency(latency, || Frame::ZERO, || graph.commit())?;

    // An app serves the queue on threads of its own, with `work.run`. Here it is served between
    // blocks, so that the program does the same every time.
    let mut play = || {
        work.run_for(Duration::from_millis(1), |_, error| eprintln!("{error}"));
        let mut level = 0.0;
        renderer.render(block, |_, _, planes| level = planes.plane(0)[0]);
        level
    };
    let strike = || strikes.fetch_add(1, Ordering::Release);

    strike();
    assert_eq!(play(), 0.25, "a note of the piano");

    let number = replacer.set(Arc::clone(&organ));
    assert_eq!(play(), 0.25, "it rings on");
    assert!(replacer.running().generation.has_reached(number));
    strike();
    assert_eq!(play(), 0.75, "beside a note of the organ");

    // The piano's note ends after four blocks. Then the work drops the sound, though the program
    // did nothing for it.
    for _ in 0..8 {
        play();
    }
    // Waiting out the queue's shortest pause between two steps.
    std::thread::sleep(Duration::from_millis(20));
    play();
    graph.reclaim();
    assert_eq!(Arc::strong_count(&piano), 1, "only the program has it");
    println!("the piano was dropped once its note had ended");
    Ok(())
}
