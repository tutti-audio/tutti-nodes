//! Constructed songs a synced node is tested under, each with the place a one-beat cycle has at
//! every frame, worked out from the tempo and the meter.

use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_tempo::TempoMap;
use tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// A transport at 48 kHz and what a cycle of one beat of its grid reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Song {
    /// 130 BPM from beat 0 on frame 0: 288 000 / 13 frames a beat, so lines fall between frames.
    Lines,
    /// 120 BPM with a loop from beat 0.25 to beat 1.5, which wraps on frame 36 000 and each 30 000
    /// frames after.
    Loop,
    /// 120 BPM in 4/4, 7/8 from beat 4 and 4/4 again from beat 7.5, off the grid of the beat.
    Meter,
    /// Stopped on beat 2.25.
    Stopped,
}

impl Song {
    /// Every song.
    pub const ALL: [Self; 4] = [Self::Lines, Self::Loop, Self::Meter, Self::Stopped];

    /// The song's transport, playing from frame 0 where it plays.
    ///
    /// # Panics
    ///
    /// Never: every value here is in range.
    #[must_use]
    pub fn transport(self) -> Transport {
        let tempo = if self == Self::Lines { 130.0 } else { 120.0 };
        let meter = if self == Self::Meter {
            let time = |a, b| TimeSignature::from_numbers(a, b).expect("a time signature");
            MeterMap::new([
                MeterChange::new(Beat::ZERO, time(4, 4)),
                MeterChange::new(Beat::new(4.0), time(7, 8)),
                MeterChange::new(Beat::new(7.5), time(4, 4)),
            ])
            .expect("changes in order")
        } else {
            MeterMap::default()
        };
        let transport = Transport::new(
            TempoMap::constant(Bpm::new(tempo).expect("a tempo")),
            meter,
            SampleRate::HZ_48000,
            Samples::new(4096),
        );
        if self == Self::Stopped {
            return stopped_on(2.25);
        }
        let region = (self == Self::Loop)
            .then(|| LoopRegion::new(Beat::new(0.25), Beat::new(1.5)).expect("a region"));
        transport
            .with_loop(region)
            .expect("a loop longer than a block")
            .with_playback(Playback::Playing {
                since: Frame::ZERO,
                from: Beat::ZERO,
                recording: false,
            })
            .expect("a finite beat")
    }

    /// The frames to render to pass the song's points.
    #[must_use]
    pub const fn frames(self) -> usize {
        match self {
            Self::Lines | Self::Loop => 96_000,
            Self::Meter => 216_000,
            Self::Stopped => 4_800,
        }
    }

    /// The place in its cycle of one beat at `frame`, in `0.0..1.0`, and exactly 0 on the frames
    /// of [`line_frames`](Self::line_frames).
    #[must_use]
    pub fn phase(self, frame: u64) -> f64 {
        let beats = |frame: u64| frame as f64 / 24_000.0;
        match self {
            Self::Lines => {
                // 13 beats are 288 000 frames, and a line is reached on the frame at or past it.
                let past = frame * 13 % 288_000;
                if past < 13 {
                    0.0
                } else {
                    past as f64 / 288_000.0
                }
            }
            Self::Loop => {
                let beat = match frame.checked_sub(36_000) {
                    None => beats(frame),
                    Some(after) => 0.25 + beats(after % 30_000),
                };
                beat.fract()
            }
            Self::Meter => {
                let beat = beats(frame);
                let origin = if beat >= 7.5 { 7.5 } else { 0.0 };
                (beat - origin).fract()
            }
            Self::Stopped => 0.25,
        }
    }

    /// Whether the song's position jumped within the `frames` frames up to and at `frame`: a loop
    /// wrapped, or a meter change moved the grid.
    #[must_use]
    pub const fn jumped_within(self, frame: u64, frames: u64) -> bool {
        match self {
            Self::Loop => match frame.checked_sub(36_000) {
                None => false,
                Some(after) => after % 30_000 < frames,
            },
            Self::Meter => frame >= 180_000 && frame - 180_000 < frames,
            Self::Lines | Self::Stopped => false,
        }
    }

    /// The frames a line of the grid of one beat falls on.
    #[must_use]
    pub const fn line_frames(self) -> &'static [u64] {
        match self {
            Self::Lines => &[0, 22_154, 44_308, 66_462, 88_616],
            Self::Loop => &[0, 24_000, 54_000, 84_000],
            Self::Meter => &[0, 24_000, 96_000, 120_000, 168_000, 180_000, 204_000],
            Self::Stopped => &[],
        }
    }
}

/// A 120 BPM transport at 48 kHz stopped on `beat`.
///
/// # Panics
///
/// When `beat` is not finite.
#[must_use]
pub fn stopped_on(beat: f64) -> Transport {
    Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        MeterMap::default(),
        SampleRate::HZ_48000,
        Samples::new(4096),
    )
    .with_playback(Playback::Stopped {
        beat: Beat::new(beat),
    })
    .expect("a finite beat")
}
