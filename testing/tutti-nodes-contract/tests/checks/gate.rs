//! A node with an event input, with one fault of choice: `y = x + g l`, where the gate `g` is 1
//! from the frame of a note-on to the frame of a note-off and `l` is the cell the test writes. It
//! reports idle while its signal is silent and its gate is closed, and wakes for a level it has not
//! read.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tutti_buffers::{ChannelMap, Float};
use tutti_events::Timed;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_nodes_contract::{Instance, Shape};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The audio ports of a gate: a mono signal and a mono output.
pub(crate) const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

/// What a gate does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Nothing.
    None,
    /// Every event of a call acts from the first frame of the call.
    IgnoresTheFrame,
    /// Events move nothing.
    IgnoresEvents,
    /// The events of the first call after a report of idle are dropped.
    DropsTheEventItWokeFor,
    /// It reports idle while its signal is silent, the gate open or not.
    StaysIdleAfterANoteOn,
    /// In a call with an event, the frames from the first event on are left as they were.
    LeavesTheFramesFromAnEventUnwritten,
    /// While its gate is open, `y` also grows with the frames the node has been called for.
    CountsItsOwnFrames,
    /// It does not wake for a level written while it is skipped.
    DoesNotWake,
}

/// The note-on of note 60 on the first channel of the first group, at full velocity.
pub(crate) fn note_on() -> Ump {
    Ump::from_words(&[0x4090_3C00, 0xFFFF_0000]).expect("a note-on")
}

/// The note-off of the same note.
pub(crate) fn note_off() -> Ump {
    Ump::from_words(&[0x4080_3C00, 0xFFFF_0000]).expect("a note-off")
}

/// `event` at `frame` of the script.
pub(crate) fn timed(frame: u64, event: Ump) -> Timed<Ump> {
    Timed::new(Samples::new(frame as usize), event)
}

/// A fresh instance of a gate with `fault`, given `events`, and its level cell, which holds 1.
pub(crate) fn gate<F: Float>(
    fault: Fault,
    events: impl IntoIterator<Item = Timed<Ump>>,
) -> (Instance<F>, Arc<AtomicU64>) {
    let level = Arc::new(AtomicU64::new(1.0f64.to_bits()));
    let node = Gate {
        fault,
        level: level.clone(),
    };
    (Instance::new(node).with_events(0, events), level)
}

struct Gate {
    fault: Fault,
    level: Arc<AtomicU64>,
}

struct GateProcessor<F> {
    fault: Fault,
    level: Arc<AtomicU64>,
    signal: AudioInput,
    notes: EventInput,
    out: AudioOutput,
    open: bool,
    /// The bits of the level last read.
    read: u64,
    /// Whether the last call reported idle.
    reported: bool,
    /// The frames the node has been called for.
    called: F,
}

impl<F: Float> Node<F> for Gate {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let notes = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = GateProcessor {
            fault: self.fault,
            level: self.level.clone(),
            signal,
            notes,
            out,
            open: false,
            read: self.level.load(Ordering::Relaxed),
            reported: false,
            called: F::ZERO,
        };
        Ok((ports, Box::new(processor)))
    }
}

/// The notes a call of these tests holds.
const MOST_NOTES: usize = 16;

impl<F: Float> Processor<F> for GateProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let woken = std::mem::take(&mut self.reported);
        self.read = self.level.load(Ordering::Relaxed);
        let level = F::from_design(f64::from_bits(self.read));
        // The frame each note acts at and whether it opens the gate, read before the output is
        // borrowed to write.
        let mut notes = [(0, false); MOST_NOTES];
        let mut count = 0;
        let deaf = self.fault == Fault::IgnoresEvents
            || (woken && self.fault == Fault::DropsTheEventItWokeFor);
        for (range, here) in io.event_input(self.notes).segments() {
            for event in here.iter() {
                let status = (event.value.words()[0] >> 20) & 0xF;
                if !deaf {
                    let frame = if self.fault == Fault::IgnoresTheFrame {
                        0
                    } else {
                        range.start
                    };
                    notes[count] = (frame, status == 0x9);
                    count += 1;
                }
            }
        }
        let notes = &notes[..count];
        let silent = io.audio_input_is_silent(self.signal);
        let mut block = io.audio_block(self.signal, self.out);
        let (input, mut output) = block.split();
        let written = match notes.first() {
            Some(&(frame, _)) if self.fault == Fault::LeavesTheFramesFromAnEventUnwritten => frame,
            _ => input.frames().get(),
        };
        let mut next = 0;
        for i in 0..written {
            while let Some(&(_, open)) = notes.get(next).filter(|&&(frame, _)| frame <= i) {
                self.open = open;
                next += 1;
            }
            self.called += F::ONE;
            let mut y = input.plane(0)[i];
            if self.open {
                y += level;
                if self.fault == Fault::CountsItsOwnFrames {
                    y += F::lit(1e-6) * self.called;
                }
            }
            output.plane_mut(0)[i] = y;
        }
        if silent && (!self.open || self.fault == Fault::StaysIdleAfterANoteOn) {
            self.reported = true;
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.fault != Fault::DoesNotWake && self.level.load(Ordering::Relaxed) != self.read
    }
}
