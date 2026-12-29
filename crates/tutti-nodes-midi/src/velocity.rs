//! [`VelocityCurve`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_midi_effects::VelocityLaw;
use tutti_param::Controls;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::sender::Record;
use tutti_units::{Frame, Losses, Samples};

use crate::NOTES;
use crate::events::each_event;
use crate::sent::{keep_for, write_releases};
use tutti_graph_controls::{PublishedValueReader, Setting};

/// Changes how hard every Note On says its key was struck.
///
/// The *velocity* is that strength. A [`VelocityLaw`] changes it by a power, a factor, an offset or
/// one fixed value. Use it to make a keyboard feel heavier or lighter.
///
/// A packet keeps its protocol, and everything but a Note On passes as it is. A MIDI 1.0 Note On
/// never becomes velocity 0, which would mean Note Off; in MIDI 2.0 a velocity of 0 is a Note On
/// like any other. The law is read at the start of each call.
///
/// It keeps the notes it sent, [`NOTES`] of them unless made
/// [`with_capacity`](Self::with_capacity), to end them when it is removed (see
/// [Removing a node](crate#removing-a-node)). A Note On past that many is not sent, and counted
/// with what the output refused.
///
/// # Ports
///
/// One event input and one event output, with room for as many events as come in.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It always rests.
///
/// # Examples
///
/// Every note at half strength:
///
/// ```
/// use tutti_nodes_midi::{VelocityCurve, VelocityLaw};
/// use tutti_units::Gain;
/// # use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, Velocity};
/// # use tutti_ump::{Message, Ump};
/// # use tutti_units::{Frame, Samples};
/// # let packet = |message| Ump::from(Message::midi2(MidiChannel::MIN, message));
/// # let note_on = |key| packet(ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::MAX));
/// # let note_off = |key| packet(ChannelVoice::note_off(NoteNumber::new(key).unwrap(), Velocity::MAX));
/// # let started = |heard: &[(u64, Ump)]| -> Vec<(u64, u8)> {
/// #     heard.iter()
/// #         .filter_map(|(frame, p)| Some((*frame, p.decode().ok()?.started_note()?.1.get())))
/// #         .collect()
/// # };
/// # // Runs the node alone for `blocks` blocks of the largest size, sends `input` at frame 0 and
/// # // returns what came out, each packet with its frame.
/// # fn play(node: &mut impl Node<f32>, input: &[Ump], blocks: u64) -> Result<Vec<(u64, Ump)>, Box<dyn std::error::Error>> {
/// #     let config = RenderConfig::default();
/// #     let frames = Samples::new(config.max_block().get());
/// #     let mut rig = NodeRig::prepare(node, config)?;
/// #     let inputs = rig.declaration().event_inputs().indices::<1>().ok();
/// #     let [output] = rig.declaration().event_outputs().indices()?;
/// #     let mut heard = Vec::new();
/// #     for block in 0..blocks {
/// #         if let Some([port]) = inputs {
/// #             rig.event_input_mut(port).clear();
/// #             for &value in input.iter().filter(|_| block == 0) {
/// #                 let at = tutti_events::Timed { offset: Samples::ZERO, value };
/// #                 rig.event_input_mut(port).events_mut(frames).push(at)?;
/// #             }
/// #         }
/// #         let first = block * frames.get() as u64;
/// #         rig.run(frames, OutputFrame::new(Frame::new(first), Alignment::ZERO, Arrival::ZERO))?;
/// #         for event in rig.event_output(output).events(frames).iter() {
/// #             heard.push((first + event.offset.get() as u64, *event.value));
/// #         }
/// #     }
/// #     Ok(heard)
/// # }
///
/// let (mut node, controls) = VelocityCurve::new(VelocityLaw::Scale(Gain::new(0.5)));
/// let heard = play(&mut node, &[note_on(60)], 1)?;
/// // Half of the top velocity, in the second word of a MIDI 2.0 Note On.
/// assert!((heard[0].1.words()[1] >> 16).abs_diff(0x8000) <= 1);
/// assert_eq!(controls.losses().total(), 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct VelocityCurve {
    law: Setting<VelocityLaw>,
    capacity: usize,
    losses: SharedCounterWriter<Losses>,
}

/// The settings and counts of a [`VelocityCurve`].
#[derive(Clone, Debug, Controls)]
pub struct VelocityCurveControls {
    /// The law for the Note Ons from the next call on.
    ///
    /// Setting it allocates and frees, so do not do that on the audio thread.
    #[controls(skip)]
    pub law: Setting<VelocityLaw>,
    #[controls(skip)]
    losses: SharedCounter<Losses>,
}

impl VelocityCurveControls {
    /// Returns what the node did not send: the events the output refused, and the Note Ons past
    /// the node's capacity, since the node was made.
    ///
    /// # Examples
    ///
    /// See [`VelocityCurve`](crate::VelocityCurve#examples).
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }
}

impl VelocityCurve {
    /// Creates a node that changes velocities by `law`, and the controls that change it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{VelocityCurve, VelocityLaw};
    /// use tutti_units::Gain;
    ///
    /// let (_node, controls) = VelocityCurve::new(VelocityLaw::default());
    /// controls.law.set(VelocityLaw::Scale(Gain::new(0.5)));
    /// ```
    #[must_use]
    pub fn new(law: VelocityLaw) -> (Self, VelocityCurveControls) {
        let (losses_writer, losses) = shared_counter();
        let node = Self {
            law: Setting::new(law),
            capacity: NOTES,
            losses: losses_writer,
        };
        let controls = VelocityCurveControls {
            law: node.law.clone(),
            losses,
        };
        (node, controls)
    }

    /// Returns the node keeping `notes` notes it sent, instead of [`NOTES`].
    ///
    /// See [`Transpose::with_capacity`](crate::Transpose::with_capacity) for an example.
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
            law: self.law.reader(cx),
            sent,
            losses: self.losses.clone(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct VelocityProcessor {
    input: EventInput,
    output: EventOutput,
    law: PublishedValueReader<VelocityLaw>,
    sent: Record,
    losses: SharedCounterWriter<Losses>,
}

impl<F: Float> Processor<F> for VelocityProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let law = self.law.read(io.output_frame(), |law| *law);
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
        write_releases(&self.sent, &mut io.event_output(self.output));
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        write_releases(&self.sent, events);
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.law.has_new_value()
    }
}
