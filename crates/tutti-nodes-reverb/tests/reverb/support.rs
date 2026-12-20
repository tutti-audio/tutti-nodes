//! What the tests of the reverb nodes share: the helpers of the contract crate, the impulse
//! response of a node and the figures read off it.

use tutti_buffers::Float;
use tutti_graph_node::Node;
use tutti_nodes_contract::{Instance, Shape, Source, Step};
pub(crate) use tutti_nodes_contract::{channel, near, played};

/// The sample rate of `RenderConfig::default()`.
pub(crate) const RATE: f64 = 48_000.0;

/// The frames of a block of the scripts.
pub(crate) const BLOCK: usize = 64;

/// The output channels of `node` over `frames` frames after an impulse at frame 0 on every channel
/// of its signal input, the control inputs silent.
pub(crate) fn impulse_response<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    channels: usize,
    frames: usize,
) -> Vec<Vec<f64>> {
    let steps = vec![Step::new(BLOCK, Source::Impulse(0), Source::Silence); frames.div_ceil(BLOCK)];
    let out = played(Instance::new(node), shape, &steps);
    (0..channels)
        .map(|c| {
            let mut one = channel(&out, BLOCK, channels, c);
            one.truncate(frames);
            one
        })
        .collect()
}

/// The first frame whose sample is not exactly zero.
pub(crate) fn first_nonzero(signal: &[f64]) -> Option<usize> {
    signal.iter().position(|&y| y != 0.0)
}

/// The time in seconds, from the first sound of `response`, at which its energy decay curve first
/// falls 60 dB under its start: Schroeder's backward integration of the squared response, `edc[n] = sum over m >= n of
/// response[m]^2`.
pub(crate) fn schroeder_t60(response: &[f64]) -> f64 {
    let mut edc = vec![0.0; response.len()];
    let mut sum = 0.0;
    for (n, y) in response.iter().enumerate().rev() {
        sum += y * y;
        edc[n] = sum;
    }
    let total = edc[0];
    let at = edc
        .iter()
        .position(|&e| e <= total * 1e-6)
        .expect("the response falls 60 dB inside the window");
    let start = first_nonzero(response).expect("the response has sound");
    (at - start) as f64 / RATE
}

/// The normalised correlation of two streams at lag 0.
pub(crate) fn correlation(a: &[f64], b: &[f64]) -> f64 {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let (ea, eb): (f64, f64) = (a.iter().map(|x| x * x).sum(), b.iter().map(|y| y * y).sum());
    dot / (ea * eb).sqrt()
}
