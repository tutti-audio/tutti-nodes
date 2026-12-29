//! The audio half: it reads the messages, asks the selector, and renders the voices.

use arrayvec::ArrayVec;
use atomic_refcell::AtomicRefMut;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::Ramp;
use tutti_dsp_sample::SamplePoint;
use tutti_dsp_splice::{Entry, Splice};
use tutti_general_midi::master;
use tutti_graph_controls::{Control, PlaceReader, PlaceTable};
use tutti_graph_node::{AudioInput, AudioOutput, EventInput, Io, Processor};
use tutti_graph_transport::SyncedTransport;
use tutti_midi_set::Set;
use tutti_midi1::channel_voice::DEFAULT_RELEASE_VELOCITY;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::{ControllerNumber, Stop};
use tutti_midi1::{MidiChannel, U7};
use tutti_rt_metrics::GaugeWriter;
use tutti_sfz::{Note, NoteRecord, Selector, Transport, Tuning, VoiceSettings, Window};
use tutti_sfz_file::SourceNumber;
use tutti_timeline::PlayState;
use tutti_ump::Ump;
use tutti_ump::midi2::ChannelVoice;
use tutti_units::{Amplitude, Frame, Losses, Normalized, SampleRate, Samples, Seconds};
use tutti_voice_allocation::{self as allocation, FrameClock, Input, InputReader};

use crate::bus::{BUSES, Buses, SENDS};
use crate::channel::Surroundings;
use crate::device::{Device, Zoned};
use crate::load::LoadedSfz;
use crate::node::{SfzConfig, SfzCounters};
use crate::pool::{Carry, Pool, Slot, Sounding, Sources, Strikes, pool_size};
use crate::room::Room;
use crate::stream::{Paging, Reading, is_streamed};
use crate::version::{Audio, Own, Version};

/// The number of frames over which a voice silenced at once fades out, such as at All Sound Off or
/// a reset.
///
/// That is 1.3 ms at 48 kHz. See [Voices](crate::SfzNode#voices).
pub const CUT_FADE: Samples = Samples::new(64);

/// The time over which a change of Master Volume or Balance reaches what sounds, 5 ms.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The highest [`level`](crate::SfzControls::level) that is used, a linear gain of one million (120
/// dB).
///
/// A larger value counts as this one, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

fn tuned<F: Float>(device: &Device, slot: &Slot<F>) -> Tuning {
    slot.sounding.map_or_else(Tuning::default, |sounding| {
        device.tuning(sounding.channel, sounding.key, sounding.note)
    })
}

/// What a message of a channel has the node do, in either protocol. What it sets, the
/// receiver keeps and the voices read there.
#[derive(Debug, Clone, Copy)]
enum Action {
    NoteOn(NoteNumber, U7),
    NoteOff(NoteNumber, U7),
    Control(ControllerNumber),
    Pressure,
    Bend,
}

/// What a packet of the node's Group is to it.
#[derive(Debug, Clone, Copy)]
enum Heard {
    Channel {
        channel: MidiChannel,
        /// What the node does about it, `None` for a message it has nothing to do about.
        action: Option<Action>,
        /// The message in its MIDI 2.0 form, `None` for part of a sequence that is not
        /// complete.
        message: Option<ChannelVoice>,
    },
    /// A Universal System Exclusive message.
    Universal,
    SystemReset,
    Nothing,
}

fn midi1_action(message: channel_voice::Message) -> Option<Action> {
    use channel_voice::Message;
    Some(match message {
        // A Note On that ends its note brings no release velocity.
        Message::NoteOn { note, .. } if message.ended_note().is_some() => {
            Action::NoteOff(note, DEFAULT_RELEASE_VELOCITY)
        }
        Message::NoteOn { note, velocity } => Action::NoteOn(note, velocity),
        Message::NoteOff { note, velocity } => Action::NoteOff(note, velocity),
        Message::ControlChange { controller, .. } => Action::Control(controller),
        Message::ChannelPressure(_) => Action::Pressure,
        Message::PitchBend(_) => Action::Bend,
        Message::PolyphonicKeyPressure { .. } | Message::ProgramChange(_) => return None,
    })
}

fn midi2_action(message: ChannelVoice) -> Option<Action> {
    Some(match message {
        ChannelVoice::NoteOn { note, velocity, .. } => {
            Action::NoteOn(note, velocity.to_note_on_u7())
        }
        ChannelVoice::NoteOff { note, velocity, .. } => Action::NoteOff(note, velocity.to_u7()),
        ChannelVoice::ControlChange { controller, .. } => Action::Control(controller),
        ChannelVoice::ChannelPressure(_) => Action::Pressure,
        ChannelVoice::PitchBend(_) => Action::Bend,
        _ => return None,
    })
}

/// What [`SfzProcessor::new`] is made from.
pub(crate) struct Parts<F: Float> {
    pub(crate) places: PlaceReader<Version<F>>,
    pub(crate) config: SfzConfig,
    pub(crate) rate: SampleRate,
    pub(crate) block: usize,
    pub(crate) events: EventInput,
    pub(crate) level: Control<Amplitude>,
    /// The control input of each of the config's numbers, in their order.
    pub(crate) inputs: Box<[AudioInput]>,
    /// The outputs and after them the sends.
    pub(crate) outputs: Box<[AudioOutput]>,
    pub(crate) transport: Option<SyncedTransport>,
    pub(crate) sounding: Option<GaugeWriter<u32>>,
    pub(crate) counters: SfzCounters,
    pub(crate) paging: Paging<F>,
}

pub(crate) struct SfzProcessor<F: Float> {
    /// Before the engine, which has the pages: fields drop in this order, so the node's work
    /// sees no voice sounding an instrument once it finds the pages gone.
    places: PlaceReader<Version<F>>,
    engine: Engine<F>,
}

/// Everything but the reader of the files, whose table a block is read inside.
struct Engine<F: Float> {
    events: EventInput,
    level: Control<Amplitude>,
    /// The level on its way to the knob's value.
    glide: Ramp<f64>,
    /// The control inputs of the instrument's own controllers.
    signals: Box<[Signal]>,
    outputs: Box<[AudioOutput]>,
    /// The place of the file new notes sound.
    current: usize,
    /// The place of the file before it, while a voice of that one sounds.
    former: Option<usize>,
    /// The gain Master Volume and Balance give each side.
    sides: [Ramp<f64>; 2],
    input: InputReader,
    clock: FrameClock,
    rate: SampleRate,
    /// What the device adds to each note's pitch.
    device: Device,
    voices: Voices<F>,
    strikes: Strikes,
    /// The note-ons with a voice, gathered for each call to a selector.
    records: Room<NoteRecord>,
    /// The channel of the note being struck, as that note of a zone reads it.
    struck: Option<Zoned>,
    transport: Option<SyncedTransport>,
    mix: Buses<F>,
    sounding: Option<GaugeWriter<u32>>,
    counters: SfzCounters,
    paging: Paging<F>,
}

/// A control input of an own controller, and what it was last read to add to it.
struct Signal {
    port: AudioInput,
    /// The first input of the same number, which has the sum of them all.
    first: usize,
    /// What is added to the controller, where 1 is its whole range; kept at `first`.
    offset: f64,
    /// The sum of a reading under way.
    sum: f64,
}

/// The value of an own controller with its cell at `cell` and `offset` added by its input.
fn with_offset(cell: Normalized, offset: f64) -> Normalized {
    if offset == 0.0 {
        cell
    } else {
        Normalized::clamped(cell.get() + offset)
    }
}

/// How many frames apart the control inputs of the own controllers are read: the period at which
/// a voice reads its controllers. A sounding voice hears nothing read more often, which would
/// only start and stop `on_loccN` and `stop_loccN` regions on a finer grid, and cut every voice's
/// rendering as often.
const SIGNAL_STEP: usize = 64;

/// The frames an offline render gives between two runs of its feeder: fewer than any voice has in
/// memory from the start of its sample.
const OFFLINE_FRAMES: usize = 64;

/// One file as a block has it.
struct File<'t, F> {
    place: usize,
    loaded: &'t LoadedSfz<F>,
    own: &'t [Own],
    /// The places in `own` of the controllers a control input moves.
    driven: &'t [usize],
    audio: AtomicRefMut<'t, Audio>,
}

impl<'t, F: Float> File<'t, F> {
    fn get(table: &'t PlaceTable<Version<F>>, place: usize) -> Option<Self> {
        let version = table.get(place)?;
        Some(Self {
            place,
            loaded: &version.loaded,
            own: &version.own,
            driven: &version.driven,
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
    /// The fade of each bus, on its left and its right.
    fades: Box<[[Splice<F>; 2]]>,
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
            for (fade, planes) in self.fades.iter_mut().zip(&self.cut.planes) {
                // Most buses have nothing of a voice.
                if planes.iter().flatten().any(|&y| y != F::ZERO) {
                    for (fade, plane) in fade.iter_mut().zip(planes) {
                        let jumped = fade.jump(Planes::mono(plane), Entry::Full);
                        debug_assert!(jumped.is_ok(), "one channel of the fade's length");
                    }
                }
            }
        }
        slot.sounding = None;
    }

    /// Whether no voice sounds and no fade is to come.
    fn is_silent(&self) -> bool {
        self.pool.slots.iter().all(|slot| slot.sounding.is_none())
            && !self.fades.iter().flatten().any(Splice::is_fading)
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
            inputs,
            outputs,
            transport,
            sounding,
            counters,
            paging,
        } = parts;
        let voices = config.voices.get();
        let pool = Pool::new(voices, VoiceSettings { sample_rate: rate });
        let records = Room::new(pool.slots.len());
        let pool_size = pool_size(config.voices);
        // A processor starts an instrument that has heard nothing, whatever one before it did.
        let current = places.peek(|table| {
            let current = table.current();
            let version = table.get(current)?;
            let mut audio = version.audio.try_borrow_mut().ok()?;
            let fresh = Audio::new(&version.loaded, config.seed, &version.own, &audio.cells);
            *audio = fresh;
            Some(current)
        })?;
        // `as` saturates, and a rate is positive.
        let ramp = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        let signals = inputs
            .iter()
            .enumerate()
            .map(|(at, &port)| {
                let number = config.control_inputs.get(at);
                let first = config.control_inputs.iter().position(|n| Some(n) == number);
                Signal {
                    port,
                    first: first.unwrap_or(at),
                    offset: 0.0,
                    sum: 0.0,
                }
            })
            .collect();
        let engine = Engine {
            events,
            level,
            signals,
            glide: Ramp::new(1.0).with_steps(ramp),
            outputs,
            current,
            former: None,
            sides: core::array::from_fn(|_| Ramp::new(1.0).with_steps(ramp)),
            input: InputReader::new(config.group, config.device),
            clock: FrameClock::new(rate),
            rate,
            device: Device::new(
                config.group,
                config.device,
                pool_size,
                config.zones,
                config.tuning,
            ),
            voices: Voices {
                pool,
                fades: (0..config.outputs.get() + SENDS)
                    .map(|_| {
                        core::array::from_fn(|_| {
                            Splice::with_fade_length(ChannelCount::MONO, CUT_FADE)
                        })
                    })
                    .collect(),
                cut: Buses::new(config.outputs, CUT_FADE.get()),
            },
            strikes: Strikes::new(voices),
            records,
            struck: None,
            transport,
            mix: Buses::new(config.outputs, block),
            sounding,
            counters,
            paging,
        };
        Some(Self { places, engine })
    }
}

impl<F: Float + SamplePoint<F>> Engine<F> {
    /// Takes the file of `table` that new notes sound, if it is another than the node has. The
    /// one before goes on for the voices it has, and the one before that, if it still sounds, is
    /// cut.
    fn adopt(&mut self, table: &PlaceTable<Version<F>>, frame: u64) {
        let current = table.current();
        if current == self.current {
            return;
        }
        if let Some(version) = table.get(current)
            && let Ok(mut audio) = version.audio.try_borrow_mut()
        {
            // What the inputs add stands already: the new file starts with it, as no message.
            let audio = &mut *audio;
            for &at in &version.driven {
                if let Some(input) = version.own[at].input {
                    audio.applied[at] = with_offset(audio.cells[at], self.signals[input].offset);
                }
            }
            audio.restore(&version.loaded, &version.own);
        }
        if self.voices.pool.is_sounding(self.current) {
            if let Some(oldest) = self.former.take()
                && let Some(file) = File::get(table, oldest)
            {
                self.cut_file(&file, frame);
            }
            self.former = Some(self.current);
        }
        self.current = current;
        self.device.forget_records(current);
    }

    /// Whether a file of `table` that the node plays has an own controller to take: one for each
    /// own controller of at most two files to compare.
    fn has_new_controller(&self, table: &PlaceTable<Version<F>>) -> bool {
        [Some(self.current), self.former]
            .into_iter()
            .flatten()
            .filter_map(|place| table.get(place))
            .any(|version| {
                let Ok(audio) = version.audio.try_borrow() else {
                    return false;
                };
                let mut taken = version.own.iter().zip(&audio.cells);
                taken.any(|(own, &taken)| own.read_followed().is_some_and(|value| value != taken))
            })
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
            let world = Surroundings {
                receiver: self.device.channels(),
                bank: &file.loaded.bank,
                note: sounding.note.and_then(|note| self.device.zoned(note)),
                now,
                transport,
                sounding: &[],
            };
            let tuning = tuned(&self.device, &self.voices.pool.slots[index]);
            let window = self.paging.window(index);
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
        let transport = self.transport_at(frame);
        let now = self.time(frame);
        let world = Surroundings {
            receiver: self.device.channels(),
            bank: &file.loaded.bank,
            note: sounding.note.and_then(|note| self.device.zoned(note)),
            now,
            transport,
            sounding: &[],
        };
        let tuning = tuned(&self.device, &self.voices.pool.slots[index]);
        let window = self.paging.window(index);
        self.voices.cut(index, file, &world, tuning, window);
    }

    /// Takes each of the instrument's own controllers whose cell has another value than the
    /// instrument last took, as a controller's message at `frame`.
    fn take_controllers(&mut self, files: &mut Files<'_, F>, frame: u64) {
        for which in BOTH {
            let count = files.get(which).map_or(0, |file| file.own.len());
            for index in 0..count {
                let Some(file) = files.get_mut(which) else {
                    break;
                };
                if let Some(value) = file.own[index].read_followed() {
                    file.audio.cells[index] = value;
                }
                self.give_controller(files, which, index, frame);
            }
        }
    }

    /// Gives the file `which` the value of its own controller at `index` of its own, from the
    /// cell last taken and what its input adds, as a controller's message at `frame` where it is
    /// another than the instrument has.
    fn give_controller(
        &mut self,
        files: &mut Files<'_, F>,
        which: Which,
        index: usize,
        frame: u64,
    ) {
        let Some(file) = files.get_mut(which) else {
            return;
        };
        let input = file.own[index].input;
        let offset = input.map_or(0.0, |input| self.signals[input].offset);
        let value = with_offset(file.audio.cells[index], offset);
        if value == file.audio.applied[index] {
            return;
        }
        file.audio.applied[index] = value;
        let number = file.own[index].number;
        self.strikes.clear();
        self.select(files, which, frame, |selector, loaded, world, carry| {
            // The number is the bank's own, and the bank the selector's.
            let _ = selector.set_instrument_controller(&loaded.bank, number, value, world, carry);
        });
        self.start(files, which, frame);
    }

    /// Reads the control inputs at frame `at` of the block, where that is a frame they are read
    /// on, and returns whether what they add moved.
    fn read_signals(&mut self, inputs: &Io<'_, '_, F>, first: u64, at: usize) -> bool {
        if !(first + at as u64).is_multiple_of(SIGNAL_STEP as u64) {
            return false;
        }
        for signal in &mut self.signals {
            signal.sum = 0.0;
        }
        for input in 0..self.signals.len() {
            let Signal { port, first, .. } = self.signals[input];
            if inputs.audio_input_is_silent(port) {
                continue;
            }
            let sample: f64 = inputs.audio_input(port).plane(0)[at].into();
            // A sample that is not finite moves nothing.
            if sample.is_finite() {
                self.signals[first].sum += sample;
            }
        }
        let mut moved = false;
        for signal in &mut self.signals {
            moved |= signal.sum != signal.offset;
            signal.offset = signal.sum;
        }
        moved
    }

    /// Gives each file the values of the controllers its control inputs move, as messages at
    /// `frame` where they are others than it has.
    fn give_driven(&mut self, files: &mut Files<'_, F>, frame: u64) {
        for which in BOTH {
            let Some(driven) = files.get(which).map(|file| file.driven) else {
                continue;
            };
            for &index in driven {
                self.give_controller(files, which, index, frame);
            }
        }
    }

    /// Has each side ramp to what Master Volume and Balance give it, or be there at once where
    /// nothing sounds.
    fn retarget_sides(&mut self) {
        let master = self.device.master();
        let volume = master::gain(master).get();
        let silent = self.voices.is_silent();
        for (ramp, side) in self.sides.iter_mut().zip(master::side_gains(master)) {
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
            receiver: self.device.channels(),
            bank: &file.loaded.bank,
            note: self.struck,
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
            unvoiced: &self.counters.unvoiced,
        };
        call(&mut file.audio.selector, file.loaded, &world, &mut carry);
    }

    /// Makes `call` to the selector of each file the node has and starts what it asks for.
    fn select_each(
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
                self.counters.stolen.add(Losses::evicted(1));
            }
            let free = |pool: &Pool<F>| pool.slots.iter().position(|s| s.sounding.is_none());
            // With every voice busy, one of those fading is over sooner than it would be.
            if free(&self.voices.pool).is_none()
                && let Some(victim) = self.voices.pool.first_to_go(Sounding::is_off)
            {
                self.cut(victim, files, frame);
                self.counters.stolen.add(Losses::evicted(1));
            }
            let Some(slot) = free(&self.voices.pool) else {
                self.counters.unvoiced.add(Losses::refused(1));
                continue;
            };
            // By the note's record: a release region a pedal delays takes its own note's
            // pitch, and a region a controller starts, no note's.
            let note = self.device.recorded(file.place, pending.strike.record);
            let world = Surroundings {
                receiver: self.device.channels(),
                bank: &file.loaded.bank,
                note: note.and_then(|note| self.device.zoned(note)),
                now,
                transport,
                sounding: &[],
            };
            let inputs = Sources {
                instrument: file.audio.selector.state(),
                world: &world,
                sinc: &file.loaded.sinc,
            }
            .through(self.paging.window(slot));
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
        self.select_each(files, frame, |selector, loaded, world, carry| {
            selector.note_off(&loaded.bank, channel, key, velocity, world, carry);
        });
    }

    /// Lifts every key that is down on `channels`, as one message.
    fn release_keys(&mut self, files: &mut Files<'_, F>, frame: u64, channels: Set<MidiChannel>) {
        self.select_each(files, frame, |selector, loaded, world, carry| {
            selector.all_notes_off(
                &loaded.bank,
                channels.iter(),
                DEFAULT_RELEASE_VELOCITY,
                world,
                carry,
            );
        });
    }

    /// Tells each selector that `numbers` moved.
    fn moved(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        reached: Set<MidiChannel>,
        numbers: &[SourceNumber],
    ) {
        self.select_each(files, frame, |selector, loaded, world, carry| {
            selector.controller(&loaded.bank, channel, reached.iter(), numbers, world, carry);
        });
    }

    /// A channel voice message: the `action` it asks for, and in its MIDI 2.0 form `message`.
    fn message(
        &mut self,
        files: &mut Files<'_, F>,
        frame: u64,
        channel: MidiChannel,
        action: Option<Action>,
        message: Option<ChannelVoice>,
    ) {
        if let Some(Action::NoteOn(key, velocity)) = action
            && let Some(message) = message
        {
            let note = Note {
                channel,
                key,
                velocity,
            };
            self.note_on(files, frame, note, message);
            return;
        }
        let Some(message) = message else {
            // Part of a sequence: its Control Change has its own number to tell of.
            if let Some(action) = action {
                let reached = self.device.zone_of(channel);
                self.apply(files, frame, channel, reached, action, Set::EMPTY);
            }
            return;
        };
        let changes = self.device.receive(channel, message);
        self.cut_stopped(files, frame);
        if changes.zones {
            self.rezone(files, frame, changes.reset);
        }
        let heard = changes.general_midi.universal.base;
        // A zone ignores it (M1-100 section 2.3.1). A Note Off is the selector's own to match.
        if heard.channels.is_empty() && !matches!(action, Some(Action::NoteOff(..))) {
            return;
        }
        if let Some(action) = action {
            self.apply(
                files,
                frame,
                channel,
                heard.channels,
                action,
                heard.controllers,
            );
        }
    }

    fn note_on(&mut self, files: &mut Files<'_, F>, frame: u64, note: Note, message: ChannelVoice) {
        let slots = self.voices.pool.slots.iter();
        let sounding = slots.filter_map(|slot| slot.sounding?.note);
        let struck = self.device.note_on(note.channel, message, sounding);
        self.cut_stopped(files, frame);
        self.strikes.clear();
        // Selection reads the note's own pressure and third dimension too.
        self.struck = struck.and_then(|id| self.device.zoned(id));
        let mut record = None;
        self.select(
            files,
            Which::Current,
            frame,
            |selector, loaded, world, carry| {
                record = selector.note_on(&loaded.bank, note, world, carry);
            },
        );
        if let Some(record) = record
            && let Some(id) = struck
        {
            self.device.record(id, self.current, record);
        }
        self.struck = None;
        self.start(files, Which::Current, frame);
    }

    /// The channels of `changed` moved into or out of a zone: their keys come up, their voices
    /// are cut, and each selector takes them as they now read.
    fn rezone(&mut self, files: &mut Files<'_, F>, frame: u64, changed: Set<MidiChannel>) {
        if changed.is_empty() {
            return;
        }
        self.release_keys(files, frame, changed);
        for channel in changed {
            self.cut_voices(files, frame, Some(channel));
        }
        self.select_each(files, frame, |selector, loaded, world, carry| {
            selector.restore_channels(&loaded.bank, changed, world, carry);
        });
    }

    /// Cuts the voices of the notes the message stopped.
    fn cut_stopped(&mut self, files: &Files<'_, F>, frame: u64) {
        while let Some(id) = self.device.pop_stopped() {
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
        reached: Set<MidiChannel>,
        action: Action,
        returned: Set<ControllerNumber>,
    ) {
        let own = Set::from([channel]);
        match action {
            // Read by `message`, which has its MIDI 2.0 form.
            Action::NoteOn(..) => {}
            Action::NoteOff(key, velocity) => self.note_off(files, frame, channel, key, velocity),
            Action::Control(number) if number.is_channel_mode() => match number.stop() {
                Some(Stop::Cut) => {
                    for reached in reached {
                        self.cut_voices(files, frame, Some(reached));
                    }
                }
                Some(Stop::Release) => self.release_keys(files, frame, reached),
                None if number == ControllerNumber::RESET_ALL_CONTROLLERS => {
                    // One message: each selector is told of everything it returned at once. The
                    // controllers, the wheel and the pressure are at most these many.
                    let mut moved = ArrayVec::<SourceNumber, { 128 + 2 }>::new();
                    moved.extend(returned.iter().map(SourceNumber::from));
                    moved.extend([SourceNumber::PITCH_WHEEL, SourceNumber::CHANNEL_PRESSURE]);
                    self.moved(files, frame, channel, reached, &moved);
                }
                // Local Control says nothing to a receiver with no keyboard.
                None => {}
            },
            Action::Control(number) => {
                let number = SourceNumber::from(number);
                self.moved(files, frame, channel, reached, &[number]);
            }
            Action::Pressure => {
                self.moved(
                    files,
                    frame,
                    channel,
                    own,
                    &[SourceNumber::CHANNEL_PRESSURE],
                );
            }
            // In a zone a bend is each note's pitch, over the zone's sensitivity, and the
            // file's wheel stays at its centre.
            Action::Bend if self.device.manager(channel).is_some() => {}
            Action::Bend => {
                self.moved(files, frame, channel, own, &[SourceNumber::PITCH_WHEEL]);
            }
        }
    }

    /// Cuts the voices of `channel`, or of every channel.
    fn cut_voices(&mut self, files: &Files<'_, F>, frame: u64, channel: Option<MidiChannel>) {
        for index in 0..self.voices.pool.slots.len() {
            let cut = self.voices.pool.slots[index]
                .sounding
                .is_some_and(|s| channel.is_none_or(|c| c == s.channel));
            if cut {
                self.cut(index, files, frame);
            }
        }
    }

    fn reset(&mut self, files: &mut Files<'_, F>, frame: u64) {
        self.cut_voices(files, frame, None);
        // The file before has no voice left, and nothing of a message.
        files.former = None;
        self.former = None;
        let file = &mut files.current;
        file.audio.selector.reset();
        // The selector has the file's values again; what the app set is not a message's to undo.
        file.audio.restore(file.loaded, file.own);
        self.device.system_reset();
        self.retarget_sides();
        self.strikes.clear();
    }

    fn silent_input(&mut self, files: &mut Files<'_, F>, frame: u64) {
        let lifted = self.device.turn_voices_off();
        self.release_keys(files, frame, MidiChannel::all().collect());
        // Its pedals come up with it, which is a move of each to what reads it.
        let pedals = [
            (ControllerNumber::DAMPER_PEDAL, lifted.damper),
            (ControllerNumber::SOSTENUTO, lifted.sostenuto),
        ];
        for (pedal, channels) in pedals {
            let number = SourceNumber::from(pedal);
            for channel in channels {
                let reached = self.device.zone_of(channel);
                self.moved(files, frame, channel, reached, &[number]);
            }
        }
    }

    fn read(&mut self, files: &mut Files<'_, F>, ump: Ump, frame: u64) {
        let Some(allocation::ReadPacket { timed_out, input }) =
            self.input.read(ump, self.clock.instant(Frame::new(frame)))
        else {
            return;
        };
        let heard = match input {
            Input::Universal(addressed) => {
                self.device.receive_universal(*addressed);
                Heard::Universal
            }
            Input::SystemReset => Heard::SystemReset,
            Input::Midi1(channel, message) => Heard::Channel {
                channel,
                action: midi1_action(message),
                message: self.device.translate(channel, message),
            },
            Input::Midi2(channel, message) => Heard::Channel {
                channel,
                action: midi2_action(message),
                message: Some(message),
            },
            Input::Other => Heard::Nothing,
        };
        if timed_out {
            self.silent_input(files, frame);
        }
        match heard {
            Heard::Channel {
                channel,
                action,
                message,
            } => self.message(files, frame, channel, action, message),
            Heard::Universal => {
                self.cut_stopped(files, frame);
                self.retarget_sides();
            }
            Heard::SystemReset => self.reset(files, frame),
            Heard::Nothing => {}
        }
    }

    /// Adds what sounds over `range` of the block that starts at output frame `first` to the
    /// mix, releasing every key at the frame the input has been silent too long.
    fn render(&mut self, files: &mut Files<'_, F>, first: u64, range: core::ops::Range<usize>) {
        let mut start = range.start;
        if let Some(deadline) = self.input.deadline() {
            let timeout = self.clock.frame(deadline).get();
            if timeout < first + range.end as u64 {
                // Before the range's end, so it fits in `usize`.
                let at = (timeout.saturating_sub(first) as usize).max(start);
                self.render_span(files, first, start..at);
                let now = self.clock.instant(Frame::new(first + at as u64));
                if self.input.on_timeout(now) {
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
        let pages = self.paging.pages();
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
        let length = if fed { OFFLINE_FRAMES } else { span.len() };
        for from in span.clone().step_by(length) {
            let piece = from..span.end.min(from.saturating_add(length));
            if fed {
                self.state_voices(files);
                self.paging.read_offline();
            }
            for index in 0..self.voices.pool.slots.len() {
                let Some(sounding) = self.voices.pool.slots[index].sounding else {
                    continue;
                };
                let Some(file) = files.at(sounding.place) else {
                    continue;
                };
                let read = self.device.read_again(
                    &mut self.voices.pool.slots[index].read,
                    sounding.channel,
                    sounding.key,
                    sounding.note,
                );
                let world = Surroundings {
                    receiver: self.device.channels(),
                    bank: &file.loaded.bank,
                    note: read.zoned,
                    now,
                    transport,
                    sounding: &[],
                };
                let window = self.paging.window(index);
                Voices::render(
                    &mut self.voices.pool.slots[index],
                    &mut self.mix,
                    file,
                    &world,
                    read.tuning,
                    window,
                    piece.clone(),
                );
            }
        }
        for (fade, planes) in self.voices.fades.iter_mut().zip(&mut self.mix.planes) {
            for (fade, plane) in fade.iter_mut().zip(planes) {
                let plane = &mut plane[span.clone()];
                let composed = fade.compose_in_place(&mut PlanesMut::mono(plane));
                debug_assert!(composed.is_ok(), "a plane is one channel");
            }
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
        let level = self.level.value();
        if level != self.glide.target() {
            self.glide.retarget(level);
            // With nothing sounding before this block there is nothing to click.
            if self.voices.is_silent() {
                self.glide.jump_to_target();
            }
        }
        self.mix.clear(0..frames);
        self.adopt(table, first);
        // There is one: the table always has the file new notes sound.
        let Some(current) = File::get(table, self.current) else {
            return;
        };
        let former = self.former.and_then(|place| File::get(table, place));
        let mut files = Files { current, former };
        // Whether an input may move a controller in this block, to nothing among others.
        let driven = (self.signals.iter())
            .any(|signal| signal.offset != 0.0 || !io.audio_input_is_silent(signal.port));
        // Before the knobs are taken, so that the first frame has one message of both.
        if driven {
            self.read_signals(io, first, 0);
        }
        self.take_controllers(&mut files, first);
        for (range, events) in io.event_input(self.events).segments() {
            if driven && range.start > 0 && self.read_signals(io, first, range.start) {
                self.give_driven(&mut files, first + range.start as u64);
            }
            for event in events {
                self.read(&mut files, *event.value, first + range.start as u64);
            }
            let mut start = range.start;
            if driven {
                let mut point = start + SIGNAL_STEP - (first as usize + start) % SIGNAL_STEP;
                while point < range.end {
                    // The voices are cut only where a value moved: each piece costs them a call.
                    if self.read_signals(io, first, point) {
                        self.render(&mut files, first, start..point);
                        start = point;
                        self.give_driven(&mut files, first + point as u64);
                    }
                    point += SIGNAL_STEP;
                }
            }
            self.render(&mut files, first, start..range.end);
        }
        let mut silent: ArrayVec<bool, BUSES> = ArrayVec::new();
        {
            let (inputs, mut outputs) = io.audio();
            let glide = self.glide.block(Samples::new(frames));
            let steady = self.level.is_silent(&inputs) && glide.blended() == Samples::ZERO;
            let gain = glide.target();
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
                            let gain = self.level.apply_at(&inputs, glide.value_at(frame), frame);
                            *sample = mixed * F::from_design(gain);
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
                let late = Samples::new(missing - slot.counted);
                self.counters.missing.add(late);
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
                self.counters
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
            // A glide of the level still on its way keeps the node awake, so that a note that
            // starts before it is over hears the rest of it.
            // So does what an input adds to a controller: the input going silent takes it away.
            let is_added = self.signals.iter().any(|signal| signal.offset != 0.0);
            if !self.glide.is_moving() && !is_added {
                io.report_idle();
            }
        }
        // The file before is done with its last voice: nothing of a later block reaches it.
        self.former = self
            .former
            .filter(|&place| self.voices.pool.is_sounding(place));
    }
}

impl<F: Float + SamplePoint<F>> Processor<F> for SfzProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let engine = &mut self.engine;
        engine.paging.install();
        self.places
            .read(io.output_frame(), |table| engine.block(table, io));
        let slots = engine.voices.pool.slots.iter();
        self.places
            .report_sounding_places(slots.filter_map(|slot| slot.sounding.map(|s| s.place)));
        engine.paging.wake_reader();
    }

    /// Another file may be waiting, an own controller written, or pages arrived, which the
    /// feeder waits for an answer to, while the node sleeps.
    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        let engine = &self.engine;
        self.places.has_new_value()
            || self.places.peek(|table| engine.has_new_controller(table))
            || self.engine.paging.pages().has_swaps()
    }
}
