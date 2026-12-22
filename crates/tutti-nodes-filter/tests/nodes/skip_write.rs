//! A cell written while a filter node is skipped is heard from the first call after it, against the
//! same node called through the silence.

use std::num::NonZeroUsize;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_filter::{
    BandShape, Bell, Comb, CombForm, Crossover, Cut, DcBlocker, DiodeLadder, DiodeSaturation,
    EqBand, GraphicBands, GraphicEq, Ladder, LadderSaturation, LadderType, SallenKey,
    SallenKeyMode, SallenKeySaturation, Tilt,
};
use tutti_nodes_filter::{CutAlignment, CutDesign, FilterType, Order};
use tutti_units::{Bipolar, Db, Drive, Hz, Q, Resonance};

/// The blocks of silence, longer than the tail of every node here and the hundred blocks that
/// follow the write.
const SILENT: usize = 600;

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape {
            signals: 1,
            controls,
        },
        RenderConfig::default(),
        SkipWrite::new(SILENT),
        1e-5,
    );
}

#[test]
fn a_comb_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedforward,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        (node, move || {
            controls.gain.store(Bipolar::new(-0.5).unwrap());
        })
    });
}

#[test]
fn a_cut_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let design = CutDesign::new(
            FilterType::LowPass,
            CutAlignment::Butterworth(Order::new(4).unwrap()),
        )
        .unwrap();
        let (node, controls) = Cut::new(ChannelMap::MONO, design, Hz::new(1_000.0));
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_dc_blocker_corner_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let (node, controls) = DcBlocker::new(ChannelMap::MONO, Hz::new(100.0));
        (node, move || controls.corner.store(Hz::new(4_000.0)))
    });
}

#[test]
fn a_diode_ladder_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) = DiodeLadder::new(
            ChannelMap::MONO,
            DiodeSaturation::Tanh,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_ladder_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) = Ladder::new(
            ChannelMap::MONO,
            LadderType::LP24,
            LadderSaturation::Input,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_sallen_key_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) = SallenKey::new(
            ChannelMap::MONO,
            SallenKeyMode::LowPass,
            SallenKeySaturation::Linear,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_bell_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) = Bell::new(
            ChannelMap::MONO,
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            Db::new(0.0),
        );
        (node, move || controls.gain.store(Db::new(12.0)))
    });
}

#[test]
fn an_eq_band_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) = EqBand::new(
            ChannelMap::MONO,
            BandShape::LowShelf,
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            Db::new(0.0),
        );
        (node, move || controls.gain.store(Db::new(12.0)))
    });
}

#[test]
fn a_tilt_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, || {
        let (node, controls) = Tilt::new(ChannelMap::MONO, Hz::new(2_000.0), Db::new(0.0));
        (node, move || controls.gain.store(Db::new(12.0)))
    });
}

#[test]
fn a_graphic_band_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(10, || {
        let (node, controls) = GraphicEq::new(ChannelMap::MONO, GraphicBands::Octave);
        (node, move || controls.gains[6].store(Db::new(12.0)))
    });
}

#[test]
fn a_crossover_split_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let (node, controls) = Crossover::new(ChannelMap::MONO, &[Hz::new(500.0)]).unwrap();
        (node, move || controls.splits[0].store(Hz::new(5_000.0)))
    });
}
