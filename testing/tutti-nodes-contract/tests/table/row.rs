//! What an entry states and the checks it runs.

use crate::sinks::Sink;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use tutti_buffers::{AtomicSample, Float};
use tutti_dsp_fir::FftFloat;
use tutti_dsp_sample::SamplePoint;
use tutti_graph_contract::{
    Change, Check, InputBlock, Instance, LatencyBy, Release as Ending, Shape, Source, check_node,
    f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    removal_ends_what_it_started, sound_between_silences, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioSink, Declaration, Node, OutputFrame, RenderConfig,
};
use tutti_nodes_contract::midi::{naks_the_time_it_sent, stops_what_it_started};
use tutti_nodes_contract::{render_honouring_idle, rendered_every_block};
use tutti_param::Controls;
use tutti_ump::Ump;
use tutti_units::{Frame, SampleRate, Samples};

/// A width every node of the repository is built at.
pub(crate) trait Width:
    Float + AtomicSample + FftFloat + rubato::Sample + SamplePoint<Self>
{
}

impl<F: Float + AtomicSample + FftFloat + rubato::Sample + SamplePoint<F>> Width for F {}

/// How the delay of an impulse through a node is read.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Measure {
    /// The first nonzero output sample, exactly: a causal response with a direct path, every frame
    /// before it exactly zero.
    Onset,
    /// The centre of the response's energy, to within half a frame: a linear-phase filter or a
    /// transform, which answers (by its ringing or its rounding) before its centre.
    Centre,
    /// As [`Centre`](Self::Centre), on one audio output of a node that splits its input.
    #[cfg(feature = "fft")]
    CentreOn(usize),
}

/// Whether an impulse can be read through a node.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Path {
    /// Audio in and audio out: the measured delay of an impulse is the latency.
    Impulse(Measure),
    /// Audio in and audio out, over a rate-independent medium, run oversampled: the group delay of
    /// a tone's fundamental is the latency. No impulse is read, for the medium keeps a remanence.
    GroupDelay,
    /// There is no delay to read, for the reason given; the declared latency is still checked.
    NoImpulse(&'static str),
}

/// The figures an entry states.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spec {
    label: &'static str,
    /// The audio inputs that carry sound; the ones after them are control inputs.
    signals: usize,
    /// The processing latency in frames at 48 kHz.
    latency: usize,
    path: Path,
    /// The furthest apart a sample, or a reading of a sink, of the two widths may be.
    bound: f64,
    /// The frames the two widths are compared over, where they part for good after them.
    horizon: Option<usize>,
    /// What the signal input reads where the two widths are compared, in place of the noise.
    sound: Option<Source>,
    /// The frames a sink's readings are compared over across cuts, and the frames between those
    /// every cut ends a block on.
    read: (usize, usize),
    /// Why the output depends on where the stream is cut, if it does.
    uncut: Option<&'static str>,
    /// Why the node gives nothing on its own, if it does not.
    silent_alone: Option<&'static str>,
    /// The checks of `check_node` the node does not pass by design, each with why.
    leaves: [Option<(Check, &'static str)>; 3],
    /// Why the node never rests, if it does not.
    never_rests: Option<&'static str>,
    /// The frame a node joins at, where its song is over by the frame `check_node` takes.
    joins_at: Option<u64>,
    /// Whether the event outputs give nothing to a node that joins.
    is_quiet_at_join: bool,
}

/// The widths of a node whose arithmetic is a few operations on values near 1.
const CLOSE: f64 = 1e-4;

/// A spec of `signals` signal inputs and `latency` frames of latency, read as `path` says.
const fn spec(label: &'static str, signals: usize, latency: usize, path: Path) -> Spec {
    Spec {
        label,
        signals,
        latency,
        path,
        bound: CLOSE,
        horizon: None,
        sound: None,
        // A tenth of a second in stretches of 16 ms.
        read: (4_800, 768),
        uncut: None,
        silent_alone: None,
        leaves: [None; 3],
        never_rests: None,
        joins_at: None,
        is_quiet_at_join: false,
    }
}

/// A node whose impulse response starts at the latency.
pub(crate) const fn onset(label: &'static str, signals: usize, latency: usize) -> Spec {
    spec(label, signals, latency, Path::Impulse(Measure::Onset))
}

/// A node whose impulse response is centred on the latency.
pub(crate) const fn centre(label: &'static str, signals: usize, latency: usize) -> Spec {
    spec(label, signals, latency, Path::Impulse(Measure::Centre))
}

/// A node whose response on its audio output `output` is centred on the latency.
#[cfg(feature = "fft")]
pub(crate) const fn centre_on(
    label: &'static str,
    signals: usize,
    latency: usize,
    output: usize,
) -> Spec {
    spec(
        label,
        signals,
        latency,
        Path::Impulse(Measure::CentreOn(output)),
    )
}

/// An oversampled node over a rate-independent medium, such as a hysteresis, whose filters delay by
/// the latency.
pub(crate) const fn group_delay(label: &'static str, signals: usize, latency: usize) -> Spec {
    spec(label, signals, latency, Path::GroupDelay)
}

/// A node no impulse is read through.
pub(crate) const fn no_impulse(
    label: &'static str,
    signals: usize,
    latency: usize,
    reason: &'static str,
) -> Spec {
    spec(label, signals, latency, Path::NoImpulse(reason))
}

impl Spec {
    /// The two widths are within `bound` of each other.
    pub(crate) const fn within(mut self, bound: f64) -> Self {
        self.bound = bound;
        self
    }

    /// The two widths are compared over the first `frames` frames.
    pub(crate) const fn over(mut self, frames: usize) -> Self {
        self.horizon = Some(frames);
        self
    }

    /// The two widths are compared with `sound` on the signal input.
    pub(crate) const fn sounding(mut self, sound: Source) -> Self {
        self.sound = Some(sound);
        self
    }

    /// A sink's readings are compared over `frames` frames, every cut ending a block on every
    /// multiple of `meet`.
    pub(crate) const fn read_over(mut self, frames: usize, meet: usize) -> Self {
        self.read = (frames, meet);
        self
    }

    /// The node does not pass `check`, for `reason`.
    pub(crate) const fn leaves_out(mut self, check: Check, reason: &'static str) -> Self {
        let mut at = 0;
        while self.leaves[at].is_some() {
            at += 1;
        }
        self.leaves[at] = Some((check, reason));
        self
    }

    /// The node never rests, for `reason`: no check of rest or of waking runs.
    pub(crate) const fn never_rests(mut self, reason: &'static str) -> Self {
        self.never_rests = Some(reason);
        self
    }

    /// The node is added at `frame` for the check of its first call.
    pub(crate) const fn joins_at(mut self, frame: u64) -> Self {
        self.joins_at = Some(frame);
        self
    }

    /// The node is checked for its first call with its event outputs said to be quiet, as it
    /// is at a join and not all along.
    pub(crate) const fn quiet_at_join(mut self) -> Self {
        self.is_quiet_at_join = true;
        self
    }

    /// The node gives nothing on its own, for `reason`: no check that compares its output runs.
    pub(crate) const fn silent_alone(mut self, reason: &'static str) -> Self {
        self.silent_alone = Some(reason);
        self
    }

    /// The output depends on where the stream is cut, for `reason`.
    pub(crate) const fn uncut(mut self, reason: &'static str) -> Self {
        self.uncut = Some(reason);
        self
    }
}

/// What the checks of one width need of the declaration.
struct Ports {
    shape: Shape,
    audio: bool,
    events: bool,
}

/// Rates far under any a sound card has, down to one under the lowest rate any range here starts
/// at, and the lowest one that leaves 30 Hz below itself.
const TINY_RATES: [f64; 3] = [0.001, 1.0, 30.0];

/// Prepares the node at each of the [`TINY_RATES`] and runs a block of it. A node may refuse such a
/// rate, and one that accepts it runs: neither panics.
pub(crate) fn takes_tiny_rates<F: Width>(spec: &Spec, node: impl Fn() -> Box<dyn Node<F>>) {
    let label = spec.label;
    for hz in TINY_RATES {
        let rate = SampleRate::new(hz).expect("a rate over 0 Hz");
        let usual = RenderConfig::default();
        let config = RenderConfig::new(rate, usual.max_block(), usual.mode());
        let ran = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let mut node = node();
            if let Ok(mut rig) = NodeRig::prepare(&mut node, config) {
                let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
                rig.run(Samples::new(64), start).expect("a block");
            }
        }));
        assert!(ran.is_ok(), "{label} panics at {hz} Hz");
    }
}

/// What `node` declares, prepared for the default configuration.
pub(crate) fn declared<F: Width>(mut node: Box<dyn Node<F>>) -> Declaration {
    let rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("the node prepares");
    rig.declaration().clone()
}

/// Writes of one knob.
struct Write {
    name: &'static str,
    /// The write the check of waking makes.
    near: Box<dyn FnOnce()>,
    /// A write far over the knob's value and one far under it, for a knob whose near write
    /// [`glides_through_rest`] does not hear.
    far: [Box<dyn FnOnce()>; 2],
}

thread_local!(
    /// The writes of the node built last, for [`glides_through_rest`].
    static KEPT: std::cell::RefCell<Vec<Write>> = Default::default()
);

/// The value of a knob that this row's sound and knobs never ask for, and another row's do.
pub(crate) const ANOTHER_ROW: f64 = f64::INFINITY;

/// A change of each knob and setting of `controls`, to the value `values` gives its name, or to
/// another its unit takes. A name whose value is [`ANOTHER_ROW`] is heard in another row of the
/// same node, and is written here only to be woken by it.
///
/// A knob states no range here, so a derived value may be one the node clamps to what it holds,
/// and the check of waking refuses a change nothing hears: an entry names a value then.
pub(crate) fn writes(controls: &(impl Controls + ?Sized), values: &[(&str, f64)]) -> Vec<Change> {
    let mut params = controls.params();
    // The changes of the control inputs come first, in order; the separation lists its mask, which
    // has no input, ahead of them.
    params.sort_by_key(|param| param.name() == "mask");
    for (name, _) in values {
        assert!(
            params.iter().any(|param| param.name() == *name),
            "`{name}`: no such knob or setting"
        );
    }
    params
        .into_iter()
        .map(|param| {
            let now = param.cell().load(Ordering::Relaxed);
            // Up from 0 before down, for a time or a count that does not go below it.
            let derived = [
                now * 0.5,
                now + 0.25,
                now + 1.0,
                now - 0.25,
                now - 6.0,
                now - 1.0,
                now * 2.0,
                0.0,
                1.0,
                2.0,
            ];
            let elsewhere = values.contains(&(param.name(), ANOTHER_ROW));
            let named = values
                .iter()
                .find(|(name, value)| *name == param.name() && *value != ANOTHER_ROW);
            let value = match named {
                Some(&(name, value)) => {
                    assert!(
                        value != now && param.unit().accepts(value),
                        "`{name}`: {value} is not another value of it, from {now}"
                    );
                    value
                }
                None => derived
                    .into_iter()
                    .find(|&value| value != now && param.unit().accepts(value))
                    .unwrap_or_else(|| panic!("`{}`: no other value for {now}", param.name())),
            };
            // Named for the whole run of the tests.
            let name: &'static str = Box::leak(param.name().to_owned().into_boxed_str());
            let cell = param.cell().clone();
            // The first the unit takes; else the near write again.
            let write_of = |candidates: [f64; 3]| -> Box<dyn FnOnce()> {
                let far = candidates
                    .into_iter()
                    .find(|&far| far != now && param.unit().accepts(far))
                    .unwrap_or(value);
                let cell = cell.clone();
                Box::new(move || cell.store(far, Ordering::Relaxed))
            };
            let far = [
                write_of([now + 24.0, now * 8.0, 1.0]),
                write_of([now - 24.0, now * 0.125, 0.0]),
            ];
            let near = cell.clone();
            KEPT.with_borrow_mut(|kept| {
                kept.push(Write {
                    name,
                    near: Box::new(move || near.store(value, Ordering::Relaxed)),
                    far,
                });
            });
            let change = Change::new(name, move || cell.store(value, Ordering::Relaxed));
            let change = if elsewhere {
                change.cannot_be_heard(
                    "this row's sound and knobs never ask for it; another row of the node does",
                )
            } else {
                change
            };
            // A frozen reverb never rests again.
            if name == "frozen" {
                change.with_sound()
            } else {
                change
            }
        })
        .collect()
}

/// The control inputs the row names as unread, each by the name of its knob, as the places
/// [`Instance::with_unread_control_input`] takes. The knobs with a control input are listed in the
/// order of the inputs.
pub(crate) fn unread_inputs(
    controls: &(impl Controls + ?Sized),
    unread: &[(&str, &'static str)],
) -> Vec<(usize, &'static str)> {
    let mut params = controls.params();
    // The separation lists its mask, which has no input, ahead of its knobs that have one.
    params.sort_by_key(|param| param.name() == "mask");
    unread
        .iter()
        .map(|&(name, reason)| {
            let input = params.iter().position(|param| param.name() == name);
            (
                input.unwrap_or_else(|| panic!("`{name}`: no such knob")),
                reason,
            )
        })
        .collect()
}

/// The node of `built` with `write` made to its knobs, so that it rests within the checks'
/// silences.
pub(crate) fn set<N, C>((node, controls): (N, C), write: impl FnOnce(&C)) -> (N, C) {
    write(&controls);
    (node, controls)
}

/// Every check `check_node` knows.
const CHECKS: [Check; 12] = [
    Check::Outputs,
    Check::Allocation,
    Check::NonFinite,
    Check::Latency,
    Check::SilentControl,
    Check::Cut,
    Check::FirstCall,
    Check::Idle,
    Check::Wakes,
    Check::F32AndF64,
    Check::EventRate,
    Check::Release,
];

/// What builds an entry's node with what its checks give it, at the width `F`.
type Make<F> = fn() -> Instance<F>;
/// What builds the node with a change of each of its knobs.
type Turned = fn() -> (Instance<f32>, Vec<Change>);

/// Every check that applies to the node the entry builds, at `f32`, with `f64` beside it.
fn whole_node(
    spec: &Spec,
    (narrow, wide, turned): (Make<f32>, Make<f64>, Turned),
    sinks: Option<Sinks>,
    released: bool,
    shape: Shape,
) {
    let latency = match spec.path {
        Path::Impulse(Measure::Onset) => LatencyBy::Onset,
        Path::Impulse(Measure::Centre) => LatencyBy::Centre,
        #[cfg(feature = "fft")]
        Path::Impulse(Measure::CentreOn(output)) => LatencyBy::CentreOfOutput(output),
        Path::GroupDelay => LatencyBy::GroupDelay,
        Path::NoImpulse(reason) => LatencyBy::NotRead(reason),
    };
    let read = spec.read;
    let mut check = match sinks {
        None => check_node(shape, latency, narrow).agrees_with_f64(
            spec.bound,
            spec.horizon.map(Samples::new),
            wide,
        ),
        Some((narrow, wide)) => check_node(shape, latency, move || narrow().read_over(read))
            .agrees_with_f64(spec.bound, None, move || wide().read_over(read)),
    };
    let mut left: Vec<(Check, &'static str)> = spec.leaves.into_iter().flatten().collect();
    if let Some(reason) = spec.uncut {
        left.push((Check::Cut, reason));
    }
    if let Some(reason) = spec.silent_alone {
        for check in CHECKS {
            if !matches!(check, Check::Allocation | Check::Latency | Check::Release) {
                left.push((check, reason));
            }
        }
    }
    if spec.sound.is_some() {
        left.push((Check::F32AndF64, "compared with the entry's sound instead"));
    }
    if released {
        left.push((Check::Release, "run with what the entry says it releases"));
    }
    if spec.joins_at.is_some() || spec.is_quiet_at_join {
        left.push((Check::FirstCall, "run as the entry says it joins"));
        let is_quiet = spec.is_quiet_at_join;
        let joining = move || {
            let instance = narrow();
            if is_quiet {
                instance.with_quiet_event_outputs()
            } else {
                instance
            }
        };
        let frame = Frame::new(spec.joins_at.unwrap_or(48_611));
        first_call_equals_silence_before(joining, shape, RenderConfig::default(), frame)
            .unwrap_or_else(|failure| panic!("{}: {failure}", spec.label));
    }
    let knobs = turned().1.len();
    if let Some(reason) = spec.never_rests {
        left.push((Check::Wakes, reason));
    } else if knobs == 0 {
        left.push((Check::Wakes, "it has no knob or setting"));
    } else {
        check = check.changes(spec.bound, turned);
    }
    for &(out, reason) in &left {
        check = check.leave_out(out, reason);
    }
    let report = check.run().unwrap_or_else(|failure| {
        panic!("{}: {failure}", spec.label);
    });
    println!("{}: {report:?}", spec.label);
    if spec.silent_alone.is_none() {
        assert_eq!(
            report.not_applicable.contains(&Check::Idle),
            spec.never_rests.is_some(),
            "{}: an entry says that its node never rests, and why, exactly where it never does",
            spec.label,
        );
    }
    assert!(
        report.not_given.is_empty(),
        "{}: {:?} was not given",
        spec.label,
        report.not_given
    );
}

/// The checks of one width.
fn one_width<F: Width>(spec: &Spec, make: fn() -> Instance<F>, declared: Declaration) -> Ports {
    let config = RenderConfig::default();
    assert_eq!(
        declared.latency().get().get(),
        spec.latency,
        "{}: the declared latency is not the stated one",
        spec.label,
    );
    // A node's main input is its first signal, and a node of controls alone has none, so that no
    // graph wires a signal into a control unasked.
    let first = declared.audio_inputs().iter().next();
    assert_eq!(
        declared.main_audio_input(),
        first
            .filter(|_| spec.signals > 0)
            .map(|(port, _)| AudioSink::Input(port)),
        "{}: the main audio input",
        spec.label,
    );
    let ports = Ports {
        shape: Shape::new(spec.signals, declared.audio_inputs().len() - spec.signals),
        audio: !declared.audio_outputs().is_empty(),
        events: !declared.event_outputs().is_empty(),
    };
    match spec.path {
        Path::Impulse(Measure::Onset) => {
            latency_is_as_declared(make, ports.shape, config, LatencyBy::Onset).unwrap()
        }
        Path::Impulse(Measure::Centre) => {
            latency_is_as_declared(make, ports.shape, config, LatencyBy::Centre).unwrap()
        }
        #[cfg(feature = "fft")]
        Path::Impulse(Measure::CentreOn(output)) => {
            latency_is_as_declared(make, ports.shape, config, LatencyBy::CentreOfOutput(output))
                .unwrap();
        }
        Path::GroupDelay => {
            latency_is_as_declared(make, ports.shape, config, LatencyBy::GroupDelay).unwrap()
        }
        Path::NoImpulse(_) => {}
    }
    if let Some(reason) = spec.silent_alone {
        println!("not exercised: {reason}");
        process_does_not_allocate(make, ports.shape, config).unwrap();
        return ports;
    }
    if ports.audio {
        writes_every_output_sample(make, ports.shape, config).unwrap();
    }
    if (ports.audio || ports.events) && spec.uncut.is_none() {
        output_does_not_depend_on_the_cut(make, ports.shape, config).unwrap();
    }
    process_does_not_allocate(make, ports.shape, config).unwrap();
    ports
}

/// The reading checks of one width of a sink.
fn readings<F: Width>(spec: &Spec, make: fn() -> Sink<F>, shape: Shape) {
    let config = RenderConfig::default();
    let make = || make().read_over(spec.read);
    output_does_not_depend_on_the_cut(make, shape, config).unwrap();
    non_finite_input_does_not_latch(make, shape, config).unwrap();
    let summary = idle_is_honest(make, shape, config, &sound_between_silences(64, 320)).unwrap();
    assert_eq!(
        summary.skipped, 0,
        "{}: a sink never reports idle",
        spec.label
    );
}

/// What a node with an event output gives when a wire out of it is removed and when it is.
#[derive(Clone, Copy)]
pub(crate) enum Release {
    /// A Note Off for each note sounding, as [`removal_ends_what_it_started`] has it, for the node this
    /// builds and the input it is fed.
    Notes(fn() -> Box<dyn Node<f32>>, fn() -> Vec<(u64, Ump)>),
    /// A Stop to the receivers told to play, as [`stops_what_it_started`] has it, for the node
    /// this builds.
    Stop(fn() -> Box<dyn Node<f32>>),
    /// A NAK to the receivers told that time runs, as [`naks_the_time_it_sent`] has it, for the
    /// node this builds.
    Nak(fn() -> Box<dyn Node<f32>>),
    /// Nothing: the node sends no note and starts no receiver, for the reason given, so it asks
    /// for no final call.
    Nothing(&'static str),
}

/// Holds an entry's release against the node's declaration and runs it.
fn release(spec: &Spec, release: Option<Release>, events: bool, asks: bool) {
    match release {
        Some(Release::Notes(make, input)) => {
            assert!(asks, "{}: the node asks for no final call", spec.label);
            let ending = Ending::NotesOff { input: input() };
            let released = removal_ends_what_it_started(make, &ending, 2).unwrap();
            println!("{}: {released:?}", spec.label);
        }
        Some(Release::Stop(make)) => {
            assert!(asks, "{}: the node asks for no final call", spec.label);
            stops_what_it_started(make, 2);
        }
        Some(Release::Nak(make)) => {
            assert!(asks, "{}: the node asks for no final call", spec.label);
            naks_the_time_it_sent(make, 2);
        }
        Some(Release::Nothing(reason)) => {
            assert!(events, "{}: the node has no event output", spec.label);
            assert!(!asks, "{}: the node asks for a final call", spec.label);
            println!("{}: releases nothing: {reason}", spec.label);
        }
        None => assert!(
            !events,
            "{}: the entry of a node with an event output says what it releases",
            spec.label,
        ),
    }
}

/// The two widths of a sink: the node and what reads it.
pub(crate) type Sinks = (fn() -> Sink<f32>, fn() -> Sink<f64>);

/// Runs the checks of an entry.
pub(crate) fn check(
    spec: &Spec,
    (narrow, wide, turned): (Make<f32>, Make<f64>, Turned),
    sinks: Option<Sinks>,
    released: Option<Release>,
    (narrow_ports, wide_ports): (Declaration, Declaration),
) {
    // The harness prints this for a test that fails, which names the entry.
    println!("entry: {} {spec:?}", spec.label);
    if let Path::NoImpulse(reason) = spec.path {
        println!("no impulse: {reason}");
    }
    let asks = wide_ports.final_call().is_some();
    one_width(spec, narrow, narrow_ports);
    let ports = one_width(spec, wide, wide_ports);
    release(spec, released, ports.events, asks);
    whole_node(
        spec,
        (narrow, wide, turned),
        sinks,
        released.is_some(),
        ports.shape,
    );
    if ports.audio || ports.events {
        if spec.silent_alone.is_none() && spec.sound.is_some() {
            widths(spec, narrow, wide, ports.shape);
        }
        assert!(
            sinks.is_none(),
            "{}: a node with outputs gives no readings",
            spec.label,
        );
        return;
    }
    let Some((_, wide)) = sinks else {
        panic!("{}: the entry of a sink gives its readings", spec.label);
    };
    // `whole_node` ran the node at `f32`.
    readings(spec, wide, ports.shape);
}

/// Compares the outputs of the two widths, with the sound and over the horizon the entry states.
fn widths(spec: &Spec, narrow: fn() -> Instance<f32>, wide: fn() -> Instance<f64>, shape: Shape) {
    fn sounding<F: Width>(sound: Option<Source>, instance: Instance<F>) -> Instance<F> {
        match sound {
            Some(sound) => instance.with_sound(0, sound),
            None => instance,
        }
    }
    let config = RenderConfig::default();
    let narrow = || sounding(spec.sound, narrow());
    let wide = || sounding(spec.sound, wide());
    let horizon = spec.horizon.map(Samples::new);
    f32_agrees_with_f64(narrow, wide, shape, config, horizon, spec.bound).unwrap();
}

/// One entry of the table: the node's type, its figures and how it is built at the width `F`, with
/// an optional `unread` that names the control inputs the row cannot show to be read, and an
/// optional `with` that gives the instance its events or sounds. A sink's entry names its
/// `sink` as well, what builds it with its readings. A `rest` builds the node for
/// [`glides_through_rest`] alone, where the entry's own takes too long to come to rest.
macro_rules! row {
    (@rest $own:ident) => {
        $own
    };
    (@rest $own:ident, $rest:expr) => {{
        let _ = $own;
        $rest
    }};
    (@release) => {
        None
    };
    (@release $release:expr) => {
        Some($release)
    };
    (@sinks) => {
        None
    };
    (@sinks $sink:ident) => {
        Some(($sink::<f32>, $sink::<f64>))
    };
    (@values) => {
        &[]
    };
    (@values $values:expr) => {
        &$values
    };
    (@build [$($values:expr)?] [$($unread:expr)?] make $make:expr) => {
        (
            $make,
            Vec::<tutti_graph_contract::Change>::new(),
            Vec::<(usize, &'static str)>::new(),
        )
    };
    (@build [$($values:expr)?] [$($unread:expr)?] knobs $built:expr) => {{
        let (node, controls) = $built;
        (
            node,
            $crate::row::writes(&controls, row!(@values $($values)?)),
            $crate::row::unread_inputs(&controls, row!(@values $($unread)?)),
        )
    }};
    (node: $node:ty, spec: $spec:expr, $how:ident: $make:expr $(, writes: $values:tt)? $(, unread: $unread:tt)? $(, with: $with:expr)? $(, sink: $sink:ident)? $(, release: $release:expr)? $(, rest: $rest:expr)? $(,)?) => {{
        fn turned<F: $crate::row::Width>()
        -> (tutti_graph_contract::Instance<F>, Vec<tutti_graph_contract::Change>) {
            let (node, changes, unread): ($node, _, _) =
                row!(@build [$($values)?] [$($unread)?] $how $make);
            let instance = unread.into_iter().fold(
                tutti_graph_contract::Instance::new(node),
                |instance, (input, reason)| instance.with_unread_control_input(input, reason),
            );
            $(let instance = ($with)(instance);)?
            (instance, changes)
        }
        fn make<F: $crate::row::Width>() -> tutti_graph_contract::Instance<F> {
            turned::<F>().0
        }
        fn declared<F: $crate::row::Width>() -> tutti_graph_node::Declaration {
            let (node, ..): ($node, _, _) =
                row!(@build [$($values)?] [$($unread)?] $how $make);
            $crate::row::declared::<F>(Box::new(node))
        }
        fn boxed<F: $crate::row::Width>() -> Box<dyn tutti_graph_node::Node<F>> {
            let (node, ..): ($node, _, _) =
                row!(@build [$($values)?] [$($unread)?] $how $make);
            Box::new(node)
        }
        $crate::row::takes_tiny_rates::<f32>(&$spec, boxed::<f32>);
        $crate::row::check(
            &$spec,
            (make::<f32>, make::<f64>, turned::<f32>),
            row!(@sinks $($sink)?),
            row!(@release $($release)?),
            (declared::<f32>(), declared::<f64>()),
        );
        fn turned_wide() -> (
            tutti_graph_contract::Instance<f64>,
            Vec<tutti_graph_contract::Change>,
        ) {
            turned::<f64>()
        }
        $crate::row::glides_through_rest(
            &$spec,
            declared::<f64>(),
            row!(@rest turned_wide $(, $rest)?),
        );
    }};
}
pub(crate) use row;

/// The blocks of sound before the silence.
const LOUD: usize = 4;

/// The sound after the silence lasts this many frames, and at least [`FEWEST_BLOCKS_AFTER`] blocks.
const FRAMES_AFTER: usize = 4_800;
/// As [`FRAMES_AFTER`], for a knob not heard in that long.
const LONG_FRAMES_AFTER: usize = 48_000;
const FEWEST_BLOCKS_AFTER: usize = 24;

/// How far a node that rested may be from one that did not.
const APART: f64 = 1e-4;

/// The block lengths, each with the most silent blocks it waits for a rest. Short blocks find a
/// short glide; long ones reach the rest of a long tail.
const BLOCK_LENGTHS: [(usize, usize); 3] = [(4, 6_000), (64, 3_000), (512, 4_000)];

/// The entries run at the last of the [`BLOCK_LENGTHS`] although they rest at a shorter one: only
/// there does a block reach past their pre-delay. An entry that rests at no shorter length is run
/// there without being named.
const WITH_PRE_DELAY: [&str; 5] = [
    "convolution reverb",
    "freeverb",
    "plate",
    "shimmer",
    "spring",
];

/// Where a knob is written, in blocks from the first block a node with no write is skipped at.
const WRITES: [isize; 4] = [-16, -4, -1, 1];

/// When the sound comes back, in blocks after the first block the written node is skipped at.
const BACK: [usize; 2] = [1, 8];

/// A knob of an entry at which a rest is known to differ.
struct KnownDifference {
    label: &'static str,
    /// The start of the knob's name.
    knob: &'static str,
    /// The block length it differs at; `None` for every one the entry rests at.
    block: Option<usize>,
    /// The most a sample differs by, at the write of the check of waking.
    at_most: f64,
    reason: &'static str,
}

const KNOWN_DIFFERENCES: [KnownDifference; 4] = [
    phaser("depth", 0.43),
    phaser("feedback", 0.13),
    phaser("rate", 0.0011),
    // The bound is for the table's own write, of +0.25 dB on noise. A write of +24 dB on the same
    // noise differs by up to 0.1, and on a constant input by over 1.
    KnownDifference {
        label: "graphic eq",
        knob: "gains.",
        block: None,
        at_most: 0.0015,
        reason: "a band at 0 dB rings in its states unheard, so its stated tail is over at once \
                 and the rest empties them; a gain written then would have brought them up",
    },
];

const fn phaser(knob: &'static str, at_most: f64) -> KnownDifference {
    KnownDifference {
        label: "phaser",
        knob,
        block: Some(4),
        at_most,
        reason: "in a call shorter than 16 frames, a write off the grid to a resting node is \
                 taken only when the sound comes back: `Idle::rest_runner` returns early and \
                 drops that the runner now ramps",
    }
}

/// The entries that rest at none of the [`BLOCK_LENGTHS`], each with why. Their knobs have no case.
const NEVER_RESTS: [(&str, &str); 4] = [
    (
        "hysteresis",
        "its tail is unbounded: the iron keeps a remanence",
    ),
    (
        "hysteresis, X8",
        "its tail is unbounded: the iron keeps a remanence",
    ),
    ("level meter", "a sink never reports idle"),
    ("stereo meter", "a sink never reports idle"),
];

const RELEASED_BEFORE_A_REST: &str = "the envelope has fallen to nothing before the node rests";
const FROZEN: &str = "a frozen reverb does not rest";
const NEVER_CLOSES: &str = "its threshold is at the level of silence, so it never closes";
const HELD_BY_ITS_GATE: &str = "the gate holds the gain of the quiet noise where it is";

/// The knobs whose writes are not heard in the sound that comes back, so that their cases compare
/// nothing, each with why. A frozen reverb has no case at all: it does not rest.
const NEVER_HEARD: [(&str, &str, &str); 17] = [
    (
        "pitch shifter",
        "mix",
        "without a shift the mix has one sound to choose between",
    ),
    ("envelope", "release", RELEASED_BEFORE_A_REST),
    ("fdn", "frozen", FROZEN),
    ("freeverb", "frozen", FROZEN),
    ("plate", "frozen", FROZEN),
    ("gate, opened by silence", "attack", NEVER_CLOSES),
    ("gate, opened by silence", "hold", NEVER_CLOSES),
    ("gate, opened by silence", "range", NEVER_CLOSES),
    ("gate, opened by silence", "release", NEVER_CLOSES),
    (
        "harmonic and percussive separation",
        "margin",
        "a soft mask reads no margin",
    ),
    (
        "harmonic and percussive separation, binary",
        "power",
        "a binary mask reads no power",
    ),
    ("leveller, gated", "attack", HELD_BY_ITS_GATE),
    ("leveller, gated", "max_boost", HELD_BY_ITS_GATE),
    ("leveller, gated", "max_cut", HELD_BY_ITS_GATE),
    ("leveller, gated", "release", HELD_BY_ITS_GATE),
    (
        "leveller, quiet",
        "attack",
        "the attack is the time of a fall, and the gain only rises",
    ),
    (
        "leveller, quiet",
        "max_cut",
        "quiet noise is only turned up, so no limit on the cut is reached",
    ),
];

/// What the cases of one knob found.
#[derive(Default)]
struct KnobCases {
    /// Whether a write changed what the node gives after the silence.
    is_heard: bool,
    /// The writes that had a case: none where every one keeps the node awake.
    cases: usize,
    /// The furthest a rested node was from the awake one, at each of the [`BLOCK_LENGTHS`].
    apart: [f64; BLOCK_LENGTHS.len()],
}

/// The rest of one entry at one block length.
struct EntryRest<'a> {
    built: &'a dyn Fn() -> (Instance<f64>, Vec<Write>),
    shape: Shape,
    block: usize,
    longest: usize,
    /// The first silent block a node with no write is skipped at.
    first: usize,
}

impl EntryRest<'_> {
    fn script(&self, silent: usize, after: usize) -> Vec<InputBlock> {
        let sound = InputBlock::new(self.block, Source::Noise(0.5), Source::Silence);
        let mut blocks = vec![sound; LOUD];
        blocks.extend(vec![
            InputBlock::new(
                self.block,
                Source::Silence,
                Source::Silence
            );
            silent
        ]);
        blocks.extend(vec![sound; after]);
        blocks
    }

    /// Writes the knob at `index` around the rest, brings the sound back after the written node
    /// has rested too, and compares with the same node called on every block.
    fn write(&self, index: usize, far: Option<usize>, at: usize, found: &mut KnobCases) {
        let config = RenderConfig::default();
        let render = |instance, blocks: &[InputBlock]| {
            render_honouring_idle::<f64>(instance, self.shape, config, blocks)
        };
        let called_every_block = |instance, blocks: &[InputBlock]| {
            rendered_every_block::<f64>(instance, self.shape, config, blocks)
        };
        let block = self.block;
        let frames_after = if far.is_some() {
            LONG_FRAMES_AFTER
        } else {
            FRAMES_AFTER
        };
        let after = (frames_after / block).max(FEWEST_BLOCKS_AFTER);
        for offset in WRITES {
            let Some(write) = self.first.checked_add_signed(offset) else {
                continue;
            };
            let tweaked = || {
                let (node, mut writes) = (self.built)();
                let write_of_knob = writes.swap_remove(index);
                let store = match far {
                    Some(side) => write_of_knob.far.into_iter().nth(side).expect("two"),
                    None => write_of_knob.near,
                };
                node.with_tweak_at(((LOUD + write) * block) as u64, store)
            };
            // The first block the written node is skipped at after the write. Most rest soon, so
            // a short silence is tried before the longest.
            let before_the_write = write.saturating_sub(self.first);
            let short = self.longest.min(2 * self.first + 64);
            let Some((silence, skipped)) = [short, self.longest].into_iter().find_map(|silence| {
                let skipped = render(tweaked(), &self.script(silence, 0)).skipped;
                (skipped > before_the_write).then_some((silence, skipped))
            }) else {
                // The write keeps the node awake.
                continue;
            };
            let again = silence - (skipped - before_the_write);
            found.cases += 1;
            for gap in BACK {
                let silent = again.max(write) + gap;
                let blocks = self.script(silent, after);
                let awake = called_every_block(tweaked(), &blocks);
                let rested = render(tweaked(), &blocks).blocks;
                for (rested, awake) in rested.iter().zip(&awake).skip(LOUD + silent) {
                    for (x, y) in rested.iter().zip(awake) {
                        found.apart[at] = found.apart[at].max((x - y).abs());
                    }
                }
                if !found.is_heard {
                    let unwritten = called_every_block((self.built)().0, &blocks);
                    found.is_heard = awake
                        .iter()
                        .zip(&unwritten)
                        .skip(LOUD + silent)
                        .any(|(x, y)| x.iter().zip(y).any(|(x, y)| (x - y).abs() > APART));
                }
            }
        }
    }
}

/// Writes each knob of the node around the time it rests, brings the sound back after the written
/// node has rested too, and compares with the same node called on every block: a rest may not end
/// the glide of any knob. An entry that never rests, and a knob that is never heard, are named in
/// the lists above.
pub(crate) fn glides_through_rest(
    spec: &Spec,
    declared: Declaration,
    turned: fn() -> (Instance<f64>, Vec<Change>),
) {
    let (label, signals) = (spec.label, spec.signals);
    let inputs = declared.audio_inputs();
    let built = || {
        KEPT.with_borrow_mut(Vec::clear);
        let node = turned().0;
        (node, KEPT.take())
    };
    let names: Vec<&str> = built().1.iter().map(|write| write.name).collect();
    if signals == 0 || names.is_empty() {
        return;
    }
    let shape = Shape::new(signals, inputs.len() - signals);
    let config = RenderConfig::default();
    let mut rests: Vec<(usize, EntryRest<'_>)> = Vec::new();
    for (at, (block, longest)) in BLOCK_LENGTHS.into_iter().enumerate() {
        let is_last = at + 1 == BLOCK_LENGTHS.len();
        if is_last && !rests.is_empty() && !WITH_PRE_DELAY.contains(&label) {
            continue;
        }
        let mut rest = EntryRest {
            built: &built,
            shape,
            block,
            longest,
            first: 0,
        };
        let silence = rest.script(longest, 0);
        let skipped = render_honouring_idle::<f64>(turned().0, shape, config, &silence).skipped;
        if skipped > 0 {
            rest.first = longest - skipped;
            rests.push((at, rest));
        }
    }
    let mut wrong: Vec<String> = Vec::new();
    let listed = NEVER_RESTS.iter().any(|&(entry, _)| entry == label);
    if rests.is_empty() != listed {
        wrong.push(if listed {
            "comes to rest: take it out of NEVER_RESTS".to_owned()
        } else {
            "comes to rest at none of the BLOCK_LENGTHS, so no knob of it has a case".to_owned()
        });
    }
    let mut found: Vec<KnobCases> = names.iter().map(|_| KnobCases::default()).collect();
    for (index, found) in found.iter_mut().enumerate() {
        for &(at, ref rest) in &rests {
            rest.write(index, None, at, found);
        }
        // Again for a knob not heard: writes further from its value, listened to for longer.
        for side in 0..2 {
            for &(at, ref rest) in &rests {
                if !found.is_heard {
                    rest.write(index, Some(side), at, found);
                }
            }
        }
    }
    if !rests.is_empty() {
        for (name, found) in names.iter().zip(&found) {
            let listed = NEVER_HEARD
                .iter()
                .any(|&(entry, knob, _)| entry == label && knob == *name);
            if found.is_heard == listed {
                wrong.push(if listed {
                    format!("{name} is heard: take it out of NEVER_HEARD")
                } else {
                    format!("{name} is heard in no case")
                });
            }
        }
        for &(_, knob, _) in NEVER_HEARD.iter().filter(|&&(entry, ..)| entry == label) {
            if !names.contains(&knob) {
                wrong.push(format!("NEVER_HEARD names {knob}, which is no knob of it"));
            }
        }
    }
    let exceptions: Vec<&KnownDifference> = KNOWN_DIFFERENCES
        .iter()
        .filter(|differs| differs.label == label)
        .collect();
    let mut is_seen = vec![false; exceptions.len()];
    for (name, found) in names.iter().zip(&found) {
        for (&(block, _), &apart) in BLOCK_LENGTHS.iter().zip(&found.apart) {
            if apart <= APART {
                continue;
            }
            let excused = exceptions.iter().position(|differs| {
                name.starts_with(differs.knob)
                    && differs.block.is_none_or(|of| of == block)
                    && apart <= differs.at_most
            });
            match excused {
                Some(index) => is_seen[index] = true,
                None => wrong.push(format!(
                    "{name} written around a rest differs by {apart} at blocks of {block}"
                )),
            }
        }
    }
    for (differs, is_seen) in exceptions.iter().zip(is_seen) {
        if !is_seen {
            wrong.push(format!(
                "{} no longer differs: drop the exception ({})",
                differs.knob, differs.reason
            ));
        }
    }
    assert!(wrong.is_empty(), "{label}:\n  {}", wrong.join("\n  "));
}
