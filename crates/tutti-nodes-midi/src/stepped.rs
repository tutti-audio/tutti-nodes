//! The processor of the nodes that play in steps: an effect of `tutti-midi-effects` driven by the
//! events of a block and the frames between them.

use core::ops::Range;

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Processor, RelativeRate,
    RenderConfig,
};
use tutti_midi_effects::{Counts, MIN_STEP, StepTiming};
use tutti_ump::Ump;
use tutti_units::{Frame, Hz, Samples};

use crate::clock::{Clock, step_spans};
use crate::events::each_event;
use crate::notes::MOST_NOTES;
use crate::readings::NoteReadings;

/// An effect that plays in steps, with its settings.
pub(crate) trait Stepped: Send + 'static {
    /// Reads the settings the node's cells hold.
    fn read_settings(&mut self);
    /// Whether a cell was written since [`read_settings`](Self::read_settings).
    fn written(&mut self) -> bool;
    fn begin(
        &mut self,
        span: Range<Frame>,
        timing: StepTiming<'_>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    );
    fn advance(
        &mut self,
        to: Frame,
        timing: StepTiming<'_>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    );
    fn receive(&mut self, at: Frame, packet: Ump, emit: &mut dyn FnMut(Frame, Ump) -> bool);
    fn is_idle(&self, timing: StepTiming<'_>) -> bool;
    fn counts(&self) -> Counts;
    /// The Note Offs of what sounds, leaving it as it is.
    fn releases(&self, emit: &mut dyn FnMut(Ump) -> bool);
    /// The most messages [`releases`](Self::releases) gives.
    fn max_releases(&self) -> usize;
}

/// The ports and the processor of a node that plays in steps, keeping `keys` keys and
/// sounding at most `notes` notes a step.
///
/// The output's rate is one event for each event of the input, and on top of that a Note On and a
/// Note Off for each note of each step a window can hold, and the Note Offs of what sounds and
/// what passes through.
pub(crate) fn prepare<F: Float, E: Stepped>(
    config: &RenderConfig,
    keys: usize,
    notes: usize,
    effect: E,
    clock: Clock<Hz>,
    readings: NoteReadings,
) -> (Declaration, Box<dyn Processor<F>>) {
    let block = config.max_block().get() as u64;
    let steps = block.div_ceil(MIN_STEP) + 2;
    let events = steps
        .saturating_mul(2 * notes as u64)
        .saturating_add((keys + crate::NOTES) as u64)
        .min(MOST_NOTES as u64);
    let rate = u32::try_from(events)
        .ok()
        .and_then(FixedRate::new)
        .unwrap_or(FixedRate::MAX);
    let mut ports = Declaration::new();
    let input = ports.event_input();
    let output = ports.event_output(RelativeRate::new(rate).with_term(input, 1));
    ports.set_final_call(releases(effect.max_releases()));
    let processor = Steps {
        input,
        output,
        effect,
        clock,
        readings,
        seen: Counts::default(),
    };
    (ports, Box::new(processor))
}

struct Steps<E> {
    input: EventInput,
    output: EventOutput,
    effect: E,
    clock: Clock<Hz>,
    readings: NoteReadings,
    seen: Counts,
}

/// The room of a final call that releases at most `most` messages.
pub(crate) fn releases(most: usize) -> FixedRate {
    u32::try_from(most.min(MOST_NOTES))
        .ok()
        .and_then(FixedRate::new)
        .unwrap_or(FixedRate::ZERO)
}

/// Writes a packet at the frame `at` of a block that starts at `start`.
pub(crate) fn write<'a>(
    out: &'a mut EventWriter<'_>,
    start: Frame,
) -> impl FnMut(Frame, Ump) -> bool + 'a {
    move |at, packet| {
        let offset = at.get().saturating_sub(start.get());
        let offset = usize::try_from(offset).unwrap_or(usize::MAX);
        out.push_at(Samples::new(offset), packet).is_ok()
    }
}

impl<F: Float, E: Stepped> Processor<F> for Steps<E> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Self {
            input,
            output,
            effect,
            clock,
            ..
        } = self;
        let start = io.output_frame();
        let block = start..start + io.block_frames();
        effect.read_settings();
        let idle = clock.steps(block.clone(), |timing| {
            // The spans of the block not begun yet. One is ended where the next begins, before what
            // comes in on that frame.
            let mut spans = step_spans(timing, block.clone()).peekable();
            let mut now = timing;
            let mut to_frame = |effect: &mut E, at: Frame, out: &mut EventWriter<'_>| {
                let mut emit = write(out, start);
                while let Some((span, timing)) = spans.next_if(|(span, _)| span.start <= at) {
                    if span.start > start {
                        effect.advance(span.start, now, &mut emit);
                    }
                    now = timing;
                    effect.begin(span, now, &mut emit);
                }
                effect.advance(at, now, &mut emit);
                now
            };
            to_frame(effect, start, &mut io.event_output(*output));
            each_event(io, *input, *output, |offset, packet, out| {
                let at = start + offset;
                to_frame(effect, at, out);
                effect.receive(at, packet, &mut write(out, start));
            });
            let timing = to_frame(effect, block.end, &mut io.event_output(*output));
            effect.is_idle(timing)
        });
        self.readings.add(self.effect.counts(), &mut self.seen);
        if idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.output);
        self.effect
            .releases(&mut |packet| out.push_at(Samples::ZERO, packet).is_ok());
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.effect
            .releases(&mut |packet| events.push_at(Samples::ZERO, packet).is_ok());
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.clock.wakes(first, frames) || self.effect.written()
    }
}
