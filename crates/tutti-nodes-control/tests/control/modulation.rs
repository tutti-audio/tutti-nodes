//! The control input as the signal a runner adds to a control.

use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioOutput, Io, OutputFrame, Processor, RenderConfig, RenderMode,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::{Frame, Hz, SampleRate, Samples};

const FRAMES: usize = 8;

/// Writes, at each frame of 2 to 6, the frame's offset of the modulation of those frames and,
/// on a second output, the value it moves 1 000 Hz to; -1 on both elsewhere.
struct Reader {
    control: Control<Hz>,
    offsets: AudioOutput,
    moved: AudioOutput,
}

impl<F: Float> Processor<F> for Reader {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (inputs, mut outputs) = io.audio();
        let modulation = self.control.modulation(&inputs, 2..6);
        // The plane itself, not a copy of it.
        let plane = inputs.get(self.control.port()).plane(0);
        assert!(core::ptr::eq(modulation.frames, &plane[2..6]));
        let value =
            |frame: usize, of: f64| F::from_design(if (2..6).contains(&frame) { of } else { -1.0 });
        for (frame, sample) in outputs
            .get_mut(self.offsets)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            *sample = value(frame, modulation.offset(frame.wrapping_sub(2)));
        }
        for (frame, sample) in outputs
            .get_mut(self.moved)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            *sample = value(frame, modulation.apply(1_000.0, frame.wrapping_sub(2)));
        }
    }
}

/// The two outputs of the reader over `FRAMES` frames with `input` on the control input, or with
/// it unwired.
fn read(input: Option<[f64; FRAMES]>) -> (Vec<f64>, Vec<f64>) {
    let mut ports = Ports::new();
    let control = Control::declare(
        &mut ports,
        Param::new(Hz::new(1_000.0)),
        Offset::Octaves,
        Hz::new(20.0)..=Hz::new(20_000.0),
    );
    let port = control.port();
    let offsets = ports.audio_output(ChannelMap::MONO);
    let moved = ports.audio_output(ChannelMap::MONO);
    let config = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(FRAMES)).unwrap(),
        RenderMode::Realtime,
    );
    let reader = Reader {
        control,
        offsets,
        moved,
    };
    let (declaration, processor) = ports.finish(reader);
    let mut rig = NodeRig::<f64>::new(declaration, processor, config).unwrap();
    match input {
        Some(input) => rig
            .audio_input_mut(port)
            .plane_mut(0)
            .copy_from_slice(&input),
        None => {
            rig.audio_input_mut(port).plane_mut(0).fill(0.0);
            rig.silence_audio_input(port);
        }
    }
    let at = OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(FRAMES), at).unwrap();
    (
        rig.audio_output(offsets).plane(0).to_vec(),
        rig.audio_output(moved).plane(0).to_vec(),
    )
}

#[test]
fn a_modulation_borrows_the_frames_asked_of_the_control_input_under_the_controls_law() {
    let (offsets, moved) = read(Some([9.0, 9.0, 0.0, 1.0, -1.0, 10.0, 9.0, 9.0]));
    assert_eq!(offsets, [-1.0, -1.0, 0.0, 1.0, -1.0, 10.0, -1.0, -1.0]);
    // Octaves from 1 kHz, past the control's range at the last frame: the range is the runner's.
    assert_eq!(
        moved,
        [-1.0, -1.0, 1_000.0, 2_000.0, 500.0, 1_024_000.0, -1.0, -1.0]
    );
}

#[test]
fn an_unwired_input_gives_a_modulation_of_zeros() {
    let (offsets, moved) = read(None);
    assert_eq!(offsets[2..6], [0.0; 4]);
    assert_eq!(moved[2..6], [1_000.0; 4]);
}
