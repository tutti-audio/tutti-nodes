//! A song of thousands of clips, of which the graph holds only those the transport can reach soon.
//!
//! A clip is a node. A sleeping one costs little each block, but not nothing, and a commit grows
//! with the graph, so an app with many thousands of clips keeps the list itself and puts in the
//! graph the ones near the playhead. This is that app, on the public API alone: it renders offline
//! a script of a loop, a queued seek and a far seek over 3 000 short clips.
//!
//! What it has to get right:
//!
//! - **Early enough.** A clip is streamed: its pages are read ahead of the playhead by the
//!   capacity's lookahead, so it is in the graph longer before it sounds than that, with room for
//!   the commit to be adopted.
//! - **Every place playback can jump to** has its clips in the graph before the jump: the start of
//!   a loop and the beat of a queued seek, before the transport is told of either.
//! - **A far seek** while rolling adds the clips there first, then stops, seeks, waits with a
//!   [`Locate`] for them to be prepared, and rolls.
//! - **A clip that fades** is left in the graph until its fade has rendered: the app waits
//!   [`CLIP_FADE`] frames past the last output frame it wanted the clip at, and the removal lands
//!   in a block after that. One that landed sooner would ramp what is left of the fade to silence
//!   over its block.
//!
//! An app with a device runs the feeders on a thread of their own, and `manage` on the thread that
//! owns the graph. Offline, one loop does both between blocks: it fills every feeder until it has
//! nothing left to read, which is what makes a render the same every time.
//!
//! `cargo run --release -p tutti-nodes-clip --example many_clips`

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap, MaxBlock};
use tutti_dsp_sample::SampleLayout;
use tutti_graph::{Generation, Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{AudioInput, RenderConfig};
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    CLIP_FADE, ClipFeeder, ClipValue, Filled, Publisher, StreamCapacity, StreamedClip,
    StreamedClipHandle,
};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Locate, LoopRegion, Machine, StopMode, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Gain, SampleRate, Samples};

const RATE: usize = 48_000;
const BLOCK: usize = 512;
/// A block shorter than a clip's fade.
const SHORT: usize = CLIP_FADE.get() / 2;
/// 120 beats a minute, the song's one tempo.
const FRAMES_A_BEAT: f64 = 24_000.0;

/// The clips of the song, their length and the frames from one start to the next: thirty seconds
/// of song with about nine clips sounding at a time.
const CLIPS: usize = 3_000;
const LENGTH: usize = 4_096;
const APART: usize = 480;

/// A clip is in the graph from this long before it sounds, at the latest: the feeder's lookahead,
/// one second in the default capacity, and half a second for the commit that brings it in.
const LEAD: usize = 3 * RATE / 2;
/// The clips that come within this much more are added by the same commit, so that one commit
/// serves half a second of the song.
const SLACK: usize = RATE / 2;
/// A clip is kept this long after the playhead has passed it, so that a short seek back finds it.
const BEHIND: usize = RATE / 2;

/// A clip as the app keeps it, in frames of the song. The list is sorted by `start`.
#[derive(Clone, Copy)]
struct Item {
    start: usize,
    length: usize,
    gain: f32,
}

/// The song: the app's own list.
fn song() -> Vec<Item> {
    (0..CLIPS)
        .map(|i| Item {
            start: i * APART,
            length: LENGTH,
            gain: 0.05 + 0.01 * (i % 7) as f32,
        })
        .collect()
}

/// A clip that is in the graph.
struct Live {
    handle: StreamedClipHandle<f32>,
    feeder: ClipFeeder<f32, MemorySource>,
    /// The output frame after the last one it was wanted at.
    wanted_until: usize,
}

/// What the app was asked to do that waits for its clips.
enum Intent {
    /// A command to send once the clips at `place` are in the graph: a loop to arm, or a seek to
    /// queue.
    Once { place: usize, command: Command },
    /// A seek too far for the clips to be there, with the transport rolling.
    Far { to: usize },
    /// The transport is stopped on the beat of a far seek, waiting for the clips.
    Locating(Locate),
}

fn beat(frame: usize) -> Beat {
    Beat::new(frame as f64 / FRAMES_A_BEAT)
}

fn frame_of(beat: Beat) -> usize {
    (beat.get() * FRAMES_A_BEAT).round().max(0.0) as usize
}

struct App {
    clips: Vec<Item>,
    /// The audio every clip plays, standing for a decoder over a file.
    audio: Arc<AudioBuf<f32>>,
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<AudioInput>,
    machine: Machine,
    transport: Publisher<Transport>,
    /// The output frames rendered, which the app counts: they are the transport's clock.
    now: usize,
    live: BTreeMap<usize, Live>,
    /// The last commit, while the renderer may not have adopted it.
    sent: Option<Generation>,
    /// Whether the graph has edits no commit has taken.
    edited: bool,
    intent: Option<Intent>,
    /// The frames the clips taken out of the graph had left silent for want of pages.
    lost: u64,
}

impl App {
    fn new(clips: Vec<Item>) -> Result<Self, Box<dyn Error>> {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).ok_or("a block")?)
            .build()?;
        let mut graph = parts.graph;
        let speaker = graph.add_output(NodeKey::new(u64::MAX), ChannelMap::MONO)?;
        let transport = Transport::new(
            TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(BLOCK),
        );
        let audio: Vec<f32> = (0..LENGTH).map(|n| (n as f32 * 0.03).sin()).collect();
        Ok(Self {
            clips,
            audio: Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &audio)),
            graph,
            renderer: parts.renderer,
            speaker,
            transport: Publisher::new(transport.clone()),
            machine: Machine::new(transport),
            now: 0,
            live: BTreeMap::new(),
            sent: None,
            edited: false,
            intent: None,
            lost: 0,
        })
    }

    /// Sends `command` to the transport at the frame the app is on, and publishes what it makes
    /// of the transport.
    fn send(&mut self, command: Command) -> Result<(), Box<dyn Error>> {
        let now = Frame::new(self.now as u64);
        if let Some(transport) = self.machine.command(command, now)?.transport {
            self.transport.publish(transport.clone());
        }
        Ok(())
    }

    /// Applies what is due, so that the next block reads it.
    fn advance(&mut self) {
        let now = Frame::new(self.now as u64);
        if let Some(transport) = self.machine.advance(now) {
            self.transport.publish(transport.clone());
        }
    }

    /// The stretches of the song playback can reach from here within `ahead` frames: around the
    /// playhead, and from every place it can jump to.
    fn places(&self, behind: usize, ahead: usize) -> Vec<(usize, usize)> {
        let transport = self.machine.transport();
        let playhead = frame_of(transport.position_at(Frame::new(self.now as u64)).beat);
        let mut places = vec![(playhead.saturating_sub(behind), playhead + ahead)];
        let mut jump_to = |frame: usize| places.push((frame, frame + ahead));
        // A wrap cannot wait, so the start of an armed loop is always kept.
        if let Some(region) = transport.loop_region() {
            jump_to(frame_of(region.get().start));
        }
        // So are the places its queued changes take it to.
        let queued = transport.spans(Frame::new(self.now as u64)..Frame::new(u64::MAX));
        for (span, transport) in queued.skip(1) {
            jump_to(frame_of(transport.position_at(span.start).beat));
        }
        match self.intent {
            Some(Intent::Once { place, .. }) => jump_to(place),
            Some(Intent::Far { to }) => jump_to(to),
            Some(Intent::Locating(_)) | None => {}
        }
        places
    }

    /// The clips that overlap a stretch of `places`, by their place in the list.
    fn overlapping(&self, places: &[(usize, usize)]) -> Vec<usize> {
        // The list is sorted by start, and no clip is longer than `LENGTH`.
        let mut found: Vec<usize> = places
            .iter()
            .flat_map(|&(from, to)| {
                let low = self
                    .clips
                    .partition_point(|clip| clip.start + LENGTH < from);
                let high = self.clips.partition_point(|clip| clip.start < to);
                (low..high).filter(move |&i| self.clips[i].start + self.clips[i].length > from)
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    fn add(&mut self, index: usize) -> Result<Live, Box<dyn Error>> {
        let item = self.clips[index];
        let (node, mut handle, feeder) = StreamedClip::<f32>::new(
            &RenderConfig::default(),
            ChannelMap::MONO,
            &self.transport,
            MemorySource::new(Arc::clone(&self.audio)),
            StreamCapacity::default(),
        )?;
        let layout = SampleLayout::new(Samples::new(LENGTH))?;
        let value = ClipValue::streamed(layout, beat(item.start))
            .with_length(BeatDuration::new(item.length as f64 / FRAMES_A_BEAT))
            .with_gain(Gain::new(f64::from(item.gain)));
        handle.set(value)?;
        // The key is the clip's place in the list. Inputs are summed in the order of their
        // sources' keys, so which clips came in first does not show in the output.
        let key = NodeKey::new(index as u64);
        let declaration = self.graph.add(key, node).map_err(|e| e.to_string())?;
        let [out] = declaration.audio_outputs().indices()?;
        self.graph
            .connect(Wire::audio(Port::new(key, out), self.speaker))?;
        Ok(Live {
            handle,
            feeder,
            wanted_until: 0,
        })
    }

    /// Brings the graph in line with where playback can go, in at most one commit.
    fn manage(&mut self) -> Result<(), Box<dyn Error>> {
        // While a locate waits, the graph stays as it is: it counts its clips.
        if matches!(self.intent, Some(Intent::Locating(_))) {
            return Ok(());
        }
        let needed = self.overlapping(&self.places(BEHIND, LEAD));
        let taken = self.overlapping(&self.places(BEHIND, LEAD + SLACK));
        for index in &taken {
            if let Some(clip) = self.live.get_mut(index) {
                clip.wanted_until = self.now + BLOCK;
            }
        }
        let due = needed.iter().any(|index| !self.live.contains_key(index));
        if due {
            for &index in &taken {
                if !self.live.contains_key(&index) {
                    let mut clip = self.add(index)?;
                    clip.wanted_until = self.now + BLOCK;
                    self.live.insert(index, clip);
                    self.edited = true;
                }
            }
            // What is no longer wanted goes with the same commit, once `CLIP_FADE` frames have
            // rendered past the last frame it was wanted at: a jump on that frame leaves it fading
            // that long. The removal then lands in the next block rendered.
            let gone: Vec<usize> = self
                .live
                .iter()
                .filter(|(index, clip)| {
                    taken.binary_search(index).is_err()
                        && self.now >= clip.wanted_until + CLIP_FADE.get()
                })
                .map(|(&index, _)| index)
                .collect();
            for index in gone {
                self.graph.remove(NodeKey::new(index as u64))?;
                if let Some(clip) = self.live.remove(&index) {
                    self.lost += clip.handle.readings.missing.get().lost;
                }
            }
        }
        // One commit is on its way at a time: the edits wait for the next block if need be.
        if self.edited && self.sent.is_none_or(|sent| self.graph.is_running(sent)) {
            self.sent = Some(self.graph.commit()?);
            self.edited = false;
        }
        self.act()
    }

    /// Goes on with what waits for clips, once they are in the graph the renderer runs.
    fn act(&mut self) -> Result<(), Box<dyn Error>> {
        let running = !self.edited && self.sent.is_none_or(|sent| self.graph.is_running(sent));
        let place = match self.intent {
            Some(Intent::Once { place, .. }) => place,
            Some(Intent::Far { to }) => to,
            _ => return Ok(()),
        };
        let there = self
            .overlapping(&[(place, place + LEAD)])
            .iter()
            .all(|index| self.live.contains_key(index));
        if !(running && there) {
            return Ok(());
        }
        match self.intent.take() {
            Some(Intent::Once { command, .. }) => self.send(command)?,
            Some(Intent::Far { to }) => {
                // What sounds here fades out as the transport stops.
                self.send(Command::Stop {
                    at: At::NextBlock,
                    mode: StopMode::Pause,
                })?;
                self.send(Command::Seek {
                    to: beat(to),
                    at: At::NextBlock,
                })?;
                self.advance();
                let count = self.machine.transport().locates();
                let now = Frame::new(self.now as u64);
                // The bound is for a source that never delivers; these are all in memory.
                let bound = Some(Samples::new(RATE));
                let locate = Locate::new(count, beat(to), self.live.len(), now, bound);
                self.intent = Some(Intent::Locating(locate));
            }
            _ => {}
        }
        Ok(())
    }

    /// Reports each clip to a waiting locate, and rolls when it says to.
    fn roll(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(Intent::Locating(locate)) = &mut self.intent else {
            return Ok(());
        };
        for (place, clip) in self.live.values().enumerate() {
            locate.report(place, clip.handle.prepared())?;
        }
        if locate.poll(Frame::new(self.now as u64)).is_some() {
            self.intent = None;
            self.send(Command::Play { at: At::NextBlock })?;
        }
        Ok(())
    }

    /// Reads what every clip in the graph will need.
    fn feed(&mut self) -> Result<(), Box<dyn Error>> {
        for clip in self.live.values_mut() {
            while matches!(clip.feeder.fill()?, Filled::Read { .. }) {}
        }
        Ok(())
    }

    /// Renders one block of `block` frames at the most, which ends early where a command is due.
    fn render(&mut self, block: usize, out: &mut Vec<f32>) {
        let now = self.now as u64;
        let frames = self
            .machine
            .deadline()
            .map(|due| due.get().saturating_sub(now) as usize)
            .filter(|&frames| frames > 0)
            .map_or(block, |frames| frames.min(block));
        self.renderer.render(Samples::new(frames), |_, _, planes| {
            out.extend_from_slice(planes.plane(0));
        });
        self.now += frames;
        // Frees the clips the renderer has let go of.
        self.graph.reclaim();
    }

    /// Whether every clip that starts within the feeder's lookahead, one second, of a place
    /// playback can be at is in the graph. A render offline cannot show a clip that came too late:
    /// its feeder is given all the time it needs.
    fn in_time(&self) -> bool {
        self.overlapping(&self.places(0, RATE))
            .iter()
            .all(|index| self.live.contains_key(index))
    }

    /// The frames that clips left silent for want of pages.
    fn missing(&self) -> u64 {
        self.lost
            + self
                .live
                .values()
                .map(|clip| clip.handle.readings.missing.get().lost)
                .sum::<u64>()
    }
}

/// What the script asks of the app at a second of output.
fn script(app: &mut App, at: usize) -> Result<(), Box<dyn Error>> {
    let half = RATE / 2;
    // Each falls on the block that first reaches its frame.
    let reaches = |frame: usize| at >= frame && at < frame + BLOCK;
    if reaches(0) {
        app.send(Command::Play { at: At::NextBlock })?;
    } else if reaches(half) {
        // A loop far ahead of the playhead, from 20 s to 24 s of the song.
        let region = LoopRegion::new(beat(20 * RATE), beat(24 * RATE)).ok_or("a loop")?;
        app.intent = Some(Intent::Once {
            place: 20 * RATE,
            command: Command::Loop {
                region: Some(region),
                at: At::NextBlock,
            },
        });
    } else if reaches(2 * half) {
        // A seek into the end of the loop, due at 4 s of the song: queued well ahead.
        app.intent = Some(Intent::Once {
            place: 23 * RATE,
            command: Command::Seek {
                to: beat(23 * RATE),
                at: At::Beat(beat(4 * RATE)),
            },
        });
    } else if reaches(8 * half) {
        // Just as that seek lands, the loop is shortened to 22 s to 24 s. The commit for its
        // start comes while the clips the seek left are still fading: they stay for it.
        let region = LoopRegion::new(beat(22 * RATE), beat(24 * RATE)).ok_or("a loop")?;
        app.intent = Some(Intent::Once {
            place: 22 * RATE,
            command: Command::Loop {
                region: Some(region),
                at: At::NextBlock,
            },
        });
    } else if reaches(12 * half) {
        app.intent = Some(Intent::Far { to: 8 * RATE });
    }
    Ok(())
}

/// The frames of output the script renders.
const OUTPUT: usize = 8 * RATE;

struct Rendered {
    out: Vec<f32>,
    /// The most clips that were in the graph at once.
    most: usize,
    /// The transport of each block the script changed it on, with the block's first frame.
    transports: Vec<(usize, Arc<Transport>)>,
    missing: u64,
    /// The blocks rendered with a clip not yet in the graph that could be needed within the
    /// lookahead.
    late: usize,
}

/// The script, with the graph holding what `manage` keeps in it.
fn render_near() -> Result<Rendered, Box<dyn Error>> {
    let mut app = App::new(song())?;
    let mut out = Vec::new();
    let mut most = 0;
    let mut transports = Vec::new();
    let mut published = app.transport.current();
    let mut late = 0;
    while app.now < OUTPUT {
        let now = app.now;
        script(&mut app, now)?;
        app.advance();
        app.manage()?;
        app.advance();
        app.feed()?;
        app.roll()?;
        app.advance();
        let current = app.transport.current();
        if !Arc::ptr_eq(&current, &published) {
            transports.push((app.now, Arc::clone(&current)));
            published = current;
        }
        most = most.max(app.live.len());
        // An intent's place counts from when its command is sent.
        late += usize::from(app.intent.is_none() && !app.in_time());
        // A device's blocks can be shorter than a fade, as these are where the queued seek
        // lands. A clip taken out then, before `CLIP_FADE` frames are over, would be cut.
        let short = (4 * RATE..4 * RATE + 2 * BLOCK).contains(&app.now);
        app.render(if short { SHORT } else { BLOCK }, &mut out);
    }
    Ok(Rendered {
        missing: app.missing(),
        out,
        most,
        transports,
        late,
    })
}

/// The same blocks of the same transports, with every clip of the song in the graph from the
/// start.
fn render_all(
    transports: &[(usize, Arc<Transport>)],
    lengths: usize,
) -> Result<Rendered, Box<dyn Error>> {
    let mut app = App::new(song())?;
    for index in 0..app.clips.len() {
        let clip = app.add(index)?;
        app.live.insert(index, clip);
    }
    app.graph.commit()?;
    let mut out = Vec::new();
    let mut next = transports.iter().peekable();
    while app.now < lengths {
        let mut end = BLOCK;
        if let Some((_, transport)) = next.next_if(|(at, _)| *at == app.now) {
            app.transport.publish(Transport::clone(transport));
        }
        if let Some((at, _)) = next.peek() {
            end = end.min(at - app.now);
        }
        app.feed()?;
        app.renderer.render(Samples::new(end), |_, _, planes| {
            out.extend_from_slice(planes.plane(0));
        });
        app.now += end;
    }
    Ok(Rendered {
        missing: app.missing(),
        out,
        most: app.live.len(),
        transports: Vec::new(),
        late: 0,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let near = render_near()?;
    println!(
        "{CLIPS} clips, {} frames rendered, at most {} in the graph, {} frames missing, {} blocks with a clip late",
        near.out.len(),
        near.most,
        near.missing,
        near.late,
    );
    let all = render_all(&near.transports, near.out.len())?;
    let same = near
        .out
        .iter()
        .zip(&all.out)
        .filter(|(a, b)| a.to_bits() == b.to_bits());
    println!(
        "{} of them are the bits a graph of all {CLIPS} clips renders",
        same.count()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clips near the playhead render the bits that all of them render, through a loop, a
    /// queued seek and a far one.
    #[test]
    fn the_clips_near_the_playhead_render_what_all_of_them_render() {
        let near = render_near().expect("a render");
        let all = render_all(&near.transports, near.out.len()).expect("a render");
        assert_eq!((near.missing, all.missing), (0, 0));
        assert_eq!(
            near.late, 0,
            "blocks a clip was not in the graph in time for"
        );
        assert!(near.most < CLIPS / 4, "{} clips in the graph", near.most);
        let differs = near
            .out
            .iter()
            .zip(&all.out)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(differs, None, "the first frame that differs");
        assert_eq!(near.out.len(), all.out.len());

        // The script did what it says: two seeks moved the position, the loop wrapped between
        // them, and every half second but the locate's is heard.
        let (_, last) = near.transports.last().expect("a transport");
        assert_eq!(last.locates().get(), 2);
        assert!(last.loop_region().is_some());
        let silent: Vec<usize> = near
            .out
            .chunks(RATE / 2)
            .enumerate()
            .filter(|(_, half)| half.iter().all(|&x| x == 0.0))
            .map(|(at, _)| at)
            .collect();
        assert_eq!(silent, [0usize; 0]);
    }
}
