//! [`Transpose`].

use crate::readings::{NoteCounters, NoteLosses, NoteReadings};
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::Transposition;
use tutti_param::{Controls, Param};
use tutti_units::{Frame, Semitones};

use crate::NOTES;
use crate::notes::{self, Settings};

/// Moves every note up or down by a number of semitones (the steps of a piano keyboard).
///
/// Use it to change key without changing what is played. This is
/// [`tutti_midi_effects::Transpose`] as a node.
///
/// A note keeps the shift it started with: its Note Off and its per-note messages go to the note
/// its Note On went to, whatever the shift is by then. A note that would leave the range 0 to 127
/// is dropped with its per-note messages, and counted. Other rules are those of
/// [`Relay`](tutti_ump::sender::Relay).
///
/// The setting is read at the start of each call. It is rounded to the nearest semitone, and a
/// shift past -128 or 127 reads as that end.
///
/// # Ports
///
/// One event input and one event output. The output has room for one event for each input event,
/// plus one for each note the node keeps ([`with_capacity`](Self::with_capacity)).
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests unless a Note Off that the output refused is still to be sent.
/// For what happens on removal see [Removing a node](crate#removing-a-node).
///
/// # Examples
///
/// An octave up:
///
/// ```
/// use tutti_nodes_midi::Transpose;
/// use tutti_units::Semitones;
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
/// let (mut node, _controls) = Transpose::new(Semitones::new(12.0));
/// let heard = play(&mut node, &[note_on(60)], 1)?;
/// assert_eq!(started(&heard), [(0, 72)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Transpose {
    semitones: Param<Semitones>,
    capacity: usize,
    counters: NoteCounters,
}

/// The settings and counts of a [`Transpose`].
#[derive(Clone, Debug, Controls)]
pub struct TransposeControls {
    /// The shift, for the notes that start from the next call on.
    pub semitones: Param<Semitones>,
    #[controls(skip)]
    readings: NoteReadings,
}

impl TransposeControls {
    /// Returns what the node refused, dropped and could not match.
    ///
    /// # Examples
    ///
    /// See [`Transpose::with_capacity`](crate::Transpose::with_capacity) for an example.
    #[must_use]
    pub fn losses(&self) -> NoteLosses {
        self.readings.losses()
    }
}

impl Transpose {
    /// Creates a node that moves notes by `semitones`, and the controls that change it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::Transpose;
    /// use tutti_units::Semitones;
    ///
    /// let (_node, controls) = Transpose::new(Semitones::new(12.0));
    /// controls.semitones.store(Semitones::new(-12.0));
    /// assert_eq!(controls.semitones.load(), Semitones::new(-12.0));
    /// ```
    #[must_use]
    pub fn new(semitones: Semitones) -> (Self, TransposeControls) {
        let (counters, readings) = NoteReadings::new();
        let node = Self {
            semitones: Param::new(semitones),
            capacity: NOTES,
            counters,
        };
        let controls = TransposeControls {
            semitones: node.semitones.clone(),
            readings,
        };
        (node, controls)
    }

    /// Returns the node keeping `capacity` notes at once, instead of [`NOTES`].
    ///
    /// A Note On past that many is refused and counted.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::Transpose;
    /// use tutti_units::{Losses, Semitones};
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
    /// let (node, controls) = Transpose::new(Semitones::new(0.0));
    /// let mut node = node.with_capacity(1);
    /// let heard = play(&mut node, &[note_on(60), note_on(61)], 1)?;
    /// assert_eq!(started(&heard), [(0, 60)]); // the second note did not fit
    /// assert_eq!(controls.losses().notes, Losses::refused(1));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity;
        self
    }
}

impl<F: Float> Node<F> for Transpose {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let shift = Shift {
            last: self.semitones.load().get(),
            cell: self.semitones.clone(),
        };
        Ok(notes::prepare(self.capacity, shift, self.counters.clone()))
    }
}

struct Shift {
    cell: Param<Semitones>,
    /// The value last read of the cell.
    last: f64,
}

impl Settings for Shift {
    type Map = Transposition;

    fn read(&mut self, _: Frame, with: impl FnOnce(&Transposition)) {
        self.last = self.cell.load().get();
        // The cast saturates, and takes a NaN to 0.
        with(&Transposition(self.last.round() as i8));
    }

    fn written(&mut self) -> bool {
        self.cell.load().get().to_bits() != self.last.to_bits()
    }
}
