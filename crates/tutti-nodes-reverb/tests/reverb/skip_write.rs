//! A cell written while a reverb is skipped wakes it, and the reverb plays as the same reverb called
//! through the silence does, bit for bit. The decorrelator and the early reflections have no case:
//! they have no cells.
//!
//! The nodes render `f32` at 8 kHz, and the FDN at 12 kHz, whose upper crossover of 4 kHz needs a
//! rate over 8 kHz, so that the reverb called through the silence, which is never
//! cleared, has come to exact rest before the write: under flush-to-zero an `f32` ring at these
//! decays is exactly 0 inside the silence, so the bound is 0. (An `f64` ring takes 4 times as long.) The blocks are 8 frames, half the
//! grid: a width or level ramp of 16 frames, and the dsp's ramps of 20 ms, are unfinished when the
//! woken reverb is skipped again, and it has to move them on over the skipped frames.

use tutti_buffers::ChannelMap;
use tutti_dsp_reverb::{MaxDecay, SpringLayout};
use tutti_graph_contract::{
    Change, Gap, Instance, Shape, change_while_skipped_is_heard, every_change_wakes,
};
use tutti_graph_node::Node;
use tutti_nodes_reverb::{
    Fdn, FdnControls, Freeverb, FreeverbControls, Plate, PlateControls, Spring, SpringControls,
};
#[cfg(feature = "fft")]
use tutti_nodes_reverb::{PitchShift, Shimmer, ShimmerControls};
use tutti_param::{Param, ParamValue};
use tutti_units::{Db, Hz, Mix, SampleRate, Seconds, StereoWidth};

use crate::support::config_at;

/// The rate of every node here but the FDN.
const RATE: SampleRate = SampleRate::HZ_8000;

/// The rate of the FDN.
fn fdn_rate() -> SampleRate {
    SampleRate::new(12_000.0).unwrap()
}

/// The script of a node at `rate`, with 5 s of silence: the plate's lattices and the bound on
/// Freeverb's tail make their rings come to exact rest after 4 s.
fn script(rate: SampleRate) -> Gap {
    Gap::new((5.0 * rate.get()) as usize / 8)
        .with_block(8)
        .with_after(200)
}

fn heard<N: Node<f32> + 'static, W: FnOnce() + 'static>(
    rate: SampleRate,
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    change_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape::new(1, controls),
        config_at(rate),
        script(rate),
        0.0,
    )
    .unwrap();
}

/// Every cell of the node `make` gives, with a write for each, wakes it: `controls` cells with a
/// control input and `settings` without.
fn cells<N: Node<f32> + 'static>(
    rate: SampleRate,
    controls: usize,
    settings: usize,
    mut make: impl FnMut() -> (N, Vec<Change>),
) {
    every_change_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        Shape::new(1, controls),
        settings,
        config_at(rate),
        script(rate),
        0.0,
    )
    .unwrap();
}

fn short_time() -> Seconds {
    Seconds::new(0.25)
}

fn mix(value: f64) -> Mix {
    Mix::new(value).unwrap()
}

/// The write of `value` to `cell`, as the cell `name`.
fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Change {
    Change::new(name, move || cell.store(value))
}

/// The write that freezes a reverb. A reverb frozen while empty keeps being called: a frozen
/// reverb never reports idle, so it is not asked to be skipped again.
fn freeze_write(cell: Param<bool>) -> Change {
    cell_write("frozen", cell, true).with_sound()
}

fn plate() -> (Plate<f32>, PlateControls) {
    let (node, controls) = Plate::new(ChannelMap::MONO, MaxDecay::DEFAULT);
    // The lattices take the slowest frequency up to 1.75 times as long as the decay.
    controls.decay.store(Seconds::new(0.1));
    // Some depth, without which the rate of the modulation is not heard.
    controls.depth.store(mix(1.0));
    (node, controls)
}

fn fdn() -> (Fdn<f32>, FdnControls) {
    let (node, controls) = Fdn::new(ChannelMap::MONO, 8, MaxDecay::DEFAULT);
    controls.low.store(short_time());
    controls.mid.store(short_time());
    controls.high.store(short_time());
    controls.depth.store(mix(1.0));
    (node, controls)
}

fn freeverb() -> (Freeverb<f32>, FreeverbControls) {
    let (node, controls) = Freeverb::new(ChannelMap::MONO);
    controls.room.store(mix(0.0));
    (node, controls)
}

fn spring() -> (Spring<f32>, SpringControls) {
    let (node, controls) = Spring::new(ChannelMap::MONO, SpringLayout::DEFAULT);
    controls.decay.store(short_time());
    (node, controls)
}

#[test]
fn a_plate_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(RATE, 9, || {
        let (node, controls) = plate();
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn an_fdn_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(fdn_rate(), 10, || {
        let (node, controls) = fdn();
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn a_freeverb_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(RATE, 5, || {
        let (node, controls) = freeverb();
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn a_spring_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(RATE, 5, || {
        let (node, controls) = spring();
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn every_cell_of_the_plate_wakes_it() {
    cells(RATE, 9, 1, || {
        let (node, controls) = plate();
        let PlateControls {
            decay,
            damping,
            bandwidth,
            diffusion,
            depth,
            rate,
            frozen,
            pre_delay,
            width,
            wet,
        } = controls;
        let writes = vec![
            cell_write("decay", decay, Seconds::new(0.08)),
            cell_write("damping", damping, mix(0.5)),
            cell_write("bandwidth", bandwidth, Hz::new(500.0)),
            cell_write("diffusion", diffusion, mix(0.3)),
            cell_write("depth", depth, mix(0.5)),
            cell_write("rate", rate, Hz::new(3.0)),
            freeze_write(frozen),
            cell_write("pre_delay", pre_delay, Seconds::new(0.005)),
            cell_write("width", width, StereoWidth::MONO),
            cell_write("wet", wet, Db::new(-12.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_fdn_wakes_it() {
    cells(fdn_rate(), 10, 1, || {
        let (node, controls) = fdn();
        let FdnControls {
            low,
            mid,
            high,
            size,
            diffusion,
            depth,
            rate,
            frozen,
            pre_delay,
            width,
            wet,
        } = controls;
        let writes = vec![
            cell_write("low", low, Seconds::new(0.2)),
            cell_write("mid", mid, Seconds::new(0.15)),
            cell_write("high", high, Seconds::new(0.1)),
            cell_write("size", size, mix(0.3)),
            cell_write("diffusion", diffusion, mix(0.3)),
            cell_write("depth", depth, mix(0.5)),
            cell_write("rate", rate, Hz::new(3.0)),
            freeze_write(frozen),
            cell_write("pre_delay", pre_delay, Seconds::new(0.005)),
            cell_write("width", width, StereoWidth::MONO),
            cell_write("wet", wet, Db::new(-12.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_freeverb_wakes_it() {
    cells(RATE, 5, 1, || {
        let (node, controls) = freeverb();
        let FreeverbControls {
            room,
            damp,
            frozen,
            pre_delay,
            width,
            wet,
        } = controls;
        let writes = vec![
            cell_write("room", room, mix(0.3)),
            cell_write("damp", damp, mix(0.9)),
            freeze_write(frozen),
            cell_write("pre_delay", pre_delay, Seconds::new(0.005)),
            cell_write("width", width, StereoWidth::MONO),
            cell_write("wet", wet, Db::new(-12.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_spring_wakes_it() {
    cells(RATE, 5, 0, || {
        let (node, controls) = spring();
        let SpringControls {
            decay,
            tone,
            dispersion,
            pre_delay,
            wet,
        } = controls;
        let writes = vec![
            cell_write("decay", decay, Seconds::new(0.2)),
            cell_write("tone", tone, Hz::new(500.0)),
            cell_write("dispersion", dispersion, mix(0.3)),
            cell_write("pre_delay", pre_delay, Seconds::new(0.005)),
            cell_write("wet", wet, Db::new(-12.0)),
        ];
        (node, writes)
    });
}

#[cfg(feature = "fft")]
#[test]
fn every_cell_of_the_shimmer_wakes_it() {
    cells(fdn_rate(), 11, 1, || {
        let interval = PitchShift::new(1_200.0).unwrap();
        let (node, controls) =
            Shimmer::<f32>::new(ChannelMap::MONO, 8, MaxDecay::DEFAULT, interval);
        for cell in [&controls.low, &controls.mid, &controls.high] {
            cell.store(Seconds::new(0.25));
        }
        controls.depth.store(mix(1.0));
        let ShimmerControls {
            low,
            mid,
            high,
            size,
            diffusion,
            depth,
            rate,
            amount,
            frozen,
            pre_delay,
            width,
            wet,
        } = controls;
        let writes = vec![
            cell_write("low", low, Seconds::new(1.0)),
            // A decay is no longer than the one of the band under it.
            cell_write("mid", mid, Seconds::new(0.1)),
            cell_write("high", high, Seconds::new(0.05)),
            cell_write("size", size, mix(0.3)),
            cell_write("diffusion", diffusion, mix(0.3)),
            cell_write("depth", depth, mix(0.5)),
            cell_write("rate", rate, Hz::new(3.0)),
            cell_write("amount", amount, mix(0.9)),
            freeze_write(frozen),
            cell_write("pre_delay", pre_delay, Seconds::new(0.005)),
            cell_write("width", width, StereoWidth::MONO),
            cell_write("wet", wet, Db::new(-12.0)),
        ];
        (node, writes)
    });
}
