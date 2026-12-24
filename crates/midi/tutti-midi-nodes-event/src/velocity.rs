//! [`VelocityCurve`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Cells, Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareError, Processor,
    RelativeRate, RenderConfig,
};
use tutti_midi_effects::VelocityLaw;
use tutti_rt_metrics::SharedCounter;
use tutti_units::Losses;

use crate::events::each_event;
use tutti_nodes_control::Published;

/// Moves the velocity of every Note On of its event input by a [`VelocityLaw`]: a power, a factor,
/// an offset or one fixed velocity.
///
/// The ports are one event input and one event output, and the output's rate is the input's. A
/// packet keeps its protocol, and everything but a Note On passes as it is. A MIDI 1.0 Note On
/// never becomes velocity 0, which would be a Note Off; a MIDI 2.0 velocity of 0 is a Note On like
/// any other. The law is read at the start of each call. The node keeps nothing between events, so
/// it reports idle in every call.
///
/// ```
/// use tutti_midi_nodes_event::{VelocityCurve, VelocityLaw};
/// use tutti_units::Gain;
///
/// let (_node, controls) = VelocityCurve::new(VelocityLaw::default());
/// controls.law.publish(VelocityLaw::Scale(Gain::new(0.5)));
/// ```
#[derive(Debug)]
pub struct VelocityCurve {
    law: Publisher<VelocityLaw>,
    losses: SharedCounter<Losses>,
}

/// The handle of a [`VelocityCurve`].
#[derive(Clone, Debug)]
pub struct VelocityCurveControls {
    /// The law of the Note Ons from the next call on. A publish allocates and frees: not for the
    /// audio thread.
    pub law: Publisher<VelocityLaw>,
    /// The events the output refused.
    pub losses: SharedCounter<Losses>,
}

impl VelocityCurve {
    /// A node that moves velocities by `law`, and the handle that changes it.
    #[must_use]
    pub fn new(law: VelocityLaw) -> (Self, VelocityCurveControls) {
        let node = Self {
            law: Publisher::new(law),
            losses: SharedCounter::new(),
        };
        let controls = VelocityCurveControls {
            law: node.law.clone(),
            losses: node.losses.clone(),
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for VelocityCurve {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let output = ports.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, 1));
        let processor = VelocityProcessor {
            input,
            output,
            law: Published::new(self.law.reader()),
            losses: self.losses.clone(),
        };
        Ok((ports, Box::new(processor)))
    }

    fn collect(&self, cells: &mut Cells<'_>) {
        cells.add(&self.law);
    }
}

struct VelocityProcessor {
    input: EventInput,
    output: EventOutput,
    law: Published<VelocityLaw>,
    losses: SharedCounter<Losses>,
}

impl<F: Float> Processor<F> for VelocityProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let law = self.law.read(|law| *law);
        let mut refused = 0;
        each_event(io, self.input, self.output, |at, packet, out| {
            refused += u64::from(out.push_at(at, law.apply(packet)).is_err());
        });
        if refused > 0 {
            self.losses.add(Losses::refused(refused));
        }
        io.report_idle();
    }

    fn wakes(&mut self) -> bool {
        self.law.written()
    }
}
