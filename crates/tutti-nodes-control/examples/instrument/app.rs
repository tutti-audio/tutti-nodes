//! The instrument and the program that plays it.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Graph, Io, Node, NodeKey, PrepareContext,
    PrepareError, Processor, Samples,
};
use tutti_music::MeterMap;
use tutti_nodes_control::{PlaceReader, PlaceSource, TransportPublisher};
use tutti_tempo::TempoMap;
use tutti_timeline::Transport;
use tutti_units::{Bpm, Frame, SampleRate};

/// The most notes that ring at once.
const MAX_RINGING_NOTES: usize = 4;

/// A recorded sound.
type RecordedSound = Vec<f32>;

/// Starts a note of its sound each time `strike_count` goes up.
struct Instrument {
    sounds: PlaceSource<RecordedSound>,
    strike_count: Arc<AtomicU32>,
}

/// One ringing note: which sound it plays, and how far it has played it. It keeps the sound's
/// place, never the sound.
#[derive(Clone, Copy)]
struct RingingNote {
    sound_place: usize,
    played_frames: usize,
}

struct InstrumentProcessor {
    sounds: PlaceReader<RecordedSound>,
    strike_count: Arc<AtomicU32>,
    seen_strike_count: u32,
    voices: [Option<RingingNote>; MAX_RINGING_NOTES],
    output: AudioOutput,
}

impl Node<f32> for Instrument {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let voices = NonZeroUsize::new(MAX_RINGING_NOTES).expect("more than none");
        let sounds = self
            .sounds
            .reader(cx, voices)
            .map_err(PrepareError::failed)?;
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        let processor = InstrumentProcessor {
            sounds,
            strike_count: Arc::clone(&self.strike_count),
            seen_strike_count: self.strike_count.load(Ordering::Acquire),
            voices: [None; MAX_RINGING_NOTES],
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
        let strikes = self.strike_count.load(Ordering::Acquire);
        let has_new_strike = strikes != self.seen_strike_count;
        self.seen_strike_count = strikes;
        let mut output = io.audio_output(self.output);
        let frames = output.plane_mut(0);
        frames.fill(0.0);
        let voices = &mut self.voices;
        self.sounds.read(first, |table| {
            // A note that starts now plays the newest sound.
            if has_new_strike && let Some(voice) = voices.iter_mut().find(|voice| voice.is_none()) {
                *voice = Some(RingingNote {
                    sound_place: table.current(),
                    played_frames: 0,
                });
            }
            for voice_slot in voices.iter_mut() {
                let Some(voice) = voice_slot else {
                    continue;
                };
                // A note that started earlier plays the sound it started with.
                let sound = table.get(voice.sound_place).map_or(&[][..], |sound| sound);
                let unplayed = sound.get(voice.played_frames..).unwrap_or_default();
                for (frame, sample) in frames.iter_mut().zip(unplayed) {
                    *frame += sample;
                }
                voice.played_frames += frames.len();
                if voice.played_frames >= sound.len() {
                    *voice_slot = None;
                }
            }
        });
        // Every ringing note, on every block: a sound no note rings on may be dropped.
        let places = self.voices.iter().flatten().map(|voice| voice.sound_place);
        self.sounds.report_sounding_places(places);
    }
}

pub(crate) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().workers(0).build()?;
    let (mut graph, mut renderer, work_queue) = (parts.graph, parts.renderer, parts.work_queue);

    // A constant level each, so that the output says which sounds are ringing.
    let piano: Arc<RecordedSound> = Arc::new(vec![0.25; 256]);
    let organ: Arc<RecordedSound> = Arc::new(vec![0.5; 256]);
    let (sounds, replacer) = PlaceSource::new(Arc::clone(&piano));
    let strikes = Arc::new(AtomicU32::new(0));

    let key = NodeKey::new(1);
    let node = Instrument {
        sounds,
        strike_count: Arc::clone(&strikes),
    };
    graph.add(key, node)?;
    let speaker = NodeKey::new(2);
    graph.add_output(speaker, ChannelMap::MONO)?;
    graph.connect_audio(key, speaker)?;

    // Each change of the graph is committed through the transport, which then knows how late the
    // graph is. This instrument adds no latency.
    let tempo = TempoMap::constant(Bpm::new(120.0).ok_or("not a tempo")?);
    let block = Samples::new(64);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut transport = TransportPublisher::new(start);
    // The latency of the graph as edited: `output_latency` still says that of the last commit.
    let latency = graph.topology().timing().alignment().get();
    transport.change_latency(latency, || Frame::ZERO, || graph.commit())?;

    // An app does the background work on threads of its own, with `work_queue.run`. Here it is done
    // between blocks, so that the program does the same every time.
    let mut render_block = || {
        work_queue.run_for(Duration::from_millis(1), |failure| {
            eprintln!("{}", failure.error())
        });
        let mut level = 0.0;
        renderer.render(block, |_, _, planes| level = planes.plane(0)[0]);
        level
    };
    let strike_note = || strikes.fetch_add(1, Ordering::Release);

    strike_note();
    assert_eq!(render_block(), 0.25, "a note of the piano");

    let number = replacer.set(Arc::clone(&organ));
    assert_eq!(render_block(), 0.25, "it rings on");
    assert!(replacer.running().generation.has_reached(number));
    strike_note();
    assert_eq!(render_block(), 0.75, "beside a note of the organ");

    // The piano's note ends after four blocks. Then the work drops the sound, though the program
    // did nothing for it.
    for _ in 0..8 {
        render_block();
    }
    // Waiting out the queue's shortest pause between two steps.
    std::thread::sleep(Duration::from_millis(20));
    render_block();
    graph.reclaim();
    assert_eq!(Arc::strong_count(&piano), 1, "only the program has it");
    println!("the piano was dropped once its note had ended");
    Ok(())
}
