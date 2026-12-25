//! [`SfzNode`], the instrument, and [`SfzHandle`], what the app keeps of it.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use arc_lend::Publisher;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::SamplePoint;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Ports, SyncedTransport};
use tutti_rt_metrics::{Gauge, SharedCounter, gauge};
use tutti_timeline::Transport;
use tutti_ump::Group;
use tutti_units::Losses;
use tutti_universal_sysex::DeviceId;

use crate::load::LoadedSfz;
use crate::processor::{Parts, SfzProcessor};

/// What an [`SfzNode`] is built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SfzConfig {
    /// How many voices sound at once, 64 unless said otherwise. A voice is one region sounding
    /// one note, so one note can take several.
    pub voices: NonZeroUsize,
    /// The Group whose messages the node reads.
    pub group: Group,
    /// The Device ID the node answers to: it reads the Universal System Exclusive messages sent
    /// to this ID or to all devices, of which General MIDI System On and Off reset it.
    pub device: DeviceId,
    /// What the random numbers of the file (`lorand`, `amp_random` and the like) follow from.
    pub seed: u64,
}

impl Default for SfzConfig {
    fn default() -> Self {
        Self {
            voices: const { NonZeroUsize::new(64).unwrap() },
            group: Group::MIN,
            device: DeviceId::DEFAULT,
            seed: 0,
        }
    }
}

/// An SFZ instrument: notes in, stereo out.
///
/// What a message starts, releases and turns off is [`tutti_sfz::Selector`]'s, and each voice is
/// a [`tutti_sfz::Voice`]; their readings of the format are theirs.
///
/// # Ports
///
/// 1. event input: the MIDI packets;
/// 2. audio output 0: stereo.
///
/// # Events
///
/// Each event acts from its own frame. The node reads all 16 channels of its Group, since
/// `lochan` and `hichan` choose by channel, in MIDI 1.0 or 2.0: Note On and Off, Control Change,
/// Program Change, Pitch Bend, Channel and Polyphonic Pressure. A channel starts with the
/// controllers the file sets (`set_ccN`, and CC 7, 10 and 11 where it sets none) and each
/// Control Change is that controller's value: the node pairs no MSB with an LSB, and reads no
/// Registered or Assignable Controller. A Pitch Bend reaches as far as the region's `bend_up`
/// and `bend_down`.
///
/// - All Sound Off cuts the channel's voices with a fade of [`CUT_FADE`](crate::CUT_FADE)
///   frames.
/// - All Notes Off, and the messages that also function as it, are a Note Off for each key that
///   is down on the channel, so a pedal still keeps a note.
/// - Reset All Controllers sets what RP-015 lists.
/// - System Reset and General MIDI System On and Off cut every voice with the fade, forget
///   keys, pedals, switches and counters, and give the channels the file's controllers again.
/// - Active Sensing: more than 330 ms with no message of the Group then releases every key and
///   lets the pedals up.
///
/// # Voices
///
/// A message starts at most [`SfzConfig::voices`] regions; the rest are counted
/// ([`SfzHandle::unvoiced`]) and are as if the file did not have them, so they turn nothing off
/// and count against no limit.
///
/// The file's `polyphony`, `note_polyphony` and `note_selfmask` choose the voices that give way
/// to a new one, or keep it from starting ([`tutti_sfz::Bank::admit`]). The voices of one
/// message count against each other; one not yet started counts as at full level.
///
/// A voice turned off (by a limit, `off_by` or `stop_loccN`) fades as its region says and no
/// longer counts against the voices; 16 more are made for those. A new voice that finds the
/// node's voices all sounding takes one of an earlier message: a released one before one that
/// is not, then the quietest, then the oldest. That voice is cut with a fade of
/// [`CUT_FADE`](crate::CUT_FADE) frames and counted ([`SfzHandle::stolen`]), as is one of the
/// fading voices cut short when all 16 more are busy.
///
/// # Time
///
/// Times between messages (`rt_decay`, `lotimer`, `hitimer`, the Active Sensing timeout) are
/// read off the graph's output frames. A committed latency change that moves the node's output
/// frame moves them by as much.
///
/// # The song
///
/// With [`with_transport`](Self::with_transport) the file's tempo opcodes (`lobpm`,
/// `delay_beats`, `sync_beats` and the like) read the transport at the frame of the note.
/// Without one there is no tempo.
///
/// # Idle
///
/// The latency is none and the tail has no stated end. The node reports idle when no voice
/// sounds and no fade is to come.
pub struct SfzNode<F> {
    loaded: Arc<LoadedSfz<F>>,
    config: SfzConfig,
    transport: Option<Publisher<Transport>>,
    readings: Readings,
}

/// The cells the processor writes and the handle reads.
#[derive(Debug, Clone)]
pub(crate) struct Readings {
    pub(crate) sounding: Gauge<u32>,
    pub(crate) unvoiced: SharedCounter<Losses>,
    pub(crate) stolen: SharedCounter<Losses>,
    pub(crate) overflows: SharedCounter<Losses>,
    pub(crate) other_rate: SharedCounter<Losses>,
}

impl<F> fmt::Debug for SfzNode<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfzNode")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// What the app keeps of an [`SfzNode`]: what it plays and what it has done.
pub struct SfzHandle<F> {
    loaded: Arc<LoadedSfz<F>>,
    readings: Readings,
}

impl<F> fmt::Debug for SfzHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfzHandle")
            .field("readings", &self.readings)
            .finish_non_exhaustive()
    }
}

impl<F: Float> SfzNode<F> {
    /// A node that plays `loaded`, and its handle.
    #[must_use]
    pub fn new(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> (Self, SfzHandle<F>) {
        // The processor takes the writer when it is made.
        let (_, sounding) = gauge(0_u32);
        let readings = Readings {
            sounding,
            unvoiced: SharedCounter::new(),
            stolen: SharedCounter::new(),
            overflows: SharedCounter::new(),
            other_rate: SharedCounter::new(),
        };
        let handle = SfzHandle {
            loaded: Arc::clone(&loaded),
            readings: readings.clone(),
        };
        let node = Self {
            loaded,
            config,
            transport: None,
            readings,
        };
        (node, handle)
    }

    /// The node reading the tempo and the song position of `transport`.
    #[must_use]
    pub fn with_transport(mut self, transport: &Publisher<Transport>) -> Self {
        self.transport = Some(transport.clone());
        self
    }
}

impl<F> SfzHandle<F> {
    /// The instrument the node plays.
    pub fn loaded(&self) -> &Arc<LoadedSfz<F>> {
        &self.loaded
    }

    /// The voices that sounded at the end of the node's last block, those turned off and still
    /// fading among them.
    pub fn sounding(&self) -> u32 {
        self.readings.sounding.get()
    }

    /// The regions a message would have started and no voice sounded, since the node was made.
    pub fn unvoiced(&self) -> Losses {
        self.readings.unvoiced.get()
    }

    /// The voices cut for another when the node had no voice left, since it was made.
    pub fn stolen(&self) -> Losses {
        self.readings.stolen.get()
    }

    /// The released keys that found no place to wait for their pedal and ended at once
    /// ([`tutti_sfz::Selector::overflows`]).
    pub fn overflows(&self) -> Losses {
        self.readings.overflows.get()
    }

    /// The publications of the transport at another rate than the graph's, which the node did
    /// not follow.
    pub fn other_rate(&self) -> Losses {
        self.readings.other_rate.get()
    }
}

impl<F: Float + SamplePoint<F>> Node<F> for SfzNode<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let block = cx.config().max_block().get();
        let mut ports = Ports::new();
        let events = ports.event_input();
        let output = ports.audio_output(ChannelMap::STEREO);
        let transport = self
            .transport
            .as_ref()
            .map(|transport| {
                SyncedTransport::new(transport, self.readings.other_rate.clone(), cx)
                    .map_err(|e| PrepareError::Failed(Box::new(e)))
            })
            .transpose()?;
        let processor = SfzProcessor::new(Parts {
            loaded: Arc::clone(&self.loaded),
            config: self.config,
            rate,
            block,
            events,
            output,
            transport,
            sounding: self.readings.sounding.reopen(),
            readings: self.readings.clone(),
        });
        Ok(ports.finish(processor))
    }
}
