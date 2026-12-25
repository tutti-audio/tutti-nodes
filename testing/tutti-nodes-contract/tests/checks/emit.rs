//! The checks of a node with an event output: an honest echo passes them, and each way an echo can
//! mishandle the events it gives is caught.
//!
//! The echo gives each event of its input again [`DELAY`] frames later, adding the value of its cell
//! to the low bits of the packet's first word.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tutti_buffers::{ChannelMap, Float};
use tutti_events::Timed;
use tutti_graph_node::{
    AudioInput, Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate, RenderConfig,
};
use tutti_nodes_contract::midi::{EVENTS_ONLY, timed};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, Source, Step, event_while_skipped_is_heard,
    events_stay_within_the_declared_rate, every_cell_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, output_does_not_depend_on_the_cut,
    silent_control_equals_cell, write_while_skipped_gives, write_while_skipped_is_heard,
    writes_every_output_sample,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The frames between an event and its echo.
const DELAY: u64 = 100;

/// The events an echo keeps at once.
const MOST_PENDING: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// Gives each event at the start of the call it arrives in.
    TimesByTheBlock,
    /// Reports idle while it has an echo to give, and drops an echo whose frame a skip passed.
    ReportsIdleWithAnEchoToGive,
    /// Reports idle while it has an echo to give, and is never skipped.
    ReportsIdleAndGoesOn,
    /// Drops the first event of the first call after a skip.
    DropsTheFirstEventAfterASkip,
    /// Takes a new value of its cell only in a call that follows the one before without a skip.
    KeepsTheOldValueAfterASkip,
    /// Declares one event out for one in and gives two.
    GivesTwoForOne,
    /// Declares a fixed rate of one event and gives every event.
    DeclaresOneEventAWindow,
    /// Gives another packet at `f32`.
    DiffersAtF32,
    /// Adds the calls it has had to its packets.
    CountsItsCalls,
    /// Has a control input, and reads its silence flag as a value.
    ReadsTheSilenceFlag,
    /// Gives no event.
    SaysNothing,
}

struct Echo {
    fault: Fault,
    cell: Arc<AtomicU32>,
}

struct EchoProcessor {
    fault: Fault,
    cell: Arc<AtomicU32>,
    control: Option<AudioInput>,
    input: EventInput,
    out: EventOutput,
    /// The echoes to give, each at its graph frame, in the order of the frames.
    pending: VecDeque<(u64, Ump)>,
    /// The value of the cell last read, and the one the echoes are made with.
    read: u32,
    applied: u32,
    /// The frame the next call starts at unless a skip comes first.
    next: Option<Frame>,
    calls: u32,
}

impl<F: Float> Node<F> for Echo {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let control =
            (self.fault == Fault::ReadsTheSilenceFlag).then(|| ports.audio_input(ChannelMap::MONO));
        let input = ports.event_input();
        let one = FixedRate::new(1).ok_or_else(|| PrepareError::failed("no rate"))?;
        let none = FixedRate::new(0).ok_or_else(|| PrepareError::failed("no rate"))?;
        let out = if self.fault == Fault::DeclaresOneEventAWindow {
            ports.event_output(one)
        } else {
            ports.event_output(RelativeRate::new(none).with_term(input, 1))
        };
        let value = self.cell.load(Ordering::Relaxed);
        let processor = EchoProcessor {
            fault: self.fault,
            cell: self.cell.clone(),
            control,
            input,
            out,
            pending: VecDeque::with_capacity(MOST_PENDING),
            read: value,
            applied: value,
            next: None,
            calls: 0,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for EchoProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let end = start + io.block_frames();
        let skipped = self.next.is_some_and(|next| next != start);
        self.next = Some(end);
        self.calls += 1;
        self.read = self.cell.load(Ordering::Relaxed);
        if !(skipped && self.fault == Fault::KeepsTheOldValueAfterASkip) {
            self.applied = self.read;
        }
        let mut add = self.applied;
        if self.fault == Fault::DiffersAtF32 && size_of::<F>() == size_of::<f32>() {
            add += 1;
        }
        if self.fault == Fault::CountsItsCalls {
            add += self.calls;
        }
        if let Some(control) = self.control {
            add += u32::from(io.audio_input_is_silent(control));
        }
        let first = start.get();
        let delay = if self.fault == Fault::TimesByTheBlock {
            0
        } else {
            DELAY
        };
        let mut drop_one = skipped && self.fault == Fault::DropsTheFirstEventAfterASkip;
        for (frame, event) in io.event_input(self.input).stamped(start) {
            if std::mem::take(&mut drop_one) || self.fault == Fault::SaysNothing {
                continue;
            }
            let mut words = [0; 2];
            words.copy_from_slice(&event.words()[..2]);
            words[0] += add;
            let echo = Ump::from_words(&words).expect("the packet keeps its type");
            let at = if self.fault == Fault::TimesByTheBlock {
                first
            } else {
                frame.get() + delay
            };
            let copies = 1 + usize::from(self.fault == Fault::GivesTwoForOne);
            for _ in 0..copies {
                if self.pending.len() < MOST_PENDING {
                    self.pending.push_back((at, echo));
                }
            }
        }
        let mut out = io.event_output(self.out);
        while let Some(&(at, echo)) = self.pending.front() {
            if at >= end.get() {
                break;
            }
            self.pending.pop_front();
            if at >= first {
                // A refusal is counted by the port, which the rate check reads.
                let _ = out.push_at(Samples::new((at - first) as usize), echo);
            }
        }
        let early = matches!(
            self.fault,
            Fault::ReportsIdleWithAnEchoToGive | Fault::ReportsIdleAndGoesOn
        );
        if self.pending.is_empty() || early {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.cell.load(Ordering::Relaxed) != self.read || self.fault == Fault::ReportsIdleAndGoesOn
    }
}

fn echo<F: Float>(
    fault: Fault,
    events: impl IntoIterator<Item = Timed<Ump>>,
) -> (Instance<F>, Arc<AtomicU32>) {
    let cell = Arc::new(AtomicU32::new(0));
    let node = Echo {
        fault,
        cell: cell.clone(),
    };
    (Instance::new(node).with_events(0, events), cell)
}

fn note_on() -> Ump {
    Ump::from_words(&[0x4090_3C00, 0xFFFF_0000]).expect("a note-on")
}

fn note_off() -> Ump {
    Ump::from_words(&[0x4080_3C00, 0x8000_0000]).expect("a note-off")
}

/// A note of 200 frames every 400, from frame 5 to past the frames any check reads.
fn notes() -> Vec<Timed<Ump>> {
    (0..60)
        .flat_map(|k| {
            [
                timed(k * 400 + 5, note_on()),
                timed(k * 400 + 205, note_off()),
            ]
        })
        .collect()
}

fn playing<F: Float>(fault: Fault) -> Instance<F> {
    echo(fault, notes()).0
}

/// A note that ends before the silence of `script` and one that starts with the sound after it.
fn around_the_silence(script: SkipWrite) -> [Timed<Ump>; 3] {
    [
        timed(3, note_on()),
        timed(100, note_off()),
        timed(script.resume_frame(), note_on()),
    ]
}

fn idle(fault: Fault) -> tutti_nodes_contract::IdleSummary {
    idle_is_honest(
        || {
            echo::<f64>(
                fault,
                [
                    timed(10, note_on()),
                    timed(300, note_off()),
                    timed(700, note_on()),
                    timed(750, note_off()),
                ],
            )
            .0
        },
        EVENTS_ONLY,
        RenderConfig::default(),
        &vec![Step::new(64, Source::Silence, Source::Silence); 14],
    )
}

fn cut(fault: Fault) {
    output_does_not_depend_on_the_cut(
        || playing::<f64>(fault),
        EVENTS_ONLY,
        RenderConfig::default(),
    );
}

fn woken_by_an_event(fault: Fault) {
    let script = SkipWrite::new(200);
    event_while_skipped_is_heard(
        || echo::<f64>(fault, around_the_silence(script)).0,
        0,
        note_on(),
        EVENTS_ONLY,
        RenderConfig::default(),
        script,
        0.0,
    );
}

fn value_written(fault: Fault, script: SkipWrite) -> (Instance<f64>, impl FnOnce() + 'static) {
    let (instance, cell) = echo(fault, around_the_silence(script));
    (instance, move || cell.store(1, Ordering::Relaxed))
}

fn written_while_skipped(fault: Fault) {
    let script = SkipWrite::new(200);
    write_while_skipped_is_heard(
        || value_written(fault, script),
        EVENTS_ONLY,
        RenderConfig::default(),
        script,
        0.0,
    );
}

fn every_cell(fault: Fault) {
    let script = SkipWrite::new(220);
    every_cell_wakes(
        || {
            let (instance, cell) = echo::<f64>(fault, around_the_silence(script));
            let write = CellWrite::new("value", move || cell.store(1, Ordering::Relaxed));
            (instance, vec![write])
        },
        EVENTS_ONLY,
        1,
        RenderConfig::default(),
        script,
        0.0,
    );
}

fn within_the_rate(fault: Fault) {
    events_stay_within_the_declared_rate(
        || playing::<f64>(fault),
        EVENTS_ONLY,
        RenderConfig::default(),
    );
}

#[test]
fn an_honest_echo_passes_every_check_of_its_events() {
    fn at<F: Float>() {
        let config = RenderConfig::default();
        writes_every_output_sample(|| playing::<F>(Fault::None), EVENTS_ONLY, config);
        output_does_not_depend_on_the_cut(|| playing::<F>(Fault::None), EVENTS_ONLY, config);
        first_call_equals_silence_before(|| playing::<F>(Fault::None), EVENTS_ONLY, config, 1003);
        events_stay_within_the_declared_rate(|| playing::<F>(Fault::None), EVENTS_ONLY, config);
    }
    at::<f32>();
    at::<f64>();
    f32_agrees_with_f64(
        || playing::<f32>(Fault::None),
        || playing::<f64>(Fault::None),
        EVENTS_ONLY,
        RenderConfig::default(),
        0.0,
    );
    assert!(idle(Fault::None).skipped > 0);
    woken_by_an_event(Fault::None);
    written_while_skipped(Fault::None);
    every_cell(Fault::None);
}

#[test]
#[should_panic(expected = "cut into blocks of")]
fn an_event_timed_by_the_block_is_caught_by_the_cut() {
    cut(Fault::TimesByTheBlock);
}

#[test]
#[should_panic(expected = "the node acts before the event's frame")]
fn an_event_given_before_its_cause_is_caught_at_the_wake() {
    woken_by_an_event(Fault::TimesByTheBlock);
}

#[test]
#[should_panic(expected = "honouring the idle reports against dropping them")]
fn an_event_dropped_by_a_skip_is_caught() {
    idle(Fault::ReportsIdleWithAnEchoToGive);
}

#[test]
#[should_panic(expected = "comes after the node reported idle")]
fn an_event_after_an_idle_report_is_caught_though_no_call_is_skipped() {
    idle(Fault::ReportsIdleAndGoesOn);
}

#[test]
#[should_panic(expected = "skipped until the event against called all along")]
fn an_event_dropped_in_the_call_that_wakes_is_caught() {
    woken_by_an_event(Fault::DropsTheFirstEventAfterASkip);
}

#[test]
#[should_panic(expected = "skipped until the write against called all along")]
fn a_write_that_reaches_no_event_of_a_woken_node_is_caught() {
    written_while_skipped(Fault::KeepsTheOldValueAfterASkip);
}

#[test]
#[should_panic(expected = "skipped until the write against called all along")]
fn a_cell_whose_value_a_woken_node_keeps_old_is_caught() {
    every_cell(Fault::KeepsTheOldValueAfterASkip);
}

#[test]
#[should_panic(expected = "gives 6 events in 512 frames, its declared rate is 3")]
fn more_events_than_the_declared_factor_are_caught() {
    within_the_rate(Fault::GivesTwoForOne);
}

#[test]
#[should_panic(expected = "an event was refused past the declared rate")]
fn an_event_refused_past_a_fixed_rate_is_caught() {
    within_the_rate(Fault::DeclaresOneEventAWindow);
}

#[test]
#[should_panic(expected = "f32 against f64")]
fn events_that_differ_across_the_widths_are_caught() {
    f32_agrees_with_f64(
        || playing::<f32>(Fault::DiffersAtF32),
        || playing::<f64>(Fault::DiffersAtF32),
        EVENTS_ONLY,
        RenderConfig::default(),
        0.0,
    );
}

#[test]
#[should_panic(expected = "against driven from frame 0")]
fn events_that_depend_on_when_the_node_was_added_are_caught() {
    first_call_equals_silence_before(
        || playing::<f64>(Fault::CountsItsCalls),
        EVENTS_ONLY,
        RenderConfig::default(),
        1003,
    );
}

#[test]
#[should_panic(expected = "a silent control input against the same zeros not marked silent")]
fn an_event_that_depends_on_the_silence_flag_is_caught() {
    silent_control_equals_cell(
        || playing::<f64>(Fault::ReadsTheSilenceFlag),
        Shape {
            signals: 0,
            controls: 1,
        },
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "event output 0 gives no event")]
fn an_event_output_that_gives_nothing_is_refused() {
    cut(Fault::SaysNothing);
}

#[test]
#[should_panic(expected = "the figure states audio only")]
fn a_figure_of_samples_is_refused_for_a_node_with_an_event_output() {
    let script = SkipWrite::new(200);
    write_while_skipped_gives(
        || value_written(Fault::None, script),
        EVENTS_ONLY,
        RenderConfig::default(),
        script,
        |_, _, _| 0.0,
        0.0,
    );
}
