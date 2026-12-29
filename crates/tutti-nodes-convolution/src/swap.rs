//! The live swap of a response: the handle that sets one, the node's slot and the processor's
//! runner, which lends it once per block and says when it has been applied.

use crate::ResponseError;
use crate::response::Response;
use crate::response::sealed::Limits;
use arc_lend::{Publisher, Reader};
#[cfg(loom)]
use loom::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicU8, Ordering},
};
use std::fmt;
use std::sync::Arc;
#[cfg(not(loom))]
use std::sync::{
    MutexGuard,
    atomic::{AtomicU8, Ordering},
};
use tutti_buffers::{Block, ChannelCount};
use tutti_dsp_fir::{ConvolveError, ResponseRefused};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    PrepareContext, PrepareError, Running, RunningReader, RunningWriter, running_gauge,
};
#[cfg(not(loom))]
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_units::{Db, Frame, Latency, Samples, Seconds, Tail};

/// How a node takes new responses. It is fixed when the node is made.
///
/// The default takes responses no longer than the first one, and crossfades over 50 ms.
///
/// # Examples
///
/// Leaving room for a response of two seconds, and changing over half a second:
///
/// ```
/// use tutti_nodes_convolution::SwapSettings;
/// use tutti_units::{Samples, Seconds};
///
/// let mut swap = SwapSettings::default();
/// assert_eq!(swap.fade, Seconds::new(0.05));
/// swap.longest = Samples::new(96_000);
/// swap.fade = Seconds::new(0.5);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SwapSettings {
    /// The length of the longest response that can be set later.
    ///
    /// The node keeps that much of its past input, rounded up to whole pieces. A value under the
    /// first response's length means that length.
    pub longest: Samples,
    /// The length of the linear crossfade to a new response. Zero switches at once.
    pub fade: Seconds,
}

impl Default for SwapSettings {
    fn default() -> Self {
        Self {
            longest: Samples::ZERO,
            fade: Seconds::new(0.05),
        }
    }
}

/// A response and the generation it was set under.
struct NumberedResponse<R> {
    response: Arc<R>,
    generation: Generation,
}

impl<R> Clone for NumberedResponse<R> {
    fn clone(&self) -> Self {
        Self {
            response: Arc::clone(&self.response),
            generation: self.generation,
        }
    }
}

/// The states of an [`OfferedResponse`]: it leaves the first one once.
const OFFER_OPEN: u8 = 0;
const OFFER_TAKEN: u8 = 1;
const OFFER_WITHDRAWN: u8 = 2;

/// A response the processor may move to. Either the processor takes it or the handle withdraws
/// it for a newer one, whichever comes first, so the handle knows which responses the processor
/// can still read.
struct OfferedResponse<R> {
    numbered: NumberedResponse<R>,
    state: AtomicU8,
}

impl<R> OfferedResponse<R> {
    fn new(numbered: NumberedResponse<R>) -> Self {
        Self {
            numbered,
            state: AtomicU8::new(OFFER_OPEN),
        }
    }

    /// Whether the offer is the processor's, taken now or before.
    fn take_offer(&self) -> bool {
        self.set_offer_state(OFFER_TAKEN)
    }

    /// Whether the offer is withdrawn: the processor has not taken it and never will.
    fn withdraw_offer(&self) -> bool {
        self.set_offer_state(OFFER_WITHDRAWN)
    }

    /// The state alone is shared by it; the response reached both sides with the publication.
    fn set_offer_state(&self, to: u8) -> bool {
        match self
            .state
            .compare_exchange(OFFER_OPEN, to, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(found) => found == to,
        }
    }
}

/// Every response the processor can read in a block, published as one value, so the processor
/// keeps none.
///
/// The processor is on `current`, or on `next` once it has taken it.
struct PublishedResponses<R> {
    /// The response a fade to `current` goes from, while one may be under way.
    outgoing: Option<Arc<R>>,
    current: NumberedResponse<R>,
    next: Option<OfferedResponse<R>>,
}

impl<R> PublishedResponses<R> {
    /// The response set last.
    fn newest_response(&self) -> &NumberedResponse<R> {
        self.next
            .as_ref()
            .map_or(&self.current, |offer| &offer.numbered)
    }

    /// What a runner on the response of generation `on` reads: the response it is on, and the one
    /// a fade to it goes from (the same one where no fade can be under way).
    fn fade_ends(&self, on: Generation) -> (&R, &R) {
        match &self.next {
            Some(offer) if offer.numbered.generation == on => {
                (&offer.numbered.response, &self.current.response)
            }
            _ => {
                let current = &self.current.response;
                (current, self.outgoing.as_ref().unwrap_or(current))
            }
        }
    }
}

/// A response the node cannot take, given back to you.
///
/// Its sample rate, width, piece size, head or latency differs from the node's, or it needs more
/// pieces than the node has room for (see [`SwapSettings::longest`]).
#[derive(Debug, thiserror::Error)]
#[error("the node does not take the response: {reason}")]
pub struct RefusedResponse<R: fmt::Debug> {
    /// The response you passed in.
    pub response: R,
    /// What differs.
    pub reason: ResponseRefused,
}

/// Replaces a node's response while the node plays. Clones replace the same one, from any thread.
///
/// The node takes a new response at its next block and crossfades to it over
/// [`SwapSettings::fade`]. It counts as *applied* when the fade has ended.
///
/// # Examples
///
/// A response the node can take, and one it cannot:
///
/// ```
/// use tutti_buffers::{ChannelMap, Planes};
/// use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, SwapSettings};
/// use tutti_units::SampleRate;
///
/// let response = |taps: &[f32]| {
///     ImpulseResponse::new(&Planes::mono(taps), SampleRate::HZ_48000, Partitioning::default())
/// };
/// let (_node, controls) =
///     Convolver::<f32>::new(ChannelMap::MONO, response(&[1.0, 0.5])?, SwapSettings::default())?;
///
/// let set = controls.response.set(response(&[0.5])?)?;
/// assert!(!controls.response.running().generation.has_reached(set)); // no node has played it yet
///
/// // Taps made at another sample rate are refused, and given back.
/// let other = ImpulseResponse::new(
///     &Planes::mono(&[1.0f32]),
///     SampleRate::HZ_44100,
///     Partitioning::default(),
/// )?;
/// let refused = controls.response.set(other);
/// assert!(refused.is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # The newest response wins
///
/// A response set during a fade waits for the fade to end. Another set meanwhile replaces it, and
/// the node never plays the first. So a slider may set a response at each step, and the node
/// follows as fast as its fades allow.
///
/// Once the old response has rung out, the new one is taken at once, with no fade.
///
/// # Freeing old responses
///
/// The handle frees old responses, never the audio thread. It does so at the next
/// [`set`](Self::set), and at the first [`running`](Self::running) that finds the last one reached.
///
/// Between those it keeps at most three: the two of a fade and the one waiting. A block running at
/// the same time may keep one more, until the next such call or `Graph::reclaim` of `tutti-graph`.
pub struct ResponseHandle<R: Response> {
    publisher: Publisher<PublishedResponses<R>>,
    applied: Gauge<Generation>,
    slot_running: Arc<Mutex<SlotRunning>>,
    /// The generation of the response set last. It is locked while a response is published, which
    /// builds on the one published before. The audio thread never takes the lock.
    last_set_number: Arc<Mutex<Generation>>,
    limits: Limits,
}

impl<R: Response> Clone for ResponseHandle<R> {
    fn clone(&self) -> Self {
        Self {
            publisher: self.publisher.clone(),
            applied: self.applied.clone(),
            slot_running: Arc::clone(&self.slot_running),
            last_set_number: Arc::clone(&self.last_set_number),
            limits: self.limits,
        }
    }
}

impl<R: Response> fmt::Debug for ResponseHandle<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let issued = *self.lock_last_set_number();
        f.debug_struct("ResponseHandle")
            .field("issued", &issued)
            .field("applied", &self.applied.get())
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseHandle<R> {
    fn lock_last_set_number(&self) -> MutexGuard<'_, Generation> {
        let issued = self.last_set_number.lock();
        // Loom has a lock of its own, which can be poisoned like std's.
        #[cfg(loom)]
        let issued = issued.unwrap_or_else(std::sync::PoisonError::into_inner);
        issued
    }

    /// Sets the response the node is to move to, and returns its [`Generation`].
    ///
    /// A *generation* is a number for one `set`, to compare with [`running`](Self::running). It
    /// wakes a resting node. This allocates, so call it off the audio thread. See
    /// [`ResponseHandle`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`RefusedResponse`], which holds your response, if the node cannot take it. The node
    /// keeps what it has.
    pub fn set(&self, response: R) -> Result<Generation, RefusedResponse<R>> {
        if let Err(reason) = response.check(&self.limits) {
            return Err(RefusedResponse { response, reason });
        }
        let mut issued = self.lock_last_set_number();
        let generation = Generation::new(issued.get().wrapping_add(1));
        let published = self.publisher.current();
        let (outgoing, current) = match &published.next {
            Some(offer) if !offer.withdraw_offer() => {
                (Some(&published.current.response), &offer.numbered)
            }
            _ => (published.outgoing.as_ref(), &published.current),
        };
        // The processor moves on from `current` through the offer published here and no other. So
        // once it has applied `current` it is at rest there, and no fade reads the one before.
        let is_current_applied = self.applied.get().has_reached(current.generation);
        self.publisher.publish(PublishedResponses {
            outgoing: outgoing.filter(|_| !is_current_applied).cloned(),
            current: current.clone(),
            next: Some(OfferedResponse::new(NumberedResponse {
                response: Arc::new(response),
                generation,
            })),
        });
        *issued = generation;
        Ok(generation)
    }

    /// Returns the response the node plays, and since which frame.
    ///
    /// A response is heard alone once [`running().generation`](Running::generation)
    /// [has reached](Generation::has_reached) what its [`set`](Self::set) returned: its fade has
    /// ended. [`since`](Running::since) is the first frame of the first block that ended so: no
    /// response is reached before a block has been rendered. One replaced by a newer set counts
    /// as reached with the newer one.
    ///
    /// This may free old responses, so call it off the audio thread. The
    /// [crate page](crate#examples) has an example with a node that plays.
    #[must_use]
    pub fn running(&self) -> Running {
        // Held until the release is published, so that no `set` comes between.
        let issued = self.lock_last_set_number();
        if self.applied.get().has_reached(*issued) {
            self.release_earlier_responses();
        }
        let record = self.slot_running.lock();
        // Loom has a lock of its own, which can be poisoned like std's.
        #[cfg(loom)]
        let record = record.unwrap_or_else(std::sync::PoisonError::into_inner);
        record.latest_running()
    }

    /// Publishes the response in force alone, under its generation, so that the cell stops keeping
    /// the ones before. The caller has the lock and has seen it applied: no fade reads another any
    /// more. The generation is the same, so no processor wakes for it.
    fn release_earlier_responses(&self) {
        let published = self.publisher.current();
        if published.outgoing.is_none() && published.next.is_none() {
            return;
        }
        self.publisher.publish(PublishedResponses {
            outgoing: None,
            current: published.newest_response().clone(),
            next: None,
        });
    }

    /// Returns the response set last, applied or not.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, Planes};
    /// use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, SwapSettings};
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let taps = [1.0f32, 0.5];
    /// let response = ImpulseResponse::new(
    ///     &Planes::mono(&taps),
    ///     SampleRate::HZ_48000,
    ///     Partitioning::default(),
    /// )?;
    /// let settings = SwapSettings::default();
    /// let (_node, controls) = Convolver::<f32>::new(ChannelMap::MONO, response, settings)?;
    /// assert_eq!(controls.response.current().len(), Samples::new(2));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn current(&self) -> Arc<R> {
        Arc::clone(&self.publisher.current().newest_response().response)
    }
}

/// The place in a node of your own where its response comes in.
///
/// [`Convolver`](crate::Convolver) is built on it. A node keeps the slot, and each time the graph
/// prepares it, [`prepare`](Self::prepare) makes the [`ResponseRunner`] its audio thread uses.
///
/// # Examples
///
/// A whole node that convolves a mono signal, run on one click:
///
/// ```
/// use tutti_buffers::{Block, ChannelCount, ChannelMap, Planes};
/// use tutti_graph_node::{
///     AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
/// };
/// use tutti_nodes_convolution::{
///     ImpulseResponse, Partitioning, ResponseRunner, ResponseSlot, SwapSettings,
/// };
/// use tutti_units::{Frame, SampleRate, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
///
/// struct Cabinet(ResponseSlot<ImpulseResponse<f32>>);
///
/// impl Node<f32> for Cabinet {
///     fn prepare(
///         &mut self,
///         cx: &mut PrepareContext<'_>,
///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
///         let runner = self.0.prepare(cx)?;
///         let mut ports = Declaration::new();
///         let signal = ports.audio_input(ChannelMap::MONO);
///         let out = ports.audio_output(ChannelMap::MONO);
///         Ok((ports, Box::new(Playing { runner, signal, out })))
///     }
/// }
///
/// struct Playing {
///     runner: ResponseRunner<ImpulseResponse<f32>>,
///     signal: AudioInput,
///     out: AudioOutput,
/// }
///
/// impl Processor<f32> for Playing {
///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
///         let first = io.output_frame();
///         let (inputs, mut outputs) = io.audio();
///         let input = inputs.get(self.signal);
///         let mut output = outputs.get_mut(self.out);
///         // Once a block. This node is never skipped, so no frames were missed.
///         self.runner.process_block(first, Samples::ZERO, |lent| {
///             if let Ok(mut block) = Block::new(input, output.reborrow()) {
///                 // The widths match the response, so this cannot be refused here.
///                 let _ = lent.process(&mut block);
///             }
///         });
///     }
///
///     fn wakes(&mut self, _: Frame, _: Samples) -> bool {
///         self.runner.wakes()
///     }
/// }
///
/// let taps = [1.0f32, 0.5];
/// let response = ImpulseResponse::new(
///     &Planes::mono(&taps),
///     SampleRate::HZ_48000,
///     Partitioning::default(),
/// )?;
/// let (slot, _handle) = ResponseSlot::new(ChannelCount::MONO, response, SwapSettings::default())?;
/// assert!(slot.latency().is_zero());
///
/// let mut node = Cabinet(slot);
/// let mut rig = NodeRig::prepare(&mut node, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
/// assert!((rig.audio_output(out).plane(0)[1] - 0.5).abs() < 1e-5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ResponseSlot<R: Response> {
    publisher: Publisher<PublishedResponses<R>>,
    applied: Gauge<Generation>,
    slot_running: Arc<Mutex<SlotRunning>>,
    limits: Limits,
    swap: SwapSettings,
}

impl<R: Response> fmt::Debug for ResponseSlot<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseSlot")
            .field("swap", &self.swap)
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseSlot<R> {
    /// Creates the slot of a node with `width` input channels, playing `response`, and the handle
    /// that replaces it.
    ///
    /// This allocates. See [`ResponseSlot`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Refused`] if the response does not fit a node of that width.
    pub fn new(
        width: ChannelCount,
        response: R,
        swap: SwapSettings,
    ) -> Result<(Self, ResponseHandle<R>), ResponseError> {
        // The shape is the dsp's to say, for a runner of the response's own rate; `prepare`
        // makes the one that runs, at the graph's.
        let (_, shape) = response.runner(width, response.sample_rate(), swap.longest)?;
        let limits = Limits {
            shape,
            width,
            latency: response.declared_latency(),
        };
        let publisher = Publisher::new(PublishedResponses {
            outgoing: None,
            current: NumberedResponse {
                response: Arc::new(response),
                generation: Generation::new(0),
            },
            next: None,
        });
        // Each processor reopens the writer.
        let (_, applied) = gauge(Generation::new(0));
        let record = Arc::new(Mutex::new(SlotRunning::default()));
        let handle = ResponseHandle {
            publisher: publisher.clone(),
            applied: applied.clone(),
            slot_running: Arc::clone(&record),
            last_set_number: Arc::new(Mutex::new(Generation::new(0))),
            limits,
        };
        let slot = Self {
            publisher,
            applied,
            slot_running: record,
            limits,
            swap,
        };
        Ok((slot, handle))
    }

    /// Returns the latency of every response the node takes.
    #[must_use]
    pub fn latency(&self) -> Latency {
        self.limits.latency
    }

    fn lock_slot_running(&self) -> MutexGuard<'_, SlotRunning> {
        let record = self.slot_running.lock();
        // Loom has a lock of its own, which can be poisoned like std's.
        #[cfg(loom)]
        let record = record.unwrap_or_else(std::sync::PoisonError::into_inner);
        record
    }

    /// Creates a runner for the response set last, for a new processor.
    ///
    /// Call it from [`Node::prepare`](tutti_graph_node::Node::prepare). The runner is registered
    /// with `cx`, so that `Graph::reclaim` of `tutti-graph` frees old responses. This allocates.
    /// See [`ResponseSlot`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`PrepareError`] if the graph runs at another rate than the response
    /// ([`ResponseRefused::Rate`]), or if the runner of an earlier prepare is still alive.
    pub fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<ResponseRunner<R>, PrepareError> {
        let config = cx.config();
        // First, so that no other processor is on a response while this one takes the newest.
        let mut applied = self.applied.reopen().ok_or_else(|| {
            PrepareError::failed("a convolver has one processor at a time, and one is still alive")
        })?;
        let mut reader = cx.reader(&self.publisher);
        let loan = reader.lend();
        // An offer withdrawn here is replaced by a newer one, which the first block then takes.
        let start_response = match &loan.next {
            Some(offer) if offer.take_offer() => &offer.numbered,
            _ => &loan.current,
        };
        let (state, _) = start_response
            .response
            .runner(self.limits.width, config.sample_rate(), self.swap.longest)
            .map_err(PrepareError::failed)?;
        let response_number = start_response.generation;
        drop(loan);
        let running_writer = self.lock_slot_running().new_running_writer();
        applied.set(response_number);
        Ok(ResponseRunner {
            reader,
            applied,
            running: running_writer,
            state,
            response_number,
            fade: self.swap.fade.to_samples(config.sample_rate()),
            silent_input_frames: usize::MAX,
        })
    }
}

/// What the processors of one slot run: the reading of the present one, and the latest of those
/// before.
#[derive(Debug)]
struct SlotRunning {
    earlier_running: Running,
    live_reader: Option<RunningReader>,
}

impl Default for SlotRunning {
    fn default() -> Self {
        Self {
            earlier_running: Running {
                generation: Generation::new(0),
                since: Frame::ZERO,
            },
            live_reader: None,
        }
    }
}

impl SlotRunning {
    fn latest_running(&self) -> Running {
        let live = self.live_reader.as_ref().map(RunningReader::get);
        // One that has set nothing yet reads as the response numbered 0, which is never later.
        match live {
            Some(live) if live.generation != self.earlier_running.generation => {
                if live.generation.has_reached(self.earlier_running.generation) {
                    live
                } else {
                    self.earlier_running
                }
            }
            Some(live) if live.since < self.earlier_running.since => live,
            _ => self.earlier_running,
        }
    }

    /// Returns the writer by which a new processor says what it runs.
    fn new_running_writer(&mut self) -> RunningWriter {
        self.earlier_running = self.latest_running();
        let (writer, reader) = running_gauge();
        self.live_reader = Some(reader);
        writer
    }
}

/// The audio thread's side of a response: it plays the response and takes new ones.
///
/// Call [`process_block`](Self::process_block) once for each block, and [`wakes`](Self::wakes) from
/// [`Processor::wakes`](tutti_graph_node::Processor::wakes). Neither allocates, locks or frees. See
/// [`ResponseSlot`] for an example.
pub struct ResponseRunner<R: Response> {
    reader: Reader<PublishedResponses<R>>,
    applied: GaugeWriter<Generation>,
    running: RunningWriter,
    state: R::Runner,
    /// The generation of the response the runner is on, or fades to.
    response_number: Generation,
    fade: Samples,
    /// The frames of exact silence the runner has been given since its last sound, at most; all
    /// of them when it has had none since it was made or reset.
    silent_input_frames: usize,
}

impl<R: Response> fmt::Debug for ResponseRunner<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseRunner")
            .field("on", &self.response_number)
            .field("quiet", &self.silent_input_frames)
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseRunner<R> {
    /// Borrows the response for one block, calls `block` with it, and returns what `block` returns.
    ///
    /// `first` is the block's first frame of the node's output, such as `Io::output_frame`:
    /// [`ResponseHandle::running`] counts from it.
    ///
    /// First it moves on by `skipped` frames of silence, for the blocks the node was not called.
    /// Then it starts a fade to a newer response, unless a fade is under way. See [`ResponseSlot`]
    /// for an example.
    pub fn process_block<T>(
        &mut self,
        first: Frame,
        skipped: Samples,
        block: impl FnOnce(&mut BorrowedRunner<'_, R>) -> T,
    ) -> T {
        let loan = self.reader.lend();
        let published: &PublishedResponses<R> = &loan;
        let (mut current, mut outgoing) = published.fade_ends(self.response_number);
        if !skipped.is_zero() {
            // The responses are the ones the runner is on, so it takes them.
            let moved = current.advance(&mut self.state, outgoing, skipped);
            debug_assert!(moved.is_ok());
            self.silent_input_frames = self.silent_input_frames.saturating_add(skipped.get());
        }
        if let Some(offer) = &published.next
            && offer.numbered.generation != self.response_number
        {
            // Once the response the runner is on has rung out, what is left of the sound before is
            // under the idle floor: the new one starts from silence, with no fade. That is what a
            // node that rested and cleared its state does, and one that was called through the
            // silence does the same.
            let rung_out = ring_out(&self.state, current, outgoing, Idle::FLOOR)
                .samples()
                .map_or(self.silent_input_frames == usize::MAX, |tail| {
                    self.silent_input_frames >= tail.get().max(1)
                });
            // A fade carries two responses, so the next one starts when it has ended.
            if (rung_out || !R::is_fading(&self.state)) && offer.take_offer() {
                let frames = if rung_out {
                    R::reset(&mut self.state);
                    Samples::ZERO
                } else {
                    self.fade
                };
                self.response_number = offer.numbered.generation;
                (current, outgoing) = published.fade_ends(self.response_number);
                // The handle checked the response, and no fade is under way: nothing else refuses.
                let taken = current.fade_to(&mut self.state, frames);
                debug_assert!(taken.is_ok());
            }
        }
        let out = block(&mut BorrowedRunner {
            current,
            outgoing,
            state: &mut self.state,
            quiet: &mut self.silent_input_frames,
        });
        if !R::is_fading(&self.state) {
            // Before the gauge, so that who sees it applied sees since when too.
            self.running.set(self.response_number, first);
            self.applied.set(self.response_number);
        }
        out
    }

    /// Returns `true` if a response was set that the runner has not yet moved to.
    ///
    /// See [`ResponseSlot`] for an example.
    pub fn wakes(&mut self) -> bool {
        self.reader.lend().newest_response().generation != self.response_number
    }

    /// Forgets all past input, and ends any fade on the new response.
    ///
    /// See [`ResponseSlot`] for where a runner lives.
    pub fn reset(&mut self) {
        R::reset(&mut self.state);
        self.silent_input_frames = usize::MAX;
    }
}

/// The ring-out to `floor` of a runner on `current`: the longer of the two while it fades from
/// `outgoing`.
fn ring_out<R: Response>(state: &R::Runner, current: &R, outgoing: &R, floor: Db) -> Tail {
    let tail = current.ring_out(floor);
    if R::is_fading(state) {
        tail.max(outgoing.ring_out(floor))
    } else {
        tail
    }
}

/// The response borrowed for one block, inside [`ResponseRunner::process_block`].
///
/// See [`ResponseSlot`] for an example.
pub struct BorrowedRunner<'a, R: Response> {
    current: &'a R,
    outgoing: &'a R,
    state: &'a mut R::Runner,
    quiet: &'a mut usize,
}

impl<R: Response> fmt::Debug for BorrowedRunner<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BorrowedRunner").finish_non_exhaustive()
    }
}

impl<R: Response> BorrowedRunner<'_, R> {
    /// Convolves the next frames. It may be called several times for one block.
    ///
    /// See [`ResponseSlot`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ConvolveError`] if the block's channels are not those of the response.
    pub fn process(&mut self, block: &mut Block<'_, R::Float>) -> Result<(), ConvolveError> {
        let (input, _) = block.split();
        // The last frame with sound on any channel.
        let sound = (0..input.channels().count())
            .filter_map(|c| {
                input
                    .plane(c)
                    .iter()
                    .rposition(|&x| Into::<f64>::into(x) != 0.0)
            })
            .max();
        *self.quiet = match sound {
            Some(last) => input.frames().get() - 1 - last,
            None => self.quiet.saturating_add(input.frames().get()),
        };
        self.current.process(self.state, self.outgoing, block)
    }

    /// Returns how long the response rings, to `floor`; during a fade, the longer of the two.
    ///
    /// See [`ImpulseResponse::tail`](crate::ImpulseResponse::tail) for an example of a tail.
    #[must_use]
    pub fn tail(&self, floor: Db) -> Tail {
        ring_out(self.state, self.current, self.outgoing, floor)
    }

    /// Returns `true` while a crossfade is under way.
    #[must_use]
    pub fn is_fading(&self) -> bool {
        R::is_fading(self.state)
    }

    /// Forgets all past input, as [`ResponseRunner::reset`] does.
    pub fn reset(&mut self) {
        R::reset(self.state);
        *self.quiet = usize::MAX;
    }
}
