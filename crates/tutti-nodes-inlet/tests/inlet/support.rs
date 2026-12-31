//! What the tests of the inlets share: a rig over a prepared node and the producers it is fed by.

use tutti_buffers::{ChannelMap, Float, Interleaved, MaxBlock};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioOutput, Node, OutputFrame, PrepareError, RenderConfig, RenderMode,
};
use tutti_nodes_contract::midi::{first_address, midi1_ump, note_number};
use tutti_nodes_inlet::InletError;
use tutti_ump::Ump;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{U7, channel_voice};
use tutti_units::{Frame, SampleRate, Samples};

pub(crate) const RATE: SampleRate = SampleRate::HZ_48000;

/// A Note On of `key`, a message each test tells apart by its note.
pub(crate) fn note_on(key: u8) -> Ump {
    let velocity = U7::new(64).unwrap();
    midi1_ump(
        first_address(),
        channel_voice::Message::note_on(note_number(key), velocity),
    )
}

/// The Note Off of `key` that ends a [`note_on`] of it.
pub(crate) fn note_off(key: u8) -> Ump {
    let velocity = U7::new(64).unwrap();
    midi1_ump(
        first_address(),
        channel_voice::Message::note_off(note_number(key), velocity),
    )
}

/// The damper pedal at `value`.
pub(crate) fn damper(value: u8) -> Ump {
    let message = channel_voice::Message::ControlChange {
        controller: ControllerNumber::DAMPER_PEDAL,
        value: U7::new(value).unwrap(),
    };
    midi1_ump(first_address(), message)
}

/// Returns the soft pedal at `value`.
pub(crate) fn soft_pedal(value: u8) -> Ump {
    let message = channel_voice::Message::ControlChange {
        controller: ControllerNumber::SOFT_PEDAL,
        value: U7::new(value).unwrap(),
    };
    midi1_ump(first_address(), message)
}

/// One call of `frames` frames starting at output frame `start`; the offset and the note of each
/// event played.
pub(crate) fn play(rig: &mut NodeRig<f32>, start: u64, frames: usize) -> Vec<(usize, Ump)> {
    let [port] = rig.declaration().event_outputs().indices().unwrap();
    let output = OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(frames), output).unwrap();
    let frames = Samples::new(frames);
    rig.event_output(port)
        .events(frames)
        .iter()
        .map(|event| (event.offset.get(), *event.value))
        .collect()
}

/// A realtime render at 48 kHz with blocks of at most `block` frames.
pub(crate) fn config(block: usize) -> RenderConfig {
    RenderConfig::new(
        RATE,
        MaxBlock::new(Samples::new(block)).unwrap(),
        RenderMode::Realtime,
    )
}

/// A rig over a prepared node with one audio output, called block by block at frame 0, 1, ...
pub(crate) struct Rig<F: Float> {
    pub(crate) rig: NodeRig<F>,
    out: AudioOutput,
    frame: u64,
}

impl<F: Float> Rig<F> {
    pub(crate) fn new(node: &mut impl Node<F>, block: usize) -> Self {
        let rig = NodeRig::prepare(node, config(block)).expect("the node prepares");
        let [out] = rig.declaration().audio_outputs().indices().unwrap();
        Self { rig, out, frame: 0 }
    }

    /// One call of `frames` frames, inside `allocates_nothing`, which fails on an allocation or a
    /// free in the call.
    pub(crate) fn run(&mut self, frames: usize) {
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        tutti_nodes_contract::allocates_nothing(|| {
            self.rig
                .run(Samples::new(frames), output)
                .expect("the rig runs");
        });
        self.frame += frames as u64;
    }

    /// One call of `frames` frames; the output of each channel.
    pub(crate) fn block(&mut self, frames: usize) -> Vec<Vec<F>> {
        self.run(frames);
        self.rig
            .audio_output(self.out)
            .iter()
            .map(<[F]>::to_vec)
            .collect()
    }
}

/// The inlet error a refused `prepare` carries.
pub(crate) fn refusal<T>(result: Result<T, PrepareError>) -> InletError {
    match result {
        Err(PrepareError::Failed(cause)) => *cause
            .downcast_ref::<InletError>()
            .expect("the cause is an InletError"),
        Err(other) => panic!("another refusal: {other}"),
        Ok(_) => panic!("the node was not refused"),
    }
}

/// `frames` mono frames of a ramp counted from `from`: frame `n` is `n` as a float.
pub(crate) fn ramp<F: Float>(from: usize, frames: usize) -> Vec<F> {
    (from..from + frames)
        .map(|n| F::from_f32(n as f32))
        .collect()
}

pub(crate) fn mono<F: Float>(samples: &[F]) -> Interleaved<'_, F> {
    Interleaved::new(samples, ChannelMap::MONO.channels()).unwrap()
}

/// The loop's response to a producer `d` fast, at `theta = w t`: the fill's error in units of
/// `d / w` frames, and the part of `d` that the ratio has reached. It is the model of
/// `FillController`'s documentation: the four roots of `x^2 (1 + x / 10)^2 + 2 x + 1`, with their
/// residues `(1 + x / 10)^2 / q'(x)`.
pub(crate) fn response(theta: f64) -> (f64, f64) {
    // The real roots and their residues.
    let real = [
        (-0.727_559_717_153_345_7, 1.014_992_878_409_242),
        (-13.744_576_237_846_221, -0.008_762_288_534_336_4),
    ];
    let (mut error, mut slope) = (0.0, 0.0);
    for (x, r) in real {
        error += r * f64::exp(x * theta);
        slope += r * x * f64::exp(x * theta);
    }
    // The pair `a +- b j`, with residues `c +- e j`: twice the real part of one.
    let (a, b): (f64, f64) = (-2.763_932_022_500_213_7, 1.536_450_381_560_655_2);
    let (c, e): (f64, f64) = (-0.503_115_294_937_451_1, 0.378_508_468_149_553_86);
    let (sin, cos) = (b * theta).sin_cos();
    let decay = (a * theta).exp();
    error += 2.0 * decay * (c * cos - e * sin);
    slope += 2.0 * decay * ((c * a - e * b) * cos - (e * a + c * b) * sin);
    (error, 1.0 - slope)
}

/// The peak of the error of [`response`], in units of `d / w` frames, and the `w t` it is at.
pub(crate) const PEAK: (f64, f64) = (0.452_1, 0.824);
