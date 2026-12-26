//! The checks.

use crate::script::{Instance, Port, Shape, Source, Step, Wiring, fill, standard_script};
use assert_no_alloc::assert_no_alloc;
use std::f64::consts::{PI, TAU};
use std::fmt;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, EventSink, EventSource, OutputFrame, PortIndex, Rate,
    RenderConfig,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// How the rig is driven for one pass over a script.
#[derive(Clone, Copy)]
pub(crate) struct Pass {
    /// Whether an input whose block is exact zeros is marked silent, as the renderer marks an
    /// unwired one.
    pub(crate) flag_silent: bool,
    /// Whether the rig skips the node as the renderer does once it has reported idle.
    honour_idle: bool,
    /// Whether a call is made inside `assert_no_alloc`.
    no_alloc: bool,
}

impl Pass {
    /// Every block is called and no input is marked.
    pub(crate) const UNFLAGGED: Self = Self {
        flag_silent: false,
        honour_idle: false,
        no_alloc: false,
    };
    /// Every block is called, an input of zeros is marked silent.
    pub(crate) const FLAGGED: Self = Self {
        flag_silent: true,
        ..Self::UNFLAGGED
    };
    /// Marked inputs, and the node is skipped while it is idle.
    pub(crate) const HONOURING: Self = Self {
        honour_idle: true,
        ..Self::FLAGGED
    };
}

/// Both ways of presenting an input of zeros: unmarked, and marked silent.
pub(crate) const BOTH: [Pass; 2] = [Pass::UNFLAGGED, Pass::FLAGGED];

/// The rig over the node of `instance`, and the script played through it; `after` sees the rig
/// after each block, with the index of the block and its first frame. Returns what the node was
/// given and how many event outputs it has.
pub(crate) fn through_rig<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    pass: Pass,
    first_frame: u64,
    mut after: impl FnMut(usize, u64, &mut NodeRig<F>, &Wiring),
) -> Driven {
    let mut rig = NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares for the config");
    rig.honour_idle(pass.honour_idle);
    let mut wiring = Wiring::from_declaration(rig.declaration(), shape);
    assert!(
        instance.events.len() <= wiring.events.len(),
        "the case gives events to event input {}, and the node declares {}",
        instance.events.len().saturating_sub(1),
        wiring.events.len(),
    );
    let mut delivered = vec![0; wiring.events.len()];
    let mut frame0 = first_frame;
    for (block, step) in script.iter().enumerate() {
        (instance.tweak)(block);
        let end = frame0 + step.frames as u64;
        let mut start = frame0;
        while start < end {
            // A tweak at a frame inside the block splits it there.
            instance.run_tweaks_due(start);
            let stop = instance.next_tweak_frame(start, end).unwrap_or(end);
            let frames = (stop - start) as usize;
            for (position, (port, is_control)) in wiring.inputs().enumerate() {
                let source = if is_control {
                    step.controls[position - shape.signals]
                } else {
                    instance.sound_of(position, step.signals[position])
                };
                let mut planes = match port {
                    Port::Apart(port) => rig.audio_input_mut(port),
                    Port::InPlace(port) => rig.audio_in_place(port),
                };
                fill(&mut planes, source, position, start, frames);
                let zeros = planes
                    .as_planes()
                    .slice(..frames)
                    .iter()
                    .all(|plane| plane.iter().all(|&x| x == F::ZERO));
                if pass.flag_silent && zeros {
                    match port {
                        Port::Apart(port) => rig.silence_audio_input(port),
                        Port::InPlace(port) => rig.silence_audio_in_place(port),
                    }
                }
            }
            for (position, &port) in wiring.events.iter().enumerate() {
                let slots = match port {
                    Port::Apart(port) => rig.event_input_mut(port),
                    Port::InPlace(port) => rig.event_in_place(port),
                };
                slots.clear();
                let mut block_events = slots.events_mut(Samples::new(frames));
                for event in instance.events_in(position, start, stop) {
                    if block_events.push(event).is_err() {
                        panic!("block {block}: the rig has no room for the events of the call");
                    }
                    delivered[position] += 1;
                }
            }
            let output = OutputFrame::new(
                Frame::new(start),
                Alignment::new(Samples::ZERO),
                Arrival::new(Samples::ZERO),
            );
            let length = Samples::new(frames);
            let ran = flush_denormals::with_no_denormals(|| {
                if pass.no_alloc {
                    assert_no_alloc(|| rig.run(length, output))
                } else {
                    rig.run(length, output)
                }
            });
            ran.unwrap_or_else(|error| panic!("block {block}: the rig refused the call: {error}"));
            if let Some(message) = rig.panic_message() {
                panic!("block {block}: the node panicked: {message}");
            }
            wiring.frames = frames;
            after(block, start, &mut rig, &wiring);
            start = stop;
        }
        frame0 = end;
    }
    Driven {
        delivered,
        event_outputs: if instance.quiet_events {
            0
        } else {
            wiring.event_outputs.len()
        },
    }
}

/// What [`through_rig`] drove.
pub(crate) struct Driven {
    /// The events each event input was given.
    pub(crate) delivered: Vec<usize>,
    /// The event outputs of the node, none when the instance says they are quiet.
    event_outputs: usize,
}

/// Panics unless every event input was given an event: a check of a node with event inputs whose
/// events all fall outside the frames it plays compares nothing of them.
pub(crate) fn assert_events_reach(delivered: &[usize]) {
    if let Some(port) = delivered.iter().position(|&events| events == 0) {
        panic!("event input {port} is given no event in the frames the check plays");
    }
}

/// The bits of every plane of every output of the last block of `rig`. A block the rig skipped,
/// or an output the node marked silent, reads as zeros.
fn plane_bits<F: Float>(rig: &mut NodeRig<F>, wiring: &Wiring) -> Vec<Vec<u64>> {
    wiring
        .all_planes(rig)
        .iter()
        .map(|plane| {
            plane
                .iter()
                .map(|&x| Into::<f64>::into(x).to_bits())
                .collect()
        })
        .collect()
}

/// One event an event output gave: the position of the port among the event outputs, the graph
/// frame and the packet. Two are equal when all three are, the packet word for word.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Emitted {
    port: usize,
    frame: u64,
    event: Ump,
}

impl fmt::Debug for Emitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:08x?} at frame {} of event output {}",
            self.event.words(),
            self.frame,
            self.port
        )
    }
}

/// What a node gave in one block.
struct Given {
    /// The bits of every output sample, the planes of the audio outputs one after the other.
    audio: Vec<u64>,
    /// The events of the event outputs, port by port, each port's in the order it gave them.
    events: Vec<Emitted>,
}

/// The events of the last block of `rig`, which started at graph frame `start`. A block the rig
/// skipped holds none.
fn emitted<F: Float>(rig: &mut NodeRig<F>, wiring: &Wiring, start: u64) -> Vec<Emitted> {
    (0..wiring.event_outputs.len())
        .flat_map(|port| {
            wiring
                .events_at(rig, port)
                .into_iter()
                .map(move |event| Emitted {
                    port,
                    frame: start + event.offset.get() as u64,
                    event: event.value,
                })
        })
        .collect()
}

/// What the last block of `rig`, which started at graph frame `start`, holds.
fn given<F: Float>(rig: &mut NodeRig<F>, wiring: &Wiring, start: u64) -> Given {
    Given {
        audio: plane_bits(rig, wiring).concat(),
        events: emitted(rig, wiring, start),
    }
}

/// The events of `blocks` as one stream, port by port, each port's in the order it gave them.
fn event_stream(blocks: &[Given]) -> Vec<Emitted> {
    let mut stream: Vec<Emitted> = blocks.iter().flat_map(|b| b.events.clone()).collect();
    // A stable sort, so the order of a port's events is the order it gave them.
    stream.sort_by_key(|event| event.port);
    stream
}

/// Panics unless each of the `ports` event outputs is among `events`: a check of an event output
/// that gives nothing compares nothing of it.
fn assert_outputs_emit<'a>(events: impl IntoIterator<Item = &'a Emitted>, ports: usize) {
    let mut seen = vec![false; ports];
    for event in events {
        let Some(seen) = seen.get_mut(event.port) else {
            panic!(
                "event output {} gives an event, and is said to be quiet",
                event.port
            );
        };
        *seen = true;
    }
    if let Some(port) = seen.iter().position(|&seen| !seen) {
        panic!("event output {port} gives no event in the frames the check plays");
    }
}

/// The output of every block of `script`, the blocks skipped and what the rig drove.
fn bits_of<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    pass: Pass,
) -> (Vec<Given>, usize, Driven) {
    let (mut blocks, mut skipped) = (Vec::new(), 0);
    let driven = through_rig(
        instance,
        config,
        shape,
        script,
        pass,
        0,
        |_, start, rig, wiring| {
            skipped += usize::from(rig.is_skipped());
            blocks.push(given(rig, wiring, start));
        },
    );
    (blocks, skipped, driven)
}

/// Panics at the first event where `a` and `b` differ, with `what` naming the pair.
fn assert_same_events(a: &[Emitted], b: &[Emitted], what: &str) {
    let at = (0..a.len().max(b.len())).find(|&at| a.get(at) != b.get(at));
    if let Some(at) = at {
        let say = |event: Option<&Emitted>| {
            event.map_or_else(|| "no event".to_owned(), |event| format!("{event:?}"))
        };
        panic!(
            "{what}: event {at} differs: {} against {}",
            say(a.get(at)),
            say(b.get(at))
        );
    }
}

/// Panics at the first block where `a` and `b` differ, in a sample or in an event, with `what`
/// naming a pair of samples and `events` the pair of streams.
fn assert_same_bits(a: &[Given], b: &[Given], what: impl Fn(f64, f64) -> String, events: &str) {
    for (block, (a, b)) in a.iter().zip(b).enumerate() {
        if let Some(at) = a.audio.iter().zip(&b.audio).position(|(x, y)| x != y) {
            panic!(
                "block {block}, output sample {at}: {}",
                what(f64::from_bits(a.audio[at]), f64::from_bits(b.audio[at])),
            );
        }
        assert_same_events(&a.events, &b.events, &format!("block {block}: {events}"));
    }
}

pub(crate) fn max_block(config: RenderConfig) -> usize {
    config.max_block().get()
}

/// Every sample of every output is written, on every call (R79).
///
/// The rig fills every output with NaN before a call, so with finite inputs a sample the node did
/// not write is not finite. The script has blocks of every length from one frame to the largest,
/// with noise on the signals, with the control inputs silent (marked and not) and with noise on
/// them.
///
/// # Panics
///
/// When an output sample is not finite after a call, or the node panics.
pub fn writes_every_output_sample<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    for control in [Source::Silence, Source::Noise(0.25)] {
        let script = standard_script(max_block(config), control);
        for pass in BOTH {
            let driven = through_rig(
                make(),
                config,
                shape,
                &script,
                pass,
                0,
                |block, _, rig, wiring| {
                    assert!(
                        wiring.has_finite_outputs(rig),
                        "block {block} ({} frames, control {control:?}, marked {}): an output sample was left unwritten or is not finite",
                        script[block].frames,
                        pass.flag_silent,
                    );
                },
            );
            assert_events_reach(&driven.delivered);
        }
    }
}

/// A NaN or an infinity in the input is passed on and nothing of it is kept (R43).
///
/// A block of NaN, then one of infinity, is fed to every signal input; then the same to every
/// control input; each is followed by silence on the signals and silence on the controls. Every
/// output block that starts at least the node's latency and one block after the bad block must be
/// finite.
///
/// # Panics
///
/// When such a block holds a sample that is not finite, or the node panics.
pub fn non_finite_input_does_not_latch<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let block = max_block(config).min(64);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for on_controls in [false, true] {
            if on_controls && shape.controls == 0 || !on_controls && shape.signals == 0 {
                continue;
            }
            let (loud, quiet) = if on_controls {
                (
                    Step::new(block, Source::Noise(0.5), Source::Constant(bad)),
                    Step::new(block, Source::Noise(0.5), Source::Silence),
                )
            } else {
                (
                    Step::new(block, Source::Constant(bad), Source::Silence),
                    Step::new(block, Source::Silence, Source::Silence),
                )
            };
            let latency = latency_of(&mut make, config);
            let mut script = vec![Step::new(block, Source::Noise(0.5), Source::Silence), loud];
            let clear_from = script.len();
            let blocks_for_latency = latency.div_ceil(block) + 2;
            script.extend(std::iter::repeat_n(quiet, blocks_for_latency + 2));
            for pass in BOTH {
                through_rig(
                    make(),
                    config,
                    shape,
                    &script,
                    pass,
                    0,
                    |index, frame0, rig, wiring| {
                        let first_clear =
                            (clear_from * block) as u64 + latency as u64 + block as u64;
                        if frame0 >= first_clear {
                            assert!(
                                wiring.has_finite_outputs(rig),
                                "block {index}: a {bad} on the {} inputs is still in the output, {} frames after it",
                                if on_controls { "control" } else { "signal" },
                                frame0 - (clear_from * block) as u64,
                            );
                        }
                    },
                );
            }
        }
    }
}

/// The ports and latency the node of `instance` declares for `config`, for a case that states
/// them as figures.
///
/// # Panics
///
/// When the node does not prepare.
#[must_use]
pub fn declaration_of<F: Float>(mut instance: Instance<F>, config: RenderConfig) -> Declaration {
    NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares")
        .declaration()
        .clone()
}

/// The latency, in frames, the node of a fresh instance declares.
fn latency_of<F: Float>(make: &mut impl FnMut() -> Instance<F>, config: RenderConfig) -> usize {
    declaration_of(make(), config).latency().get().get()
}

/// An impulse at frame `F` of the first signal input appears first at frame `F` plus the declared
/// latency.
///
/// The precondition is that the node's response to an impulse is not exactly zero at its first
/// frame: a node with an attack or a delay of its own fails it. A single frame of 1.0 is fed at
/// frame 37, in blocks of at most 64 frames; every output sample before the first nonzero one
/// must be exactly zero and the first nonzero one must be at 37 plus the latency.
///
/// # Panics
///
/// When the first response is at another frame, when there is none, or when the node has no
/// signal input.
pub fn impulse_arrives_at_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    assert!(
        shape.signals > 0,
        "the node has no signal input to feed an impulse to"
    );
    const AT: u64 = 37;
    let latency = latency_of(&mut make, config) as u64;
    let block = max_block(config).min(64);
    let blocks = ((AT + latency) as usize).div_ceil(block) + 3;
    let script: Vec<Step> = (0..blocks)
        .map(|_| Step::new(block, Source::Impulse(AT), Source::Silence))
        .collect();
    for pass in BOTH {
        let mut first: Option<u64> = None;
        through_rig(
            make(),
            config,
            shape,
            &script,
            pass,
            0,
            |_, frame0, rig, wiring| {
                if first.is_some() {
                    return;
                }
                first = wiring
                    .all_planes(rig)
                    .iter()
                    .filter_map(|plane| plane.iter().position(|&x| Into::<f64>::into(x) != 0.0))
                    .min()
                    .map(|i| frame0 + i as u64);
            },
        );
        let first =
            first.unwrap_or_else(|| panic!("the impulse at frame {AT} never reached an output"));
        assert_eq!(
            first,
            AT + latency,
            "the first response is at frame {first}, the impulse at {AT} and the declared latency {latency}",
        );
    }
}

/// The tones [`fundamental_group_delay_is_latency`] reads, in hertz: the two ends of the band the
/// delay is read across, and one near the lower end that says which turn of the phase the upper one
/// is in.
const TONES: [f64; 3] = [200.0, 300.0, 2_000.0];

/// The peaks those tones are played at.
const LEVELS: [f64; 3] = [0.01, 0.1, 1.0];

/// How far the group delay may be from the declared latency, in frames. A hysteresis run at eight
/// times the graph's rate reads within 0.0015 frames at these tones: its loop is not quite closed
/// after a tenth of a second. Its readings at the two widths are within 0.000003 frames of each
/// other, because the phase is that of a sum over 4800 samples, so rounding at `f32` (6e-8 of a
/// sample) all but averages out, and one bound serves both.
const GROUP_DELAY_WITHIN: f64 = 0.01;

/// The group delay of the fundamental of a tone, from 200 Hz to 2 kHz, is the declared latency to
/// within a hundredth of a frame, at peaks of 0.01, 0.1 and 1.0.
///
/// This is the measure for an oversampled node over a rate-independent medium, such as magnetic
/// hysteresis, which no impulse reads: the medium keeps a remanence, a constant that never decays,
/// so the centroid [`impulse_is_centred_on_latency`] takes moves with the level and with how long
/// it reads. Under a sine such a medium answers with a fundamental whose gain and phase lag depend
/// on the peak and not on the frequency. The lag cancels in the difference of two phases, and what
/// is left, `-dphase / dfrequency`, is the delay of the filters around the medium. A node that
/// runs such a medium at the graph's own rate is off by what its coarse steps add, and is read by
/// [`impulse_arrives_at_latency`] in its place.
///
/// Each tone is fed to the first signal input for a fifth of a second; the phase is read over the
/// second tenth, a whole number of cycles of each. Every plane of every output is checked. The
/// phase at 300 Hz places the delay to within 240 frames of the declared one, which fixes the turn
/// of the phase at 2 kHz.
///
/// # Panics
///
/// When a plane has no fundamental, or its group delay is further than a hundredth of a frame from
/// the declared latency, or the node has no signal input.
pub fn fundamental_group_delay_is_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    assert!(
        shape.signals > 0,
        "the node has no signal input to feed a tone to"
    );
    let latency = latency_of(&mut make, config);
    let rate = config.sample_rate().get();
    let window = (rate / 10.0) as u64;
    let block = max_block(config);
    let blocks = (2 * window as usize).div_ceil(block);
    for level in LEVELS {
        // The phase of the fundamental of every plane at each tone, with the lag of the declared
        // latency taken out.
        let phases = TONES.map(|hertz| {
            let cycles = hertz / rate;
            let omega = TAU * cycles;
            let tone = Source::Tone {
                amplitude: level,
                cycles,
            };
            let script = vec![Step::new(block, tone, Source::Silence); blocks];
            // The fundamental of every plane, against the sine and the cosine of the tone.
            let mut sums: Vec<(f64, f64)> = Vec::new();
            through_rig(
                make(),
                config,
                shape,
                &script,
                Pass::UNFLAGGED,
                0,
                |_, frame0, rig, wiring| {
                    for (at, plane) in wiring.all_planes(rig).iter().enumerate() {
                        if sums.len() <= at {
                            sums.push((0.0, 0.0));
                        }
                        for (n, &y) in plane.iter().enumerate() {
                            let frame = frame0 + n as u64;
                            if (window..2 * window).contains(&frame) {
                                let (sin, cos) = (omega * frame as f64).sin_cos();
                                sums[at].0 += Into::<f64>::into(y) * sin;
                                sums[at].1 += Into::<f64>::into(y) * cos;
                            }
                        }
                    }
                },
            );
            let phases: Vec<f64> = sums
                .into_iter()
                .enumerate()
                .map(|(plane, (sin, cos))| {
                    let peak = 2.0 * sin.hypot(cos) / window as f64;
                    assert!(
                        peak > level * 1e-3,
                        "the tone of {hertz} Hz at {level} never reached plane {plane} of the outputs"
                    );
                    cos.atan2(sin) + omega * latency as f64
                })
                .collect();
            (omega, phases)
        });
        let [(low, at_low), (near, at_near), (high, at_high)] = phases;
        for (plane, ((at_low, at_near), at_high)) in
            at_low.into_iter().zip(at_near).zip(at_high).enumerate()
        {
            let turned = |phase: f64| (phase + PI).rem_euclid(TAU) - PI;
            // The frames the delay is past the latency: roughly from the near tone, then across
            // the band.
            let rough = -turned(at_near - at_low) / (near - low);
            let past = rough - turned(at_high - at_low + (high - low) * rough) / (high - low);
            let delay = latency as f64 + past;
            assert!(
                past.abs() <= GROUP_DELAY_WITHIN,
                "plane {plane}, peak {level}: a group delay of {delay:.3} frames, and the node declares {latency}",
            );
        }
    }
}

/// How far the centre of a symmetric response may be from the declared latency: half a frame, and a
/// thousandth for the energy of the response beyond the frames that are read.
const HALF_A_FRAME: f64 = 0.5 + 1e-3;

/// The response to an impulse at frame `F` of the first signal input is centred on `F` plus the
/// declared latency, to within half a frame.
///
/// It reads a response that is symmetric about the latency and decays inside the frames read: that
/// of a linear-phase filter, or a pointwise curve of one. A circuit with a state of its own, such
/// as a capacitor, adds its own delay to the centre, and passes only while that is under half a
/// frame. It does not read a node whose output keeps what the impulse left, such as a hysteresis,
/// whose remanence never decays: [`fundamental_group_delay_is_latency`] does.
///
/// [`impulse_arrives_at_latency`] holds for a causal response, whose first frame is the latency. A
/// linear-phase filter (a half-band oversampler, an interpolator) answers before its centre, and
/// the centre of a symmetric response is the delay it has. The centre is the centroid of the
/// energy, `sum(n y(n)^2) / sum(y(n)^2)` over the frames of the response, which is the centre of
/// any response that is symmetric about a frame or a half frame, and a pointwise curve applied to a
/// symmetric response keeps it symmetric. A declared latency is a whole number of frames, so a
/// response whose centre is a half frame later (the mean of two inputs) declares the frame it
/// rounds to: the bound is half a frame.
///
/// A single frame of 1.0 is fed at frame 37 in blocks of at most 64 frames, for long enough for a
/// response that ends as far after its centre as the latency is before it. Every plane of every
/// output is checked.
///
/// # Panics
///
/// When a plane has no energy, or its centroid is further than half a frame from `37 + latency`, or
/// the node has no signal input.
pub fn impulse_is_centred_on_latency<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    centred(make, shape, config, None);
}

/// As [`impulse_is_centred_on_latency`], on the planes of the audio output at `output` (from 0, in
/// the order the node declares them) alone: for a node that splits its input between outputs, one
/// of which holds nothing of an impulse.
///
/// # Panics
///
/// As [`impulse_is_centred_on_latency`], and when the node has no audio output at `output`.
pub fn impulse_on_output_is_centred_on_latency<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    output: usize,
) {
    centred(make, shape, config, Some(output));
}

/// The centre of the response of every plane, or of the planes of the output `only`.
fn centred<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    only: Option<usize>,
) {
    assert!(
        shape.signals > 0,
        "the node has no signal input to feed an impulse to"
    );
    const AT: u64 = 37;
    let latency = latency_of(&mut make, config) as u64;
    let block = max_block(config).min(64);
    let blocks = ((AT + 2 * latency) as usize).div_ceil(block) + 3;
    let script: Vec<Step> = (0..blocks)
        .map(|_| Step::new(block, Source::Impulse(AT), Source::Silence))
        .collect();
    for pass in BOTH {
        // The energy and its first moment of every plane of every output.
        let mut moments: Vec<(f64, f64)> = Vec::new();
        through_rig(
            make(),
            config,
            shape,
            &script,
            pass,
            0,
            |_, frame0, rig, wiring| {
                if let Some(output) = only {
                    assert!(
                        output < wiring.outputs.len(),
                        "the node has no audio output {output}"
                    );
                }
                let planes: Vec<Vec<F>> = (0..wiring.outputs.len())
                    .filter(|&position| only.is_none_or(|output| position == output))
                    .flat_map(|position| wiring.planes(rig, position))
                    .collect();
                for (at, plane) in planes.iter().enumerate() {
                    if moments.len() <= at {
                        moments.push((0.0, 0.0));
                    }
                    for (n, &y) in plane.iter().enumerate() {
                        let energy = Into::<f64>::into(y).powi(2);
                        moments[at].0 += energy;
                        moments[at].1 += energy * (frame0 + n as u64) as f64;
                    }
                }
            },
        );
        let want = (AT + latency) as f64;
        for (plane, (energy, moment)) in moments.into_iter().enumerate() {
            assert!(
                energy > 0.0,
                "the impulse at frame {AT} never reached plane {plane} of the outputs"
            );
            let centre = moment / energy;
            assert!(
                (centre - want).abs() <= HALF_A_FRAME,
                "plane {plane}: the response is centred on frame {centre:.3}, the impulse at {AT} and the declared latency {latency} put it at {want}",
            );
        }
    }
}

/// The events the event outputs of `make`'s node give for `event` at frame 37 of the first event
/// input, in one pass: their graph frames. The audio inputs are silent.
fn frames_of_events<F: Float>(
    make: &mut impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    event: Ump,
    pass: Pass,
    frames: u64,
) -> Vec<u64> {
    let block = max_block(config).min(64);
    let script = vec![
        Step::new(block, Source::Silence, Source::Silence);
        (frames as usize).div_ceil(block) + 3
    ];
    let instance = make().with_events(0, vec![Timed::new(Samples::new(EVENT_AT as usize), event)]);
    let mut heard = Vec::new();
    let driven = through_rig(
        instance,
        config,
        shape,
        &script,
        pass,
        0,
        |_, start, rig, wiring| {
            heard.extend(emitted(rig, wiring, start).iter().map(|given| given.frame));
        },
    );
    assert_events_reach(&driven.delivered);
    assert!(
        !heard.is_empty(),
        "the event at frame {EVENT_AT} gave no event"
    );
    heard
}

/// The frame the event of an event latency check is given at.
const EVENT_AT: u64 = 37;

/// The event form of [`impulse_arrives_at_latency`]: an event at frame 37 of the first event input
/// gives its first event at frame 37 plus the declared latency, on whichever event output.
///
/// The instance `make` builds is given no events of its own on the first event input: the check
/// sets them. The audio inputs are silent, and the blocks are of at most 64 frames.
///
/// # Panics
///
/// When the first event is at another frame, when there is none, or when the node has no event
/// input.
pub fn event_arrives_at_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    event: Ump,
) {
    let latency = latency_of(&mut make, config) as u64;
    for pass in BOTH {
        let heard = frames_of_events(&mut make, shape, config, event, pass, EVENT_AT + latency);
        let first = heard.into_iter().min().unwrap_or(0);
        assert_eq!(
            first,
            EVENT_AT + latency,
            "the first event is at frame {first}, the input's at {EVENT_AT} and the declared latency {latency}",
        );
    }
}

/// The event form of [`impulse_is_centred_on_latency`]: the events an event at frame 37 of the
/// first event input gives are centred on 37 plus the declared latency, to within half a frame,
/// their centre being the mean of their frames. A node that answers on both sides of its latency,
/// as one that spreads a flam round the beat does, has its figure there and not at its first
/// event.
///
/// The instance `make` builds is given no events of its own on the first event input: the check
/// sets them. The audio inputs are silent, and the blocks are of at most 64 frames.
///
/// # Panics
///
/// When the centre is further than half a frame from `37 + latency`, when there is no event, or
/// when the node has no event input.
pub fn events_are_centred_on_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    event: Ump,
) {
    let latency = latency_of(&mut make, config) as u64;
    for pass in BOTH {
        let frames = EVENT_AT + 2 * latency;
        let heard = frames_of_events(&mut make, shape, config, event, pass, frames);
        let centre = heard.iter().sum::<u64>() as f64 / heard.len() as f64;
        let want = (EVENT_AT + latency) as f64;
        assert!(
            (centre - want).abs() <= HALF_A_FRAME,
            "the events are centred on frame {centre:.3}, the input's at {EVENT_AT} and the declared latency {latency} put it at {want}",
        );
    }
}

/// The blocks between the write of [`write_while_skipped_is_heard`] and the sound that follows it,
/// for a node a write does not wake.
const BLOCKS_FROM_WRITE_TO_SOUND: usize = 100;

/// The blocks between the write and the sound: short enough for a ramp of
/// a few milliseconds to be unfinished when the sound comes, and long enough for it to be done.
const WAKING_LEADS: [usize; 4] = [1, 2, 3, BLOCKS_FROM_WRITE_TO_SOUND];

/// The blocks between the write and the sound of the second script of [`every_cell_wakes`]: long
/// enough for what the write moved to come to rest and the node to be skipped again.
const BLOCKS_TO_REST_AGAIN: usize = 200;

/// The blocks of sound before the silence of a [`SkipWrite`].
const BLOCKS_BEFORE_THE_SILENCE: usize = 4;

/// The script of a cell written while a node is skipped: four blocks of `signal`, `silent` blocks
/// of silence on every input and `after` blocks of `signal`, the control inputs silent throughout.
/// Each check says how many blocks before the sound it writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkipWrite {
    /// What every signal input reads while there is sound.
    pub signal: Source,
    /// The frames of each block.
    pub block: usize,
    /// The blocks of silence: more than 100 and the node's tail.
    pub silent: usize,
    /// The blocks of sound after the silence.
    pub after: usize,
    /// Whether the node the output is compared with, called in every block, has its silent inputs
    /// marked silent. A node whose state moves by
    /// whether an input is marked (a source, whose phase stands while its amplitude reads zero)
    /// needs it; any other is compared with a node that reads every input, and so never reports.
    pub marked_reference: bool,
}

impl SkipWrite {
    /// Noise of amplitude 0.5 in blocks of 64 frames, `silent` blocks of silence and 4 blocks of
    /// sound after it.
    #[must_use]
    pub const fn new(silent: usize) -> Self {
        Self {
            signal: Source::Noise(0.5),
            block: 64,
            silent,
            after: 4,
            marked_reference: false,
        }
    }

    /// The script whose node called in every block has its silent inputs marked
    /// ([`marked_reference`](Self::marked_reference)).
    #[must_use]
    pub const fn with_marked_reference(mut self) -> Self {
        self.marked_reference = true;
        self
    }

    /// The frame of the script the sound that follows the silence starts at: where the events of a
    /// node with event inputs that sounds again are placed.
    #[must_use]
    pub fn resume_frame(self) -> u64 {
        (self.resume_block() * self.block) as u64
    }

    /// The first block of the sound that follows the silence.
    fn resume_block(self) -> usize {
        BLOCKS_BEFORE_THE_SILENCE + self.silent
    }

    fn steps(self) -> Vec<Step> {
        let step = |signal| Step::new(self.block, signal, Source::Silence);
        let mut steps = vec![step(self.signal); BLOCKS_BEFORE_THE_SILENCE];
        steps.extend(vec![step(Source::Silence); self.silent]);
        steps.extend(vec![step(self.signal); self.after]);
        steps
    }
}

/// The largest difference of two streams of blocks, with the block and the sample it is at.
fn furthest(a: &[Given], b: &[Given]) -> (f64, usize, usize) {
    let mut worst = (0.0, 0, 0);
    for (block, (a, b)) in a.iter().zip(b).enumerate() {
        for (at, (&a, &b)) in a.audio.iter().zip(&b.audio).enumerate() {
            let apart = (f64::from_bits(a) - f64::from_bits(b)).abs();
            // A NaN is as far apart as can be.
            let apart = if apart.is_nan() { f64::INFINITY } else { apart };
            if apart > worst.0 {
                worst = (apart, block, at);
            }
        }
    }
    worst
}

/// Panics unless what was written (`cause`) changes the sound by more than ten times `bound` (and a
/// millionth) or changes an event: a write that is not heard at all cannot be seen to be dropped.
fn assert_heard(written: &[Given], unwritten: &[Given], bound: f64, cause: &str) {
    let (apart, ..) = furthest(written, unwritten);
    assert!(
        apart > (10.0 * bound).max(1e-6) || event_stream(written) != event_stream(unwritten),
        "the {cause} changes the sound that follows it by {apart:e} at most: the check would compare nothing"
    );
}

/// The node called in every block, with no report honoured.
const fn reference_pass(script: SkipWrite) -> Pass {
    if script.marked_reference {
        Pass::FLAGGED
    } else {
        Pass::UNFLAGGED
    }
}

/// Plays the node of `instance`, whose write lands at the start of block `write`, as the renderer
/// calls it, and returns the output from that block on with whether each of those blocks was
/// skipped.
///
/// Panics unless the node was skipped in the block before the write, so it had reported idle and
/// the write lands while it sleeps, and is called in the write's block.
fn woken_from<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: SkipWrite,
    write: usize,
    what: &str,
) -> (Vec<Given>, Vec<bool>) {
    let (mut heard, mut skipped) = (Vec::new(), Vec::new());
    through_rig(
        instance,
        config,
        shape,
        &script.steps(),
        Pass::HONOURING,
        0,
        |block, start, rig, wiring| {
            if block + 1 == write {
                assert!(
                    rig.is_skipped(),
                    "{what}: block {block}: the node is not skipped in the block before the write, so the check would compare nothing"
                );
            }
            if block == write {
                assert!(
                    !rig.is_skipped(),
                    "{what}: block {block}: the write does not wake the node"
                );
            }
            if block >= write {
                heard.push(given(rig, wiring, start));
                skipped.push(rig.is_skipped());
            }
        },
    );
    (heard, skipped)
}

/// The output of the node of `instance` from block `from` on, called in every block.
fn called_from<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: SkipWrite,
    from: usize,
) -> Vec<Given> {
    let mut blocks = bits_of(
        instance,
        config,
        shape,
        &script.steps(),
        reference_pass(script),
    )
    .0;
    blocks.split_off(from)
}

/// Panics where `heard`, the output from the block of the write or event (`cause`) on, is further
/// than `bound` from `want`, or gives another event.
fn assert_as_called(heard: &[Given], want: &[Given], bound: f64, what: &str, cause: &str) {
    let (apart, block, sample) = furthest(heard, want);
    assert!(
        apart <= bound,
        "{what}: block {block} from the {cause}, output sample {sample}: skipped until the {cause} the node gives {:e}, called all along {:e}",
        f64::from_bits(heard[block].audio[sample]),
        f64::from_bits(want[block].audio[sample]),
    );
    for (block, (heard, want)) in heard.iter().zip(want).enumerate() {
        assert_same_events(
            &heard.events,
            &want.events,
            &format!(
                "{what}: block {block} from the {cause}, skipped until the {cause} against called all along"
            ),
        );
    }
}

/// The block `lead` blocks before the sound of `script`.
fn block_of_lead(script: SkipWrite, lead: usize) -> usize {
    assert!(
        script.silent > lead + 1,
        "the silence is {} blocks, too short for a write {lead} before its end",
        script.silent
    );
    script.resume_block() - lead
}

/// The node of `make` with its write done at the start of block `write` of `script`.
fn written_at<F: Float, W: FnOnce() + 'static>(
    make: &mut impl FnMut() -> (Instance<F>, W),
    script: SkipWrite,
    write: usize,
) -> Instance<F> {
    let (instance, store) = make();
    instance.with_tweak_at((write * script.block) as u64, store)
}

/// A cell written while the node is skipped wakes it and is heard from the write's block on: the
/// output from that block on is within `bound` of the output of a node that was never skipped and
/// had the same write at the same graph frame.
///
/// `make` gives a fresh node and the write of its cell. The node is rendered through `script`
/// ([`SkipWrite`]) as the renderer calls it, until it reports idle and is skipped, the cell is
/// written 1, 2, 3 and 100 blocks before the sound comes back, and it is called in the write's
/// block. The reference is the same node called for every block, so it never reports and runs the
/// whole silence. The node moves on by the frames it was skipped for before it reads the cell, so a
/// ramp the write starts is where a node called all along has it. A node whose clearing differs
/// from running the silence gives a `bound` that covers what is left of its ring, and 0 otherwise.
///
/// # Panics
///
/// When the node is not skipped up to the write, is not called in the write's block, when the write
/// changes nothing a listener could hear, or when a sample is further than `bound` from the
/// reference.
pub fn write_while_skipped_is_heard<F: Float, W: FnOnce() + 'static>(
    mut make: impl FnMut() -> (Instance<F>, W),
    shape: Shape,
    config: RenderConfig,
    script: SkipWrite,
    bound: f64,
) {
    for lead in WAKING_LEADS {
        let what = format!("a write {lead} blocks before the sound");
        let write = block_of_lead(script, lead);
        let (heard, _) = woken_from(
            written_at(&mut make, script, write),
            config,
            shape,
            script,
            write,
            &what,
        );
        let called = called_from(
            written_at(&mut make, script, write),
            config,
            shape,
            script,
            write,
        );
        assert_heard(
            &called,
            &called_from(make().0, config, shape, script, write),
            bound,
            "write",
        );
        assert_as_called(&heard, &called, bound, &what, "write");
    }
}

/// The write of one cell of a node, for [`every_cell_wakes`].
pub struct CellWrite {
    name: &'static str,
    write: Box<dyn FnOnce()>,
    sounds: bool,
}

impl fmt::Debug for CellWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CellWrite")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CellWrite {
    /// The write of the cell `name`, which stores a value other than the one it holds.
    #[must_use]
    pub fn new(name: &'static str, write: impl FnOnce() + 'static) -> Self {
        Self {
            name,
            write: Box::new(write),
            sounds: false,
        }
    }

    /// The write starts a node sounding over silent inputs (a source's amplitude raised from zero),
    /// so it is not asked to be skipped again.
    #[must_use]
    pub fn with_sound(mut self) -> Self {
        self.sounds = true;
        self
    }
}

/// Every cell of a node wakes it: a write to each one, alone, while the node is skipped, has the
/// node called in the write's block, giving the output of a node called all along within `bound`.
///
/// `make` gives a fresh node and a write for every cell, in the same order each time: one for each
/// control input the declaration has (`shape.controls`) and one for each of the `settings`, the
/// cells with no control input. A test builds the list by destructuring the node's controls with no
/// `..`, so that a new cell is a compile error until it has a write, and the count here fails a
/// node whose declaration has a control input the list does not cover.
///
/// Each write is made 1 and 2 blocks before the sound of `script`, and again 200 blocks before it,
/// after which the node has to be skipped once more before the sound, unless the write
/// [`sounds`](CellWrite::with_sound): a node that keeps waking for a value it has read, or never
/// reads it, is never skipped again.
///
/// # Panics
///
/// When the list is not of `shape.controls + settings` writes, the node is not skipped up to a
/// write, a write does not wake it, it is not skipped again where it has to be, or a sample is
/// further than `bound` from the node called all along.
pub fn every_cell_wakes<F: Float>(
    mut make: impl FnMut() -> (Instance<F>, Vec<CellWrite>),
    shape: Shape,
    settings: usize,
    config: RenderConfig,
    script: SkipWrite,
    bound: f64,
) {
    let cells = make().1.len();
    assert_eq!(
        cells,
        shape.controls + settings,
        "{cells} writes for a node of {} control inputs and {settings} settings",
        shape.controls,
    );
    for cell in 0..cells {
        // 2 blocks: a ramp of a few milliseconds the write starts is then unfinished when the sound
        // comes, in a block the node was not woken in.
        for lead in [1, 2, BLOCKS_TO_REST_AGAIN] {
            let write = block_of_lead(script, lead);
            let mut written = || {
                let (instance, mut writes) = make();
                let CellWrite {
                    name,
                    write: store,
                    sounds,
                } = writes.swap_remove(cell);
                let at = (write * script.block) as u64;
                (instance.with_tweak_at(at, store), name, sounds)
            };
            let (instance, name, sounds) = written();
            let what = format!("cell `{name}` written {lead} blocks before the sound");
            let (heard, skipped) = woken_from(instance, config, shape, script, write, &what);
            if lead == BLOCKS_TO_REST_AGAIN && !sounds {
                // The last block before the sound.
                assert!(
                    skipped[lead - 1],
                    "{what}: the node is not skipped again before the sound"
                );
            }
            let called = called_from(written().0, config, shape, script, write);
            assert_as_called(&heard, &called, bound, &what, "write");
        }
    }
}

/// As [`write_while_skipped_is_heard`], against a stated figure, for a write that a node called
/// through the silence would take differently (a rate, which moves a phase for as long as it is in
/// force): `figure(write, plane, frame)` is what the output plane `plane` (the planes of the
/// outputs counted one after the other) holds at graph frame `frame` after the silence, with the
/// write at graph frame `write`.
///
/// The write lands 1, 2, 3 and 100 blocks before the sound and the node is called in its block, as
/// there.
///
/// # Panics
///
/// As [`write_while_skipped_is_heard`], with the figure as the reference.
pub fn write_while_skipped_gives<F: Float, W: FnOnce() + 'static>(
    mut make: impl FnMut() -> (Instance<F>, W),
    shape: Shape,
    config: RenderConfig,
    script: SkipWrite,
    mut figure: impl FnMut(u64, usize, u64) -> f64,
    bound: f64,
) {
    let mut instance = make().0;
    let declared = NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares")
        .declaration()
        .clone();
    let outputs = declared.event_outputs().len() + declared.event_in_places().len();
    assert_eq!(
        outputs, 0,
        "the figure states audio only: a node with event outputs is checked by write_while_skipped_is_heard",
    );
    let mut wanted = |heard: &[Given], write: usize| -> Vec<Given> {
        let at = (write * script.block) as u64;
        heard
            .iter()
            .enumerate()
            .map(|(block, given)| {
                let first = ((script.resume_block() + block) * script.block) as u64;
                Given {
                    audio: (0..given.audio.len())
                        .map(|i| {
                            figure(at, i / script.block, first + (i % script.block) as u64)
                                .to_bits()
                        })
                        .collect(),
                    events: Vec::new(),
                }
            })
            .collect()
    };
    for lead in WAKING_LEADS {
        let what = format!("a write {lead} blocks before the sound");
        let write = block_of_lead(script, lead);
        let (mut heard, _) = woken_from(
            written_at(&mut make, script, write),
            config,
            shape,
            script,
            write,
            &what,
        );
        let unwritten = called_from(make().0, config, shape, script, script.resume_block());
        // The figure is of the sound, `lead` blocks after the write's.
        let heard = heard.split_off(lead);
        let want = wanted(&heard, write);
        assert_heard(&want, &unwritten, bound, "write");
        let (apart, block, sample) = furthest(&heard, &want);
        assert!(
            apart <= bound,
            "block {block} after the silence, output sample {sample}: the node gives {:e}, the figure is {:e}",
            f64::from_bits(heard[block].audio[sample]),
            f64::from_bits(want[block].audio[sample]),
        );
    }
}

/// An event that arrives while the node is skipped wakes it, and acts from its frame on: the output
/// from the event's block on is within `bound` of the output of a node that was never skipped and
/// got the same event at the same graph frame.
///
/// `make` gives a fresh node with the events that put it to sleep and whatever it plays later (see
/// [`Instance::with_events`] and [`SkipWrite::resume_frame`]); the check adds `event` to the event
/// input `port`. It lands 1, 2, 3 and 100 blocks before the sound comes back, at the first, a
/// middle and the last frame of its block. The reference is the same node called for every block.
/// Before the event's frame the node with the event gives the bits of the node without it.
///
/// # Panics
///
/// When the node is not skipped in the block before the event's, a sample before the event's frame
/// differs from the node without it, the event changes nothing a listener could hear, or a sample
/// is further than `bound` from the reference.
pub fn event_while_skipped_is_heard<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    port: usize,
    event: Ump,
    shape: Shape,
    config: RenderConfig,
    script: SkipWrite,
    bound: f64,
) {
    for lead in WAKING_LEADS {
        let block = block_of_lead(script, lead);
        for offset in [0, script.block / 2, script.block - 1] {
            let what = format!("an event at frame {offset} of the block {lead} before the sound");
            let at = Samples::new(block * script.block + offset);
            let mut with_event = || make().with_events(port, [Timed::new(at, event)]);
            let (heard, _) = woken_from(with_event(), config, shape, script, block, &what);
            let called = called_from(with_event(), config, shape, script, block);
            let without = called_from(make(), config, shape, script, block);
            let before = |block: &Given| -> Vec<Emitted> {
                let at = at.get() as u64;
                block
                    .events
                    .iter()
                    .filter(|event| event.frame < at)
                    .copied()
                    .collect()
            };
            assert_same_events(
                &before(&called[0]),
                &before(&without[0]),
                &format!(
                    "{what}: the node acts before the event's frame, with the event against without it"
                ),
            );
            // The planes of a block follow one another, each `script.block` long.
            let early = called[0]
                .audio
                .iter()
                .zip(&without[0].audio)
                .enumerate()
                .find(|&(sample, (a, b))| sample % script.block < offset && a != b);
            if let Some((sample, (&a, &b))) = early {
                panic!(
                    "{what}: the node acts before the event's frame: at frame {} it gives {:e}, without the event {:e}",
                    sample % script.block,
                    f64::from_bits(a),
                    f64::from_bits(b),
                );
            }
            assert_heard(&called, &without, bound, "event");
            assert_as_called(&heard, &called, bound, &what, "event");
        }
    }
}

/// What [`idle_is_honest`] saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleSummary {
    /// The blocks of the script.
    pub blocks: usize,
    /// The blocks the rig skipped because the node had reported idle.
    pub skipped: usize,
}

/// Honouring the node's idle reports and dropping them give the same output bits, and every report
/// comes after the ring-out.
///
/// The rig runs `script` twice with every input of exact zeros marked silent, and gives the node
/// the events of its event inputs in both. With [`honour_idle`](NodeRig::honour_idle) on it skips a
/// block when the node reported idle on its last call, every input is silent in this one and no
/// event arrives, and the skipped outputs are zeros, as in the renderer; with it off it calls every
/// block. The outputs of the two must agree bit for bit in every block.
///
/// That agreement is blind to a tail that is too short: a node that reports while it still rings
/// clears its state in the call that reports, so the call is the same in both passes and the calls
/// after it are zeros in both. The pass that calls every block is therefore also read against the
/// idle floor (`Idle::FLOOR` of `tutti-nodes-idle`, -120 dB, with 20 dB of margin for a tail that
/// follows a control moving during the ring-out, an amplitude of 1e-5): every frame of the calls
/// after one that reports idle, while every input stays silent and no event arrives, must be within
/// the floor, of the loudest output so far (and of a full-scale 1.0), of what the node rests at. A
/// plane rests at 0 where the last frame of the call that reports is within the floor, and at that
/// frame where it is not, as a node naming a constant with `rest_audio` does. A node that reports
/// before its output has died away either moves in the calls after or, its state cleared, falls
/// silent after ending the call that reports above the floor; and a script that ends on such a call
/// fails too.
///
/// The summary says how many calls the honouring pass skipped, so a test of a node that is meant to
/// report idle asserts it did.
///
/// # Panics
///
/// When an output bit differs, an output is above the floor at the end of the call that reports
/// idle or after it, or an event input is given no event in the script.
#[must_use]
pub fn idle_is_honest<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> IdleSummary {
    let (honoured, skipped, driven) = bits_of(make(), config, shape, script, Pass::HONOURING);
    assert_events_reach(&driven.delivered);
    let (ignored, ..) = bits_of(make(), config, shape, script, Pass::FLAGGED);
    assert_same_bits(
        &honoured,
        &ignored,
        |a, b| format!("honouring the idle reports gives {a:e} where dropping them gives {b:e}"),
        "honouring the idle reports against dropping them",
    );
    assert_outputs_emit(&event_stream(&ignored), driven.event_outputs);
    assert_reports_follow_the_ring_out(make(), config, shape, script);
    IdleSummary {
        blocks: script.len(),
        skipped,
    }
}

/// The floor a report is read against: `Idle::FLOOR` of `tutti-nodes-idle` (120 dB down) with 20 dB
/// of margin, as an amplitude. A tail follows the design the controls aim at, so a control that
/// moves during the ring-out leaves the tail an estimate for the design it ends at, a few dB over
/// the floor; a report that comes before the ring-out is tens of dB over it.
const IDLE_FLOOR: f64 = 1e-5;

/// Whether every input of `step` reads silence.
fn is_silent_step(step: &Step, shape: Shape) -> bool {
    step.signals[..shape.signals]
        .iter()
        .chain(&step.controls[..shape.controls])
        .all(|&source| source == Source::Silence)
}

/// Plays `script` with every block called and reads the calls that report idle, and those after
/// them, against the idle floor.
fn assert_reports_follow_the_ring_out<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
) {
    let mut loudest: f64 = 1.0;
    let mut reported = false;
    // What each plane rests at, and the call that reported it above the floor, until a call
    // after it shows that it stays there.
    let mut resting: Vec<f64> = Vec::new();
    let mut confirmed: Vec<f64> = Vec::new();
    let mut unconfirmed: Option<String> = None;
    let events = instance.events.clone();
    let mut start = 0;
    let steps: Vec<(u64, u64)> = script
        .iter()
        .map(|step| {
            let from = start;
            start += step.frames as u64;
            (from, start)
        })
        .collect();
    through_rig(
        instance,
        config,
        shape,
        script,
        Pass::FLAGGED,
        0,
        |block, frame0, rig, wiring| {
            let planes: Vec<Vec<f64>> = wiring
                .all_planes(rig)
                .iter()
                .map(|plane| plane.iter().map(|&x| Into::<f64>::into(x)).collect())
                .collect();
            let bound = IDLE_FLOOR * loudest;
            let (from, to) = steps[block];
            resting.resize(planes.len(), 0.0);
            confirmed.resize(planes.len(), 0.0);
            if reported
                && is_silent_step(&script[block], shape)
                && !Instance::<F>::has_events_in(&events, from, to)
            {
                for (at, (plane, &rest)) in planes.iter().zip(&resting).enumerate() {
                    if let Some(n) = plane.iter().position(|y| (y - rest).abs() > bound) {
                        if let Some(report) = &unconfirmed {
                            panic!("{report}: the tail is too short");
                        }
                        panic!(
                            "frame {}: plane {at} is {:e} after the node reported idle, where it rests at {rest:e} within the floor {bound:e}",
                            frame0 + n as u64,
                            plane[n],
                        );
                    }
                }
                unconfirmed = None;
                confirmed.clone_from(&resting);
            }
            if reported
                && is_silent_step(&script[block], shape)
                && !Instance::<F>::has_events_in(&events, from, to)
                && let Some(event) = emitted(rig, wiring, frame0).first()
            {
                panic!("{event:?} comes after the node reported idle");
            }
            if rig.has_reported_idle() {
                for (at, (plane, rest)) in planes.iter().zip(&mut resting).enumerate() {
                    let last = plane.last().copied().unwrap_or(0.0);
                    *rest = if last.abs() > bound { last } else { 0.0 };
                    if *rest != 0.0 && *rest != confirmed[at] {
                        unconfirmed = Some(format!(
                            "the call that ends at frame {} reports idle with plane {at} at {last:e}, above the floor {bound:e}",
                            frame0 + plane.len() as u64,
                        ));
                    }
                }
            }
            for plane in &planes {
                loudest = plane.iter().fold(loudest, |peak, y| peak.max(y.abs()));
            }
            reported = rig.has_reported_idle();
        },
    );
    if let Some(report) = unconfirmed {
        panic!("{report}: the tail is too short");
    }
}

/// A control input that reads silence moves nothing: the node's output with its control inputs
/// marked silent is the output with the same zeros not marked, bit for bit.
///
/// The signals are noise in blocks of every length; `make`'s `tweak` may move the cells during the
/// script.
///
/// # Panics
///
/// When an output bit differs, or the node has no control input.
pub fn silent_control_equals_cell<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    assert!(shape.controls > 0, "the node has no control input");
    let script = standard_script(max_block(config), Source::Silence);
    let (marked, _, driven) = bits_of(make(), config, shape, &script, Pass::FLAGGED);
    let (unmarked, ..) = bits_of(make(), config, shape, &script, Pass::UNFLAGGED);
    assert_same_bits(
        &marked,
        &unmarked,
        |a, b| {
            format!(
                "a silent control input gives {a:e}, the same zeros not marked silent give {b:e}"
            )
        },
        "a silent control input against the same zeros not marked silent",
    );
    assert_outputs_emit(&event_stream(&marked), driven.event_outputs);
}

/// The same stream gives the same output however it is cut into blocks.
///
/// The signals and control inputs are functions of the frame, so the script of every block length
/// from one frame to the largest block feeds the node the same samples. The output of each cut,
/// laid end to end, must equal the output of the longest cut bit for bit, with the control inputs
/// silent (marked and not) and with noise on them. The cells stay where the constructor put
/// them: `make`'s `tweak` is not called, because a cell written between blocks moves the stream at
/// a block, and where the blocks end is the cut. A tweak at a frame ([`Instance::with_tweak_at`])
/// lands at that frame in every cut, so it is called. The events of the event inputs stay at their
/// frames, and every event input is given one in the first 600 frames, which are what is played.
///
/// # Panics
///
/// When an output bit differs, an event input is given no event in the frames played, or the node
/// panics.
pub fn output_does_not_depend_on_the_cut<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    const FRAMES: usize = 600;
    let longest = max_block(config).min(FRAMES);
    let cuts = [1, 7, 16, 17, 64].map(|cut| cut.min(longest));
    for control in [Source::Silence, Source::Noise(0.25)] {
        for pass in BOTH {
            let mut stream = |cut: usize| {
                let mut script = vec![Step::new(cut, Source::Noise(0.5), control); FRAMES / cut];
                if !FRAMES.is_multiple_of(cut) {
                    script.push(Step::new(FRAMES % cut, Source::Noise(0.5), control));
                }
                let mut instance = make();
                instance.tweak = Box::new(|_| {});
                // The output samples of every plane, in frame order, planes one after the other.
                let mut planes: Vec<Vec<u64>> = Vec::new();
                let mut blocks = Vec::new();
                let driven = through_rig(
                    instance,
                    config,
                    shape,
                    &script,
                    pass,
                    0,
                    |_, start, rig, wiring| {
                        blocks.push(Given {
                            audio: Vec::new(),
                            events: emitted(rig, wiring, start),
                        });
                        for (at, block) in plane_bits(rig, wiring).into_iter().enumerate() {
                            if planes.len() <= at {
                                planes.push(Vec::new());
                            }
                            planes[at].extend(block);
                        }
                    },
                );
                assert_events_reach(&driven.delivered);
                let events = event_stream(&blocks);
                assert_outputs_emit(&events, driven.event_outputs);
                (planes.concat(), events)
            };
            let (whole, whole_events) = stream(longest);
            for cut in cuts {
                let (cut_stream, cut_events) = stream(cut);
                assert_same_events(
                    &cut_events,
                    &whole_events,
                    &format!(
                        "control {control:?}, marked {}: cut into blocks of {cut} frames against blocks of {longest}",
                        pass.flag_silent
                    ),
                );
                if let Some(at) = whole.iter().zip(&cut_stream).position(|(a, b)| a != b) {
                    panic!(
                        "control {control:?}, marked {}: cut into blocks of {cut} frames the output differs from blocks of {longest} at position {at}: {:e} against {:e}",
                        pass.flag_silent,
                        f64::from_bits(cut_stream[at]),
                        f64::from_bits(whole[at]),
                    );
                }
            }
        }
    }
}

/// The frames the node of [`first_call_equals_silence_before`] is read over from its first call.
const FRAMES_AFTER_FIRST_CALL: usize = 16_384;

/// A node first called at graph output frame `first` plays the bits of the same node called from
/// frame 0 with silence on every input up to `first`: what it counts in frames (the phase of an
/// oscillator, a grid of its own) is the graph's, wherever it was added.
///
/// Both runs then read the same 16384 frames: noise on the signals, with the control inputs silent
/// and with noise on them, and the events of the event inputs from frame `first` on (neither side
/// is given an earlier one, as the inputs are silent up to `first`). Neither calls `make`'s `tweak`
/// by the block, because the two scripts cut the stream before `first` differently; no cell moves.
///
/// A node whose output depends on when it was added does not pass this check, and a test of its
/// crate says why: a generator that reads no frame count (its phase counts the frames it has
/// sounded, or its stream starts when it is prepared).
///
/// # Panics
///
/// When an output bit differs, the output is all zeros or an event input is given no event in the
/// frames read (the check would compare nothing), or the node panics.
pub fn first_call_equals_silence_before<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    first: u64,
) {
    let longest = max_block(config);
    for control in [Source::Silence, Source::Noise(0.25)] {
        let step = |frames| Step::new(frames, Source::Noise(0.5), control);
        let mut read = vec![step(17.min(longest)), step(1)];
        let mut left = FRAMES_AFTER_FIRST_CALL;
        while left > 0 {
            read.push(step(longest.min(left)));
            left -= longest.min(left);
        }
        let silence = |frames| Step::new(frames, Source::Silence, Source::Silence);
        let whole = usize::try_from(first).expect("the first frame fits a usize");
        let mut from_0 = vec![silence(longest); whole / longest];
        if !whole.is_multiple_of(longest) {
            from_0.push(silence(whole % longest));
        }
        let before = from_0.len();
        from_0.extend_from_slice(&read);
        let mut bits = |script: &[Step], first_frame| {
            let mut instance = make();
            instance.tweak = Box::new(|_| {});
            instance.drop_events_before(first);
            let mut blocks = Vec::new();
            let driven = through_rig(
                instance,
                config,
                shape,
                script,
                Pass::FLAGGED,
                first_frame,
                |_, start, rig, wiring| blocks.push(given(rig, wiring, start)),
            );
            (blocks, driven)
        };
        let called_before = bits(&from_0, 0).0.split_off(before);
        let (added, driven) = bits(&read, first);
        assert_events_reach(&driven.delivered);
        assert!(
            added.iter().any(|block| {
                !block.events.is_empty() || block.audio.iter().any(|&y| f64::from_bits(y) != 0.0)
            }),
            "control {control:?}: the node first called at frame {first} played nothing",
        );
        assert_same_bits(
            &added,
            &called_before,
            |a, b| {
                format!(
                    "control {control:?}: first called at frame {first} the node gives {a:e}, driven from frame 0 it gives {b:e}"
                )
            },
            &format!(
                "control {control:?}: first called at frame {first} against driven from frame 0"
            ),
        );
        assert_outputs_emit(&event_stream(&added), driven.event_outputs);
    }
}

/// The `f32` and the `f64` node play the same stream to within `bound`.
///
/// The script is the standard one with noise on the signals and the control inputs silent, so
/// every output sample of the narrow node must be within `bound` of the wide node's, in absolute
/// terms.
///
/// # Panics
///
/// When a sample differs by more than `bound`, or a node panics.
pub fn f32_agrees_with_f64(
    narrow: impl FnMut() -> Instance<f32>,
    wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    bound: f64,
) {
    let script = standard_script(max_block(config), Source::Silence);
    widths_agree(narrow, wide, shape, config, &script, bound);
}

/// The first `frames` frames of a node's output are within `bound` of each other at `f32` and at
/// `f64`: [`f32_agrees_with_f64`] over a stated horizon, for a node whose two widths part for good,
/// as the orbits of a chaotic system do by the factor of its Lyapunov exponent each step.
///
/// The frames are played in three blocks, of a quarter, another quarter and the rest.
///
/// # Panics
///
/// As [`f32_agrees_with_f64`], and when `frames` is under 4 or longer than the longest block.
pub fn f32_agrees_with_f64_over(
    narrow: impl FnMut() -> Instance<f32>,
    wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    frames: usize,
    bound: f64,
) {
    assert!(
        (4..=max_block(config)).contains(&frames),
        "a horizon of {frames} frames is not from 4 to the longest block"
    );
    let script = [frames / 4, frames / 4, frames - 2 * (frames / 4)]
        .map(|frames| Step::new(frames, Source::Noise(0.5), Source::Silence));
    widths_agree(narrow, wide, shape, config, &script, bound);
}

/// Plays `script` at both widths and compares the outputs.
fn widths_agree(
    mut narrow: impl FnMut() -> Instance<f32>,
    mut wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
    bound: f64,
) {
    let (narrow, _, driven) = bits_of(narrow(), config, shape, script, Pass::FLAGGED);
    let (wide, ..) = bits_of(wide(), config, shape, script, Pass::FLAGGED);
    assert_outputs_emit(&event_stream(&wide), driven.event_outputs);
    for (block, (a, b)) in narrow.iter().zip(&wide).enumerate() {
        assert_same_events(
            &a.events,
            &b.events,
            &format!("block {block}: f32 against f64"),
        );
        for (at, (&a, &b)) in a.audio.iter().zip(&b.audio).enumerate() {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            assert!(
                (a - b).abs() <= bound,
                "block {block}, output sample {at}: f32 gives {a:e}, f64 gives {b:e}, further apart than {bound:e}",
            );
        }
    }
}

/// `process` allocates and frees nothing.
///
/// The script of [`writes_every_output_sample`] is called inside `assert_no_alloc`, which aborts
/// the process on an allocation or a free, with the control inputs silent (marked and not) and with
/// noise on them, and with the events of the event inputs; then a script of sound, a long silence
/// and sound again, with the idle reports honoured, so the report, the skipped blocks and the first
/// call after them are covered. It checks nothing unless the test binary installs
/// `assert_no_alloc::AllocDisabler` as its global allocator:
///
/// ```no_run
/// #[global_allocator]
/// static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
/// ```
///
/// # Panics
///
/// When the node panics, or an event input is given no event in the frames of the first scripts.
pub fn process_does_not_allocate<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let guarded = |pass: Pass| Pass {
        no_alloc: true,
        ..pass
    };
    for control in [Source::Silence, Source::Noise(0.25)] {
        let script = standard_script(max_block(config), control);
        for pass in BOTH {
            let (blocks, _, driven) = bits_of(make(), config, shape, &script, guarded(pass));
            assert_events_reach(&driven.delivered);
            assert_outputs_emit(&event_stream(&blocks), driven.event_outputs);
        }
    }
    through_rig(
        make(),
        config,
        shape,
        &quiet_between_sound(max_block(config).min(64)),
        guarded(Pass::HONOURING),
        0,
        |_, _, _, _| {},
    );
}

/// The frames [`events_stay_within_the_declared_rate`] plays.
const FRAMES_OF_THE_RATE_CHECK: usize = 16_384;

/// The most of `frames`, which are sorted, inside any stretch of `window` frames.
fn densest(frames: &[u64], window: u64) -> u64 {
    let mut first = 0;
    let mut most = 0;
    for (last, &frame) in frames.iter().enumerate() {
        while frame - frames[first] >= window {
            first += 1;
        }
        most = most.max((last - first + 1) as u64);
    }
    most
}

/// No event output goes past the rate the node declares for it, and none of its events is refused.
///
/// A rate is a count of events in any window of the largest block. The rig gives an event input
/// the rate of one event a frame, so an output rate that follows the inputs is far above what a
/// case sends, and a node that gives more events per event than it declares is refused nothing
/// there. A graph is not so generous: the rate of an input is its source's. So each event output is
/// read against the rate the graph would compute were every input's rate exactly what the case
/// sends it: the most events the case's events have in one window. A rate that is fixed is its own
/// figure, and a push past it is refused and counted by the rig, which fails the check too.
///
/// The events of the case are played over 16384 frames, in blocks of 1, 16 and the largest block,
/// with noise on the signal inputs and the control inputs silent and with noise on them.
///
/// # Panics
///
/// When an event is refused, a window holds more events than the computed rate, the node has no
/// event output, an event input or output carries no event, or the node panics.
pub fn events_stay_within_the_declared_rate<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let longest = max_block(config);
    let window = longest as u64;
    for cut in [1, 16.min(longest), longest] {
        for control in [Source::Silence, Source::Noise(0.25)] {
            let step = |frames| Step::new(frames, Source::Noise(0.5), control);
            let mut script = vec![step(cut); FRAMES_OF_THE_RATE_CHECK / cut];
            if !FRAMES_OF_THE_RATE_CHECK.is_multiple_of(cut) {
                script.push(step(FRAMES_OF_THE_RATE_CHECK % cut));
            }
            let mut instance = make();
            let declared = NodeRig::<F>::prepare(&mut instance.node, config)
                .expect("the node prepares for the config")
                .declaration()
                .clone();
            let outputs: Vec<EventSource> = declared
                .event_outputs()
                .iter()
                .map(|(port, _)| EventSource::Output(port))
                .chain(
                    declared
                        .event_in_places()
                        .iter()
                        .map(|(port, _)| EventSource::InPlace(port)),
                )
                .collect();
            assert!(!outputs.is_empty(), "the node has no event output");
            let apart = declared.event_inputs().len();
            let sent: Vec<u64> = (0..apart + declared.event_in_places().len())
                .map(|port| {
                    let frames: Vec<u64> = instance
                        .events_in(port, 0, FRAMES_OF_THE_RATE_CHECK as u64)
                        .map(|event| event.offset.get() as u64)
                        .collect();
                    densest(&frames, window)
                })
                .collect();
            let mut blocks = Vec::new();
            // A node of its own: the one above is prepared.
            let driven = through_rig(
                make(),
                config,
                shape,
                &script,
                Pass::FLAGGED,
                0,
                |block, start, rig, wiring| {
                    assert_eq!(
                        rig.refused_events(),
                        0,
                        "block {block} of blocks of {cut} frames: an event was refused past the declared rate",
                    );
                    blocks.push(given(rig, wiring, start));
                },
            );
            assert_events_reach(&driven.delivered);
            let events = event_stream(&blocks);
            assert_outputs_emit(&events, driven.event_outputs);
            for (position, &source) in outputs.iter().enumerate() {
                let rate = declared
                    .event_rate(source, |sink| match sink {
                        EventSink::Input(input) => Rate::new(sent[input.position()]),
                        EventSink::InPlace(port) => Rate::new(sent[apart + port.position()]),
                    })
                    .expect("the port is the declaration's");
                let frames: Vec<u64> = events
                    .iter()
                    .filter(|event| event.port == position)
                    .map(|event| event.frame)
                    .collect();
                let most = densest(&frames, window);
                assert!(
                    most <= rate.get(),
                    "event output {position} gives {most} events in {window} frames, its declared rate is {} where its inputs have the rate of the events they are sent",
                    rate.get(),
                );
            }
        }
    }
}

/// Sound, a long silence (the control inputs silent too), sound again.
fn quiet_between_sound(block: usize) -> Vec<Step> {
    let step = |signal| Step::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 120]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    script
}

/// The output of `script`, block by block, with no input marked silent and every block called.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn render<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> Vec<Vec<f64>> {
    let mut blocks = Vec::new();
    through_rig(
        instance,
        config,
        shape,
        script,
        Pass::UNFLAGGED,
        0,
        |_, _, rig, wiring| {
            blocks.push(
                plane_bits(rig, wiring)
                    .concat()
                    .into_iter()
                    .map(f64::from_bits)
                    .collect(),
            );
        },
    );
    blocks
}

/// What [`render_honouring_idle`] saw.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    /// The output samples of every block (the planes of the outputs one after the other).
    pub blocks: Vec<Vec<f64>>,
    /// The blocks the rig skipped because the node had reported idle.
    pub skipped: usize,
    /// The outputs the node marked silent, summed over the calls it was called for.
    pub silenced: usize,
    /// The calls after which the node reported idle, whether the rig then skipped it or not.
    pub reported: usize,
}

/// The output of the node over `script` as the renderer calls it: an input whose samples are
/// exact zeros is marked silent, the node is skipped once it has reported idle while every input
/// is silent, and an output the node marks silent reads as zeros.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn render_honouring_idle<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> Rendered {
    let mut seen = Rendered {
        blocks: Vec::new(),
        skipped: 0,
        silenced: 0,
        reported: 0,
    };
    through_rig(
        instance,
        config,
        shape,
        script,
        Pass::HONOURING,
        0,
        |_, _, rig, wiring| {
            seen.blocks.push(
                plane_bits(rig, wiring)
                    .concat()
                    .into_iter()
                    .map(f64::from_bits)
                    .collect(),
            );
            if rig.is_skipped() {
                seen.skipped += 1;
            } else {
                seen.reported += usize::from(rig.has_reported_idle());
                // An in-place port has no silent mark.
                seen.silenced += wiring
                    .outputs
                    .iter()
                    .filter(|&&port| matches!(port, Port::Apart(port) if rig.audio_output_is_silent(port)))
                    .count();
            }
        },
    );
    seen
}
