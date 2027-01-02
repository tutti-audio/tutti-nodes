//! The node in a graph: a change of latency, a removal, and idling.

use crate::clip_test_setup::*;
use crate::drive::{Built, memory_clip};
use arc_lend::Publisher;
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{Declaration, Io, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_contract::allocates_nothing;
use tutti_units::{Latency, Samples};

const BLOCK: usize = 512;

/// A silent source that declares a latency.
pub(crate) struct Late(pub(crate) Latency);

struct Silent(tutti_graph_node::AudioOutput);

impl Node<f32> for Late {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(self.0);
        Ok((declaration, Box::new(Silent(out))))
    }
}

impl Processor<f32> for Silent {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }
}

/// A graph with a clip of a mono ramp on beat 0 wired to its output, the transport playing.
struct Playing {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<tutti_graph_node::AudioInput>,
    /// The clip's output, for a test that wires it elsewhere.
    #[cfg(feature = "fft")]
    clip: tutti_graph_node::AudioOutput,
    out: Vec<f64>,
}

const CLIP: NodeKey = NodeKey::new(1);

impl Playing {
    fn new() -> Self {
        let transport = Publisher::new(playing(0, 0.0));
        let (node, handle) = memory_clip(ChannelMap::MONO, &transport, Built::Direct);
        handle.set(ramp_clip(0.0)).unwrap();
        Self::over(node)
    }

    /// `node` as the clip of the graph, wired to its output.
    fn over(node: impl Node<f32> + 'static) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
            .workers(0)
            .build()
            .unwrap();
        let (mut graph, renderer) = (parts.graph, parts.renderer);
        let [out] = graph
            .add(CLIP, node)
            .map_err(|error| error.to_string())
            .unwrap()
            .audio_outputs()
            .indices()
            .unwrap();
        let speaker = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
        graph
            .connect(Wire::audio(Port::new(CLIP, out), speaker))
            .unwrap();
        graph.commit().unwrap();
        Self {
            graph,
            renderer,
            speaker,
            #[cfg(feature = "fft")]
            clip: out,
            out: Vec::new(),
        }
    }

    /// Blocks of `piece` frames, the last shorter, from frame `frames` up to frame `to`.
    #[cfg(feature = "fft")]
    fn render_to(&mut self, frames: &mut usize, to: usize, piece: usize) {
        while *frames < to {
            let len = piece.min(to - *frames);
            let out = &mut self.out;
            self.renderer.render(Samples::new(len), |_, _, planes| {
                out.extend(planes.plane(0).iter().map(|&x| f64::from(x)));
            });
            *frames += len;
        }
    }

    fn render(&mut self, blocks: usize) {
        let out = &mut self.out;
        for _ in 0..blocks {
            out.reserve(BLOCK);
            let renderer = &mut self.renderer;
            allocates_nothing(|| {
                renderer.render(Samples::new(BLOCK), |_, _, planes| {
                    out.extend(planes.plane(0).iter().map(|&x| f64::from(x)));
                });
            });
        }
    }
}

/// A latent node committed beside a playing clip moves its output frame by 100: the clip
/// crossfades from what it had composed to what the new frames read, which the graph delays by
/// the same 100.
#[test]
fn a_latent_node_committed_beside_a_clip_is_spliced() {
    let mut playing = Playing::new();
    playing.render(2);
    let latency = 100;
    let late = NodeKey::new(2);
    let [out] = playing
        .graph
        .add(late, Late(Latency::new(Samples::new(latency)).unwrap()))
        .map_err(|error| error.to_string())
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    playing
        .graph
        .connect(Wire::audio(Port::new(late, out), playing.speaker))
        .unwrap();
    playing.graph.commit().unwrap();
    playing.render(2);
    let at = 2 * BLOCK;
    check(&playing.out, 0..at, |n| ramp(n, 0));
    // Its frames come out `latency` later than the block that made them.
    check(&playing.out, at + latency..at + latency + 200, |n| {
        let k = n - at - latency;
        mix(ramp(at + k, 0), ramp(at + latency + k, 0), k)
    });
}

#[test]
fn a_clip_removed_from_a_graph_fades() {
    let mut playing = Playing::new();
    playing.render(2);
    playing.graph.remove(CLIP).unwrap();
    playing.graph.commit().unwrap();
    playing.render(2);
    let at = 2 * BLOCK;
    check(&playing.out, at..at + 2 * BLOCK, |n| {
        tail(ramp(n, 0), n - at)
    });
}

/// Playing inside its window it never reports idle; stopped, it does once the fade is done, and a
/// skipped node wakes for the next transport.
#[test]
fn a_stopped_clip_idles_and_wakes_for_a_play() {
    let mut setup = ClipTestSetup::mono(playing(0, 1.0), ramp_clip(1.0));
    setup.to(200);
    assert!(!setup.node.has_reported_idle());
    setup.node.honour_idle(true);
    setup.stop_on(1.0);
    setup.block(64);
    assert!(setup.node.has_reported_idle());
    setup.block(64);
    assert!(setup.node.is_skipped());
    setup.roll_at(1.0);
    let at = setup.frame();
    setup.block(64);
    assert!(!setup.node.is_skipped());
    check(setup.mono_out(), at..at + 64, |n| ramp(n - at, 0));
}

#[cfg(feature = "fft")]
mod stretched {
    use super::*;
    use crate::drive::{ClipHandle, ClipValue};
    use tutti_nodes_clip::VocoderSettings;
    use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
    use tutti_timeline::{At, Command, Machine};
    use tutti_units::{Beat, Frame};
    use tutti_units::{Mix, Semitones};

    /// The frame the clip starts on: beat 0.25.
    const START: usize = BEAT / 4;

    /// A tone of 750 Hz, a period of 64 frames.
    fn tone(n: usize) -> f64 {
        0.5 * (n as f64 * std::f64::consts::TAU / 64.0).sin()
    }

    /// The tone under noise: it repeats nowhere, so a frame out of place is seen.
    fn rough(n: usize) -> f64 {
        let mixed = (n as u32 ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
        tone(n) + 0.25 * (f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5)
    }

    /// A graph with a stretched clip of `signal` from [`START`], at speed 1.
    fn stretched(signal: fn(usize) -> f64) -> (Playing, ClipHandle) {
        let transport = Publisher::new(playing(0, 0.0));
        let (node, handle) = memory_clip(
            ChannelMap::MONO,
            &transport,
            Built::Kept(VocoderSettings::new()),
        );
        let value = clip(
            tutti_nodes_clip::ClipAudio::Float(audio(60_000, 1, |n, _| signal(n) as f32)),
            0.25,
        );
        handle.set(value).unwrap();
        (Playing::over(node), handle)
    }

    #[track_caller]
    fn is_on_time(signal: fn(usize) -> f64, out: &[f64], frames: std::ops::Range<usize>) {
        for n in frames {
            let want = signal(n - START);
            assert!(
                (out[n] - want).abs() < 2e-3,
                "frame {n}: {} where {want} is expected",
                out[n]
            );
        }
    }

    /// The largest step between two frames of `out`.
    fn largest_step(out: &[f64]) -> f64 {
        out.windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f64::max)
    }

    /// A clip moved on while it sounds is silent until it starts again: it must not sleep before
    /// its vocoder is primed for there, however the frames are asked for.
    #[test]
    fn a_clip_moved_on_is_primed_for_before_it_sleeps() {
        let run = |piece: usize| {
            let (mut playing, handle) = stretched(rough);
            let take = tutti_nodes_clip::ClipAudio::Float(audio(60_000, 1, |n, _| rough(n) as f32));
            let mut frames = 0;
            let mut render = |playing: &mut Playing, to: usize, piece: usize| {
                while frames < to {
                    let len = piece.min(to - frames);
                    let out = &mut playing.out;
                    playing.renderer.render(Samples::new(len), |_, _, planes| {
                        out.extend(planes.plane(0).iter().map(|&x| f64::from(x)));
                    });
                    frames += len;
                }
            };
            handle.set(clip(take.clone(), 0.0)).unwrap();
            render(&mut playing, 5_120, 64);
            handle.set(clip(take, 1.0)).unwrap();
            render(&mut playing, 50_000, piece);
            (playing.out, handle.readings.unprepared_starts.get().lost)
        };
        let (out, lost) = run(64);
        for piece in [1, 7, 31, 100, 480, 512] {
            let (by_pieces, lost_by_pieces) = run(piece);
            assert_eq!(lost_by_pieces, lost, "blocks of {piece}");
            assert!(by_pieces == out, "blocks of {piece}");
        }
    }

    /// A seek told too late to be primed for, to just before a loop's end: it is filled at unit
    /// step, and primed for a takeover only once the wrap is past, from the same frame on however
    /// the frames are asked for.
    #[test]
    fn a_fill_takes_over_on_the_same_frame_by_any_block() {
        let run = |due: u64, piece: usize| {
            let transport = Publisher::new(looped(playing(0, 0.0), 1.0, 1.4));
            let built = Built::Kept(VocoderSettings::new());
            let (node, handle) = memory_clip(ChannelMap::MONO, &transport, built);
            let take = tutti_nodes_clip::ClipAudio::Float(audio(60_000, 1, |n, _| rough(n) as f32));
            handle.set(clip(take, 0.0)).unwrap();
            let mut machine = Machine::new((*transport.current()).clone());
            let mut playing = Playing::over(node);
            let mut frames = 0;
            let told = due - 2_000;
            playing.render_to(&mut frames, told as usize, piece);
            // 774 frames before the loop's end.
            let command = Command::Seek {
                to: Beat::new(1.4 - 774.0 / BEAT as f64),
                at: At::Frame(Frame::new(due)),
            };
            give(&mut machine, &transport, command, Frame::new(told));
            playing.render_to(&mut frames, 25_000, piece);
            (playing.out, handle.readings.unprepared_starts.get().lost)
        };
        for due in (13_700..13_764).step_by(7) {
            let (out, lost) = run(due, 64);
            for piece in [1, 16, 100, 257, 512] {
                let (by_pieces, lost_by_pieces) = run(due, piece);
                assert_eq!(lost_by_pieces, lost, "blocks of {piece}");
                assert!(by_pieces == out, "seek on {due}, blocks of {piece}");
            }
        }
    }

    /// A shifter after the clip declares its latency and the graph has the clip render ahead of
    /// it, so what comes out of the chain is on the frames of the clip's map.
    #[test]
    fn a_stretched_clip_into_a_pitch_shifter_is_on_time() {
        let (mut playing, _handle) = stretched(rough);
        // A block, silent before the clip starts, to take the first commit.
        playing.render(1);
        let (shifter, _controls) = PitchShifter::<f32>::new(
            ChannelMap::MONO,
            WindowLength::new(Samples::new(2_048)).unwrap(),
            HopSize::new(Samples::new(512)).unwrap(),
            Semitones::new(0.0),
            Mix::WET,
        )
        .unwrap();
        let key = NodeKey::new(2);
        let added = playing
            .graph
            .add(key, shifter)
            .map_err(|error| error.to_string())
            .unwrap();
        // The signal, then the two controls.
        let [input, _, _] = added.audio_inputs().indices().unwrap();
        let [out] = added.audio_outputs().indices().unwrap();
        let clip_out = Port::new(CLIP, playing.clip);
        playing
            .graph
            .disconnect(Wire::audio(clip_out, playing.speaker))
            .unwrap();
        playing
            .graph
            .connect(Wire::audio(clip_out, Port::new(key, input)))
            .unwrap();
        playing
            .graph
            .connect(Wire::audio(Port::new(key, out), playing.speaker))
            .unwrap();
        playing.graph.commit().unwrap();
        playing.render(40);
        // Past the shifter's own start-up on a tone that begins.
        is_on_time(rough, &playing.out, START + 2_048..40 * BLOCK);
    }

    /// A clip that is silent reports no idle while it primes for a queued seek into it: the
    /// graph goes on calling it, and it takes the seek with no unit-step fill.
    #[test]
    fn a_silent_stretched_clip_primes_for_a_queued_seek() {
        let transport = Publisher::new(playing(0, 0.0));
        let (node, handle) = memory_clip(
            ChannelMap::MONO,
            &transport,
            Built::Kept(VocoderSettings::new()),
        );
        let audio = tutti_nodes_clip::ClipAudio::Float(audio(60_000, 1, |n, _| rough(n) as f32));
        let layout = tutti_dsp_sample::SampleLayout::new(audio.frames()).unwrap();
        handle
            .set(ClipValue::new(audio, layout, Beat::new(10.0)))
            .unwrap();
        let mut graph = Playing::over(node);
        graph.render(4);
        let at = 40 * BLOCK;
        let mut machine = Machine::new((*transport.current()).clone());
        let seek = Command::Seek {
            to: Beat::new(10.0),
            at: At::Frame(Frame::new(at as u64)),
        };
        give(&mut machine, &transport, seek, Frame::new(4 * BLOCK as u64));
        graph.render(36);
        apply_due(&mut machine, &transport, Frame::new(at as u64));
        graph.render(8);
        assert_eq!(handle.readings.unprepared_starts.get().lost, 0);
        for (k, &got) in graph.out[at + 64..at + 8 * BLOCK].iter().enumerate() {
            assert!((got - rough(64 + k)).abs() < 2e-3, "frame {}", at + 64 + k);
        }
    }

    /// A change of the graph's latency moves the output frames under a playing clip: it is
    /// joined with no step, and is then on its map at the new frames.
    #[test]
    fn a_latency_change_beside_a_stretched_clip_is_joined() {
        for latency in [100, 4_100] {
            let (mut playing, _handle) = stretched(tone);
            playing.render(16);
            let late = NodeKey::new(2);
            let [out] = playing
                .graph
                .add(late, Late(Latency::new(Samples::new(latency)).unwrap()))
                .map_err(|error| error.to_string())
                .unwrap()
                .audio_outputs()
                .indices()
                .unwrap();
            playing
                .graph
                .connect(Wire::audio(Port::new(late, out), playing.speaker))
                .unwrap();
            playing.graph.commit().unwrap();
            playing.render(30);
            let at = 16 * BLOCK;
            is_on_time(tone, &playing.out, START + 64..at - 1);
            is_on_time(tone, &playing.out, at + latency + 1_024..46 * BLOCK);
            // From where the graph's compensation of the clip's path has filled.
            let step = largest_step(&playing.out[at + latency..]);
            assert!(step < 0.075, "{latency}: {step}");
        }
    }
}
