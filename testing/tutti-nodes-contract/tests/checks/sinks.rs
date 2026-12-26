//! The checks of a sink, against sinks that break one rule each and against one that breaks none.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_contract::{
    Combine, Instance, Shape, Sink, SinkReading, Source, Step, f32_readings_agree_with_f64,
    idle_reports_keep_the_readings, non_finite_input_leaves_readings_finite,
    readings_do_not_depend_on_the_cut, sound_between_silences, standard_script,
};
use tutti_rt_lock::Mutex;

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

const FRAMES: usize = 512;
const MEET: usize = 128;

/// What a probe does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    /// Stamps a reading with the frame its block starts at.
    StampsTheBlockStart,
    /// Publishes the mean square of the block, not of the stream.
    MeasuresTheBlock,
    /// Publishes the last sample of the block where the largest is wanted.
    PeaksAtTheEnd,
    /// Drops the last frame of its stream in a block longer than 16.
    DropsAFrame,
    /// Reports idle while its input is silent.
    ReportsIdle,
    /// Its level takes in a NaN or an infinity and keeps it.
    Latches,
    /// Reads coarser in `f32`.
    CoarseAtF32,
}

/// The cells of a probe: the level and its stamp, the peak of the last block, and its stream.
#[derive(Default)]
struct Cells {
    frame: AtomicU64,
    level: AtomicU64,
    peak: AtomicU64,
    stream: Mutex<Vec<(u64, f64)>>,
}

/// A sink of one mono signal: a one-pole level (`Combine::Latest`), the peak of each block
/// (`Combine::Largest`) and a copy of the signal (`Combine::Each`).
struct Probe {
    fault: Fault,
    cells: Arc<Cells>,
}

struct ProbeProcessor<F> {
    fault: Fault,
    cells: Arc<Cells>,
    signal: AudioInput,
    level: F,
}

impl<F: Float> Node<F> for Probe {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let processor = ProbeProcessor {
            fault: self.fault,
            cells: self.cells.clone(),
            signal,
            level: F::ZERO,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for ProbeProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame().get();
        let frames = io.block_frames().get();
        let silent;
        {
            let (inputs, _) = io.audio();
            silent = inputs.is_silent(self.signal);
            let x = inputs.get(self.signal);
            let x = &x.plane(0)[..frames];
            let mut peak = F::ZERO;
            let mut sum = F::ZERO;
            let mut stream = self.cells.stream.try_lock().expect("one thread");
            for (i, &x) in x.iter().enumerate() {
                if x.is_finite() || self.fault == Fault::Latches {
                    self.level += F::lit(0.01) * (x * x - self.level);
                    peak = peak.max(x.abs());
                    sum += x * x;
                }
                if !(self.fault == Fault::DropsAFrame && frames > 16 && i + 1 == frames) {
                    let x: f64 = x.into();
                    // The room is made where the probe is, so the push allocates nothing here.
                    stream.push((start + i as u64, if x.is_finite() { x } else { 0.0 }));
                }
            }
            if self.fault == Fault::PeaksAtTheEnd {
                peak = x[frames - 1].abs();
            }
            let mut level: f64 = self.level.into();
            if self.fault == Fault::MeasuresTheBlock {
                level = Into::<f64>::into(sum) / frames as f64;
            }
            if self.fault == Fault::CoarseAtF32 && size_of::<F>() == 4 {
                level = (level * 100.0).round() / 100.0;
            }
            let stamp = if self.fault == Fault::StampsTheBlockStart {
                start
            } else {
                start + frames as u64
            };
            self.cells.frame.store(stamp, Ordering::Relaxed);
            self.cells.level.store(level.to_bits(), Ordering::Relaxed);
            self.cells
                .peak
                .store(Into::<f64>::into(peak).to_bits(), Ordering::Relaxed);
        }
        if silent && self.fault == Fault::ReportsIdle {
            io.report_idle();
        }
    }
}

fn sink<F: Float>(fault: Fault) -> Sink<F> {
    let cells = Arc::new(Cells {
        stream: Mutex::new(Vec::with_capacity(1 << 16)),
        ..Cells::default()
    });
    let node = Probe {
        fault,
        cells: cells.clone(),
    };
    Sink::new(Instance::new(node), move |readings| {
        let frame = cells.frame.load(Ordering::Relaxed);
        for (slot, cell, combine) in [
            (0, &cells.level, Combine::Latest),
            (1, &cells.peak, Combine::Largest),
        ] {
            readings.push(SinkReading {
                slot,
                frame,
                value: Some(f64::from_bits(cell.load(Ordering::Relaxed))),
                combine,
            });
        }
        let mut stream = cells.stream.try_lock().expect("one thread");
        readings.extend(stream.drain(..).map(|(frame, value)| SinkReading {
            slot: 2,
            frame,
            value: Some(value),
            combine: Combine::Each,
        }));
    })
}

/// A sink read by the call is given the frames of each call: their sum is the frame the probe
/// stamps after it, at every cut.
#[test]
fn a_sink_read_by_the_call_is_given_the_frames_of_each_call() {
    let make = || {
        let cells = Arc::new(Cells {
            stream: Mutex::new(Vec::with_capacity(1 << 16)),
            ..Cells::default()
        });
        let node = Probe {
            fault: Fault::None,
            cells: cells.clone(),
        };
        let mut at = 0;
        Sink::<f64>::by_call(Instance::new(node), move |frames, readings| {
            at += frames as u64;
            assert_eq!(
                at,
                cells.frame.load(Ordering::Relaxed),
                "after {frames} frames"
            );
            readings.push(SinkReading {
                slot: 0,
                frame: at,
                value: Some(1.0),
                combine: Combine::Latest,
            });
        })
    };
    readings_do_not_depend_on_the_cut(make, SHAPE, RenderConfig::default(), FRAMES, MEET);
}

fn cut(fault: Fault) {
    let config = RenderConfig::default();
    readings_do_not_depend_on_the_cut(|| sink::<f64>(fault), SHAPE, config, FRAMES, MEET);
}

fn idle(fault: Fault) -> usize {
    idle_reports_keep_the_readings(
        || sink::<f64>(fault),
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 8),
    )
    .skipped
}

fn widths(fault: Fault) {
    let config = RenderConfig::default();
    let script: Vec<Step> = standard_script(config.max_block().get(), Source::Silence);
    f32_readings_agree_with_f64(
        || sink::<f32>(fault),
        || sink::<f64>(fault),
        SHAPE,
        config,
        &script,
        1e-4,
    );
}

fn finite(fault: Fault) {
    let config = RenderConfig::default();
    non_finite_input_leaves_readings_finite(|| sink::<f64>(fault), SHAPE, config, 512);
}

#[test]
fn a_sink_that_breaks_nothing_passes() {
    cut(Fault::None);
    assert_eq!(idle(Fault::None), 0);
    widths(Fault::None);
    finite(Fault::None);
}

#[test]
#[should_panic(expected = "of slot 0 at frame")]
fn a_stamp_that_depends_on_the_cut_is_caught() {
    cut(Fault::StampsTheBlockStart);
}

#[test]
#[should_panic(expected = "of slot 0 at frame 128")]
fn a_value_that_depends_on_the_cut_is_caught() {
    cut(Fault::MeasuresTheBlock);
}

#[test]
#[should_panic(expected = "of slot 1 at frame 128")]
fn a_block_peak_that_is_not_the_largest_of_its_block_is_caught() {
    cut(Fault::PeaksAtTheEnd);
}

#[test]
#[should_panic(expected = "of slot 2 at frame")]
fn a_stream_that_loses_frames_in_long_blocks_is_caught() {
    cut(Fault::DropsAFrame);
}

#[test]
#[should_panic(expected = "honouring the idle reports")]
fn a_sink_that_reports_idle_is_caught() {
    let _ = idle(Fault::ReportsIdle);
}

#[test]
#[should_panic(expected = "f32 gives")]
fn a_sink_whose_widths_stray_is_caught() {
    widths(Fault::CoarseAtF32);
}

#[test]
#[should_panic(expected = "is still in the readings")]
fn a_sink_that_latches_a_nan_is_caught() {
    finite(Fault::Latches);
}

#[test]
#[should_panic(expected = "a node with outputs is no sink")]
fn a_node_with_an_output_is_refused() {
    let _ = idle_reports_keep_the_readings(
        || {
            Sink::<f64>::new(
                crate::probe::instance(crate::probe::Fault::None),
                |readings| {
                    readings.push(SinkReading {
                        slot: 0,
                        frame: 0,
                        value: Some(0.0),
                        combine: Combine::Latest,
                    });
                },
            )
        },
        crate::probe::SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 2),
    );
}

#[test]
#[should_panic(expected = "gives no reading")]
fn a_sink_that_is_never_read_is_refused() {
    let _ = idle_reports_keep_the_readings(
        || {
            let node = Probe {
                fault: Fault::None,
                cells: Arc::new(Cells {
                    stream: Mutex::new(Vec::with_capacity(1 << 16)),
                    ..Cells::default()
                }),
            };
            Sink::<f64>::new(Instance::new(node), |_| {})
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 2),
    );
}
