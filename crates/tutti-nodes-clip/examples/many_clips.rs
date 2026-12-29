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
//!   [`CLIP_FADE`] frames past the last output frame it played the clip at, and the removal lands
//!   in a block after that. One that landed sooner would ramp what is left of the fade to silence
//!   over its block.
//!
//! The graph here renders offline, where each clip reads for itself inside its block, which is
//! what makes a render the same every time. An app with a device renders in real time, serves the
//! graph's [`WorkQueue`](tutti_graph::WorkQueue) on threads of its own for the reading, and runs
//! `manage` on the thread that owns the graph.
//!
//! `cargo run --release -p tutti-nodes-clip --example many_clips`

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::error::Error;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap, MaxBlock};
use tutti_graph::{Generation, Graph, NodeKey, Renderer};
use tutti_graph_node::RenderMode;
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{CLIP_FADE, Clip, ClipConfig, ClipControls, ClipSound, TransportPublisher};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Locate, LoopRegion, StopMode, Transport};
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

/// A clip is in the graph from this long before it sounds, at the latest: its lookahead,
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
    controls: ClipControls,
    /// The output frame after the last one it was played at.
    played_until: usize,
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
    /// The sound every clip plays, standing for a file, which each clip opens for itself.
    sound: ClipSound,
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: NodeKey,
    transport: TransportPublisher,
    /// Each command sent, with the frame it was sent at.
    commands: Vec<(usize, Command)>,
    /// The output frames rendered, which the app counts: they are the transport's clock.
    now: usize,
    live: BTreeMap<usize, Live>,
    /// The last commit, while the renderer may not have adopted it.
    sent: Option<Generation>,
    intent: Option<Intent>,
    /// The frames the clips taken out of the graph had left silent because pages were not loaded.
    lost: u64,
    /// The seeks that took effect.
    seeks: usize,
}

impl App {
    fn new(clips: Vec<Item>) -> Result<Self, Box<dyn Error>> {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).ok_or("a block")?)
            .mode(RenderMode::Offline)
            .build()?;
        let mut graph = parts.graph;
        let speaker = NodeKey::new(u64::MAX);
        graph.add_output(speaker, ChannelMap::MONO)?;
        let transport = Transport::new(
            TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(BLOCK),
        );
        let audio: Vec<f32> = (0..LENGTH).map(|n| (n as f32 * 0.03).sin()).collect();
        let audio = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &audio));
        let sound = ClipSound::streamed(move || {
            Ok::<_, Infallible>(MemorySource::new(Arc::clone(&audio)))
        })?;
        Ok(Self {
            clips,
            sound,
            graph,
            renderer: parts.renderer,
            speaker,
            transport: TransportPublisher::new(transport),
            commands: Vec::new(),
            now: 0,
            live: BTreeMap::new(),
            sent: None,
            intent: None,
            lost: 0,
            seeks: 0,
        })
    }

    /// Sends `command` to the transport at the frame the app is on.
    fn send(&mut self, command: Command) -> Result<(), Box<dyn Error>> {
        self.commands.push((self.now, command.clone()));
        self.transport
            .command(command, Frame::new(self.now as u64))?;
        Ok(())
    }

    /// Ends the commands that are due.
    fn advance(&mut self) {
        let moved = self.transport.transport().locate_id();
        self.transport.advance(Frame::new(self.now as u64));
        // A move has an id of its own; a wrap of the loop is not one.
        self.seeks += usize::from(self.transport.transport().locate_id() != moved);
    }

    /// The stretches of the song playback can reach from here within `ahead` frames: around the
    /// playhead, and from every place it can jump to.
    fn places(&self, behind: usize, ahead: usize) -> Vec<(usize, usize)> {
        let transport = self.transport.transport();
        // What plays from here on, one span for each change that waits: a command due on this
        // frame is in the first.
        let mut spans = transport.spans(Frame::new(self.now as u64)..Frame::new(u64::MAX));
        let playhead = spans.next().map_or(0, |(span, transport)| {
            frame_of(transport.position_at(span.start).beat)
        });
        let mut places = vec![(playhead.saturating_sub(behind), playhead + ahead)];
        let mut jump_to = |frame: usize| places.push((frame, frame + ahead));
        // A wrap cannot wait, so the start of an armed loop is always kept.
        if let Some(region) = transport.loop_region() {
            jump_to(frame_of(region.get().start));
        }
        // So are the places its queued changes take it to.
        for (span, transport) in spans {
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
        let config = ClipConfig::new(beat(item.start))
            .with_length(BeatDuration::new(item.length as f64 / FRAMES_A_BEAT))
            .with_gain(Gain::new(f64::from(item.gain)));
        let (node, controls) = Clip::new(&self.transport, self.sound.clone(), config)?;
        // The key is the clip's place in the list. Inputs are summed in the order of their
        // sources' keys, so which clips came in first does not show in the output.
        let key = NodeKey::new(index as u64);
        self.graph.add(key, node).map_err(|e| e.to_string())?;
        self.graph.connect_audio(key, self.speaker)?;
        Ok(Live {
            controls,
            played_until: 0,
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
                clip.played_until = self.now + BLOCK;
            }
        }
        let due = needed.iter().any(|index| !self.live.contains_key(index));
        if due {
            for &index in &taken {
                if !self.live.contains_key(&index) {
                    let mut clip = self.add(index)?;
                    clip.played_until = self.now + BLOCK;
                    self.live.insert(index, clip);
                }
            }
            // What is no longer played goes with the same commit, once `CLIP_FADE` frames have
            // rendered past the last frame it was played at: a jump on that frame leaves it fading
            // that long. The removal then lands in the next block rendered.
            let gone: Vec<usize> = self
                .live
                .iter()
                .filter(|(index, clip)| {
                    taken.binary_search(index).is_err()
                        && self.now >= clip.played_until + CLIP_FADE.get()
                })
                .map(|(&index, _)| index)
                .collect();
            for index in gone {
                self.graph.remove(NodeKey::new(index as u64))?;
                if let Some(clip) = self.live.remove(&index) {
                    self.lost += clip.controls.losses().not_loaded.get() as u64;
                }
            }
            // It takes the place of a commit the renderer has not taken, and has its edits too.
            self.sent = Some(self.graph.commit()?.generation);
        }
        self.act()
    }

    /// Goes on with what waits for clips, once they are in the graph the renderer runs.
    fn act(&mut self) -> Result<(), Box<dyn Error>> {
        let running = self.sent.is_none_or(|sent| self.graph.is_running(sent));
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
                // The id of the seek that waits.
                let id = self.transport.source().locate_id();
                let now = Frame::new(self.now as u64);
                // The bound is for a source that never delivers; these are all in memory.
                let bound = Some(Samples::new(RATE));
                let locate = Locate::new(id, beat(to), self.live.len(), now, bound);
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
            let ready = clip.controls.is_ready();
            locate.report(place, ready.then(|| self.transport.source().locate_id()))?;
        }
        if locate.poll(Frame::new(self.now as u64)).is_some() {
            self.intent = None;
            self.send(Command::Play { at: At::NextBlock })?;
        }
        Ok(())
    }

    /// Renders one block of `block` frames at the most, which ends early where a command is due.
    fn render(&mut self, block: usize, out: &mut Vec<f32>) {
        let now = self.now as u64;
        let frames = self
            .transport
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

    /// Whether every clip that starts within a clip's lookahead, one second, of a place
    /// playback can be at is in the graph. A render offline cannot show a clip that came too late:
    /// it reads all it needs as it goes.
    fn in_time(&self) -> bool {
        self.overlapping(&self.places(0, RATE))
            .iter()
            .all(|index| self.live.contains_key(index))
    }

    /// The frames that clips left silent because pages were not loaded.
    fn missing(&self) -> u64 {
        self.lost
            + self
                .live
                .values()
                .map(|clip| clip.controls.losses().not_loaded.get() as u64)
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
    /// The commands the script sent, with the frame of each.
    commands: Vec<(usize, Command)>,
    /// The transport at the end.
    transport: Transport,
    /// The seeks that took effect.
    seeks: usize,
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
    let mut late = 0;
    while app.now < OUTPUT {
        let now = app.now;
        script(&mut app, now)?;
        app.advance();
        app.manage()?;
        app.advance();
        app.roll()?;
        app.advance();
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
        transport: app.transport.transport().clone(),
        seeks: app.seeks,
        commands: app.commands,
        late,
    })
}

/// The same commands on the same frames, with every clip of the song in the graph from the
/// start.
fn render_all(commands: &[(usize, Command)], lengths: usize) -> Result<Rendered, Box<dyn Error>> {
    let mut app = App::new(song())?;
    for index in 0..app.clips.len() {
        let clip = app.add(index)?;
        app.live.insert(index, clip);
    }
    app.graph.commit()?;
    let mut out = Vec::new();
    let mut next = commands.iter().peekable();
    while app.now < lengths {
        let mut end = BLOCK;
        while let Some((_, command)) = next.next_if(|(at, _)| *at == app.now) {
            app.advance();
            app.send(command.clone())?;
        }
        if let Some((at, _)) = next.peek() {
            end = end.min(at - app.now);
        }
        app.renderer.render(Samples::new(end), |_, _, planes| {
            out.extend_from_slice(planes.plane(0));
        });
        app.now += end;
    }
    Ok(Rendered {
        missing: app.missing(),
        out,
        most: app.live.len(),
        transport: app.transport.transport().clone(),
        seeks: app.seeks,
        commands: app.commands,
        late: 0,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let near = render_near()?;
    println!(
        "{CLIPS} clips, {} frames rendered, at most {} in the graph, {} frames missing, {} blocks with a clip late, {} seeks, {} at the end",
        near.out.len(),
        near.most,
        near.missing,
        near.late,
        near.seeks,
        if near.transport.loop_region().is_some() {
            "looping"
        } else {
            "not looping"
        },
    );
    let all = render_all(&near.commands, near.out.len())?;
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
        let all = render_all(&near.commands, near.out.len()).expect("a render");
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
        assert_eq!(near.seeks, 2);
        assert!(near.transport.loop_region().is_some());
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
