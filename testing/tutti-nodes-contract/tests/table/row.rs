//! What an entry states and the checks it runs.

use tutti_buffers::{AtomicSample, Float};
use tutti_dsp_fir::FftFloat;
use tutti_dsp_sample::SamplePoint;
use tutti_graph_node::{AudioSink, Node, RenderConfig};
#[cfg(feature = "fft")]
use tutti_nodes_contract::impulse_on_output_is_centred_on_latency;
use tutti_nodes_contract::{
    Instance, Shape, Sink, Source, declaration_of, f32_agrees_with_f64, f32_agrees_with_f64_over,
    f32_readings_agree_with_f64, fundamental_group_delay_is_latency,
    idle_reports_keep_the_readings, impulse_arrives_at_latency, impulse_is_centred_on_latency,
    naks_the_time_it_sent, non_finite_input_leaves_readings_finite,
    output_does_not_depend_on_the_cut, process_does_not_allocate,
    readings_do_not_depend_on_the_cut, releases_what_it_sounds, sound_between_silences,
    standard_script, stops_what_it_started, writes_every_output_sample,
};
use tutti_ump::Ump;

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

/// The checks of one width.
fn one_width<F: Width>(spec: &Spec, make: fn() -> Instance<F>) -> Ports {
    let config = RenderConfig::default();
    let declared = declaration_of(make(), config);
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
        shape: Shape {
            signals: spec.signals,
            controls: declared.audio_inputs().len() - spec.signals,
        },
        audio: !declared.audio_outputs().is_empty(),
        events: !declared.event_outputs().is_empty(),
    };
    match spec.path {
        Path::Impulse(Measure::Onset) => impulse_arrives_at_latency(make, ports.shape, config),
        Path::Impulse(Measure::Centre) => impulse_is_centred_on_latency(make, ports.shape, config),
        #[cfg(feature = "fft")]
        Path::Impulse(Measure::CentreOn(output)) => {
            impulse_on_output_is_centred_on_latency(make, ports.shape, config, output);
        }
        Path::GroupDelay => fundamental_group_delay_is_latency(make, ports.shape, config),
        Path::NoImpulse(_) => {}
    }
    if ports.audio {
        writes_every_output_sample(make, ports.shape, config);
    }
    if (ports.audio || ports.events) && spec.uncut.is_none() {
        output_does_not_depend_on_the_cut(make, ports.shape, config);
    }
    process_does_not_allocate(make, ports.shape, config);
    ports
}

/// The reading checks of one width of a sink.
fn readings<F: Width>(spec: &Spec, make: fn() -> Sink<F>, shape: Shape) {
    let config = RenderConfig::default();
    let (frames, meet) = spec.read;
    readings_do_not_depend_on_the_cut(make, shape, config, frames, meet);
    non_finite_input_leaves_readings_finite(make, shape, config, frames);
    let summary =
        idle_reports_keep_the_readings(make, shape, config, &sound_between_silences(64, 320));
    assert_eq!(
        summary.skipped, 0,
        "{}: a sink never reports idle",
        spec.label
    );
}

/// What a node with an event output gives when a wire out of it is removed and when it is.
#[derive(Clone, Copy)]
pub(crate) enum Release {
    /// A Note Off for each note sounding, as [`releases_what_it_sounds`] has it, for the node this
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
            let released = releases_what_it_sounds(make, &input(), 2);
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
    narrow: fn() -> Instance<f32>,
    wide: fn() -> Instance<f64>,
    sinks: Option<Sinks>,
    released: Option<Release>,
) {
    // The harness prints this for a test that fails, which names the entry.
    println!("entry: {} {spec:?}", spec.label);
    if let Path::NoImpulse(reason) = spec.path {
        println!("no impulse: {reason}");
    }
    one_width(spec, narrow);
    let ports = one_width(spec, wide);
    let asks = declaration_of(wide(), RenderConfig::default())
        .final_call()
        .is_some();
    release(spec, released, ports.events, asks);
    if ports.audio || ports.events {
        widths(spec, narrow, wide, ports.shape);
        assert!(
            sinks.is_none(),
            "{}: a node with outputs gives no readings",
            spec.label,
        );
        return;
    }
    let Some((narrow, wide)) = sinks else {
        panic!("{}: the entry of a sink gives its readings", spec.label);
    };
    readings(spec, narrow, ports.shape);
    readings(spec, wide, ports.shape);
    let config = RenderConfig::default();
    let script: Vec<_> = std::iter::repeat_n(
        standard_script(config.max_block().get(), Source::Silence),
        12,
    )
    .flatten()
    .collect();
    f32_readings_agree_with_f64(narrow, wide, ports.shape, config, &script, spec.bound);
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
    match spec.horizon {
        Some(frames) => {
            f32_agrees_with_f64_over(narrow, wide, shape, config, frames, spec.bound);
        }
        None => f32_agrees_with_f64(narrow, wide, shape, config, spec.bound),
    }
}

/// One entry of the table: the node's type, its figures and how it is built at the width `F`, with
/// an optional `with` that gives the instance its events or sounds. A sink's entry names its
/// `sink` as well, what builds it with its readings.
macro_rules! row {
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
    (node: $node:ty, spec: $spec:expr, make: $make:expr $(, with: $with:expr)? $(, sink: $sink:ident)? $(, release: $release:expr)? $(,)?) => {{
        fn make<F: $crate::row::Width>() -> tutti_nodes_contract::Instance<F> {
            let node: $node = $make;
            let instance = tutti_nodes_contract::Instance::new(node);
            $(let instance = ($with)(instance);)?
            instance
        }
        $crate::row::check(
            &$spec,
            make::<f32>,
            make::<f64>,
            row!(@sinks $($sink)?),
            row!(@release $($release)?),
        );
    }};
}
pub(crate) use row;
