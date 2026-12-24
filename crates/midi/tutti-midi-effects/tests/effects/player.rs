//! An effect that plays in time, driven block by block, and the transports it is driven under.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_midi_effects::{Arpeggiator, DelayTiming, MidiDelay, NoteRepeat, StepTiming};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_ump::{Message, Ump};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples, Seconds};

pub(crate) const RATE: SampleRate = SampleRate::HZ_48000;
pub(crate) const BLOCK: u64 = 256;

pub(crate) fn tempo(bpm: f64) -> TempoMap {
    TempoMap::constant(Bpm::new(bpm).unwrap())
}

/// A transport of 120 BPM unless told, 24 000 frames a beat, stopped on beat 0.
pub(crate) fn stopped(tempo: TempoMap, meter: MeterMap) -> Transport {
    Transport::new(tempo, meter, RATE, Samples::new(512))
}

/// Playing from beat `from` on frame `since`.
pub(crate) fn playing(transport: Transport, since: u64, from: f64) -> Transport {
    transport
        .with_playback(Playback::Playing {
            since: Frame::new(since),
            from: Beat::new(from),
            recording: false,
        })
        .unwrap()
}

/// Playing from beat 0 on frame 0 at 120 BPM.
pub(crate) fn rolling() -> Transport {
    playing(stopped(tempo(120.0), MeterMap::default()), 0, 0.0)
}

pub(crate) fn looped(transport: Transport, start: f64, end: f64) -> Transport {
    transport
        .with_loop(LoopRegion::new(Beat::new(start), Beat::new(end)))
        .unwrap()
}

/// What an effect is timed by in a test.
#[derive(Clone)]
pub(crate) enum Timing {
    Rate(f64),
    Seconds(f64),
    /// The beats of a step or of a delay, and the transports: each from its frame on.
    Beats(f64, Vec<(u64, Transport)>),
}

impl Timing {
    pub(crate) fn beats(division: f64, transport: Transport) -> Self {
        Self::Beats(division, vec![(0, transport)])
    }

    fn in_force(&self, frame: u64) -> Option<&Transport> {
        match self {
            Self::Beats(_, transports) => transports
                .iter()
                .rev()
                .find(|(from, _)| *from <= frame)
                .map(|(_, t)| t),
            _ => None,
        }
    }

    fn steps(&self, frame: u64) -> StepTiming<'_> {
        match *self {
            Self::Rate(rate) => StepTiming::Free {
                rate: Hz::new(rate),
                sample_rate: RATE,
            },
            Self::Seconds(_) => panic!("a step clock takes a rate"),
            Self::Beats(division, _) => StepTiming::Synced {
                transport: self.in_force(frame).unwrap(),
                division: BeatDuration::new(division),
            },
        }
    }

    fn delay(&self, frame: u64) -> DelayTiming<'_> {
        match *self {
            Self::Seconds(seconds) => DelayTiming::Free {
                interval: Seconds::new(seconds),
                sample_rate: RATE,
            },
            Self::Rate(_) => panic!("a delay takes a time"),
            Self::Beats(interval, _) => DelayTiming::Synced {
                transport: self.in_force(frame).unwrap(),
                interval: BeatDuration::new(interval),
            },
        }
    }
}

/// An effect driven over `end` frames in blocks of `block`, cut where a transport changes.
pub(crate) trait Played {
    fn span(&mut self, timing: &Timing, start: u64, end: u64, events: &[(u64, Ump)], out: &mut Out);
}

pub(crate) type Out = Vec<(u64, Ump)>;

fn emit(out: &mut Out) -> impl FnMut(Frame, Ump) -> bool + '_ {
    |at, packet| {
        out.push((at.get(), packet));
        true
    }
}

macro_rules! steps {
    ($effect:ty) => {
        impl Played for $effect {
            fn span(
                &mut self,
                timing: &Timing,
                start: u64,
                end: u64,
                events: &[(u64, Ump)],
                out: &mut Out,
            ) {
                let timing = timing.steps(start);
                self.begin(Frame::new(start)..Frame::new(end), timing, emit(out));
                for &(at, packet) in events {
                    self.advance(Frame::new(at), timing, emit(out));
                    self.receive(Frame::new(at), packet, emit(out));
                }
                self.advance(Frame::new(end), timing, emit(out));
            }
        }
    };
}

steps!(Arpeggiator);
steps!(NoteRepeat);

impl Played for MidiDelay {
    fn span(
        &mut self,
        timing: &Timing,
        start: u64,
        end: u64,
        events: &[(u64, Ump)],
        out: &mut Out,
    ) {
        let timing = timing.delay(start);
        self.begin(Frame::new(start)..Frame::new(end), timing, emit(out));
        for &(at, packet) in events {
            self.advance(Frame::new(at), emit(out));
            self.receive(Frame::new(at), packet, timing, emit(out));
        }
        self.advance(Frame::new(end), emit(out));
    }
}

/// Renders `effect` over the frames to `end`, in blocks of `block`, under the allocation gate.
pub(crate) fn render_in(
    effect: &mut impl Played,
    timing: &Timing,
    events: &[(u64, Ump)],
    end: u64,
    block: u64,
) -> Out {
    let mut out = Vec::with_capacity(8192);
    let mut start = 0;
    while start < end {
        let mut next = (start + block).min(end);
        if let Timing::Beats(_, transports) = timing {
            for &(from, _) in transports {
                if from > start && from < next {
                    next = from;
                }
            }
        }
        let first = events.partition_point(|e| e.0 < start);
        let last = events.partition_point(|e| e.0 < next);
        assert_no_alloc(|| effect.span(timing, start, next, &events[first..last], &mut out));
        start = next;
    }
    assert!(
        out.is_sorted_by_key(|e| e.0),
        "frames go backwards: {out:?}"
    );
    out
}

pub(crate) fn render(
    effect: &mut impl Played,
    timing: &Timing,
    events: &[(u64, Ump)],
    end: u64,
) -> Out {
    render_in(effect, timing, events, end, BLOCK)
}

/// The key of a Note On, or of a Note Off.
pub(crate) fn note_of(packet: Ump) -> Option<(bool, u8)> {
    let message: Message = packet.decode().ok()?;
    if let Some((_, note)) = message.ended_note() {
        return Some((false, note.get()));
    }
    message.started_note().map(|(_, note)| (true, note.get()))
}

/// The frames and keys of the Note Ons.
pub(crate) fn ons(out: &Out) -> Vec<(u64, u8)> {
    out.iter()
        .filter_map(|&(at, p)| note_of(p).and_then(|(on, key)| on.then_some((at, key))))
        .collect()
}

/// The frames and keys of the Note Offs.
pub(crate) fn offs(out: &Out) -> Vec<(u64, u8)> {
    out.iter()
        .filter_map(|&(at, p)| note_of(p).and_then(|(on, key)| (!on).then_some((at, key))))
        .collect()
}

/// Asserts that every Note On has exactly one Note Off after it, and there is no other.
pub(crate) fn no_stuck_note(out: &Out) {
    let mut sounding = [0i32; 128];
    for &(at, packet) in out {
        if let Some((on, key)) = note_of(packet) {
            sounding[usize::from(key)] += if on { 1 } else { -1 };
            assert!(
                sounding[usize::from(key)] >= 0,
                "a Note Off of {key} at {at} with no Note On: {out:?}"
            );
        }
    }
    assert_eq!(sounding, [0; 128], "notes stay on: {out:?}");
}
