//! The audio half: it reads the messages, asks the selector, and renders the voices.

use std::sync::Arc;

use tutti_buffers::Float;
use tutti_dsp_sample::SamplePoint;
use tutti_graph_node::{AudioOutput, EventInput, Io, Processor};
use tutti_midi1::active_sensing::Monitor;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::{ControllerNumber, Stop};
use tutti_midi1::{MidiChannel, U7, reset_all_controllers};
use tutti_nodes_control::SyncedTransport;
use tutti_nodes_cut::CutFade;
use tutti_rt_metrics::GaugeWriter;
use tutti_sfz::{
    ChannelInputs, Inputs, Note, NoteRecord, Selector, Transport, VoiceOutputs, VoiceSettings,
};
use tutti_sfz_file::SourceNumber;
use tutti_timeline::PlayState;
use tutti_ump::Ump;
use tutti_ump::midi2::ChannelVoice;
use tutti_units::{
    Bipolar, Cents, Frame, Losses, Normalized, RoundFrom, SampleRate, Samples, Seconds,
};
use tutti_universal_sysex::Universal;
use tutti_universal_sysex::universal::NonRealTime;
use tutti_voice_allocation::{FrameClock, Input, InputReader};

use crate::channel::{Channel, Surroundings};
use crate::load::LoadedSfz;
use crate::node::{Readings, SfzConfig};
use crate::pool::{Carry, Pool, Slot, Sounding, Strikes};
use crate::room::Room;

/// The frames over which a voice silenced at once fades out, one of All Sound Off or of a
/// reset: 1.3 ms at 48 kHz.
pub const CUT_FADE: Samples = Samples::new(64);

/// The source numbers above 127 that a message moves (`extensions/midi_ccs`).
const WHEEL: SourceNumber = SourceNumber::new(128);
const PRESSURE: SourceNumber = SourceNumber::new(129);

/// The velocity of a Note Off that none came with.
const NO_VELOCITY: U7 = U7::new(64).unwrap();

/// The pedals of MIDI 1.0 that keep a note: Damper, Sostenuto and Hold 2.
const PEDALS: [u8; 3] = [64, 66, 69];

/// What a message of a channel says to an SFZ instrument, in either protocol.
#[derive(Debug, Clone, Copy)]
enum Said {
    NoteOn(NoteNumber, U7),
    NoteOff(NoteNumber, U7),
    PolyPressure(NoteNumber, U7),
    Control(ControllerNumber, Normalized),
    Program(U7),
    Pressure(U7),
    Bend(Bipolar),
}

/// What a packet of the node's Group is to it.
#[derive(Debug, Clone, Copy)]
enum Heard {
    Said(MidiChannel, Said),
    Reset,
    Nothing,
}

fn seven(value: U7) -> Normalized {
    Normalized::clamped(f64::from(value.get()) / 127.0)
}

fn said1(message: channel_voice::Message) -> Said {
    use channel_voice::Message;
    match message {
        // MIDI 1.0: a Note On at velocity 0 is a Note Off at 64.
        Message::NoteOn { note, velocity } if velocity == U7::MIN => {
            Said::NoteOff(note, NO_VELOCITY)
        }
        Message::NoteOn { note, velocity } => Said::NoteOn(note, velocity),
        Message::NoteOff { note, velocity } => Said::NoteOff(note, velocity),
        Message::PolyphonicKeyPressure { note, pressure } => Said::PolyPressure(note, pressure),
        Message::ControlChange { controller, value } => Said::Control(controller, seven(value)),
        Message::ProgramChange(program) => Said::Program(program),
        Message::ChannelPressure(pressure) => Said::Pressure(pressure),
        Message::PitchBend(value) => Said::Bend(Bipolar::round_from(
            tutti_ump::midi2::BendValue::from(value),
        )),
    }
}

fn said2(message: ChannelVoice) -> Option<Said> {
    Some(match message {
        ChannelVoice::NoteOn { note, velocity, .. } => Said::NoteOn(note, velocity.to_note_on_u7()),
        ChannelVoice::NoteOff { note, velocity, .. } => Said::NoteOff(note, velocity.to_u7()),
        ChannelVoice::PolyPressure { note, value } => Said::PolyPressure(note, value.to_u7()),
        ChannelVoice::ControlChange { controller, value } => Said::Control(
            controller,
            // In steps of 1/127, so that a value from MIDI 1.0 reads as it was.
            Normalized::clamped(value.to_u7_steps() / 127.0),
        ),
        ChannelVoice::ProgramChange { program, .. } => Said::Program(program),
        ChannelVoice::ChannelPressure(value) => Said::Pressure(value.to_u7()),
        ChannelVoice::PitchBend(value) => Said::Bend(Bipolar::round_from(value)),
        _ => return None,
    })
}

/// What [`SfzProcessor::new`] is made from.
pub(crate) struct Parts<F> {
    pub(crate) loaded: Arc<LoadedSfz<F>>,
    pub(crate) config: SfzConfig,
    pub(crate) rate: SampleRate,
    pub(crate) block: usize,
    pub(crate) events: EventInput,
    pub(crate) output: AudioOutput,
    pub(crate) transport: Option<SyncedTransport>,
    pub(crate) sounding: Option<GaugeWriter<u32>>,
    pub(crate) readings: Readings,
}

pub(crate) struct SfzProcessor<F: Float> {
    loaded: Arc<LoadedSfz<F>>,
    events: EventInput,
    output: AudioOutput,
    input: InputReader,
    clock: FrameClock,
    sensing: Monitor,
    rate: SampleRate,
    selector: Selector,
    /// [`Selector::overflows`] as last counted.
    overflows: u64,
    channels: Box<[Channel; 16]>,
    /// The keys down on each channel, a bit a key.
    down: [u128; 16],
    voices: Voices<F>,
    strikes: Strikes,
    /// The note-ons with a voice, gathered for each call to the selector.
    records: Room<NoteRecord>,
    transport: Option<SyncedTransport>,
    mix: [Vec<F>; 2],
    sounding: Option<GaugeWriter<u32>>,
    readings: Readings,
}

/// The pool and what rendering it needs.
struct Voices<F: Float> {
    pool: Pool<F>,
    fade: CutFade<F, 2>,
    /// A voice's frames on their way into the fade.
    cut: [Vec<F>; 2],
    /// Where the voices write what they send to effects; the node has no output for it.
    sends: [Vec<F>; 8],
}

impl<F: Float + SamplePoint<F>> Voices<F> {
    /// Adds the next frames of `slot` to `left` and `right`, and frees it where it ended.
    fn render(
        slot: &mut Slot<F>,
        sends: &mut [Vec<F>; 8],
        loaded: &LoadedSfz<F>,
        selector: &Selector,
        world: &Surroundings<'_>,
        left: &mut [F],
        right: &mut [F],
    ) {
        let frames = left.len();
        let [a, b, c, d, e, f, g, h] = sends.each_mut().map(|plane| &mut plane[..frames]);
        let inputs = Inputs {
            instrument: selector.state(),
            world,
            sinc: &loaded.sinc,
        };
        slot.voice.render(
            &loaded.bank,
            &inputs,
            Cents::ZERO,
            VoiceOutputs {
                outputs: &mut [[left, right]],
                sends: [[a, b], [c, d], [e, f], [g, h]],
            },
        );
        if frames > 0
            && let Some(sounding) = &mut slot.sounding
        {
            sounding.heard = true;
        }
        slot.free_if_ended();
    }

    /// Silences the voice at `index` at once, its next frames fading out. A voice that gave no
    /// frame has nothing to fade.
    fn cut(
        &mut self,
        index: usize,
        loaded: &LoadedSfz<F>,
        selector: &Selector,
        world: &Surroundings<'_>,
    ) {
        let Self {
            pool,
            fade,
            cut,
            sends,
        } = self;
        let Some(slot) = pool.slots.get_mut(index) else {
            return;
        };
        if slot.sounding.is_some_and(|s| s.heard) {
            let [left, right] = cut;
            left.fill(F::ZERO);
            right.fill(F::ZERO);
            Self::render(slot, sends, loaded, selector, world, left, right);
            fade.add([left, right], |_, _| 1.0);
        }
        slot.sounding = None;
    }
}

impl<F: Float + SamplePoint<F>> SfzProcessor<F> {
    pub(crate) fn new(parts: Parts<F>) -> Self {
        let Parts {
            loaded,
            config,
            rate,
            block,
            events,
            output,
            transport,
            sounding,
            readings,
        } = parts;
        let voices = config.voices.get();
        let pool = Pool::new(voices, VoiceSettings { rate });
        let records = Room::new(pool.slots.len());
        let sends = block.max(CUT_FADE.get());
        let channel = Channel::initial(&loaded.bank);
        Self {
            selector: Selector::new(&loaded.bank, config.seed),
            loaded,
            events,
            output,
            input: InputReader::new(config.group, config.device),
            clock: FrameClock::new(rate),
            sensing: Monitor::new(),
            rate,
            overflows: 0,
            channels: Box::new([channel; 16]),
            down: [0; 16],
            voices: Voices {
                pool,
                fade: CutFade::new(CUT_FADE),
                cut: core::array::from_fn(|_| vec![F::ZERO; CUT_FADE.get()]),
                sends: core::array::from_fn(|_| vec![F::ZERO; sends]),
            },
            strikes: Strikes::new(voices),
            records,
            transport,
            mix: core::array::from_fn(|_| vec![F::ZERO; block]),
            sounding,
            readings,
        }
    }

    fn transport_at(&mut self, frame: u64) -> Option<Transport> {
        self.transport.as_mut()?.read(|transport| {
            let position = transport?.position_at(Frame::new(frame));
            Some(Transport {
                tempo: position.tempo,
                position: position.beat,
                playing: position.state == PlayState::Playing,
            })
        })
    }

    fn time(&self, frame: u64) -> Seconds {
        Seconds::new(frame as f64 / self.rate.get())
    }

    /// Makes one call to the selector at `frame`, carrying out its orders.
    fn select(
        &mut self,
        frame: u64,
        call: impl FnOnce(&mut Selector, &LoadedSfz<F>, &Surroundings<'_>, &mut Carry<'_, F>),
    ) {
        let transport = self.transport_at(frame);
        let now = self.time(frame);
        self.records.clear();
        let sounding = self
            .voices
            .pool
            .slots
            .iter()
            .filter_map(|slot| slot.sounding);
        for sounding in sounding {
            // There is room: one entry a slot.
            let _ = self.records.push(sounding.record);
        }
        let world = Surroundings {
            channels: &self.channels,
            now,
            transport,
            sounding: &self.records,
        };
        let mut carry = Carry {
            pool: &mut self.voices.pool,
            strikes: &mut self.strikes,
            loaded: &self.loaded,
            unvoiced: &self.readings.unvoiced,
        };
        call(&mut self.selector, &self.loaded, &world, &mut carry);
    }

    /// Starts the voices of the strikes the message at `frame` asked for.
    fn start(&mut self, frame: u64) {
        if self.strikes.pending.is_empty() {
            return;
        }
        let transport = self.transport_at(frame);
        let world = Surroundings {
            channels: &self.channels,
            now: self.time(frame),
            transport,
            sounding: &[],
        };
        // A voice as old as this is one of this message's.
        let first = self.voices.pool.next_age;
        for index in 0..self.strikes.pending.len() {
            let pending = self.strikes.pending[index];
            let pool = &self.voices.pool;
            // There is one: a message has no more strikes than the node has voices.
            let victim = if !pending.off && pool.live() >= pool.limit {
                pool.first_to_go(|s| !s.is_off() && s.is_older_than(first))
            } else {
                None
            };
            if let Some(victim) = victim {
                self.voices
                    .cut(victim, &self.loaded, &self.selector, &world);
                self.readings.stolen.add(Losses::evicted(1));
            }
            let free = |pool: &Pool<F>| pool.slots.iter().position(|s| s.sounding.is_none());
            // With every voice busy, one of those fading is over sooner than it would be.
            if free(&self.voices.pool).is_none()
                && let Some(victim) = self.voices.pool.first_to_go(Sounding::is_off)
            {
                self.voices
                    .cut(victim, &self.loaded, &self.selector, &world);
                self.readings.stolen.add(Losses::evicted(1));
            }
            let Some(slot) = free(&self.voices.pool) else {
                self.readings.unvoiced.add(Losses::refused(1));
                continue;
            };
            let inputs = Inputs {
                instrument: self.selector.state(),
                world: &world,
                sinc: &self.loaded.sinc,
            };
            self.voices
                .pool
                .start(slot, &pending, &self.loaded.bank, &inputs);
        }
    }

    fn note_off(&mut self, frame: u64, channel: MidiChannel, key: NoteNumber, velocity: U7) {
        self.down[channel.index()] &= !(1 << key.get());
        self.select(frame, |selector, loaded, world, carry| {
            selector.note_off(&loaded.bank, channel, key, velocity, world, carry);
        });
    }

    /// A Note Off for each key down on `channel`.
    fn release_keys(&mut self, frame: u64, channel: MidiChannel) {
        let mut down = self.down[channel.index()];
        while down != 0 {
            // A set bit of 128 is a key.
            let key = down.trailing_zeros() as u8;
            down &= down - 1;
            if let Some(key) = NoteNumber::new(key) {
                self.note_off(frame, channel, key, NO_VELOCITY);
            }
        }
    }

    fn moved(&mut self, frame: u64, channel: MidiChannel, number: SourceNumber) {
        self.select(frame, |selector, loaded, world, carry| {
            selector.controller(&loaded.bank, channel, number, world, carry);
        });
    }

    fn set_controller(
        &mut self,
        frame: u64,
        channel: MidiChannel,
        number: ControllerNumber,
        value: Normalized,
    ) {
        self.channels[channel.index()].controllers[usize::from(number.get())] = value;
        self.moved(frame, channel, SourceNumber::new(u16::from(number.get())));
    }

    fn reset_controllers(&mut self, frame: u64, channel: MidiChannel) {
        for number in (0..128).filter_map(ControllerNumber::new) {
            if let Some(value) = reset_all_controllers::controller_value(number) {
                self.set_controller(frame, channel, number, seven(value));
            }
        }
        self.channels[channel.index()].wheel = Bipolar::NEUTRAL;
        self.moved(frame, channel, WHEEL);
        self.channels[channel.index()].pressure = U7::MIN;
        self.moved(frame, channel, PRESSURE);
        for key in (0..128).filter_map(NoteNumber::new) {
            self.selector.poly_pressure(channel, key, U7::MIN);
        }
    }

    fn apply(&mut self, frame: u64, channel: MidiChannel, said: Said) {
        let index = channel.index();
        match said {
            Said::NoteOn(key, velocity) => {
                self.down[index] |= 1 << key.get();
                let note = Note {
                    channel,
                    key,
                    velocity,
                };
                self.select(frame, |selector, loaded, world, carry| {
                    selector.note_on(&loaded.bank, note, world, carry);
                });
            }
            Said::NoteOff(key, velocity) => self.note_off(frame, channel, key, velocity),
            Said::PolyPressure(key, value) => self.selector.poly_pressure(channel, key, value),
            Said::Control(number, _) if number.is_channel_mode() => match number.stop() {
                Some(Stop::Cut) => self.cut_voices(frame, Some(channel)),
                Some(Stop::Release) => self.release_keys(frame, channel),
                None if number == ControllerNumber::RESET_ALL_CONTROLLERS => {
                    self.reset_controllers(frame, channel);
                }
                // Local Control says nothing to a receiver with no keyboard.
                None => {}
            },
            Said::Control(number, value) => self.set_controller(frame, channel, number, value),
            Said::Program(program) => self.channels[index].program = program,
            Said::Pressure(pressure) => {
                self.channels[index].pressure = pressure;
                self.moved(frame, channel, PRESSURE);
            }
            Said::Bend(wheel) => {
                self.channels[index].wheel = wheel;
                self.moved(frame, channel, WHEEL);
            }
        }
    }

    /// Cuts the voices of `channel`, or of every channel.
    fn cut_voices(&mut self, frame: u64, channel: Option<MidiChannel>) {
        let transport = self.transport_at(frame);
        let world = Surroundings {
            channels: &self.channels,
            now: self.time(frame),
            transport,
            sounding: &[],
        };
        for index in 0..self.voices.pool.slots.len() {
            let sounds = self.voices.pool.slots[index]
                .sounding
                .is_some_and(|s| channel.is_none_or(|c| c == s.channel));
            if sounds {
                self.voices.cut(index, &self.loaded, &self.selector, &world);
            }
        }
    }

    /// A System Reset or a General MIDI System message.
    fn reset(&mut self, frame: u64) {
        self.cut_voices(frame, None);
        self.selector.reset();
        *self.channels = [Channel::initial(&self.loaded.bank); 16];
        self.down = [0; 16];
        self.strikes.clear();
    }

    /// The input was silent too long: every key comes up and every pedal with it.
    fn silent_input(&mut self, frame: u64) {
        self.strikes.clear();
        for channel in MidiChannel::all() {
            self.release_keys(frame, channel);
            for number in PEDALS.into_iter().filter_map(ControllerNumber::new) {
                if self.channels[channel.index()].controller(number) != Normalized::MIN {
                    self.set_controller(frame, channel, number, Normalized::MIN);
                }
            }
        }
        self.start(frame);
    }

    fn read(&mut self, ump: Ump, frame: u64) {
        let Some(input) = self.input.read(ump) else {
            return;
        };
        let now = self.clock.instant(frame);
        // A System Reset ends Active Sensing too.
        let ends_sensing = matches!(input, Input::SystemReset);
        let heard = match input {
            Input::ActiveSensing => {
                if self.sensing.receive_active_sensing(now) {
                    self.silent_input(frame);
                }
                return;
            }
            Input::Universal(addressed) => match addressed.message {
                Universal::NonRealTime(NonRealTime::GeneralMidi(_)) => Heard::Reset,
                _ => Heard::Nothing,
            },
            Input::SystemReset => Heard::Reset,
            Input::Midi1(channel, message) => Heard::Said(channel, said1(message)),
            Input::Midi2(channel, message) => {
                said2(message).map_or(Heard::Nothing, |said| Heard::Said(channel, said))
            }
            Input::Other => Heard::Nothing,
        };
        if self.sensing.receive_other(now) {
            self.silent_input(frame);
        }
        if ends_sensing {
            self.sensing = Monitor::new();
        }
        self.strikes.clear();
        match heard {
            Heard::Said(channel, said) => self.apply(frame, channel, said),
            Heard::Reset => self.reset(frame),
            Heard::Nothing => {}
        }
        self.start(frame);
    }

    /// Adds what sounds over `range` of the block that starts at output frame `first` to the
    /// mix, releasing every key at the frame the input has been silent too long.
    fn render(&mut self, first: u64, range: core::ops::Range<usize>) {
        let mut start = range.start;
        if let Some(deadline) = self.sensing.deadline() {
            let timeout = self.clock.frame(deadline);
            if timeout < first + range.end as u64 {
                // Before the range's end, so it fits in `usize`.
                let at = (timeout.saturating_sub(first) as usize).max(start);
                self.render_span(first, start..at);
                if self
                    .sensing
                    .on_timeout(self.clock.instant(first + at as u64))
                {
                    self.silent_input(first + at as u64);
                }
                start = at;
            }
        }
        self.render_span(first, start..range.end);
    }

    fn render_span(&mut self, first: u64, span: core::ops::Range<usize>) {
        if span.is_empty() {
            return;
        }
        let frame = first + span.start as u64;
        let transport = self.transport_at(frame);
        let world = Surroundings {
            channels: &self.channels,
            now: self.time(frame),
            transport,
            sounding: &[],
        };
        let [left, right] = &mut self.mix;
        let (left, right) = (&mut left[span.clone()], &mut right[span]);
        for slot in &mut self.voices.pool.slots {
            if slot.sounding.is_some() {
                Voices::render(
                    slot,
                    &mut self.voices.sends,
                    &self.loaded,
                    &self.selector,
                    &world,
                    left,
                    right,
                );
            }
        }
        self.voices.fade.mix_into([left, right]);
    }
}

impl<F: Float + SamplePoint<F>> Processor<F> for SfzProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames().get();
        for plane in &mut self.mix {
            plane[..frames].fill(F::ZERO);
        }
        for (range, events) in io.event_input(self.events).segments() {
            for event in events {
                self.read(*event.value, first + range.start as u64);
            }
            self.render(first, range);
        }
        let silent = self
            .mix
            .iter()
            .all(|plane| plane[..frames].iter().all(|&y| y == F::ZERO));
        {
            let mut output = io.audio_output(self.output);
            for (side, mix) in self.mix.iter().enumerate() {
                output.plane_mut(side).copy_from_slice(&mix[..frames]);
            }
        }
        let count = self
            .voices
            .pool
            .slots
            .iter()
            .filter(|slot| slot.sounding.is_some())
            .count();
        if let Some(sounding) = &mut self.sounding {
            sounding.set(u32::try_from(count).unwrap_or(u32::MAX));
        }
        let overflows = self.selector.overflows();
        if overflows > self.overflows {
            self.readings
                .overflows
                .add(Losses::refused(overflows - self.overflows));
            self.overflows = overflows;
        }
        if silent {
            io.silence_audio_output(self.output);
        }
        if count == 0 && self.voices.fade.is_empty() {
            io.report_idle();
        }
    }
}
