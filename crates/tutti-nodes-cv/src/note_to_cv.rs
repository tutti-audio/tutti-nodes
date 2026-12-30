//! [`NoteToCv`]: notes as gate, trigger, pitch and velocity signals.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_controls::Ports;
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_ump::Group;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_units::{Latency, RoundFrom, Tail, Velocity};
use tutti_voice_allocation::{DeviceId, Mode};

use crate::voice::{Filter, Heard, Ramp, Voice, events_at};

/// Turns the notes of a keyboard or sequence into the four signals of a one-voice synthesizer.
///
/// A *note* is a key pressed and later let go. It has a note number (which key: 60 is middle C)
/// and a velocity (how hard it was struck). A *signal* here is a mono audio wire that other nodes
/// read, one value for each frame.
///
/// One note plays at a time. Which one plays follows
/// [`tutti_voice_allocation`](https://github.com/tutti-audio/tutti-midi-effects/tree/main/crates/tutti-voice-allocation),
/// so pedals, legato, pitch bend and per-note pitch act as they do on an instrument. A MIDI 1.0
/// message is read as its MIDI 2.0 form.
///
/// # Choosing
///
/// [`mono`](Self::mono) starts every new note with an *attack* (a fresh start of its sound), and
/// [`legato`](Self::legato) moves the pitch without one while another key is down.
///
/// The pitch signal counts octaves above the *reference note*. Set your oscillator to the
/// frequency of that note, such as 440 Hz for note 69, and wire the pitch to its frequency input.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | event input 0 | MIDI packets |
/// | audio output 0 | gate: 1 while the note is on (key or pedal), else 0 |
/// | audio output 1 | trigger: 1 for the one frame a note starts with an attack, else 0 |
/// | audio output 2 | pitch: octaves above the reference note |
/// | audio output 3 | velocity: the last note's, 0 to 1 |
///
/// Every output changes at the frame of the event that changes it. The pitch includes the
/// channel's bend and tuning, the note's per-note pitch and any glide, and stays where it was
/// after the gate falls. The velocity is kept until the next note.
///
/// # Glide
///
/// The pitch can slide from one key to the next. Only MIDI asks for it: Portamento Time (Control
/// Change 5 and 37), Portamento On (65) and Portamento Control (84). The slide is linear in
/// octaves and takes the glide's time.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests while no glide is under way, and names each output that is not
/// zero ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)): after a note the velocity stays.
/// With such an output it does not rest while Active Sensing is counting time.
///
/// # System messages
///
/// The node also reads these messages of its Group, whatever their channel:
///
/// - **Universal System Exclusive**, to its device number or to all devices. Master tuning and the
///   MIDI Tuning Standard move the pitch. A tuning dump request gets no answer, and Master Volume
///   and Balance move no signal.
/// - **General MIDI System On and Off** drop the gate and reset controllers and tuning; the
///   velocity stays. System On leaves every channel polyphonic and Channel 10 a drum channel
///   (General MIDI 2 sections 2.5 and 4.9). So until a System Off, the latest note plays, each
///   with an attack, and no earlier key is returned to, also in a legato node.
/// - **Active Sensing** (a device's sign of life): once one has arrived, more than 330 ms with no
///   message of the Group releases the note and lifts the pedals (MIDI 1.0 p.32). Time is counted
///   in output frames.
/// - **System Reset** returns the node to its start: every output is zero.
///
/// # Examples
///
/// Note 81 is an octave above the reference, and its gate opens at its frame:
///
/// ```
/// use tutti_nodes_cv::NoteToCv;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
/// # use tutti_ump::{Message, Ump};
/// # use tutti_units::{Frame, Samples};
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// # let packet = |message| Ump::from(Message::midi2(MidiChannel::MIN, message));
/// # let at = |frame, value| tutti_events::Timed { offset: Samples::new(frame), value };
/// # let note_on = |key| packet(ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::MAX));
///
/// let mut node = NoteToCv::mono(NoteNumber::new(69).unwrap());
/// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
/// let [events] = rig.declaration().event_inputs().indices()?;
/// let [gate, trigger, pitch, velocity] = rig.declaration().audio_outputs().indices()?;
///
/// let mut input = rig.event_input_mut(events).events_mut(Samples::new(64));
/// input.push(at(10, note_on(81)))?;
/// rig.run(Samples::new(64), start)?;
///
/// assert_eq!(rig.audio_output(gate).plane(0)[9], 0.0);
/// assert_eq!(rig.audio_output(gate).plane(0)[10], 1.0);
/// assert_eq!(rig.audio_output(trigger).plane(0)[10], 1.0);
/// assert_eq!(rig.audio_output(trigger).plane(0)[11], 0.0);
/// assert_eq!(rig.audio_output(pitch).plane(0)[10], 1.0); // one octave
/// assert_eq!(rig.audio_output(velocity).plane(0)[10], 1.0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct NoteToCv {
    reference: NoteNumber,
    mode: Mode,
    filter: Filter,
}

impl NoteToCv {
    fn new(reference: NoteNumber, mode: Mode) -> Self {
        Self {
            reference,
            mode,
            filter: Filter::default(),
        }
    }

    /// Creates a node where every new note starts with an attack, with `reference` as pitch 0.
    ///
    /// A key let go while others are down returns to the latest of them, with an attack.
    ///
    /// See [`NoteToCv`] for an example.
    #[must_use]
    pub fn mono(reference: NoteNumber) -> Self {
        Self::new(reference, Mode::Mono)
    }

    /// Creates a node that moves to a new key without an attack while another is down.
    ///
    /// `reference` is the note of pitch 0.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::NoteToCv;
    /// use tutti_ump::midi1::channel_voice::NoteNumber;
    ///
    /// let node = NoteToCv::legato(NoteNumber::new(69).unwrap());
    /// ```
    #[must_use]
    pub fn legato(reference: NoteNumber) -> Self {
        Self::new(reference, Mode::Legato)
    }

    /// Returns the node reading the messages of `group`, instead of the first one.
    ///
    /// A *Group* is one of 16 cables that MIDI packets travel on.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::NoteToCv;
    /// use tutti_ump::Group;
    /// use tutti_ump::midi1::channel_voice::NoteNumber;
    ///
    /// let node = NoteToCv::mono(NoteNumber::new(69).unwrap()).with_group(Group::new(1).unwrap());
    /// ```
    #[must_use]
    pub const fn with_group(mut self, group: Group) -> Self {
        self.filter.group = group;
        self
    }

    /// Returns the node answering to device number `device` in Universal System Exclusive messages.
    ///
    /// Messages to all devices are read in any case. The default is [`DeviceId::DEFAULT`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::NoteToCv;
    /// use tutti_ump::midi1::channel_voice::NoteNumber;
    /// use tutti_voice_allocation::DeviceId;
    ///
    /// let node = NoteToCv::mono(NoteNumber::new(69).unwrap()).with_device(DeviceId::new(3).unwrap());
    /// ```
    #[must_use]
    pub const fn with_device(mut self, device: DeviceId) -> Self {
        self.filter.device = device;
        self
    }

    /// Returns the node reading the messages of `channel` alone.
    ///
    /// A *channel* is one of 16 parts on a Group. Without this, every channel is read and the last
    /// note of any of them takes the voice.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::NoteToCv;
    /// use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
    ///
    /// let node = NoteToCv::mono(NoteNumber::new(69).unwrap()).with_channel(MidiChannel::MIN);
    /// ```
    #[must_use]
    pub const fn with_channel(mut self, channel: MidiChannel) -> Self {
        self.filter.channel = Some(channel);
        self
    }
}

impl<F: Float> Node<F> for NoteToCv {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut ports = Ports::new();
        let events = ports.event_input();
        let [gate, trigger, pitch, velocity] =
            [(); 4].map(|()| ports.audio_output(ChannelMap::MONO));
        let processor = NoteToCvProcessor {
            events,
            gate,
            trigger,
            pitch,
            velocity,
            voice: Voice::new(self.mode, self.filter, config.sample_rate()),
            reference: f64::from(self.reference.get()),
            sample_rate: config.sample_rate().get(),
            struck_velocity: 0.0,
            glide: None,
            idle: Idle::new(Latency::ZERO, Tail::None),
        };
        Ok(ports.finish(processor))
    }
}

struct NoteToCvProcessor {
    events: EventInput,
    gate: AudioOutput,
    trigger: AudioOutput,
    pitch: AudioOutput,
    velocity: AudioOutput,
    voice: Voice,
    reference: f64,
    sample_rate: f64,
    struck_velocity: f64,
    glide: Option<Ramp>,
    idle: Idle,
}

/// Writes `value` to the frames `from..to` of `port`.
pub(crate) fn fill<F: Float>(
    io: &mut Io<'_, '_, F>,
    port: AudioOutput,
    from: usize,
    to: usize,
    value: f64,
) {
    io.audio_output(port).plane_mut(0)[from..to].fill(F::from_design(value));
}

impl<F: Float> Processor<F> for NoteToCvProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames();
        // Whether each output is zero in every frame of the block so far.
        let mut zero = [true; 4];
        let mut at = 0;
        while at < frames.get() {
            let mut attack = false;
            let mut struck = None;
            let frame = first + at as u64;
            self.voice.on_timeout(frame);
            let mut end = events_at(io, self.events, at, |ump| {
                match self.voice.hear(ump, frame, |_, _| {}) {
                    Some(Heard::Message {
                        struck: Some(note), ..
                    }) => {
                        attack |= note.attack;
                        struck = Some(note);
                    }
                    // What was struck before it in this frame is muted.
                    Some(Heard::SystemMessage) => {
                        (attack, struck, self.glide) = (false, None, None);
                    }
                    Some(Heard::PowerUp) => {
                        (attack, struck, self.glide) = (false, None, None);
                        self.struck_velocity = 0.0;
                    }
                    Some(Heard::Message { struck: None, .. } | Heard::Universal) | None => {}
                }
            });
            // The frame the input has been silent too long at starts a span of its own.
            if let Some(due) = self.voice.deadline_frame() {
                end = end.min(due.saturating_sub(first).try_into().unwrap_or(usize::MAX));
            }
            if let Some(note) = struck {
                self.struck_velocity = Velocity::round_from(note.velocity).get();
                let target = self.voice.current();
                self.glide = note
                    .glide
                    .zip(target)
                    .map(|(glide, target)| Ramp::new(glide, target, frame, self.sample_rate));
            }

            let note = self.voice.current();
            let gate = if note.is_some_and(|n| !n.released) {
                1.0
            } else {
                0.0
            };
            let steady = note.map_or(0.0, |n| {
                (n.pitch() + self.voice.bend() - self.reference) / 12.0
            });
            fill(io, self.gate, at, end, gate);
            fill(io, self.velocity, at, end, self.struck_velocity);
            fill(io, self.trigger, at, end, 0.0);
            if attack {
                fill(io, self.trigger, at, at + 1, 1.0);
            }
            zero[0] &= gate == 0.0;
            zero[1] &= !attack;
            zero[3] &= self.struck_velocity == 0.0;

            let mut output = io.audio_output(self.pitch);
            let plane = &mut output.plane_mut(0)[at..end];
            for (i, sample) in plane.iter_mut().enumerate() {
                let offset = self
                    .glide
                    .and_then(|glide| glide.offset_at(frame + i as u64));
                if offset.is_none() {
                    self.glide = None;
                }
                let pitch = steady + offset.unwrap_or(0.0) / 12.0;
                zero[2] &= pitch == 0.0;
                *sample = F::from_design(pitch);
            }
            at = end;
        }

        let outputs = [self.gate, self.trigger, self.pitch, self.velocity];
        for (port, zero) in outputs.into_iter().zip(zero) {
            if zero {
                io.silence_audio_output(port);
            }
        }
        // Outputs that hold a value other than zero stay only while no time is waited for: Active
        // Sensing turns the voices off at its frame, which a skipped node would not reach.
        let quiet =
            self.glide.is_none() && (zero == [true; 4] || self.voice.deadline_frame().is_none());
        if self.idle.rest(quiet, frames, || {}) {
            let note = self.voice.current();
            let gate = f64::from(u8::from(note.is_some_and(|note| !note.released)));
            let pitch = note.map_or(0.0, |note| {
                (note.pitch() + self.voice.bend() - self.reference) / 12.0
            });
            // What the loop above writes with no glide, so the same bits.
            let values = [gate, 0.0, pitch + 0.0, self.struck_velocity];
            for (port, value) in outputs.into_iter().zip(values) {
                io.rest_audio(port, 0, F::from_design(value));
            }
            io.report_idle();
        }
    }
}
