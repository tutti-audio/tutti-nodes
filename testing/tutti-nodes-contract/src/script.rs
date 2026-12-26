//! What a check feeds a node: the node, the shape of its inputs and the blocks of a script.

use std::fmt;
use tutti_buffers::{Float, PlanesMut};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    AudioInPlace, AudioInput, AudioOutput, Declaration, EventInPlace, EventInput, EventOutput, Node,
};
use tutti_ump::Ump;
use tutti_units::Samples;

/// A hook that runs once, before the call that starts at its frame of the script.
pub(crate) struct TweakAt {
    frame: u64,
    /// `None` once it has run.
    tweak: Option<Box<dyn FnOnce()>>,
}

/// A node under test, with the hook that moves its controls between blocks.
pub struct Instance<F: Float> {
    pub(crate) node: Box<dyn Node<F>>,
    pub(crate) tweak: Box<dyn FnMut(usize)>,
    pub(crate) tweaks_at: Vec<TweakAt>,
    /// The events of each event input, by the position of the port, each list sorted by the frame
    /// of the script its offset counts.
    pub(crate) events: Vec<Vec<Timed<Ump>>>,
    /// What each signal input reads, by the position of the port, wherever a script gives it noise.
    pub(crate) sounds: Vec<Option<Source>>,
    /// Whether the event outputs give nothing.
    pub(crate) quiet_events: bool,
}

impl<F: Float> fmt::Debug for Instance<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instance").finish_non_exhaustive()
    }
}

impl<F: Float> Instance<F> {
    /// A node whose controls stay where its constructor put them.
    pub fn new(node: impl Node<F> + 'static) -> Self {
        Self {
            node: Box::new(node),
            tweak: Box::new(|_| {}),
            tweaks_at: Vec::new(),
            events: Vec::new(),
            sounds: Vec::new(),
            quiet_events: false,
        }
    }

    /// Gives the signal input at `port` (the position among the signal inputs, from 0) `source`
    /// wherever a script gives it noise; silence and every other source stay as the script says.
    ///
    /// The checks that write their own scripts play noise, which some inputs cannot read as sound:
    /// noise of amplitude 0.5 never opens a gate that opens at 0.5.
    #[must_use]
    pub fn with_sound(mut self, port: usize, source: Source) -> Self {
        if self.sounds.len() <= port {
            self.sounds.resize(port + 1, None);
        }
        self.sounds[port] = Some(source);
        self
    }

    /// What the signal input at `port` reads where a script gives it `source`.
    pub(crate) fn sound_of(&self, port: usize, source: Source) -> Source {
        match (source, self.sounds.get(port)) {
            (Source::Noise(_), Some(&Some(sound))) => sound,
            _ => source,
        }
    }

    /// Gives the event input at `port` (the position among the node's event inputs, in the order it
    /// declares them) these events. The offset of each counts frames from the first block of the
    /// script, not from the start of a block: a check cuts the stream into blocks of its own, and
    /// every call gets the events that fall inside it, each at its offset within the call, as the
    /// renderer gives them. Events at one frame keep the order they are given in, those of an
    /// earlier call of this method first.
    ///
    /// The rig has room for one event per frame of the largest block in each call, and a check
    /// panics past it.
    #[must_use]
    pub fn with_events(
        mut self,
        port: usize,
        events: impl IntoIterator<Item = Timed<Ump>>,
    ) -> Self {
        if self.events.len() <= port {
            self.events.resize_with(port + 1, Vec::new);
        }
        self.events[port].extend(events);
        self.events[port].sort_by_key(|event| event.offset);
        self
    }

    /// Says that the node's event outputs give nothing: a check panics when one gives an event, and
    /// not, as for any other instance, when one gives none.
    ///
    /// For a node whose ports are another program's, such as a plugin's.
    #[must_use]
    pub const fn with_quiet_event_outputs(mut self) -> Self {
        self.quiet_events = true;
        self
    }

    /// The events of `port` in the frames `start..end` of the script, their offsets counted from
    /// `start`.
    pub(crate) fn events_in(
        &self,
        port: usize,
        start: u64,
        end: u64,
    ) -> impl Iterator<Item = Timed<Ump>> + '_ {
        self.events
            .get(port)
            .into_iter()
            .flatten()
            .filter(move |event| (start..end).contains(&frame_of(event)))
            .map(move |event| Timed {
                offset: Samples::new((frame_of(event) - start) as usize),
                value: event.value,
            })
    }

    /// Whether any event input is given an event in the frames `start..end` of the script.
    pub(crate) fn has_events_in(events: &[Vec<Timed<Ump>>], start: u64, end: u64) -> bool {
        events
            .iter()
            .flatten()
            .any(|event| (start..end).contains(&frame_of(event)))
    }

    /// Drops the events before `frame` of the script.
    pub(crate) fn drop_events_before(&mut self, frame: u64) {
        for events in &mut self.events {
            events.retain(|event| frame_of(event) >= frame);
        }
    }

    /// Calls `tweak` with the index of the block before each block of a script, so a check also
    /// drives a node whose cells move: `tweak` writes the cells the node's controls handle holds.
    /// Where the block ends is the script's, so a stream cut another way moves the cells at other
    /// frames: a check of the cut does not call it.
    #[must_use]
    pub fn with_tweak(mut self, tweak: impl FnMut(usize) + 'static) -> Self {
        self.tweak = Box::new(tweak);
        self
    }

    /// Calls `tweak` once, immediately before the call that starts at `frame` of the script
    /// (counted from the first block): a block of the script that `frame` falls inside is split in
    /// two calls there, so the cells move at that frame whatever the script's blocks are. A stream
    /// cut another way gives the same bits, and a check of the cut calls it.
    #[must_use]
    pub fn with_tweak_at(mut self, frame: u64, tweak: impl FnOnce() + 'static) -> Self {
        self.tweaks_at.push(TweakAt {
            frame,
            tweak: Some(Box::new(tweak)),
        });
        self
    }

    /// The frame, past `start` and before `end`, of the next tweak that has not run, if any.
    pub(crate) fn next_tweak_frame(&self, start: u64, end: u64) -> Option<u64> {
        self.tweaks_at
            .iter()
            .filter(|due| due.tweak.is_some() && due.frame > start && due.frame < end)
            .map(|due| due.frame)
            .min()
    }

    /// Runs the tweaks due at or before `frame`, in the order they were added.
    pub(crate) fn run_tweaks_due(&mut self, frame: u64) {
        for due in &mut self.tweaks_at {
            if due.frame <= frame
                && let Some(tweak) = due.tweak.take()
            {
                tweak();
            }
        }
    }
}

/// The frame of the script an event given to an [`Instance`] is at.
fn frame_of(event: &Timed<Ump>) -> u64 {
    event.offset.get() as u64
}

/// The audio inputs of a node: `signals` ports of any width, then `controls` mono control inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// The audio input ports that carry sound.
    pub signals: usize,
    /// The mono control inputs that follow them.
    pub controls: usize,
}

/// What an input reads over a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// Exact zeros, marked silent on the rig where a check marks.
    Silence,
    /// Noise in `-amplitude..amplitude`, the same for the same port, channel and frame.
    Noise(f64),
    /// One value in every sample, a NaN or an infinity for a block of non-finite input.
    Constant(f64),
    /// A 1.0 at this frame of the script (counted from the first block) and zeros elsewhere.
    Impulse(u64),
    /// Zeros before this frame of the script and 1.0 from it on.
    Step(u64),
    /// A sine of amplitude 1 and this many cycles per frame, from the first frame of the script.
    Sine(f64),
    /// A sine of this amplitude and this many cycles per frame, from the first frame of the script.
    Tone {
        /// The peak of the sine.
        amplitude: f64,
        /// The cycles it makes in a frame.
        cycles: f64,
    },
    /// One constant for each channel: channel `c` reads `levels[c]`, and a channel past the fourth
    /// reads 0.
    Levels([f64; 4]),
    /// A 1.0 at this frame of the script on this channel only, and zeros elsewhere.
    ImpulseOn(usize, u64),
    /// The noise of [`Noise`](Self::Noise) in `-amplitude..amplitude`, moved to a quarter of a
    /// `step` over the multiple of `step` below it: no sample is within a quarter of a step of a
    /// point where a staircase of that step, rounded to the nearest or downwards, changes. Both
    /// widths hold a sample exactly while `amplitude / step` is under `2^21`.
    BetweenSteps {
        /// The noise is in `-amplitude..amplitude` before it is moved.
        amplitude: f64,
        /// The step of the staircase.
        step: f64,
    },
}

impl Source {
    /// The sample of the input at position `port` (signals first, then controls), `channel` at
    /// the `frame` of the script.
    #[must_use]
    pub fn sample_at(self, port: usize, channel: usize, frame: u64) -> f64 {
        match self {
            Self::Silence => 0.0,
            Self::Noise(amplitude) => {
                let key = frame
                    ^ ((port as u64) << 56)
                    ^ ((channel as u64) << 48)
                    ^ 0x9E37_79B9_7F4A_7C15;
                amplitude * (2.0 * unit_interval(splitmix(key)) - 1.0)
            }
            Self::Constant(value) => value,
            Self::Impulse(at) => f64::from(frame == at),
            Self::Step(at) => f64::from(frame >= at),
            Self::Sine(cycles) => (std::f64::consts::TAU * cycles * frame as f64).sin(),
            Self::Tone { amplitude, cycles } => {
                amplitude * Self::Sine(cycles).sample_at(port, channel, frame)
            }
            Self::Levels(levels) => levels.get(channel).copied().unwrap_or(0.0),
            Self::ImpulseOn(on, at) => f64::from(channel == on && frame == at),
            Self::BetweenSteps { amplitude, step } => {
                let noise = Self::Noise(amplitude).sample_at(port, channel, frame);
                ((noise / step).floor() + 0.25) * step
            }
        }
    }
}

/// One block of a script.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// The frames of the block.
    pub frames: usize,
    /// What each signal input reads, in the order of the ports; a node has at most
    /// [`MAX_SIGNALS`].
    pub signals: [Source; MAX_SIGNALS],
    /// What each control input reads, in the order of the ports; a node has at most
    /// [`MAX_CONTROLS`].
    pub controls: [Source; MAX_CONTROLS],
}

/// The most signal inputs a step names: the signal and the key of a side-chain compressor, and the
/// four inputs of a mix.
pub const MAX_SIGNALS: usize = 4;

/// The most control inputs a step names: the thirty-five of a six-band multiband compressor.
pub const MAX_CONTROLS: usize = 35;

impl Step {
    /// A block of `frames` frames with `signal` on every signal input and `control` on every
    /// control input.
    #[must_use]
    pub const fn new(frames: usize, signal: Source, control: Source) -> Self {
        Self {
            frames,
            signals: [signal; MAX_SIGNALS],
            controls: [control; MAX_CONTROLS],
        }
    }

    /// The same block with the signal input `index` (from 0) reading `source`.
    #[must_use]
    pub const fn with_signal(mut self, index: usize, source: Source) -> Self {
        self.signals[index] = source;
        self
    }

    /// The same block with the control input `index` (from 0) reading `source`.
    #[must_use]
    pub const fn with_control(mut self, index: usize, source: Source) -> Self {
        self.controls[index] = source;
        self
    }
}

/// A script of blocks of every length from one frame to the largest block, with noise on the signal
/// inputs and the control inputs at `control`.
#[must_use]
pub fn standard_script(max_block: usize, control: Source) -> Vec<Step> {
    let lengths = [
        max_block,
        1,
        17.min(max_block),
        (max_block / 2).max(1),
        64.min(max_block),
        3.min(max_block),
        max_block,
        max_block,
        7.min(max_block),
        max_block,
    ];
    lengths
        .into_iter()
        .map(|frames| Step::new(frames, Source::Noise(0.5), control))
        .collect()
}

/// Three blocks of noise on every signal input, `silent_blocks` blocks of silence, three of noise
/// again and `silent_blocks` of silence, all of `block` frames, with the control inputs silent: a
/// node that rings out is called, reports idle, is skipped through the silence and is called
/// again with sound, twice.
#[must_use]
pub fn sound_between_silences(block: usize, silent_blocks: usize) -> Vec<Step> {
    let step = |signal| Step::new(block, signal, Source::Silence);
    let mut script = Vec::new();
    for _ in 0..2 {
        script.extend(vec![step(Source::Noise(0.5)); 3]);
        script.extend(vec![step(Source::Silence); silent_blocks]);
    }
    script
}

/// A port that is its own buffer, or one that is an input and the output in one.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Port<T, P> {
    Apart(T),
    InPlace(P),
}

/// The ports of a declaration, split by the shape.
pub(crate) struct Wiring {
    pub(crate) signals: Vec<Port<AudioInput, AudioInPlace>>,
    pub(crate) controls: Vec<AudioInput>,
    pub(crate) outputs: Vec<Port<AudioOutput, AudioInPlace>>,
    pub(crate) events: Vec<Port<EventInput, EventInPlace>>,
    pub(crate) event_outputs: Vec<Port<EventOutput, EventInPlace>>,
    /// The frames of the last call: what of an in-place port's buffer it left.
    pub(crate) frames: usize,
}

impl Wiring {
    /// The ports of `declaration`; panics when it does not fit `shape`.
    ///
    /// An in-place audio port is a signal input and an audio output: it is a signal after the
    /// audio inputs that carry sound, and an output after the audio outputs. An in-place event
    /// port is an event input and an event output, likewise after those.
    pub(crate) fn from_declaration(declaration: &Declaration, shape: Shape) -> Self {
        let inputs: Vec<_> = declaration.audio_inputs().iter().collect();
        let in_place: Vec<_> = declaration.audio_in_places().iter().collect();
        assert_eq!(
            inputs.len() + in_place.len(),
            shape.signals + shape.controls,
            "the node declares {} audio inputs and in-place ports, the shape names {} signals and {} controls",
            inputs.len() + in_place.len(),
            shape.signals,
            shape.controls,
        );
        assert!(
            in_place.len() <= shape.signals,
            "an in-place port carries sound, and the shape names {} signals for {} of them",
            shape.signals,
            in_place.len(),
        );
        let (apart, controls) = inputs.split_at(shape.signals - in_place.len());
        assert!(
            shape.signals <= MAX_SIGNALS,
            "a step names at most {MAX_SIGNALS} signal inputs"
        );
        assert!(
            shape.controls <= MAX_CONTROLS,
            "a step names at most {MAX_CONTROLS} control inputs"
        );
        for (port, map) in controls {
            assert_eq!(
                map.channels().count(),
                1,
                "control input {port:?} is not mono",
            );
        }
        let event_in_place = declaration.event_in_places().iter().map(|(port, _)| port);
        Self {
            signals: apart
                .iter()
                .map(|&(port, _)| Port::Apart(port))
                .chain(in_place.iter().map(|&(port, _)| Port::InPlace(port)))
                .collect(),
            controls: controls.iter().map(|&(port, _)| port).collect(),
            outputs: declaration
                .audio_outputs()
                .iter()
                .map(|(port, _)| Port::Apart(port))
                .chain(in_place.iter().map(|&(port, _)| Port::InPlace(port)))
                .collect(),
            events: declaration
                .event_inputs()
                .iter()
                .map(|(port, _)| Port::Apart(port))
                .chain(event_in_place.clone().map(Port::InPlace))
                .collect(),
            event_outputs: declaration
                .event_outputs()
                .iter()
                .map(|(port, _)| Port::Apart(port))
                .chain(event_in_place.map(Port::InPlace))
                .collect(),
            frames: 0,
        }
    }

    /// Every input in declaration order, the in-place ports after the signals, with whether it
    /// is a control.
    pub(crate) fn inputs(
        &self,
    ) -> impl Iterator<Item = (Port<AudioInput, AudioInPlace>, bool)> + '_ {
        self.signals
            .iter()
            .map(|&port| (port, false))
            .chain(self.controls.iter().map(|&port| (Port::Apart(port), true)))
    }

    /// The planes of the output at `position` as the last call left them.
    pub(crate) fn planes<F: Float>(&self, rig: &mut NodeRig<F>, position: usize) -> Vec<Vec<F>> {
        match self.outputs[position] {
            Port::Apart(port) => rig.audio_output(port).iter().map(<[F]>::to_vec).collect(),
            Port::InPlace(port) => rig
                .audio_in_place(port)
                .as_planes()
                .iter()
                .map(|plane| plane[..self.frames].to_vec())
                .collect(),
        }
    }

    /// The planes of every output, one after the other.
    pub(crate) fn all_planes<F: Float>(&self, rig: &mut NodeRig<F>) -> Vec<Vec<F>> {
        (0..self.outputs.len())
            .flat_map(|position| self.planes(rig, position))
            .collect()
    }

    /// The events the last call left at the event output at `position`.
    pub(crate) fn events_at<F: Float>(
        &self,
        rig: &mut NodeRig<F>,
        position: usize,
    ) -> Vec<Timed<Ump>> {
        // Every offset is inside the call, which is no longer than the largest block.
        let frames = rig.config().max_block().samples();
        let slots = match self.event_outputs[position] {
            Port::Apart(port) => rig.event_output(port),
            Port::InPlace(port) => rig.event_in_place(port),
        };
        slots
            .events(frames)
            .iter()
            .map(|event| Timed {
                offset: event.offset,
                value: *event.value,
            })
            .collect()
    }

    /// Whether every sample of every output of the last call is finite.
    pub(crate) fn has_finite_outputs<F: Float>(&self, rig: &mut NodeRig<F>) -> bool {
        self.all_planes(rig)
            .iter()
            .flatten()
            .all(|&x| Into::<f64>::into(x).is_finite())
    }
}

/// Writes `frames` frames of `source` into `planes`, from the `frame0`th frame of the script.
pub(crate) fn fill<F: Float>(
    planes: &mut PlanesMut<'_, F>,
    source: Source,
    port: usize,
    frame0: u64,
    frames: usize,
) {
    for channel in 0..planes.channels().count() {
        let plane = planes.plane_mut(channel);
        for (at, sample) in plane.iter_mut().take(frames).enumerate() {
            let value = source.sample_at(port, channel, frame0 + at as u64);
            // `from_design` saturates an infinity to the largest finite value.
            *sample = if value.is_finite() {
                F::from_design(value)
            } else {
                F::from_f32(value as f32)
            };
        }
    }
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The top 53 bits of `x` as a number in `0..1`.
fn unit_interval(x: u64) -> f64 {
    (x >> 11) as f64 / (1u64 << 53) as f64
}
