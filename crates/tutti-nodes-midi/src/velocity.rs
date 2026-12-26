//! [`VelocityCurve`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_midi_effects::{SentNotes, VelocityLaw};
use tutti_param::Controls;
use tutti_rt_metrics::SharedCounter;
use tutti_units::{Frame, Losses, Samples};

use crate::NOTES;
use crate::events::each_event;
use crate::sent::{keep_for, releases};
use tutti_nodes_control::Published;

/// Moves the velocity of every Note On of its event input by a [`VelocityLaw`]: a power, a factor,
/// an offset or one fixed velocity.
///
/// The ports are one event input and one event output, and the output's rate is the input's. A
/// packet keeps its protocol, and everything but a Note On passes as it is. A MIDI 1.0 Note On
/// never becomes velocity 0, which would be a Note Off; a MIDI 2.0 velocity of 0 is a Note On like
/// any other. The law is read at the start of each call. It reports idle in every call.
///
/// It keeps the notes it sent, [`NOTES`] of them unless made
/// [`with_capacity`](Self::with_capacity), and asks the graph for a final call: a removed wire
/// out of it, and its own removal, give a Note Off in the Note On's protocol for each
/// ([`SentNotes`] has the rules). The damper, Sostenuto and Hold 2 pedals it sent
/// and left down are lifted after the Note Offs. A Note On past the capacity is
/// not sent, and counted with what the output refused.
///
/// ```
/// use tutti_nodes_midi::{VelocityCurve, VelocityLaw};
/// use tutti_units::Gain;
///
/// let (_node, controls) = VelocityCurve::new(VelocityLaw::default());
/// controls.law.publish(VelocityLaw::Scale(Gain::new(0.5)));
/// ```
#[derive(Debug)]
pub struct VelocityCurve {
    law: Publisher<VelocityLaw>,
    capacity: usize,
    readings: VelocityCurveReadings,
}

/// What an app reads of a [`VelocityCurve`]. A clone reads the same count.
#[derive(Clone, Debug)]
pub struct VelocityCurveReadings {
    /// The events the output refused, and the Note Ons past the node's capacity (`refused`),
    /// since the node was made.
    pub losses: SharedCounter<Losses>,
}

/// The handle of a [`VelocityCurve`].
#[derive(Clone, Debug, Controls)]
pub struct VelocityCurveControls {
    /// The law of the Note Ons from the next call on. A publish allocates and frees: not for the
    /// audio thread.
    #[controls(skip)]
    pub law: Publisher<VelocityLaw>,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: VelocityCurveReadings,
}

impl VelocityCurve {
    /// A node that moves velocities by `law`, and the handle that changes it.
    #[must_use]
    pub fn new(law: VelocityLaw) -> (Self, VelocityCurveControls) {
        let node = Self {
            law: Publisher::new(law),
            capacity: NOTES,
            readings: VelocityCurveReadings {
                losses: SharedCounter::new(),
            },
        };
        let controls = VelocityCurveControls {
            law: node.law.clone(),
            readings: node.readings.clone(),
        };
        (node, controls)
    }

    /// The node keeping `notes` notes it sent ([`NOTES`] without this).
    #[must_use]
    pub fn with_capacity(mut self, notes: usize) -> Self {
        self.capacity = notes;
        self
    }
}

impl<F: Float> Node<F> for VelocityCurve {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let output = ports.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, 1));
        let sent = keep_for(&mut ports, self.capacity);
        let processor = VelocityProcessor {
            input,
            output,
            law: Published::new(&self.law, cx),
            sent,
            losses: self.readings.losses.clone(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct VelocityProcessor {
    input: EventInput,
    output: EventOutput,
    law: Published<VelocityLaw>,
    sent: SentNotes,
    losses: SharedCounter<Losses>,
}

impl<F: Float> Processor<F> for VelocityProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let law = self.law.read(|law| *law);
        let mut refused = 0;
        let sent = &mut self.sent;
        each_event(io, self.input, self.output, |at, packet, out| {
            let taken = sent.send(law.apply(packet), |packet| out.push_at(at, packet).is_ok());
            refused += u64::from(!taken);
        });
        if refused > 0 {
            self.losses.add(Losses::refused(refused));
        }
        io.report_idle();
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        releases(&self.sent, &mut io.event_output(self.output));
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        releases(&self.sent, events);
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.law.written()
    }
}
