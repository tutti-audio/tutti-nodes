//! The checks every node passes, the idle report and the writes that wake a skipped node.

use crate::modal::modes;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, Source, Step, every_cell_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render_honouring_idle,
    sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_resonator::{
    FormantFilter, FormantFilterControls, ModalResonator, ModalResonatorControls, Voice, Vowel,
};
use tutti_units::{Hz, Mix, Seconds};

const fn shape(controls: usize) -> Shape {
    Shape {
        signals: 1,
        controls,
    }
}

/// The checks that any node passes, whatever it rings like.
fn passes(shape: Shape, make32: impl Fn() -> Instance<f32>, make64: impl Fn() -> Instance<f64>) {
    let config = RenderConfig::default();
    writes_every_output_sample(&make32, shape, config);
    non_finite_input_does_not_latch(&make32, shape, config);
    output_does_not_depend_on_the_cut(&make32, shape, config);
    output_does_not_depend_on_the_cut(&make64, shape, config);
    process_does_not_allocate(&make32, shape, config);
    first_call_equals_silence_before(&make64, shape, config, 1_003);
}

/// Sound between two silences long enough for a short ring, honouring the reports and dropping
/// them, with the blocks skipped.
fn rests(shape: Shape, make: impl Fn() -> Instance<f64>) {
    let summary = idle_is_honest(
        make,
        shape,
        RenderConfig::default(),
        &sound_between_silences(64, 200),
    );
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

fn modal<F: Float>() -> (ModalResonator<F>, ModalResonatorControls) {
    let (node, controls) = ModalResonator::new(ChannelMap::MONO, modes());
    controls.decay.store(Seconds::new(0.02));
    (node, controls)
}

fn formant<F: Float>() -> (FormantFilter<F>, FormantFilterControls) {
    FormantFilter::new(ChannelMap::STEREO, Voice::Tenor, Vowel::E)
}

#[test]
fn the_modal_resonator_passes_the_checks() {
    passes(
        shape(2),
        || Instance::new(modal::<f32>().0),
        || Instance::new(modal::<f64>().0),
    );
    rests(shape(2), || Instance::new(modal::<f64>().0));
    f32_agrees_with_f64(
        || Instance::new(modal::<f32>().0),
        || Instance::new(modal::<f64>().0),
        shape(2),
        RenderConfig::default(),
        1e-4,
    );
}

#[test]
fn the_formant_filter_passes_the_checks() {
    passes(
        shape(1),
        || Instance::new(formant::<f32>().0),
        || Instance::new(formant::<f64>().0),
    );
    rests(shape(1), || Instance::new(formant::<f64>().0));
}

/// The silent blocks of the skip-write scripts, far past every ring here.
const SILENT: usize = 320;

fn wakes(shape: Shape, settings: usize, make: impl FnMut() -> (Instance<f64>, Vec<CellWrite>)) {
    every_cell_wakes(
        make,
        shape,
        settings,
        RenderConfig::default(),
        SkipWrite::new(SILENT),
        // The idle floor, -120 dB: the reference reads every input and never rests, so it keeps a
        // residue where the node skipped has cleared its state.
        1e-6,
    );
}

fn frequency_write(name: &'static str, cell: tutti_param::Param<Hz>, to: f64) -> CellWrite {
    CellWrite::new(name, move || cell.store(Hz::new(to)))
}

fn seconds(name: &'static str, cell: tutti_param::Param<Seconds>, to: f64) -> CellWrite {
    CellWrite::new(name, move || cell.store(Seconds::new(to)))
}

#[test]
fn every_cell_of_the_modal_and_formant_resonators_wakes_them() {
    wakes(shape(2), 0, || {
        let (node, controls) = modal::<f64>();
        let ModalResonatorControls { frequency, decay } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 600.0),
            seconds("decay", decay, 0.01),
        ];
        (Instance::new(node), writes)
    });
    wakes(shape(1), 3, || {
        let (node, controls) = formant::<f64>();
        let FormantFilterControls {
            voice,
            vowel,
            toward,
            mix,
        } = controls;
        let writes = vec![
            CellWrite::new("mix", move || mix.store(Mix::new(0.5).unwrap())),
            CellWrite::new("voice", move || voice.store(Voice::Soprano)),
            CellWrite::new("vowel", move || vowel.store(Vowel::U)),
            CellWrite::new("toward", move || toward.store(Vowel::I)),
        ];
        (Instance::new(node), writes)
    });
}

/// A write at frame 0, before a node first called past it, is taken at once: nothing ramps or
/// glides from what the node was prepared with.
fn takes_at_once<W: FnOnce() + 'static>(
    shape: Shape,
    mut make: impl FnMut() -> (Instance<f64>, W),
) {
    first_call_equals_silence_before(
        || {
            let (instance, write) = make();
            instance.with_tweak_at(0, write)
        },
        shape,
        RenderConfig::default(),
        1_003,
    );
}

#[test]
fn a_node_of_this_crate_first_called_late_takes_its_cells_at_once() {
    takes_at_once(shape(2), || {
        let (node, controls) = modal::<f64>();
        (Instance::new(node), move || {
            controls.frequency.store(Hz::new(900.0));
        })
    });
    takes_at_once(shape(1), || {
        let (node, controls) = formant::<f64>();
        (Instance::new(node), move || controls.vowel.store(Vowel::U))
    });
}

#[test]
fn a_driven_control_input_keeps_a_silent_resonator_awake() {
    let shape = shape(2);
    let script = vec![Step::new(64, Source::Silence, Source::Constant(0.1)); 8];
    let report = render_honouring_idle(
        Instance::new(modal::<f64>().0),
        shape,
        RenderConfig::default(),
        &script,
    );
    assert_eq!((report.reported, report.skipped), (0, 0));
}
