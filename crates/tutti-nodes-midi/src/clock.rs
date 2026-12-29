//! The clock of a node that plays in time: a free setting, or a beat division under a published
//! transport.

use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_graph_transport::{SyncedTransport, TransportRateError, TransportSource};
use tutti_midi_effects::{DelayTiming, StepTiming};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_timeline::Transport;
use tutti_timeline::tutti_tempo::TempoMap;
use tutti_units::{BeatDuration, Bpm, Frame, Hz, Losses, SampleRate, Samples, Seconds};

/// How an [`Arpeggiator`](crate::Arpeggiator) or a [`NoteRepeat`](crate::NoteRepeat) counts its
/// steps. You can change the value inside while it plays.
#[derive(Clone, Debug, Controls)]
pub enum StepControl {
    /// A free node: the steps each second.
    Rate(Param<Hz>),
    /// A synced node: the beats of a step.
    Division(Param<BeatDuration>),
}

/// How far apart the echoes of a [`MidiDelay`](crate::MidiDelay) are. You can change the value
/// inside while it plays.
#[derive(Clone, Debug, Controls)]
pub enum IntervalControl {
    /// A free node: the time.
    Time(Param<Seconds>),
    /// A synced node: the beats.
    Division(Param<BeatDuration>),
}

/// A stopped transport at the graph's rate: what a node that hands an effect a transport hands it
/// while the published one counts frames at another rate, so that the effect ends what it sounds
/// and gives nothing new, as at a stop. It allocates: it is called from `prepare`.
pub(crate) fn stopped_transport(cx: &PrepareContext<'_>) -> Transport {
    // Nothing reads the tempo of a stopped transport's notes; a map has to have one.
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap_or_default());
    let config = cx.config();
    let max_block = Samples::new(config.max_block().get());
    Transport::new(tempo, Default::default(), config.sample_rate(), max_block)
}

/// The setting of a clock as a node keeps it between `prepare` calls.
#[derive(Debug)]
pub(crate) enum Source<T: FreeSetting> {
    Free(Param<T>),
    Synced(TransportSource, Param<BeatDuration>),
}

impl<T: FreeSetting> Source<T> {}

/// The clock as a processor reads it.
pub(crate) enum Clock<T: FreeSetting> {
    Free {
        setting: Param<T>,
        /// The setting last read.
        last: f64,
        sample_rate: SampleRate,
    },
    Synced {
        transport: SyncedTransport,
        /// What the effect reads while the transport is at another rate than the graph's.
        stopped: Box<Transport>,
        division: Param<BeatDuration>,
        last: f64,
    },
}

/// A free setting of a clock.
pub(crate) trait FreeSetting: tutti_param::ParamValue {
    fn number(self) -> f64;
}

impl FreeSetting for Hz {
    fn number(self) -> f64 {
        self.get()
    }
}

impl FreeSetting for Seconds {
    fn number(self) -> f64 {
        self.get()
    }
}

impl<T: FreeSetting> Clock<T> {
    /// The reader of `source`, built on the control side.
    pub(crate) fn new(
        source: &Source<T>,
        transport_losses: &SharedCounterWriter<Losses>,
        cx: &mut PrepareContext<'_>,
    ) -> Result<Self, TransportRateError> {
        let sample_rate = cx.config().sample_rate();
        Ok(match source {
            Source::Free(setting) => Self::Free {
                last: setting.load().number(),
                setting: setting.clone(),
                sample_rate,
            },
            Source::Synced(transport, division) => Self::Synced {
                transport: SyncedTransport::new(transport, transport_losses.clone(), cx)?,
                stopped: Box::new(stopped_transport(cx)),
                last: division.load().get(),
                division: division.clone(),
            },
        })
    }

    /// Whether a skipped node has to be called for the block of `frames` frames at `first`: the
    /// setting was written or the transport changed.
    pub(crate) fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        match self {
            Self::Free { setting, last, .. } => setting.load().number().to_bits() != last.to_bits(),
            Self::Synced {
                transport,
                division,
                last,
                ..
            } => {
                transport.wakes(first, frames) || division.load().get().to_bits() != last.to_bits()
            }
        }
    }
}

impl Clock<Hz> {
    /// Calls `with` with the step timing to render `block` by, which [`step_spans`] cuts.
    pub(crate) fn steps<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(StepTiming<'_>) -> R,
    ) -> R {
        match self {
            Self::Free {
                setting,
                last,
                sample_rate,
            } => {
                let rate = setting.load();
                *last = rate.get();
                with(StepTiming::Free {
                    rate,
                    sample_rate: *sample_rate,
                })
            }
            Self::Synced {
                transport,
                stopped,
                division,
                last,
            } => {
                let division = division.load();
                *last = division.get();
                transport.read(block, |transport| {
                    with(StepTiming::Synced {
                        transport: transport.unwrap_or(stopped),
                        division,
                    })
                })
            }
        }
    }
}

impl Clock<Seconds> {
    /// Calls `with` with the delay timing to render `block` by, which [`delay_spans`] cuts.
    pub(crate) fn delay<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(DelayTiming<'_>) -> R,
    ) -> R {
        match self {
            Self::Free {
                setting,
                last,
                sample_rate,
            } => {
                let interval = setting.load();
                *last = interval.get();
                with(DelayTiming::Free {
                    interval,
                    sample_rate: *sample_rate,
                })
            }
            Self::Synced {
                transport,
                stopped,
                division,
                last,
            } => {
                let interval = division.load();
                *last = interval.get();
                transport.read(block, |transport| {
                    with(DelayTiming::Synced {
                        transport: transport.unwrap_or(stopped),
                        interval,
                    })
                })
            }
        }
    }
}

/// The frames of `block` cut where the transport of `timing` changes, each piece with the timing in
/// force over it.
pub(crate) fn step_spans(
    timing: StepTiming<'_>,
    block: Range<Frame>,
) -> impl Iterator<Item = (Range<Frame>, StepTiming<'_>)> {
    let (free, synced) = match timing {
        StepTiming::Synced {
            transport,
            division,
        } => {
            let synced = move |transport| StepTiming::Synced {
                transport,
                division,
            };
            let spans = transport.spans(block);
            (
                None,
                Some(spans.map(move |(span, now)| (span, synced(now)))),
            )
        }
        free => (Some((block, free)), None),
    };
    free.into_iter().chain(synced.into_iter().flatten())
}

/// As [`step_spans`], for the timing of a delay.
pub(crate) fn delay_spans(
    timing: DelayTiming<'_>,
    block: Range<Frame>,
) -> impl Iterator<Item = (Range<Frame>, DelayTiming<'_>)> {
    let (free, synced) = match timing {
        DelayTiming::Synced {
            transport,
            interval,
        } => {
            let synced = move |transport| DelayTiming::Synced {
                transport,
                interval,
            };
            let spans = transport.spans(block);
            (
                None,
                Some(spans.map(move |(span, now)| (span, synced(now)))),
            )
        }
        free => (Some((block, free)), None),
    };
    free.into_iter().chain(synced.into_iter().flatten())
}
