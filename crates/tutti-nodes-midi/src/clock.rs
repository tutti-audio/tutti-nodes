//! The clock of a node that plays in time: a free setting, or a beat division under a published
//! transport.

use arc_lend::Publisher;
use tutti_graph_node::PrepareContext;
use tutti_midi_effects::{DelayTiming, StepTiming};
use tutti_nodes_control::{SyncedTransport, TransportRateError};
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_timeline::tutti_tempo::TempoMap;
use tutti_units::{BeatDuration, Bpm, Hz, Losses, SampleRate, Samples, Seconds};

/// What an [`Arpeggiator`](crate::Arpeggiator) or a [`NoteRepeat`](crate::NoteRepeat) counts its
/// steps by.
#[derive(Clone, Debug)]
pub enum StepControl {
    /// A free node: the steps a second.
    Rate(Param<Hz>),
    /// A synced node: the beats of a step.
    Division(Param<BeatDuration>),
}

/// How far apart the echoes of a [`MidiDelay`](crate::MidiDelay) are.
#[derive(Clone, Debug)]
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
    Synced(Publisher<Transport>, Param<BeatDuration>),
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
        other_rate: &SharedCounter<Losses>,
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
                transport: SyncedTransport::new(transport, other_rate.clone(), cx)?,
                stopped: Box::new(stopped_transport(cx)),
                last: division.load().get(),
                division: division.clone(),
            },
        })
    }

    /// Whether the setting or the transport was written since the last read.
    pub(crate) fn written(&mut self) -> bool {
        match self {
            Self::Free { setting, last, .. } => setting.load().number().to_bits() != last.to_bits(),
            Self::Synced {
                transport,
                division,
                last,
                ..
            } => transport.written() || division.load().get().to_bits() != last.to_bits(),
        }
    }
}

impl Clock<Hz> {
    /// Calls `with` with the step timing in force now.
    pub(crate) fn steps<R>(&mut self, with: impl FnOnce(StepTiming<'_>) -> R) -> R {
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
                transport.read(|transport| {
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
    /// Calls `with` with the delay timing in force now.
    pub(crate) fn delay<R>(&mut self, with: impl FnOnce(DelayTiming<'_>) -> R) -> R {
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
                transport.read(|transport| {
                    with(DelayTiming::Synced {
                        transport: transport.unwrap_or(stopped),
                        interval,
                    })
                })
            }
        }
    }
}
