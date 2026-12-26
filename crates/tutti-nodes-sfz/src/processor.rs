//! The audio half: it reads the messages, asks the selector, and renders the voices.

use arrayvec::ArrayVec;
use atomic_refcell::AtomicRefMut;
use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_sample::SamplePoint;
use tutti_general_midi::master;
use tutti_graph_node::{AudioOutput, EventInput, Io, Processor};
use tutti_midi1::active_sensing::Monitor;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::{ControllerNumber, Stop};
use tutti_midi1::{MidiChannel, U7, U14, reset_all_controllers};
use tutti_mpe::Zones;
use tutti_nodes_control::{Control, PlaceReader, PlaceTable, SyncedTransport};
use tutti_nodes_cut::CutFade;
use tutti_rt_metrics::{Gauge, GaugeWriter};
use tutti_sfz::{
    ChannelInputs, Note, NoteRecord, Selector, Transport, Tuning, VoiceSettings, Window,
};
use tutti_sfz_file::SourceNumber;
use tutti_timeline::PlayState;
use tutti_ump::Ump;
use tutti_ump::midi2::{ChannelVoice, ControlValue};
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
use crate::node::{SfzConfig, SfzReadings};
use crate::pool::{Carry, Pool, Slot, Sounding, Sources, Strikes, pool_size};
use crate::room::Room;
use crate::stream::{Paging, Reading, is_streamed};
use crate::tuning::{Tuner, manager_in};
use crate::version::{Audio, Own, Version};

/// The number of frames over which a voice silenced at once fades out, such as at All Sound Off or
/// a reset.
///
/// That is 1.3 ms at 48 kHz. See [Voices](crate::SfzNode#voices).
pub const CUT_FADE: Samples = Samples::new(64);

/// The time over which a change of Master Volume or Balance reaches what sounds, 5 ms.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The highest [`level`](crate::SfzHandle::level) that is used, a linear gain of one million (120
/// dB).
///
/// A larger value counts as this one, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

/// The source numbers above 127 that a message moves (`extensions/midi_ccs`).
const WHEEL: SourceNumber = SourceNumber::new(128);
const PRESSURE: SourceNumber = SourceNumber::new(129);

/// The velocity of a Note Off that none came with.
const NO_VELOCITY: U7 = U7::new(64).unwrap();

/// The pedals of MIDI 1.0 that keep a note: Damper, Sostenuto and Hold 2.
const PEDALS: [u8; 3] = [64, 66, 69];

/// The third dimension of an MPE note (M1-100 section 2.2.8).
const TIMBRE: ControllerNumber = ControllerNumber::SOUND_CONTROLLER_5;

/// A set of channels, a bit each.
type Channels = u16;

fn only(channel: MidiChannel) -> Channels {
    1 << channel.index()
}

fn each(channels: Channels) -> impl Iterator<Item = MidiChannel> + Clone {
    MidiChannel::all().filter(move |&channel| channels & only(channel) != 0)
}

/// `channel` as `note` reads it, where it is a note of a zone: the pressure and third dimension
/// of its two channels together. Until a message of the channel sets the third dimension, and
/// while the two leave it at its centre, the file's value stands.
fn expressed(
    tuner: &Tuner,
    channels: &[Channel; 16],
    touched: &[u128; 16],
    channel: MidiChannel,
    note: Option<u32>,
) -> Option<Channel> {
    let expression = tuner.expression(note?)?;
    let mut own = channels[channel.index()];
    own.pressure = expression.pressure.to_u7();
    let set = touched[channel.index()] & (1 << TIMBRE.get()) != 0;
    if set || expression.timbre != ControlValue::CENTER {
        own.controllers[usize::from(TIMBRE.get())] =
            Normalized::clamped(expression.timbre.to_u7_steps() / 127.0);
    }
    Some(own)
}

/// What the device adds to the pitch of the voice in `slot`.
fn tuned<F: Float>(tuner: &Tuner, slot: &Slot<F>) -> Tuning {
    slot.sounding.map_or_else(Tuning::default, |sounding| {
        tuner.of(sounding.channel, sounding.key, sounding.note)
    })
}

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
    /// A message of a channel: what it says to the file, what the zones read and what the
    /// tuning reads.
    Said {
        channel: MidiChannel,
        said: Option<Said>,
        zoned: Option<ChannelVoice>,
        tuned: Option<ChannelVoice>,
    },
    Volume(Recipient, U14),
    Balance(Recipient, U14),
    /// A General MIDI System message.
    Reset,
    SystemReset,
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
    pub(crate) places: PlaceReader<Version<F>>,
    pub(crate) config: SfzConfig,
    pub(crate) rate: SampleRate,
    pub(crate) block: usize,
    pub(crate) events: EventInput,
    pub(crate) level: Control<Amplitude>,
    /// The outputs and after them the sends.
    pub(crate) outputs: Box<[AudioOutput]>,
    /// Moves when the app sets a controller.
    pub(crate) set: Gauge<u64>,
    pub(crate) transport: Option<SyncedTransport>,
    pub(crate) sounding: Option<GaugeWriter<u32>>,
    pub(crate) readings: SfzReadings,
    pub(crate) paging: Paging,
}

pub(crate) struct SfzProcessor<F: Float> {
    places: PlaceReader<Version<F>>,
    engine: Engine<F>,
}

/// Everything but the reader of the files, whose table a block is read inside.
struct Engine<F: Float> {
    events: EventInput,
    level: Control<Amplitude>,
    outputs: Box<[AudioOutput]>,
    set: Gauge<u64>,
    /// `set` as last read.
    taken: u64,
    /// The place of the file new notes sound.
    current: usize,
    /// The place of the file before it, while a voice of that one sounds.
    former: Option<usize>,
    /// Master Volume and Balance, and the gain they give each side.
    master: Master,
    sides: [Ramp<f64>; 2],
    input: InputReader,
    clock: FrameClock,
    sensing: Monitor,
    rate: SampleRate,
    channels: Box<[Channel; 16]>,
    /// The channels as the file before has them: the same but for the controllers no message
    /// has set, which are at its own file's values.
    former_channels: Box<[Channel; 16]>,
    /// The controllers a message has set on each channel, a bit a number.
    touched: [u128; 16],
    /// The keys down on each channel, a bit a key.
    down: [u128; 16],
    /// What the device adds to each note's pitch.
    tuner: Tuner,
    voices: Voices<F>,
    strikes: Strikes,
    /// The note-ons with a voice, gathered for each call to a selector.
    records: Room<NoteRecord>,
    /// The channel of the note being struck, as that note of a zone reads it.
    struck: Option<(MidiChannel, Channel)>,
    transport: Option<SyncedTransport>,
    mix: Buses<F>,
    sounding: Option<GaugeWriter<u32>>,
    readings: SfzReadings,
    paging: Paging,
    /// A window with no page.
    bare: Window,
}

/// The frames an offline render gives between two runs of its feeder: fewer than any voice has in
/// memory from the start of its sample.
const PIECE: usize = 64;

/// One file as a block has it.
struct File<'t, F> {
    place: usize,
    loaded: &'t LoadedSfz<F>,
    own: &'t [Own],
    audio: AtomicRefMut<'t, Audio>,
}

impl<'t, F: Float> File<'t, F> {
    fn of(table: &'t PlaceTable<Version<F>>, place: usize) -> Option<Self> {
        let version = table.get(place)?;
        Some(Self {
            place,
            loaded: &version.loaded,
            own: &version.own,
            audio: version.audio.try_borrow_mut().ok()?,
        })
    }
}

/// The files of a block.
struct Files<'t, F> {
    current: File<'t, F>,
    former: Option<File<'t, F>>,
}

/// Which of a block's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Current,
    Former,
}

/// The files a message reaches, the one before first: what its notes end is over before the
/// new file takes a voice.
const BOTH: [Which; 2] = [Which::Former, Which::Current];

impl<'t, F> Files<'t, F> {
    fn get(&self, which: Which) -> Option<&File<'t, F>> {
        match which {
            Which::Current => Some(&self.current),
            Which::Former => self.former.as_ref(),
        }
    }

    fn get_mut(&mut self, which: Which) -> Option<&mut File<'t, F>> {
        match which {
            Which::Current => Some(&mut self.current),
            Which::Former => self.former.as_mut(),
        }
    }

    fn at(&self, place: usize) -> Option<&File<'t, F>> {
        if place == self.current.place {
            Some(&self.current)
        } else {
            self.former.as_ref().filter(|file| file.place == place)
        }
    }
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
        file: &File<'_, F>,
        world: &Surroundings<'_>,
        tuning: Tuning,
        window: &Window,
        span: core::ops::Range<usize>,
    ) {
        let inputs = Sources {
            instrument: file.audio.selector.state(),
            world,
            sinc: &file.loaded.sinc,
        }
        .through(window);
        let frames = span.len();
        buses.add(&mut slot.voice, &file.loaded.bank, &inputs, tuning, span);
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
        file: &File<'_, F>,
        world: &Surroundings<'_>,
        tuning: Tuning,
        window: &Window,
    ) {
        let Some(slot) = self.pool.slots.get_mut(index) else {
            return;
        };
        if slot.sounding.is_some_and(|s| s.heard) {
            let span = 0..CUT_FADE.get();
            self.cut.clear(span.clone());
            Self::render(slot, &mut self.cut, file, world, tuning, window, span);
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

impl<F: Float + SamplePoint<F>> SfzProcessor<F> {
    pub(crate) fn new(parts: Parts<F>) -> Option<Self> {
        let Parts {
            mut places,
            config,
            rate,
            block,
            events,
            level,
            outputs,
            set,
            transport,
            sounding,
            readings,
            paging,
        } = parts;
        let voices = config.voices.get();
        let pool = Pool::new(voices, VoiceSettings { sample_rate: rate });
        let records = Room::new(pool.slots.len());
        let pool_size = pool_size(config.voices);
        // Read before the values it tells of.
        let taken = set.get();
        // A processor starts an instrument that has heard nothing, whatever one before it did.
        let (current, channel) = places.read(|table| {
            let current = table.current();
            let version = table.get(current)?;
            *version.audio.try_borrow_mut().ok()? =
                Audio::new(&version.loaded, config.seed, &version.own);
            Some((current, Channel::initial(&version.loaded.bank)))
        })?;
        // `as` saturates, and a rate is positive.
        let ramp = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        let engine = Engine {
            events,
            level,
            outputs,
            set,
            taken,
            current,
            former: None,
            master: Master::new(),
            sides: core::array::from_fn(|_| Ramp::new(1.0).with_steps(ramp)),
            input: InputReader::new(config.group, config.device),
            clock: FrameClock::new(rate),
            sensing: Monitor::new(),
            rate,
            channels: Box::new([channel; 16]),
            former_channels: Box::new([channel; 16]),
            touched: [0; 16],
            down: [0; 16],
            tuner: Tuner::new(config.group, config.device, pool_size, config.zones)
                .with_built_in(config.tuning),
            voices: Voices {
                pool,
                fades: (0..config.outputs.get() + SENDS)
                    .map(|_| CutFade::new(CUT_FADE))
                    .collect(),
                cut: Buses::new(config.outputs, CUT_FADE.get()),
            },
            strikes: Strikes::new(voices),
            records,
            struck: None,
            transport,
            mix: Buses::new(config.outputs, block),
            sounding,
            readings,
            paging,
            bare: Window::new(),
        };
        Some(Self { places, engine })
    }
}

impl<F: Float + SamplePoint<F>> Engine<F> {
    fn which(&self, place: usize) -> Which {
        if place == self.current {
            Which::Current
        } else {
            Which::Former
        }
    }

    /// Takes the file of `table` that new notes sound, if it is another than the node has. The
    /// one before goes on for the voices it has, and the one before that, if it still sounds, is
    /// cut.
    fn adopt(&mut self, table: &PlaceTable<Version<F>>, frame: u64) {
        let current = table.current();
        if current == self.current {
            return;
        }
        if self.voices.pool.sounds(self.current) {
            if let Some(oldest) = self.former.take()
                && let Some(file) = File::of(table, oldest)
            {
                self.cut_file(&file, frame);
            }
            self.former = Some(self.current);
            *self.former_channels = *self.channels;
        }
        self.current = current;
        self.tuner.forget_records(current);
        if let Some(version) = table.get(current) {
            let initial = Channel::initial(&version.loaded.bank);
            for (channel, touched) in self.channels.iter_mut().zip(self.touched) {
                for (number, value) in initial.controllers.iter().enumerate() {
                    if touched & (1 << number) == 0 {
                        channel.controllers[number] = *value;
                    }
                }
            }
        }
    }

    /// Cuts the voices of `file`, the one before the newest.
    fn cut_file(&mut self, file: &File<'_, F>, frame: u64) {
        let transport = self.transport_at(frame);
        let now = self.time(frame);
        for index in 0..self.voices.pool.slots.len() {
            let Some(sounding) = self.voices.pool.slots[index].sounding else {
                continue;
            };
            if sounding.place != file.place {
                continue;
            }
            let channel = sounding.channel;
            let own = expressed(
                &self.tuner,
                &self.former_channels,
                &self.touched,
                channel,
                sounding.note,
            );
            let world = Surroundings {
                channels: &self.former_channels,
                note: own.as_ref().map(|state| (channel, state)),
                now,
                transport,
                sounding: &[],
            };
            let tuning = tuned(&self.tuner, &self.voices.pool.slots[index]);
            let window = self.paging.window(index, &self.bare);
            self.voices.cut(index, file, &world, tuning, window);
        }
    }

    /// Cuts the voice at `index`, whichever file it is of.
    fn cut(&mut self, index: usize, files: &Files<'_, F>, frame: u64) {
        let Some(sounding) = self.voices.pool.slots[index].sounding else {
            return;
        };
        let Some(file) = files.at(sounding.place) else {
            self.voices.pool.slots[index].sounding = None;
            return;
        };
        let which = self.which(sounding.place);
        let transport = self.transport_at(frame);
        let now = self.time(frame);
        let channels = match which {
            Which::Current => &self.channels,
            Which::Former => &self.former_channels,
        };
        let channel = sounding.channel;
        let own = expressed(&self.tuner, channels, &self.touched, channel, sounding.note);
        let world = Surroundings {
            channels,
            note: own.as_ref().map(|state| (channel, state)),
            now,
            transport,
            sounding: &[],
        };
        let tuning = tuned(&self.tuner, &self.voices.pool.slots[index]);
        let window = self.paging.window(index, &self.bare);
        self.voices.cut(index, file, &world, tuning, window);
    }

    /// Takes what the app has set of the instrument's own controllers since the last block, each
    /// as a controller's message at `frame`.
    fn take_controllers(&mut self, files: &mut Files<'_, F>, frame: u64) {
        // Read before the values it tells of.
        self.taken = self.set.get();
        for which in BOTH {
            let count = files.get(which).map_or(0, |file| file.own.len());
            for index in 0..count {
                let Some(file) = files.get_mut(which) else {
                    break;
                };
                let value = file.own[index].cell.load();
                if value == file.audio.applied[index] {
                    continue;
                }
                file.audio.applied[index] = value;
                let number = file.own[index].number;
                self.strikes.clear();
                self.select(files, which, frame, |selector, loaded, world, carry| {
                    // The number is the bank's own, and the bank the selector's.
                    let _ = selector.set_instrument_controller(
                        &loaded.bank,
                        number,
                        value,
                        world,
                        carry,
                    );
                });
                self.start(files, which, frame);
            }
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
        let at = Frame::new(frame);
        let only = at..at + Samples::new(1);
        self.transport.as_mut()?.read(only, |transport| {
            let position = transport?.at(at).position_at(at);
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

    /// Makes one call to the selector of the file `which` at `frame`, carrying out its orders.
    fn select(
        &mut self,
        files: &mut Files<'_, F>,
        which: Which,
        frame: u64,
        call: impl FnOnce(&mut Selector, &LoadedSfz<F>, &Surroundings<'_>, &mut Carry<'_, F>),
    ) {
        let transport = self.transport_at(frame);
        let now = self.time(frame);
        let Some(file) = files.get_mut(which) else {
            return;
        };
        let place = file.place;
        self.records.clear();
        let sounding = self
            .voices
            .pool
            .slots
            .iter()
            .filter_map(|slot| slot.sounding)
            .filter(|sounding| sounding.place == place);
        for sounding in sounding {
            // There is room: one entry a slot.
            let _ = self.records.push(sounding.record);
        }
        let world = Surroundings {
            channels: match which {
                Which::Current => &self.channels,
                Which::Former => &self.former_channels,
            },
            note: self
                .struck
                .as_ref()
                .map(|(channel, state)| (*channel, state)),
            now,
            transport,
            sounding: &self.records,
        };
        let mut carry = Carry {
            pool: &mut self.voices.pool,
            strikes: &mut self.strikes,
            loaded: file.loaded,
            place,
            former: which == Which::Former,
            unvoiced: &self.readings.unvoiced,
        };
        call(&mut file.audio.selector, file.loaded, &world, &mut carry);
    }

    /// Makes `call` to the selector of each file the node has and starts what it asks for.
    fn tell(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        call: impl Fn(&mut Selector, &LoadedSfz<F>, &Surroundings<'_>, &mut Carry<'_, F>),
    ) {
        for which in BOTH {
            self.strikes.clear();
            self.select(files, which, frame, &call);
            self.start(files, which, frame);
        }
    }

    /// Starts the voices of the strikes the message at `frame` asked of the file `which`.
    fn start(&mut self, files: &Files<'_, F>, which: Which, frame: u64) {
        if self.strikes.pending.is_empty() {
            return;
        }
        let Some(file) = files.get(which) else {
            return;
        };
        let transport = self.transport_at(frame);
        let now = self.time(frame);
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
                self.cut(victim, files, frame);
                self.readings.stolen.add(Losses::evicted(1));
            }
            let free = |pool: &Pool<F>| pool.slots.iter().position(|s| s.sounding.is_none());
            // With every voice busy, one of those fading is over sooner than it would be.
            if free(&self.voices.pool).is_none()
                && let Some(victim) = self.voices.pool.first_to_go(Sounding::is_off)
            {
                self.cut(victim, files, frame);
                self.readings.stolen.add(Losses::evicted(1));
            }
            let Some(slot) = free(&self.voices.pool) else {
                self.readings.unvoiced.add(Losses::refused(1));
                continue;
            };
            let channel = pending.strike.note.channel;
            // By the note's record: a release region a pedal delays takes its own note's
            // pitch, and a region a controller starts, no note's.
            let note = self.tuner.recorded(file.place, pending.strike.record);
            let channels = match which {
                Which::Current => &self.channels,
                Which::Former => &self.former_channels,
            };
            let own = expressed(&self.tuner, channels, &self.touched, channel, note);
            let world = Surroundings {
                channels,
                note: own.as_ref().map(|state| (channel, state)),
                now,
                transport,
                sounding: &[],
            };
            let inputs = Sources {
                instrument: file.audio.selector.state(),
                world: &world,
                sinc: &file.loaded.sinc,
            }
            .through(self.paging.window(slot, &self.bare));
            self.voices
                .pool
                .start(slot, &pending, file.place, note, &file.loaded.bank, &inputs);
        }
    }

    fn note_off(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: U7,
    ) {
        self.down[channel.index()] &= !(1 << key.get());
        self.tell(files, frame, |selector, loaded, world, carry| {
            selector.note_off(&loaded.bank, channel, key, velocity, world, carry);
        });
    }

    /// Every key down on `channels` comes up, in one message.
    fn release_keys(&mut self, files: &mut Files<'_, F>, frame: u64, channels: Channels) {
        let mut down = 0;
        for channel in each(channels) {
            if core::mem::take(&mut self.down[channel.index()]) != 0 {
                down |= only(channel);
            }
        }
        if down == 0 {
            return;
        }
        self.tell(files, frame, |selector, loaded, world, carry| {
            selector.all_notes_off(&loaded.bank, each(down), NO_VELOCITY, world, carry);
        });
    }

    /// Writes a channel's state, as both files have it.
    fn write(&mut self, channel: MidiChannel, write: impl Fn(&mut Channel)) {
        write(&mut self.channels[channel.index()]);
        write(&mut self.former_channels[channel.index()]);
    }

    fn moved(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        reached: Channels,
        numbers: &[SourceNumber],
    ) {
        self.tell(files, frame, |selector, loaded, world, carry| {
            selector.controller(&loaded.bank, channel, each(reached), numbers, world, carry);
        });
    }

    fn set_controller(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        reached: Channels,
        number: ControllerNumber,
        value: Normalized,
    ) {
        for reached in each(reached) {
            self.write_controller(reached, number, value);
        }
        let number = SourceNumber::new(u16::from(number.get()));
        self.moved(files, frame, channel, reached, &[number]);
    }

    /// Writes a controller's value on `channel`, telling no selector.
    fn write_controller(
        &mut self,
        channel: MidiChannel,
        number: ControllerNumber,
        value: Normalized,
    ) {
        self.touched[channel.index()] |= 1 << number.get();
        self.write(channel, |c| {
            c.controllers[usize::from(number.get())] = value;
        });
    }

    fn reset_controllers(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        reached: Channels,
        keep_pedals: bool,
    ) {
        // One message: every value is written, then each selector is told of them all. The
        // controllers, the wheel and the pressure are at most these many.
        let mut moved = ArrayVec::<SourceNumber, { 128 + 2 }>::new();
        for number in (0..128).filter_map(ControllerNumber::new) {
            if keep_pedals && (64..=69).contains(&number.get()) {
                continue;
            }
            if let Some(value) = reset_all_controllers::controller_value(number) {
                for reached in each(reached) {
                    self.write_controller(reached, number, seven(value));
                }
                moved.push(SourceNumber::new(u16::from(number.get())));
            }
        }
        for reached in each(reached) {
            self.write(reached, |c| {
                c.wheel = Bipolar::NEUTRAL;
                c.pressure = U7::MIN;
            });
        }
        moved.extend([WHEEL, PRESSURE]);
        self.moved(files, frame, channel, reached, &moved);
        for reached in each(reached) {
            for key in (0..128).filter_map(NoteNumber::new) {
                self.poly_pressure(files, reached, key, U7::MIN);
            }
        }
    }

    fn poly_pressure(
        &mut self,
        files: &mut Files<'_, F>,
        channel: MidiChannel,
        key: NoteNumber,
        value: U7,
    ) {
        for which in BOTH {
            if let Some(file) = files.get_mut(which) {
                file.audio.selector.poly_pressure(channel, key, value);
            }
        }
    }

    /// Reads a message of `channel`: the zones first, then the tuning and the file, on every
    /// channel the message is read on.
    fn message(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        said: Option<Said>,
        zoned: Option<ChannelVoice>,
        tuned: Option<ChannelVoice>,
    ) {
        let note = matches!(said, Some(Said::NoteOn(..) | Said::NoteOff(..)));
        if let Some(message) = zoned.filter(|_| !note) {
            let before = self.tuner.zones();
            // A zone ignores it (M1-100 section 2.3.1).
            if self.tuner.hear_zone(channel, message).is_none() {
                return;
            }
            self.rezone(files, frame, before);
        }
        let reached = self.reached(channel, said);
        if let Some(message) = tuned {
            for reached in each(reached) {
                self.tune(reached, message);
            }
        }
        self.cut_stopped(files, frame);
        if let Some(said) = said {
            self.apply(files, frame, channel, reached, said);
        }
    }

    /// The channels a message of `channel` is read on: itself, or from a Manager Channel its
    /// whole zone (M1-100 section 2.3), but for what each note combines of its two channels
    /// and what names one channel's next note.
    fn reached(&self, channel: MidiChannel, said: Option<Said>) -> Channels {
        let own = match said {
            Some(
                Said::NoteOn(..)
                | Said::NoteOff(..)
                | Said::PolyPressure(..)
                | Said::Bend(_)
                | Said::Pressure(_),
            ) => true,
            Some(Said::Control(number, _)) => {
                number == TIMBRE
                    || number == ControllerNumber::PORTAMENTO_CONTROL
                    || number == ControllerNumber::LEGATO_FOOTSWITCH
            }
            Some(Said::Program(_)) | None => false,
        };
        if own || self.tuner.manager_of(channel) != Some(channel) {
            return only(channel);
        }
        MidiChannel::all()
            .filter(|&each| self.tuner.manager_of(each) == Some(channel))
            .fold(0, |set, each| set | only(each))
    }

    /// Stops the voices of each channel that entered or left MPE control, or moved to another
    /// zone, and resets its bend, pressure and third dimension (M1-100 section 2.2.3). A
    /// Member Channel that joins takes what its Manager Channel was told of the rest.
    fn rezone(&mut self, files: &mut Files<'_, F>, frame: u64, before: Option<Zones>) {
        let was = |channel| manager_in(before.as_ref(), channel);
        let changed = MidiChannel::all()
            .filter(|&channel| was(channel) != self.tuner.manager_of(channel))
            .fold(0, |set, channel| set | only(channel));
        if changed == 0 {
            return;
        }
        self.release_keys(files, frame, changed);
        for channel in each(changed) {
            self.cut_voices(files, frame, Some(channel));
        }
        let initial = Channel::initial(&files.current.loaded.bank);
        for channel in each(changed) {
            let manager = self.tuner.manager_of(channel);
            if let Some(manager) = manager.filter(|&manager| manager != channel) {
                let index = channel.index();
                self.channels[index] = self.channels[manager.index()];
                self.former_channels[index] = self.former_channels[manager.index()];
                self.touched[index] = self.touched[manager.index()];
                self.tuner.copy_channel(manager, channel);
            }
            self.touched[channel.index()] &= !(1 << TIMBRE.get());
            self.write(channel, |c| {
                c.wheel = Bipolar::NEUTRAL;
                c.pressure = U7::MIN;
                c.controllers[usize::from(TIMBRE.get())] =
                    initial.controllers[usize::from(TIMBRE.get())];
            });
        }
        // The pedals of the channels that joined are where their Manager's are.
        let pedals = PEDALS.map(|number| SourceNumber::new(u16::from(number)));
        for manager in MidiChannel::all() {
            if self.tuner.manager_of(manager) != Some(manager) {
                continue;
            }
            let joined = each(changed)
                .filter(|&c| self.tuner.manager_of(c) == Some(manager))
                .fold(0, |set, c| set | only(c));
            if joined != 0 {
                self.moved(files, frame, manager, joined, &pedals);
            }
        }
    }

    /// Cuts the voices of the notes the message stopped.
    fn cut_stopped(&mut self, files: &Files<'_, F>, frame: u64) {
        while let Some(id) = self.tuner.pop_stopped() {
            for index in 0..self.voices.pool.slots.len() {
                if self.voices.pool.slots[index]
                    .sounding
                    .is_some_and(|s| s.note == Some(id))
                {
                    self.cut(index, files, frame);
                }
            }
        }
    }

    fn apply(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        reached: Channels,
        said: Said,
    ) {
        let index = channel.index();
        let zone = self.tuner.manager_of(channel);
        match said {
            Said::NoteOn(key, velocity) => {
                self.down[index] |= 1 << key.get();
                let note = Note {
                    channel,
                    key,
                    velocity,
                };
                self.strikes.clear();
                // Selection reads the note's own pressure and third dimension too.
                let struck = self.tuner.note(channel, key);
                self.struck =
                    expressed(&self.tuner, &self.channels, &self.touched, channel, struck)
                        .map(|state| (channel, state));
                let mut record = None;
                self.select(
                    files,
                    Which::Current,
                    frame,
                    |selector, loaded, world, carry| {
                        record = selector.note_on(&loaded.bank, note, world, carry);
                    },
                );
                if let Some(record) = record {
                    self.tuner.record(channel, key, self.current, record);
                }
                self.struck = None;
                self.start(files, Which::Current, frame);
            }
            Said::NoteOff(key, velocity) => self.note_off(files, frame, channel, key, velocity),
            Said::PolyPressure(key, value) => self.poly_pressure(files, channel, key, value),
            Said::Control(number, _) if number.is_channel_mode() => match number.stop() {
                Some(Stop::Cut) => {
                    for reached in each(reached) {
                        self.cut_voices(files, frame, Some(reached));
                    }
                }
                Some(Stop::Release) => self.release_keys(files, frame, reached),
                None if number == ControllerNumber::RESET_ALL_CONTROLLERS => {
                    // A Member Channel's leaves the pedals, which are its Manager's.
                    let member = zone.is_some_and(|manager| manager != channel);
                    self.reset_controllers(files, frame, channel, reached, member);
                }
                // Local Control says nothing to a receiver with no keyboard.
                None => {}
            },
            Said::Control(number, value) => {
                self.set_controller(files, frame, channel, reached, number, value);
            }
            Said::Program(program) => {
                for reached in each(reached) {
                    self.write(reached, |c| c.program = program);
                }
            }
            Said::Pressure(pressure) => {
                self.write(channel, |c| c.pressure = pressure);
                self.moved(files, frame, channel, reached, &[PRESSURE]);
            }
            // In a zone a bend is each note's pitch, over the zone's sensitivity, and the
            // file's wheel stays at its centre.
            Said::Bend(_) if zone.is_some() => {}
            Said::Bend(wheel) => {
                self.write(channel, |c| c.wheel = wheel);
                self.moved(files, frame, channel, reached, &[WHEEL]);
            }
        }
    }

    /// Cuts the voices of `channel`, or of every channel.
    fn cut_voices(&mut self, files: &Files<'_, F>, frame: u64, channel: Option<MidiChannel>) {
        for index in 0..self.voices.pool.slots.len() {
            let sounds = self.voices.pool.slots[index]
                .sounding
                .is_some_and(|s| channel.is_none_or(|c| c == s.channel));
            if sounds {
                self.cut(index, files, frame);
            }
        }
    }

    /// A System Reset or a General MIDI System message.
    fn reset(&mut self, files: &mut Files<'_, F>, frame: u64) {
        self.cut_voices(files, frame, None);
        // The file before has no voice left, and nothing of a message.
        files.former = None;
        self.former = None;
        let file = &mut files.current;
        file.audio.selector.reset();
        // The selector has the file's values again; what the app set is not a message's to undo.
        file.audio.restore(file.loaded, file.own);
        self.tuner.reset();
        master::reset_to_initial_status(&mut self.master);
        self.aim();
        *self.channels = [Channel::initial(&file.loaded.bank); 16];
        self.touched = [0; 16];
        self.down = [0; 16];
        self.strikes.clear();
    }

    /// The input was silent too long: every key comes up and every pedal with it.
    fn silent_input(&mut self, files: &mut Files<'_, F>, frame: u64) {
        self.tuner.turn_voices_off();
        for channel in MidiChannel::all() {
            self.release_keys(files, frame, only(channel));
            for number in PEDALS.into_iter().filter_map(ControllerNumber::new) {
                if self.channels[channel.index()].controller(number) != Normalized::MIN {
                    self.set_controller(
                        files,
                        frame,
                        channel,
                        only(channel),
                        number,
                        Normalized::MIN,
                    );
                }
            }
        }
    }

    /// Has the tuning read a message of `channel`, before the message is carried out.
    fn tune(&mut self, channel: MidiChannel, message: ChannelVoice) {
        let slots = self.voices.pool.slots.iter();
        let sounding = slots.filter_map(|slot| slot.sounding?.note);
        self.tuner.hear(channel, message, &self.down, sounding);
    }

    fn read(&mut self, files: &mut Files<'_, F>, ump: Ump, frame: u64) {
        let Some(input) = self.input.read(ump) else {
            return;
        };
        let now = self.clock.instant(frame);
        // A System Reset ends Active Sensing too.
        let ends_sensing = matches!(input, Input::SystemReset);
        let heard = match input {
            Input::ActiveSensing => {
                if self.sensing.receive_active_sensing(now) {
                    self.silent_input(files, frame);
                }
                return;
            }
            Input::Universal(addressed) => {
                self.tuner.hear_universal(*addressed);
                match addressed.message {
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
                }
            }
            Input::SystemReset => Heard::SystemReset,
            Input::Midi1(channel, message) => Heard::Said {
                channel,
                said: Some(said1(message)),
                zoned: self.tuner.zone_translate(channel, message),
                tuned: self.tuner.translate(channel, message),
            },
            Input::Midi2(channel, message) => Heard::Said {
                channel,
                said: said2(message),
                zoned: Some(message),
                tuned: Some(message),
            },
            Input::Other => Heard::Nothing,
        };
        if self.sensing.receive_other(now) {
            self.silent_input(files, frame);
        }
        if ends_sensing {
            self.sensing = Monitor::new();
        }
        match heard {
            Heard::Said {
                channel,
                said,
                zoned,
                tuned,
            } => self.message(files, frame, channel, said, zoned, tuned),
            Heard::Volume(to, value) => {
                self.master.set_volume(to, value);
                self.aim();
            }
            Heard::Balance(to, value) => {
                self.master.set_balance(to, value);
                self.aim();
            }
            Heard::Reset => self.reset(files, frame),
            Heard::SystemReset => {
                self.reset(files, frame);
                self.tuner.store_built_in();
            }
            Heard::Nothing => {}
        }
    }

    /// Adds what sounds over `range` of the block that starts at output frame `first` to the
    /// mix, releasing every key at the frame the input has been silent too long.
    fn render(&mut self, files: &mut Files<'_, F>, first: u64, range: core::ops::Range<usize>) {
        let mut start = range.start;
        if let Some(deadline) = self.sensing.deadline() {
            let timeout = self.clock.frame(deadline);
            if timeout < first + range.end as u64 {
                // Before the range's end, so it fits in `usize`.
                let at = (timeout.saturating_sub(first) as usize).max(start);
                self.render_span(files, first, start..at);
                if self
                    .sensing
                    .on_timeout(self.clock.instant(first + at as u64))
                {
                    self.silent_input(files, first + at as u64);
                }
                start = at;
            }
        }
        self.render_span(files, first, start..range.end);
    }

    /// Whether a voice that sounds is of a streamed instrument.
    fn sounds_streamed(&self, files: &Files<'_, F>) -> bool {
        self.voices.pool.slots.iter().any(|slot| {
            slot.sounding
                .and_then(|sounding| files.at(sounding.place))
                .is_some_and(|file| is_streamed(&file.loaded.bank))
        })
    }

    /// States what each voice reads: for a voice of a streamed instrument that has given a
    /// frame of its sample, where it is.
    fn state_voices(&mut self, files: &Files<'_, F>) {
        let rate = self.rate;
        let Some(pages) = self.paging.pages() else {
            return;
        };
        for (index, slot) in self.voices.pool.slots.iter().enumerate() {
            let reading = slot
                .sounding
                .and_then(|sounding| files.at(sounding.place))
                .filter(|file| is_streamed(&file.loaded.bank))
                .and_then(|_| slot.voice.playhead())
                .map(|head| Reading::new(head, slot.voice.level(), rate));
            pages.state(index, reading);
        }
    }

    fn render_span(&mut self, files: &Files<'_, F>, first: u64, span: core::ops::Range<usize>) {
        if span.is_empty() {
            return;
        }
        let frame = first + span.start as u64;
        let transport = self.transport_at(frame);
        let now = self.time(frame);
        // Offline, the voices go a piece at a time, each after the feeder has read for it.
        let fed = self.paging.reads_for_itself() && self.sounds_streamed(files);
        let length = if fed { PIECE } else { span.len() };
        for from in span.clone().step_by(length) {
            let piece = from..span.end.min(from.saturating_add(length));
            if fed {
                self.state_voices(files);
                self.paging.read();
            }
            for index in 0..self.voices.pool.slots.len() {
                let Some(sounding) = self.voices.pool.slots[index].sounding else {
                    continue;
                };
                let Some(file) = files.at(sounding.place) else {
                    continue;
                };
                let channels = match self.which(sounding.place) {
                    Which::Current => &self.channels,
                    Which::Former => &self.former_channels,
                };
                let channel = sounding.channel;
                let own = expressed(&self.tuner, channels, &self.touched, channel, sounding.note);
                let world = Surroundings {
                    channels,
                    note: own.as_ref().map(|state| (channel, state)),
                    now,
                    transport,
                    sounding: &[],
                };
                let tuning = tuned(&self.tuner, &self.voices.pool.slots[index]);
                let window = self.paging.window(index, &self.bare);
                Voices::render(
                    &mut self.voices.pool.slots[index],
                    &mut self.mix,
                    file,
                    &world,
                    tuning,
                    window,
                    piece.clone(),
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

    /// Renders a block with the files of `table`.
    fn block(&mut self, table: &PlaceTable<Version<F>>, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames().get();
        self.mix.clear(0..frames);
        self.adopt(table, first);
        // There is one: the table always has the file new notes sound.
        let Some(current) = File::of(table, self.current) else {
            return;
        };
        let former = self.former.and_then(|place| File::of(table, place));
        let mut files = Files { current, former };
        self.take_controllers(&mut files, first);
        for (range, events) in io.event_input(self.events).segments() {
            for event in events {
                self.read(&mut files, *event.value, first + range.start as u64);
            }
            self.render(&mut files, first, range);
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
        self.state_voices(&files);
        for slot in &mut self.voices.pool.slots {
            let missing = slot.voice.missing().get();
            if missing > slot.counted {
                let late = (missing - slot.counted) as u64;
                self.readings.missing.add(Losses::lost(late));
                slot.counted = missing;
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
        for file in [Some(&mut files.current), files.former.as_mut()]
            .into_iter()
            .flatten()
        {
            let overflows = file.audio.selector.overflows();
            if overflows > file.audio.overflows {
                self.readings
                    .overflows
                    .add(Losses::refused(overflows - file.audio.overflows));
                file.audio.overflows = overflows;
            }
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
        // The file before is done with its last voice: nothing of a later block reaches it.
        self.former = self.former.filter(|&place| self.voices.pool.sounds(place));
    }
}

impl<F: Float + SamplePoint<F>> Processor<F> for SfzProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let engine = &mut self.engine;
        engine.paging.install();
        self.places.read(|table| engine.block(table, io));
        let slots = engine.voices.pool.slots.iter();
        self.places
            .report(slots.filter_map(|slot| slot.sounding.map(|s| s.place)));
    }

    /// Another file may be waiting, an own controller set, or pages arrived, which the feeder
    /// waits for an answer to, while the node sleeps.
    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        let pages = self.engine.paging.pages();
        self.places.written()
            || self.engine.set.get() != self.engine.taken
            || pages.is_some_and(|pages| pages.has_swaps())
    }
}
