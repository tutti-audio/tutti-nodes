//! What an entry states and the checks it runs.

use tutti_buffers::Float;
use tutti_dsp_fir::FftFloat;
use tutti_graph_node::RenderConfig;
#[cfg(feature = "fft")]
use tutti_nodes_contract::impulse_on_output_is_centred_on_latency;
use tutti_nodes_contract::{
    Instance, Shape, declaration_of, f32_agrees_with_f64, impulse_arrives_at_latency,
    impulse_is_centred_on_latency, output_does_not_depend_on_the_cut, process_does_not_allocate,
    writes_every_output_sample,
};
use tutti_nodes_inlet::Resamplable;

/// A width every node of the repository is built at.
pub(crate) trait Width: Float + FftFloat + Resamplable {}

impl<F: Float + FftFloat + Resamplable> Width for F {}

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
    /// The furthest apart a sample of the two widths may be, or why they are not compared.
    widths: Result<f64, &'static str>,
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
        widths: Ok(CLOSE),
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
        self.widths = Ok(bound);
        self
    }

    /// The two widths are not compared, for `reason`.
    pub(crate) const fn widths_differ(mut self, reason: &'static str) -> Self {
        self.widths = Err(reason);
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
    let ports = Ports {
        shape: Shape {
            signals: spec.signals,
            controls: declared.audio_inputs().len() - spec.signals,
        },
        audio: !declared.audio_outputs().is_empty(),
        events: !declared.event_outputs().is_empty(),
    };
    if let Path::Impulse(measure) = spec.path {
        match measure {
            Measure::Onset => impulse_arrives_at_latency(make, ports.shape, config),
            Measure::Centre => impulse_is_centred_on_latency(make, ports.shape, config),
            #[cfg(feature = "fft")]
            Measure::CentreOn(output) => {
                impulse_on_output_is_centred_on_latency(make, ports.shape, config, output);
            }
        }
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

/// Runs the checks of an entry.
pub(crate) fn check(spec: &Spec, narrow: fn() -> Instance<f32>, wide: fn() -> Instance<f64>) {
    // The harness prints this for a test that fails, which names the entry.
    println!("entry: {} {spec:?}", spec.label);
    if let Path::NoImpulse(reason) = spec.path {
        println!("no impulse: {reason}");
    }
    one_width(spec, narrow);
    let ports = one_width(spec, wide);
    if let Ok(bound) = spec.widths
        && (ports.audio || ports.events)
    {
        f32_agrees_with_f64(narrow, wide, ports.shape, RenderConfig::default(), bound);
    }
}

/// One entry of the table: the node's type, its figures and how it is built at the width `F`, with
/// an optional `with` that gives the instance its events or sounds.
macro_rules! row {
    (node: $node:ty, spec: $spec:expr, make: $make:expr $(, with: $with:expr)? $(,)?) => {{
        fn make<F: $crate::row::Width>() -> tutti_nodes_contract::Instance<F> {
            let node: $node = $make;
            let instance = tutti_nodes_contract::Instance::new(node);
            $(let instance = ($with)(instance);)?
            instance
        }
        $crate::row::check(&$spec, make::<f32>, make::<f64>);
    }};
}
pub(crate) use row;
