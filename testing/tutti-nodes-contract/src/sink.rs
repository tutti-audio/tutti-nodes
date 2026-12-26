//! The checks of a sink: a node with no audio and no event output, whose result an app reads.
//!
//! A sink is measured by its readings. A case gives a [`Sink`]: the node and a closure that reads
//! what the node has published, called after every call of the node.

use crate::check::{BOTH, IdleSummary, Pass, assert_events_reach, max_block, through_rig};
use crate::script::{Instance, Shape, Source, Step};
use std::collections::BTreeMap;
use std::fmt;
use tutti_buffers::Float;
use tutti_graph_node::RenderConfig;

/// What a reading means across the blocks of a stream, which says how two cuts of one stream are
/// compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    /// The value at the frame the reading is stamped with: the last reading of a slot at a frame
    /// both cuts end a block on is the same, stamp and value.
    Latest,
    /// The largest value within the call that wrote it (a peak of a block): the largest of the
    /// readings of a slot between two frames both cuts end a block on is the same.
    Largest,
    /// An item of a stream (a frame of a tap, a copied event): every item is the same, at the same
    /// frame, in the same order.
    Each,
}

/// One reading a sink published.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkReading {
    /// Which reading: a channel, a quantity. Readings of one slot are compared with each other.
    pub slot: usize,
    /// The graph frame the reading is stamped with.
    pub frame: u64,
    /// The value, or `None` for a reading of nothing yet.
    pub value: Option<f64>,
    /// How the slot is compared across cuts.
    pub combine: Combine,
}

/// What reads the readings of a sink.
type Read = Box<dyn FnMut(usize, &mut Vec<SinkReading>)>;

/// A sink under test and what reads it.
pub struct Sink<F: Float> {
    instance: Instance<F>,
    read: Read,
}

impl<F: Float> fmt::Debug for Sink<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sink").finish_non_exhaustive()
    }
}

impl<F: Float> Sink<F> {
    /// The sink of `instance`, whose readings `read` appends to the list it is given: the current
    /// reading of every gauge, or every item of a stream that arrived since the last call.
    #[must_use]
    pub fn new(
        instance: Instance<F>,
        mut read: impl FnMut(&mut Vec<SinkReading>) + 'static,
    ) -> Self {
        Self::by_call(instance, move |_, out| read(out))
    }

    /// [`new`](Self::new) for a `read` that is given the frames of the call just made: the sink is
    /// half of a pair, and `read` calls the other half for as many frames and reads what that
    /// gives.
    #[must_use]
    pub fn by_call(
        instance: Instance<F>,
        read: impl FnMut(usize, &mut Vec<SinkReading>) + 'static,
    ) -> Self {
        Self {
            instance,
            read: Box::new(read),
        }
    }
}

/// The readings taken after the calls of each step of a script.
struct Taken {
    steps: Vec<Vec<SinkReading>>,
    skipped: usize,
}

/// Plays `script` into the sink and reads it after every call.
fn taken<F: Float>(
    mut sink: Sink<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    pass: Pass,
) -> Taken {
    let mut steps = vec![Vec::new(); script.len()];
    let mut skipped = 0;
    let driven = through_rig(
        sink.instance,
        config,
        shape,
        script,
        pass,
        0,
        |block, _, rig, wiring| {
            assert!(
                wiring.outputs.is_empty() && wiring.event_outputs.is_empty(),
                "a node with outputs is no sink: the checks of the output compare it",
            );
            skipped += usize::from(rig.is_skipped());
            (sink.read)(script[block].frames, &mut steps[block]);
        },
    );
    assert_events_reach(&driven.delivered);
    assert!(
        steps
            .iter()
            .flatten()
            .any(|reading| reading.value.is_some()),
        "the sink gives no reading in the frames the check plays"
    );
    Taken { steps, skipped }
}

/// The bits of a value, `None` apart from every number.
fn bits(value: Option<f64>) -> Option<u64> {
    value.map(f64::to_bits)
}

fn same(a: &SinkReading, b: &SinkReading) -> bool {
    a.slot == b.slot && a.frame == b.frame && bits(a.value) == bits(b.value)
}

fn say(reading: Option<&SinkReading>) -> String {
    reading.map_or_else(
        || "no reading".to_owned(),
        |r| format!("{:?} of slot {} at frame {}", r.value, r.slot, r.frame),
    )
}

/// Panics at the first reading where `a` and `b` differ.
fn assert_same_readings(a: &[SinkReading], b: &[SinkReading], what: &str) {
    let differs =
        |at: &usize| !matches!((a.get(*at), b.get(*at)), (Some(a), Some(b)) if same(a, b));
    if let Some(at) = (0..a.len().max(b.len())).find(differs) {
        panic!("{what}: {} against {}", say(a.get(at)), say(b.get(at)));
    }
}

/// The larger of two readings' values, a reading of nothing below every number and a NaN above, so
/// that a NaN is not lost.
fn larger(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if a.total_cmp(&b).is_ge() { a } else { b }),
        (a, None) => a,
        (None, b) => b,
    }
}

/// What two cuts of one stream must agree on, `meet` naming the steps that end at a frame every cut
/// ends a block on.
fn combined(steps: &[Vec<SinkReading>], meet: &[bool]) -> Vec<SinkReading> {
    let mut out = Vec::new();
    let mut latest = BTreeMap::new();
    let mut largest: BTreeMap<usize, SinkReading> = BTreeMap::new();
    for (step, &meet) in steps.iter().zip(meet) {
        for &reading in step {
            match reading.combine {
                Combine::Latest => {
                    latest.insert(reading.slot, reading);
                }
                Combine::Largest => {
                    let kept = largest.entry(reading.slot).or_insert(reading);
                    *kept = SinkReading {
                        value: larger(kept.value, reading.value),
                        ..reading
                    };
                }
                Combine::Each => out.push(reading),
            }
        }
        if meet {
            out.extend(latest.values().copied());
            out.extend(std::mem::take(&mut largest).into_values());
        }
    }
    // Stable, so the items of a stream keep their order.
    out.sort_by_key(|reading| (reading.slot, reading.frame));
    out
}

/// The readings of a sink do not depend on where the blocks were cut, nor on whether an input of
/// zeros is marked silent.
///
/// `frames` frames of noise are played in stretches of `meet` frames, each stretch cut into blocks
/// of 1, 7, 16, 17, 64 frames or the longest (the last of a stretch shorter), so that every cut
/// ends a block on every multiple of `meet`. What the cuts must agree on there is stated by each
/// reading's [`Combine`]. The control inputs are silent (marked and not) and then carry noise. The
/// cells stay where the constructor put them: the `tweak` of the [`Instance`] is not called, and a
/// tweak at a frame is.
///
/// # Panics
///
/// When a reading differs, the sink gives none, or the node has an output or panics.
pub fn readings_do_not_depend_on_the_cut<F: Float>(
    mut make: impl FnMut() -> Sink<F>,
    shape: Shape,
    config: RenderConfig,
    frames: usize,
    meet: usize,
) {
    let longest = max_block(config).min(meet);
    for control in [Source::Silence, Source::Noise(0.25)] {
        let mut stream = |cut: usize, pass: Pass| {
            let cut = cut.min(longest);
            let (mut script, mut meets) = (Vec::new(), Vec::new());
            let mut at = 0;
            while at < frames {
                let block = cut.min(meet - at % meet).min(frames - at);
                script.push(Step::new(block, Source::Noise(0.5), control));
                at += block;
                meets.push(at % meet == 0 || at == frames);
            }
            let mut sink = make();
            sink.instance.tweak = Box::new(|_| {});
            combined(&taken(sink, config, shape, &script, pass).steps, &meets)
        };
        let whole = stream(longest, Pass::UNFLAGGED);
        for pass in BOTH {
            for cut in [1, 7, 16, 17, 64, longest] {
                let cut_readings = stream(cut, pass);
                assert_same_readings(
                    &cut_readings,
                    &whole,
                    &format!(
                        "control {control:?}, marked {}: cut into blocks of {cut} frames against unmarked blocks of {longest}",
                        pass.flag_silent
                    ),
                );
            }
        }
    }
}

/// Honouring the idle reports of a sink and dropping them give the same readings after every block,
/// stamps and values.
///
/// The script is played twice with every input of exact zeros marked silent: with the reports
/// honoured the node is skipped while it is idle, as the renderer skips it. A sink that reports
/// idle while a reader expects its stamp or its stream to go on fails.
///
/// # Panics
///
/// When a reading differs, the sink gives none, or the node has an output or panics.
#[must_use]
pub fn idle_reports_keep_the_readings<F: Float>(
    mut make: impl FnMut() -> Sink<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> IdleSummary {
    let honoured = taken(make(), config, shape, script, Pass::HONOURING);
    let ignored = taken(make(), config, shape, script, Pass::FLAGGED);
    for (block, (a, b)) in honoured.steps.iter().zip(&ignored.steps).enumerate() {
        assert_same_readings(
            a,
            b,
            &format!("block {block}: honouring the idle reports against dropping them"),
        );
    }
    IdleSummary {
        blocks: script.len(),
        skipped: honoured.skipped,
    }
}

/// The `f32` and the `f64` sink publish the same readings after every block, at the same stamps and
/// with values within `bound`.
///
/// # Panics
///
/// When a stamp differs or a value is further than `bound` from the other's, the sink gives no
/// reading, or a node has an output or panics.
pub fn f32_readings_agree_with_f64(
    mut narrow: impl FnMut() -> Sink<f32>,
    mut wide: impl FnMut() -> Sink<f64>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
    bound: f64,
) {
    let narrow = taken(narrow(), config, shape, script, Pass::FLAGGED);
    let wide = taken(wide(), config, shape, script, Pass::FLAGGED);
    for (block, (a, b)) in narrow.steps.iter().zip(&wide.steps).enumerate() {
        for at in 0..a.len().max(b.len()) {
            let agree = match (a.get(at), b.get(at)) {
                (Some(a), Some(b)) => {
                    a.slot == b.slot
                        && a.frame == b.frame
                        && match (a.value, b.value) {
                            // Equal first, for the infinity of silence.
                            (Some(a), Some(b)) => a == b || (a - b).abs() <= bound,
                            (a, b) => a == b,
                        }
                }
                _ => false,
            };
            assert!(
                agree,
                "block {block}: f32 gives {}, f64 gives {}, further apart than {bound:e}",
                say(a.get(at)),
                say(b.get(at)),
            );
        }
    }
}

/// A NaN or an infinity in the input of a sink leaves no reading that is NaN or `+inf` behind it.
///
/// A block of NaN, then one of `+inf` and one of `-inf`, is fed to every signal input, then the
/// same to every control input; `after` frames of sound follow each (enough for the sink's slowest
/// reading to have a value), and then silence. Every reading stamped more than one block after the
/// bad block is a number or `-inf` (the level of silence).
///
/// # Panics
///
/// When such a reading is NaN or `+inf`, the sink gives none, or the node has an output or panics.
pub fn non_finite_input_leaves_readings_finite<F: Float>(
    mut make: impl FnMut() -> Sink<F>,
    shape: Shape,
    config: RenderConfig,
    after: usize,
) {
    let block = max_block(config).min(64);
    let sound = Step::new(block, Source::Noise(0.5), Source::Silence);
    let silence = Step::new(block, Source::Silence, Source::Silence);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for on_controls in [false, true] {
            if on_controls && shape.controls == 0 {
                continue;
            }
            let loud = if on_controls {
                Step::new(block, Source::Noise(0.5), Source::Constant(bad))
            } else {
                Step::new(block, Source::Constant(bad), Source::Silence)
            };
            let mut script = vec![sound, loud];
            script.extend(std::iter::repeat_n(sound, after.div_ceil(block)));
            script.extend([silence; 8]);
            let clear_from = 3 * block as u64;
            for pass in BOTH {
                let taken = taken(make(), config, shape, &script, pass);
                for reading in taken.steps.iter().flatten() {
                    let latched = reading.frame >= clear_from
                        && reading
                            .value
                            .is_some_and(|v| v.is_nan() || v == f64::INFINITY);
                    assert!(
                        !latched,
                        "a {bad} on the {} inputs is still in the readings: {}",
                        if on_controls { "control" } else { "signal" },
                        say(Some(reading)),
                    );
                }
            }
        }
    }
}
