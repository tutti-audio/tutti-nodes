//! The live swap of a response: the handle that sets one, the node's slot and the processor's
//! runner, which lends it once per block and says when it has been applied.

use crate::ResponseError;
use crate::response::Response;
use crate::response::sealed::Limits;
use arc_lend::{Publisher, Reader};
#[cfg(loom)]
use loom::sync::atomic::{AtomicU8, Ordering};
use std::fmt;
use std::sync::Arc;
#[cfg(not(loom))]
use std::sync::atomic::{AtomicU8, Ordering};
use tutti_buffers::{Block, ChannelCount};
use tutti_dsp_fir::{ConvolveError, ResponseRefused};
use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_nodes_idle::Idle;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_units::{Db, Latency, Samples, Seconds, Tail};

/// How a node takes a new response: fixed when the node is made.
///
/// The default takes responses no longer than the first and fades over 50 ms.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Swap {
    /// The frames of the longest response a set may bring: the input's history is kept this far
    /// back. Under the first response's own length it is that length.
    pub longest: Samples,
    /// The length of the linear crossfade from the outgoing response to the new one; zero moves at
    /// once.
    pub fade: Seconds,
}

impl Default for Swap {
    fn default() -> Self {
        Self {
            longest: Samples::ZERO,
            fade: Seconds::new(0.05),
        }
    }
}

/// A response and the generation it was set under.
struct Issued<R> {
    response: Arc<R>,
    generation: Generation,
}

impl<R> Clone for Issued<R> {
    fn clone(&self) -> Self {
        Self {
            response: Arc::clone(&self.response),
            generation: self.generation,
        }
    }
}

/// The states of an [`Offer`]: it leaves the first one once.
const OPEN: u8 = 0;
const TAKEN: u8 = 1;
const WITHDRAWN: u8 = 2;

/// A response the processor may move to. Either the processor takes it or the handle withdraws
/// it for a newer one, whichever comes first, so the handle knows which responses the processor
/// can still read.
struct Offer<R> {
    issued: Issued<R>,
    state: AtomicU8,
}

impl<R> Offer<R> {
    fn new(issued: Issued<R>) -> Self {
        Self {
            issued,
            state: AtomicU8::new(OPEN),
        }
    }

    /// Whether the offer is the processor's, taken now or before.
    fn take(&self) -> bool {
        self.settle(TAKEN)
    }

    /// Whether the offer is withdrawn: the processor has not taken it and never will.
    fn withdraw(&self) -> bool {
        self.settle(WITHDRAWN)
    }

    /// The state alone is shared by it; the response reached both sides with the publication.
    fn settle(&self, to: u8) -> bool {
        match self
            .state
            .compare_exchange(OPEN, to, Ordering::AcqRel, Ordering::Acquire)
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
struct Published<R> {
    /// The response a fade to `current` goes from, while one may be under way.
    outgoing: Option<Arc<R>>,
    current: Issued<R>,
    next: Option<Offer<R>>,
}

impl<R> Published<R> {
    /// The response set last.
    fn newest(&self) -> &Issued<R> {
        self.next
            .as_ref()
            .map_or(&self.current, |offer| &offer.issued)
    }

    /// What a runner on the response of generation `on` reads: the response it is on, and the one
    /// a fade to it goes from (the same one where no fade can be under way).
    fn responses(&self, on: Generation) -> (&R, &R) {
        match &self.next {
            Some(offer) if offer.issued.generation == on => {
                (&offer.issued.response, &self.current.response)
            }
            _ => {
                let current = &self.current.response;
                (current, self.outgoing.as_ref().unwrap_or(current))
            }
        }
    }
}

/// A response a node cannot take, given back: another rate, width, partition, head or latency than
/// the node's convolver has, or longer than [`Swap::longest`].
#[derive(Debug, thiserror::Error)]
#[error("the node does not take the response: {reason}")]
pub struct RefusedResponse<R: fmt::Debug> {
    /// The response.
    pub response: R,
    /// What differs.
    pub reason: ResponseRefused,
}

/// The app's side of a node's response: sets a new one while the node renders, and says when it has
/// been applied.
///
/// The processor lends the response once per block. A new one is faded to over [`Swap::fade`] and is
/// *applied* when the fade has ended. A set wakes a node that reported idle.
///
/// The newest response wins: one set while a fade is under way waits for the first block after it, and takes
/// the place of one that was waiting, which the node then never plays. So a control may set a
/// response for each of its moves, and the node follows as fast as its fades allow.
///
/// Once the response in force has rung out (its input silent for its tail to the idle floor, and
/// before the node's first sound) the new one is taken at once, with no fade and with no sound from
/// before: that is what a node that reported idle, and cleared its state, does.
///
/// The handle drops old responses, never the audio thread: at the next [`set`](Self::set), and at
/// the first [`applied`](Self::applied) that sees the last one applied, after which the handle
/// keeps that one alone. In between it keeps at most three: the two of a fade and the one waiting. A block that runs
/// meanwhile may keep one more until the next of these calls, or `Graph::reclaim` of
/// `tutti-graph`.
pub struct ResponseHandle<R: Response> {
    publisher: Publisher<Published<R>>,
    applied: Gauge<Generation>,
    issued: Generation,
    limits: Limits,
}

impl<R: Response> fmt::Debug for ResponseHandle<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseHandle")
            .field("issued", &self.issued)
            .field("applied", &self.applied.get())
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseHandle<R> {
    /// Sets the response the node is to move to, and answers the generation to compare
    /// [`applied`](Self::applied) with. A response set before that still waits for the end of a
    /// fade is dropped in favour of this one. This allocates; call it off the audio thread.
    ///
    /// # Errors
    ///
    /// [`RefusedResponse`] for a response the node cannot take, which it gives back; the node keeps
    /// what it has.
    pub fn set(&mut self, response: R) -> Result<Generation, RefusedResponse<R>> {
        if let Err(reason) = response.check(&self.limits) {
            return Err(RefusedResponse { response, reason });
        }
        let generation = Generation::new(self.issued.get().wrapping_add(1));
        let published = self.publisher.current();
        let (outgoing, current) = match &published.next {
            Some(offer) if !offer.withdraw() => (Some(&published.current.response), &offer.issued),
            _ => (published.outgoing.as_ref(), &published.current),
        };
        // The processor moves on from `current` through the offer published here and no other. So
        // once it has applied `current` it is at rest there, and no fade reads the one before.
        let at_rest = self.applied.get().has_reached(current.generation);
        self.publisher.publish(Published {
            outgoing: outgoing.filter(|_| !at_rest).cloned(),
            current: current.clone(),
            next: Some(Offer::new(Issued {
                response: Arc::new(response),
                generation,
            })),
        });
        self.issued = generation;
        Ok(generation)
    }

    /// The generation of the last response the node has applied: a response is applied once this
    /// [has reached](Generation::has_reached) the generation its [`set`](Self::set) answered. One
    /// that a newer set replaced counts as applied with the newer one. A node that is not prepared
    /// has applied none since its handle was made.
    ///
    /// Once the response set last is applied, this drops the ones before it, which may allocate and
    /// free; call it off the audio thread. A block running meanwhile may still borrow them, and
    /// they then stay until `Graph::reclaim` of `tutti-graph` or the next set.
    #[must_use]
    pub fn applied(&self) -> Generation {
        let applied = self.applied.get();
        if applied.has_reached(self.issued) {
            self.release_earlier();
        }
        applied
    }

    /// Publishes the response in force alone, under its generation, so that the cell stops keeping
    /// the ones before. The caller has seen it applied: no fade reads another any more. The
    /// generation is the same, so no processor wakes for it.
    fn release_earlier(&self) {
        let published = self.publisher.current();
        if published.outgoing.is_none() && published.next.is_none() {
            return;
        }
        self.publisher.publish(Published {
            outgoing: None,
            current: published.newest().clone(),
            next: None,
        });
    }

    /// The response set last, applied or not.
    #[must_use]
    pub fn current(&self) -> Arc<R> {
        Arc::clone(&self.publisher.current().newest().response)
    }
}

/// The node's side of a response: what a processor's [`ResponseRunner`] is made from.
pub struct ResponseSlot<R: Response> {
    publisher: Publisher<Published<R>>,
    applied: Gauge<Generation>,
    limits: Limits,
    swap: Swap,
}

impl<R: Response> fmt::Debug for ResponseSlot<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseSlot")
            .field("swap", &self.swap)
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseSlot<R> {
    /// The slot of a node `width` wide at its input, on `response`, and the handle that sets the
    /// next ones. This allocates.
    ///
    /// # Errors
    ///
    /// [`ResponseError::Refused`] for a response that is not of the node's width.
    pub fn new(
        width: ChannelCount,
        response: R,
        swap: Swap,
    ) -> Result<(Self, ResponseHandle<R>), ResponseError> {
        // The shape is the dsp's to say, for a runner of the response's own rate; `prepare`
        // makes the one that runs, at the graph's.
        let (_, shape) = response.runner(width, response.sample_rate(), swap.longest)?;
        let limits = Limits {
            shape,
            width,
            latency: response.declared_latency(),
        };
        let publisher = Publisher::new(Published {
            outgoing: None,
            current: Issued {
                response: Arc::new(response),
                generation: Generation::new(0),
            },
            next: None,
        });
        // Each processor reopens the writer.
        let (_, applied) = gauge(Generation::new(0));
        let handle = ResponseHandle {
            publisher: publisher.clone(),
            applied: applied.clone(),
            issued: Generation::new(0),
            limits,
        };
        let slot = Self {
            publisher,
            applied,
            limits,
            swap,
        };
        Ok((slot, handle))
    }

    /// The latency of every response the node takes.
    #[must_use]
    pub fn latency(&self) -> Latency {
        self.limits.latency
    }

    /// A runner on the response set last, for a processor. Its reader is built through `cx`,
    /// which names the response's cell, so that `Graph::reclaim` of `tutti-graph` frees its old
    /// values. This allocates.
    ///
    /// # Errors
    ///
    /// [`PrepareError`] for a graph at another rate than the response's
    /// ([`ResponseRefused::Rate`]), and while the processor of an earlier prepare is alive.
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
        let on = match &loan.next {
            Some(offer) if offer.take() => &offer.issued,
            _ => &loan.current,
        };
        let (state, _) = on
            .response
            .runner(self.limits.width, config.sample_rate(), self.swap.longest)
            .map_err(PrepareError::failed)?;
        let on = on.generation;
        drop(loan);
        applied.set(on);
        Ok(ResponseRunner {
            reader,
            applied,
            state,
            on,
            fade: self.swap.fade.to_samples(config.sample_rate()),
            quiet: usize::MAX,
        })
    }
}

/// The processor's side of a response: the dsp's runner and the reader that lends it the response.
///
/// Call [`process_block`](Self::process_block) once for each block, and [`wakes`](Self::wakes) from
/// [`Processor::wakes`](tutti_graph_node::Processor::wakes). Neither allocates, locks or frees.
pub struct ResponseRunner<R: Response> {
    reader: Reader<Published<R>>,
    applied: GaugeWriter<Generation>,
    state: R::Runner,
    /// The generation of the response the runner is on, or fades to.
    on: Generation,
    fade: Samples,
    /// The frames of exact silence the runner has been given since its last sound, at most; all
    /// of them when it has had none since it was made or reset.
    quiet: usize,
}

impl<R: Response> fmt::Debug for ResponseRunner<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseRunner")
            .field("on", &self.on)
            .field("quiet", &self.quiet)
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseRunner<R> {
    /// Lends the response for one block: moves the runner on over `skipped` frames of silence, on
    /// the response it was on, then starts the fade to a new one unless one is under way, calls
    /// `block`, and says the response applied if no fade is left.
    pub fn process_block<T>(
        &mut self,
        skipped: Samples,
        block: impl FnOnce(&mut Lent<'_, R>) -> T,
    ) -> T {
        let loan = self.reader.lend();
        let published: &Published<R> = &loan;
        let (mut current, mut outgoing) = published.responses(self.on);
        if !skipped.is_zero() {
            // The responses are the ones the runner is on, so it takes them.
            let moved = current.advance(&mut self.state, outgoing, skipped);
            debug_assert!(moved.is_ok());
            self.quiet = self.quiet.saturating_add(skipped.get());
        }
        if let Some(offer) = &published.next
            && offer.issued.generation != self.on
        {
            // Once the response the runner is on has rung out, what is left of the sound before is
            // under the idle floor: the new one starts from silence, with no fade. That is what a
            // node that rested and cleared its state does, and one that was called through the
            // silence does the same.
            let rung_out = ring_out(&self.state, current, outgoing, Idle::FLOOR)
                .samples()
                .map_or(self.quiet == usize::MAX, |tail| {
                    self.quiet >= tail.get().max(1)
                });
            // A fade carries two responses, so the next one starts when it has ended.
            if (rung_out || !R::is_fading(&self.state)) && offer.take() {
                let frames = if rung_out {
                    R::reset(&mut self.state);
                    Samples::ZERO
                } else {
                    self.fade
                };
                self.on = offer.issued.generation;
                (current, outgoing) = published.responses(self.on);
                // The handle checked the response, and no fade is under way: nothing else refuses.
                let taken = current.fade_to(&mut self.state, frames);
                debug_assert!(taken.is_ok());
            }
        }
        let out = block(&mut Lent {
            current,
            outgoing,
            state: &mut self.state,
            quiet: &mut self.quiet,
        });
        if !R::is_fading(&self.state) {
            self.applied.set(self.on);
        }
        out
    }

    /// Whether a response was set that the runner has not moved to.
    pub fn wakes(&mut self) -> bool {
        self.reader.lend().newest().generation != self.on
    }

    /// Silences the runner, ending a fade on the new response.
    pub fn reset(&mut self) {
        R::reset(&mut self.state);
        self.quiet = usize::MAX;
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

/// The response lent for one block, and the runner over it.
pub struct Lent<'a, R: Response> {
    current: &'a R,
    outgoing: &'a R,
    state: &'a mut R::Runner,
    quiet: &'a mut usize,
}

impl<R: Response> fmt::Debug for Lent<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lent").finish_non_exhaustive()
    }
}

impl<R: Response> Lent<'_, R> {
    /// Convolves the next frames, as many calls a block as it is cut into.
    ///
    /// # Errors
    ///
    /// [`ConvolveError`] for a block of another width than the response's.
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

    /// The ring-out to `floor` of the response, the longer of the two while a fade is under way.
    #[must_use]
    pub fn tail(&self, floor: Db) -> Tail {
        ring_out(self.state, self.current, self.outgoing, floor)
    }

    /// Whether a fade is under way.
    #[must_use]
    pub fn is_fading(&self) -> bool {
        R::is_fading(self.state)
    }

    /// Silences the runner, as [`ResponseRunner::reset`] does.
    pub fn reset(&mut self) {
        R::reset(self.state);
        *self.quiet = usize::MAX;
    }
}
