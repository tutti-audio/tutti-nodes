//! The audio half: it reads the messages, asks the selector, and renders the voices.

use std::sync::Arc;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_sample::SamplePoint;
use tutti_general_midi::master;
use tutti_graph_node::{AudioOutput, EventInput, Io, Processor};
use tutti_midi1::active_sensing::Monitor;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::{ControllerNumber, Stop};
use tutti_midi1::{MidiChannel, U7, U14, reset_all_controllers};
use tutti_nodes_control::{Control, SyncedTransport};
use tutti_nodes_cut::CutFade;
use tutti_rt_metrics::GaugeWriter;
use tutti_sfz::{
    ChannelInputs, Inputs, Note, NoteRecord, Orders, Selector, Strike, Transport, VoiceSettings,
};
use tutti_sfz_file::{RegionIndex, SourceNumber};
use tutti_timeline::PlayState;
use tutti_ump::Ump;
use tutti_ump::midi2::ChannelVoice;
use tutti_units::{
    Amplitude, Bipolar, Frame, Losses, Normalized, RoundFrom, SampleRate, Samples, Seconds,
};
use tutti_universal_sysex::Recipient;
use tutti_universal_sysex::Universal;
use tutti_universal_sysex::device_control::{self, master::Master};
use tutti_universal_sysex::universal::{NonRealTime, RealTime};
use tutti_voice_allocation::{FrameClock, Input, InputReader};

use crate::bus::{BUSES, Buses, SENDS};
use crate::channel::{Channel, Surroundings};
use crate::load::LoadedSfz;
use crate::node::{Own, Readings, SfzConfig};
use crate::pool::{Carry, Pool, Slot, Sounding, Strikes};
use crate::room::Room;

/// The frames over which a voice silenced at once fades out, one of All Sound Off or of a
/// reset: 1.3 ms at 48 kHz.
pub const CUT_FADE: Samples = Samples::new(64);

/// How long a change of Master Volume or Balance takes to reach what sounds.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The largest level [`SfzHandle::level`](crate::SfzHandle) plays, a linear gain of one million
/// (120 dB): a larger one reads as this, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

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
    Volume(Recipient, U14),
    Balance(Recipient, U14),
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
    pub(crate) level: Control<Amplitude>,
    /// The outputs and after them the sends.
    pub(crate) outputs: Box<[AudioOutput]>,
    pub(crate) own: Arc<[Own]>,
    pub(crate) transport: Option<SyncedTransport>,
    pub(crate) sounding: Option<GaugeWriter<u32>>,
    pub(crate) readings: Readings,
}

pub(crate) struct SfzProcessor<F: Float> {
    loaded: Arc<LoadedSfz<F>>,
    events: EventInput,
    level: Control<Amplitude>,
    outputs: Box<[AudioOutput]>,
    own: Arc<[Own]>,
    /// The value of each of `own` the selector has.
    applied: Box<[Normalized]>,
    /// A selector that hears no message and keeps what the app has set, for the node's own to
    /// take back after a reset. One is made where the instrument has controllers of its own.
    kept: Option<Selector>,
    /// Master Volume and Balance, and the gain they give each side.
    master: Master,
    sides: [Ramp<f64>; 2],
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
    mix: Buses<F>,
    sounding: Option<GaugeWriter<u32>>,
    readings: Readings,
}

/// The pool and what rendering it needs.
struct Voices<F: Float> {
    pool: Pool<F>,
    /// The fade of each bus.
    fades: Box<[CutFade<F, 2>]>,
    /// A voice's frames on their way into the fades.
    cut: Buses<F>,
}

impl<F: Float + SamplePoint<F>> Voices<F> {
    /// Adds the next frames of `slot` over `span` of `buses`, and frees it where it ended.
    fn render(
        slot: &mut Slot<F>,
        buses: &mut Buses<F>,
        loaded: &LoadedSfz<F>,
        selector: &Selector,
        world: &Surroundings<'_>,
        span: core::ops::Range<usize>,
    ) {
        let inputs = Inputs {
            instrument: selector.state(),
            world,
            sinc: &loaded.sinc,
        };
        let frames = span.len();
        buses.add(&mut slot.voice, &loaded.bank, &inputs, span);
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
        let Some(slot) = self.pool.slots.get_mut(index) else {
            return;
        };
        if slot.sounding.is_some_and(|s| s.heard) {
            let span = 0..CUT_FADE.get();
            self.cut.clear(span.clone());
            Self::render(slot, &mut self.cut, loaded, selector, world, span);
            for (fade, [left, right]) in self.fades.iter_mut().zip(&self.cut.planes) {
                // Most buses have nothing of a voice.
                if left.iter().chain(right).any(|&y| y != F::ZERO) {
                    fade.add([left, right], |_, _| 1.0);
                }
            }
        }
        slot.sounding = None;
    }

    /// Whether no voice sounds and no fade is to come.
    fn is_silent(&self) -> bool {
        self.pool.slots.iter().all(|slot| slot.sounding.is_none())
            && self.fades.iter().all(CutFade::is_empty)
    }
}

/// Selection's orders where nothing is to sound or end by them: a value given back to it.
struct Quiet;

impl Orders for Quiet {
    fn start(&mut self, _: Strike) {}

    fn release(&mut self, _: NoteRecord, _: RegionIndex) {}

    fn stop(&mut self, _: RegionIndex) {}

    fn choke(&mut self, _: i32) {}
}

impl<F: Float + SamplePoint<F>> SfzProcessor<F> {
    pub(crate) fn new(parts: Parts<F>) -> Self {
        let Parts {
            loaded,
            config,
            rate,
            block,
            events,
            level,
            outputs,
            own,
            transport,
            sounding,
            readings,
        } = parts;
        let voices = config.voices.get();
        let pool = Pool::new(voices, VoiceSettings { rate });
        let records = Room::new(pool.slots.len());
        let channel = Channel::initial(&loaded.bank);
        // `as` saturates, and a rate is positive.
        let ramp = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        let applied = own.iter().map(|own| own.initial).collect();
        let kept = (!own.is_empty()).then(|| Selector::new(&loaded.bank, config.seed));
        let mut processor = Self {
            selector: Selector::new(&loaded.bank, config.seed),
            loaded,
            events,
            level,
            outputs,
            own,
            applied,
            kept,
            master: Master::new(),
            sides: core::array::from_fn(|_| Ramp::new(1.0).with_steps(ramp)),
            input: InputReader::new(config.group, config.device),
            clock: FrameClock::new(rate),
            sensing: Monitor::new(),
            rate,
            overflows: 0,
            channels: Box::new([channel; 16]),
            down: [0; 16],
            voices: Voices {
                pool,
                fades: (0..config.outputs.get() + SENDS)
                    .map(|_| CutFade::new(CUT_FADE))
                    .collect(),
                cut: Buses::new(config.outputs, CUT_FADE.get()),
            },
            strikes: Strikes::new(voices),
            records,
            transport,
            mix: Buses::new(config.outputs, block),
            sounding,
            readings,
        };
        // What the app set before the node was prepared, in a graph or a fork of one.
        for index in 0..processor.own.len() {
            let value = processor.own[index].cell.load();
            if value != processor.applied[index] {
                processor.keep(index, value);
            }
        }
        processor.carry();
        processor
    }

    /// Notes that the app has set `value` for the controller at `index`, in the selector that
    /// hears nothing else.
    fn keep(&mut self, index: usize, value: Normalized) {
        self.applied[index] = value;
        let Some(kept) = &mut self.kept else {
            return;
        };
        let world = Surroundings {
            channels: &self.channels,
            now: Seconds::new(0.0),
            transport: None,
            sounding: &[],
        };
        // The number is the bank's own, and the bank the selector's.
        let _ = kept.set_instrument_controller(
            &self.loaded.bank,
            self.own[index].number,
            value,
            &world,
            &mut Quiet,
        );
    }

    /// Gives the selector what the app has set, with nothing starting or ending by it.
    fn carry(&mut self) {
        if let Some(kept) = &self.kept {
            self.selector.carry_controllers(kept);
        }
    }

    /// Takes what the app has set of the instrument's own controllers since the last block, each
    /// as a controller's message at `frame`.
    fn take_controllers(&mut self, frame: u64) {
        for index in 0..self.own.len() {
            let value = self.own[index].cell.load();
            if value == self.applied[index] {
                continue;
            }
            self.keep(index, value);
            let number = self.own[index].number;
            self.strikes.clear();
            self.select(frame, |selector, loaded, world, carry| {
                // The number is the bank's own, and the bank the selector's.
                let _ =
                    selector.set_instrument_controller(&loaded.bank, number, value, world, carry);
            });
            self.start(frame);
        }
    }

    /// Has each side ramp to what Master Volume and Balance give it, or be there at once where
    /// nothing sounds.
    fn aim(&mut self) {
        let volume = master::gain(&self.master).get();
        let silent = self.voices.is_silent();
        for (ramp, side) in self.sides.iter_mut().zip(master::side_gains(&self.master)) {
            ramp.retarget(volume * side.get());
            if silent {
                ramp.jump_to_target();
            }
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
        // The selector has the file's values again; what the app set is not a message's to undo.
        self.carry();
        master::reset_to_initial_status(&mut self.master);
        self.aim();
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
                Universal::RealTime(RealTime::DeviceControl(message)) => match message {
                    device_control::Message::MasterVolume(value) => {
                        Heard::Volume(addressed.device_id, value)
                    }
                    device_control::Message::MasterBalance(value) => {
                        Heard::Balance(addressed.device_id, value)
                    }
                    _ => Heard::Nothing,
                },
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
            Heard::Volume(to, value) => {
                self.master.set_volume(to, value);
                self.aim();
            }
            Heard::Balance(to, value) => {
                self.master.set_balance(to, value);
                self.aim();
            }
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
        for slot in &mut self.voices.pool.slots {
            if slot.sounding.is_some() {
                Voices::render(
                    slot,
                    &mut self.mix,
                    &self.loaded,
                    &self.selector,
                    &world,
                    span.clone(),
                );
            }
        }
        for (fade, [left, right]) in self.voices.fades.iter_mut().zip(&mut self.mix.planes) {
            fade.mix_into([&mut left[span.clone()], &mut right[span.clone()]]);
        }
        let frames = Samples::new(span.len());
        // With both sides still at unity, which is where they start, there is nothing to do.
        if self
            .sides
            .iter()
            .all(|ramp| !ramp.is_moving() && ramp.target() == 1.0)
        {
            return;
        }
        let gains = self.sides.each_mut().map(|ramp| ramp.block(frames));
        for bus in &mut self.mix.planes {
            for (plane, gain) in bus.iter_mut().zip(&gains) {
                for (k, sample) in plane[span.clone()].iter_mut().enumerate() {
                    *sample *= F::from_design(gain.value_at(k));
                }
            }
        }
    }
}

impl<F: Float + SamplePoint<F>> Processor<F> for SfzProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames().get();
        self.mix.clear(0..frames);
        self.take_controllers(first);
        for (range, events) in io.event_input(self.events).segments() {
            for event in events {
                self.read(*event.value, first + range.start as u64);
            }
            self.render(first, range);
        }
        let mut silent: ArrayVec<bool, BUSES> = ArrayVec::new();
        {
            let (inputs, mut outputs) = io.audio();
            let steady = self.level.is_silent(&inputs);
            let gain = self.level.value();
            for (&port, bus) in self.outputs.iter().zip(&self.mix.planes) {
                // Most buses of a node with many have nothing in them: no gain to apply.
                let empty = bus
                    .iter()
                    .all(|mix| mix[..frames].iter().all(|&y| y == F::ZERO));
                let mut out = outputs.get_mut(port);
                for (side, mix) in bus.iter().enumerate() {
                    let plane = out.plane_mut(side);
                    if empty {
                        plane.fill(F::ZERO);
                    } else if steady && gain == 1.0 {
                        plane.copy_from_slice(&mix[..frames]);
                    } else if steady {
                        let gain = F::from_design(gain);
                        for (sample, &mixed) in plane.iter_mut().zip(&mix[..frames]) {
                            *sample = mixed * gain;
                        }
                    } else {
                        for (frame, (sample, &mixed)) in
                            plane.iter_mut().zip(&mix[..frames]).enumerate()
                        {
                            *sample = mixed * F::from_design(self.level.value_at(&inputs, frame));
                        }
                    }
                }
                silent.push(empty);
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
        for (&port, &silent) in self.outputs.iter().zip(&silent) {
            if silent {
                io.silence_audio_output(port);
            }
        }
        if self.voices.is_silent() {
            // So that a skipped node is where one that is called would be.
            for ramp in &mut self.sides {
                ramp.jump_to_target();
            }
            io.report_idle();
        }
    }

    /// An own controller set while the node sleeps may start a region.
    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.own
            .iter()
            .zip(&self.applied)
            .any(|(own, &applied)| own.cell.load() != applied)
    }
}
