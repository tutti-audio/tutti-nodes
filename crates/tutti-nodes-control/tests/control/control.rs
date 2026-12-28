//! A control reads its cell, moves it by its input and keeps it in its range.

use arc_lend::{Collector, Publisher};
use std::f64::consts::SQRT_2;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioOutput, Io, OutputFrame, PrepareContext, Processor, RenderConfig,
    RenderMode,
};
use tutti_nodes_control::{Control, Ports, PublishedValueReader};
use tutti_param::Param;
use tutti_units::{Frame, Hz, SampleRate, Samples};

const FRAMES: usize = 8;

/// Writes the control's reading at each frame to a mono output.
struct Reader {
    control: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for Reader {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (inputs, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.out);
        for (frame, sample) in out.plane_mut(0).iter_mut().enumerate() {
            *sample = F::from_design(self.control.value_at(&inputs, frame));
        }
    }
}

/// What a control of `cell` Hz over 20 Hz to 20 kHz reads over `FRAMES` frames with `input` on its
/// control input; `flag` marks the input silent as the renderer does for an unwired one.
fn read(cell: f64, input: f64, flag: bool) -> Vec<f64> {
    let mut ports = Ports::new();
    let control = Control::declare(
        &mut ports,
        Param::new(Hz::new(cell)),
        Offset::Octaves,
        Hz::new(20.0)..=Hz::new(20_000.0),
    );
    let port = control.port();
    let out = ports.audio_output(ChannelMap::MONO);
    let config = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(FRAMES)).unwrap(),
        RenderMode::Realtime,
    );
    let (declaration, processor) = ports.finish(Reader { control, out });
    let mut rig = NodeRig::<f64>::new(declaration, processor, config).unwrap();
    rig.audio_input_mut(port).plane_mut(0).fill(input);
    if flag {
        rig.silence_audio_input(port);
    }
    let at = OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(FRAMES), at).unwrap();
    rig.audio_output(out).plane(0).to_vec()
}

#[test]
fn a_silent_input_reads_the_cell() {
    assert_eq!(read(1_000.0, 0.0, true), [1_000.0; FRAMES]);
}

#[test]
fn an_input_of_plus_one_octave_doubles_the_cell() {
    assert_eq!(read(1_000.0, 1.0, false), [2_000.0; FRAMES]);
}

#[test]
fn the_result_is_kept_inside_the_range() {
    assert_eq!(read(1_000.0, 10.0, false), [20_000.0; FRAMES]);
    assert_eq!(read(1_000.0, -10.0, false), [20.0; FRAMES]);
}

#[test]
fn a_cell_outside_the_range_reads_as_the_nearest_end() {
    assert_eq!(read(1.0e9, 0.0, true), [20_000.0; FRAMES]);
    assert_eq!(
        read(f64::NAN, 0.0, true),
        [20.0; FRAMES],
        "NaN is the low end"
    );
}

#[test]
fn an_input_that_is_not_finite_moves_nothing() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(read(1_000.0, bad, false), [1_000.0; FRAMES], "{bad}");
    }
}

#[test]
fn an_input_of_zeros_flagged_silent_reads_what_the_unflagged_zeros_read_bit_for_bit() {
    let (flagged, unflagged) = (read(700.0, 0.0, true), read(700.0, 0.0, false));
    assert_eq!(flagged.map_bits(), unflagged.map_bits());
    assert_eq!(read(700.0, 0.5, false), [700.0 * SQRT_2; FRAMES]);
}

trait MapBits {
    fn map_bits(&self) -> Vec<u64>;
}

impl MapBits for Vec<f64> {
    fn map_bits(&self) -> Vec<u64> {
        self.iter().map(|x| x.to_bits()).collect()
    }
}

#[test]
fn a_published_value_names_its_cell() {
    let publisher = Publisher::new(1_u32);
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let _first = PublishedValueReader::new(&publisher, &mut cx);
    let _second = PublishedValueReader::new(&publisher.clone(), &mut cx);
    assert_eq!(collector.len(), 1);
}
