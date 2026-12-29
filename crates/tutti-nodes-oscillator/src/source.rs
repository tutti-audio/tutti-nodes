//! What the source nodes share: the amplitude control and the pass that scales a stream by it.

use tutti_buffers::Float;
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, AudioOutput, Io};
use tutti_param::Param;
use tutti_units::Amplitude;

/// The largest amplitude a source plays: a factor of one million, or 120 dB.
///
/// A larger amplitude, stored or reached through a control input, is limited to this. The output of
/// an `f32` graph then stays finite.
pub const MAX_AMPLITUDE: f64 = 1.0e6;

/// Adds the amplitude control input to `ports`: `cell` moved by decibels and kept at or below
/// [`MAX_AMPLITUDE`].
pub(crate) fn amplitude_control(ports: &mut Ports, cell: Param<Amplitude>) -> Control<Amplitude> {
    Control::declare(
        ports,
        cell,
        Offset::Decibels,
        Amplitude::MIN..=Amplitude::clamped(MAX_AMPLITUDE),
    )
}

/// Writes a stream scaled by the amplitude to the mono output `out`.
///
/// `fill` writes the stream's next `len` samples to the plane it is given, with the block's inputs.
/// With the amplitude at exactly zero and its control input silent the plane is `+0.0`, the output
/// is marked silent, `fill` is not called, so the stream stays where it was, and the node reports
/// idle: a skipped call would do the same.
pub(crate) fn scaled_by_amplitude<F: Float>(
    io: &mut Io<'_, '_, F>,
    amplitude: &Control<Amplitude>,
    out: AudioOutput,
    fill: impl FnOnce(&AudioInputs<'_, '_, F>, &mut [F]),
) {
    let off;
    {
        let (inputs, mut outputs) = io.audio();
        let steady = amplitude.is_silent(&inputs);
        off = steady && amplitude.value() == 0.0;
        let mut out = outputs.get_mut(out);
        let samples = out.plane_mut(0);
        if off {
            samples.fill(F::ZERO);
        } else {
            fill(&inputs, samples);
            if steady {
                let gain = F::from_design(amplitude.value());
                for sample in samples {
                    *sample *= gain;
                }
            } else {
                for (frame, sample) in samples.iter_mut().enumerate() {
                    *sample *= F::from_design(amplitude.value_at(&inputs, frame));
                }
            }
        }
    }
    if off {
        io.silence_audio_output(out);
        io.report_idle();
    }
}
