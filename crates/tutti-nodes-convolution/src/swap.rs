//! The live swap of a response: the handle that publishes one, the node's slot and the processor's
//! runner, which lends it once per block and says when it has been applied.

use crate::ResponseError;
use crate::response::Response;
use crate::response::sealed::Limits;
use arc_lend::{Publisher, Reader};
use std::fmt;
use std::sync::Arc;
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
pub struct Swap {
    /// The frames of the longest response a publish may bring: the input's history is kept this far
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

/// Both responses of a fade, published as one value, so the processor keeps neither.
struct Published<R> {
    previous: Arc<R>,
    current: Arc<R>,
    generation: Generation,
}

/// A publish the node does not take; the response comes back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PublishError<R: fmt::Debug> {
    /// The response published last has not been applied: the node is fading to it, or has not been
    /// called since. One publish is in flight at a time.
    #[error("the response published last has not been applied yet")]
    Pending(R),
    /// A response the node's convolver cannot take: another rate, width, partition, head or
    /// latency, or longer than [`Swap::longest`].
    #[error("the node does not take the response: {reason}")]
    Refused {
        /// The response.
        response: R,
        /// What differs.
        reason: ResponseRefused,
    },
}

/// The app's side of a node's response: publishes a new one while the node renders, and says when
/// it has been applied.
///
/// The processor lends the response once per block. A new one is faded to over [`Swap::fade`] and is
/// *applied* when the fade has ended. A publish wakes a node that reported idle.
///
/// Once the response in force has rung out (its input silent for its tail to the idle floor, and
/// before the node's first sound) the new one is taken at once, with no fade and with no sound from
/// before: that is what a node that reported idle, and cleared its state, does.
///
/// The handle drops old responses, never the audio thread. It drops the one a fade went from at the
/// first [`applied`](Self::applied) that sees the fade's end, or at the next publish. So a handle
/// keeps at most one earlier response, the one the last publish went from, freed by
/// [`applied`](Self::applied) or by the next publish.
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
    /// Publishes `response` for the node to move to, and answers the generation to compare
    /// [`applied`](Self::applied) with. This allocates; call it off the audio thread.
    ///
    /// # Errors
    ///
    /// [`PublishError::Refused`] for a response the node cannot take, and
    /// [`PublishError::Pending`] while the last one has not been applied. Both give the response
    /// back, and the node keeps what it has.
    pub fn publish(&mut self, response: R) -> Result<Generation, PublishError<R>> {
        if let Err(reason) = response.check(&self.limits) {
            return Err(PublishError::Refused { response, reason });
        }
        if !self.applied.get().has_reached(self.issued) {
            return Err(PublishError::Pending(response));
        }
        let generation = Generation::new(self.issued.get().wrapping_add(1));
        let previous = Arc::clone(&self.publisher.current().current);
        self.publisher.publish(Published {
            previous,
            current: Arc::new(response),
            generation,
        });
        self.issued = generation;
        Ok(generation)
    }

    /// The generation of the last response the node has applied: a publish is applied once this
    /// [has reached](Generation::has_reached) the generation it answered. A node that is not
    /// prepared has applied none since its handle was made.
    ///
    /// Once the response published last is applied, this drops the one before it, which may
    /// allocate and free; call it off the audio thread. A block running meanwhile may still
    /// borrow that response, which then stays until `Graph::reclaim` of `tutti-graph` or the next
    /// publish.
    #[must_use]
    pub fn applied(&self) -> Generation {
        let applied = self.applied.get();
        if applied.has_reached(self.issued) {
            self.release_previous();
        }
        applied
    }

    /// Publishes the response in force as its own predecessor, under its generation, so that the
    /// cell stops keeping the one before. The caller has seen it applied: no fade reads the
    /// predecessor any more. The generation is the same, so no processor wakes for it.
    fn release_previous(&self) {
        let published = self.publisher.current();
        if Arc::ptr_eq(&published.previous, &published.current) {
            return;
        }
        self.publisher.publish(Published {
            previous: Arc::clone(&published.current),
            current: Arc::clone(&published.current),
            generation: published.generation,
        });
    }

    /// The last response published, applied or not.
    #[must_use]
    pub fn current(&self) -> Arc<R> {
        Arc::clone(&self.publisher.current().current)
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
    /// The slot of a node `width` wide at its input, on `response`, and the handle that publishes
    /// the next ones. This allocates.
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
        let (_, shape) = response.runner(width, response.rate(), swap.longest)?;
        let limits = Limits {
            shape,
            width,
            latency: response.declared_latency(),
        };
        let response = Arc::new(response);
        let publisher = Publisher::new(Published {
            previous: Arc::clone(&response),
            current: response,
            generation: Generation::new(0),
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

    /// A runner on the response published last, for a processor. Its reader is built through `cx`,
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
        let mut reader = cx.reader(&self.publisher);
        let loan = reader.lend();
        let (state, _) = loan
            .current
            .runner(self.limits.width, config.sample_rate(), self.swap.longest)
            .map_err(PrepareError::failed)?;
        let generation = loan.generation;
        drop(loan);
        let mut applied = self.applied.reopen().ok_or_else(|| {
            PrepareError::failed("a convolver has one processor at a time, and one is still alive")
        })?;
        applied.set(generation);
        Ok(ResponseRunner {
            reader,
            applied,
            state,
            seen: generation,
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
    /// The generation of the response lent last.
    seen: Generation,
    fade: Samples,
    /// The frames of exact silence the runner has been given since its last sound, at most; all
    /// of them when it has had none since it was made or reset.
    quiet: usize,
}

impl<R: Response> fmt::Debug for ResponseRunner<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseRunner")
            .field("seen", &self.seen)
            .field("quiet", &self.quiet)
            .finish_non_exhaustive()
    }
}

impl<R: Response> ResponseRunner<R> {
    /// Lends the response for one block: moves the runner on over `skipped` frames of silence, on
    /// the response it was on, then starts the fade to a new one, calls `block`, and says the
    /// response applied if no fade is left.
    pub fn process_block<T>(
        &mut self,
        skipped: Samples,
        block: impl FnOnce(&mut Lent<'_, R>) -> T,
    ) -> T {
        let loan = self.reader.lend();
        let published: &Published<R> = &loan;
        let current = &published.current;
        if !skipped.is_zero() {
            let on = if current.is_on(&self.state) {
                current
            } else {
                &published.previous
            };
            // The responses are the ones the runner is on, so it takes them.
            let moved = on.advance(&mut self.state, &published.previous, skipped);
            debug_assert!(moved.is_ok());
            self.quiet = self.quiet.saturating_add(skipped.get());
        }
        if !current.is_on(&self.state) {
            // Once the response the runner is on has rung out, what is left of the sound before is
            // under the idle floor: the new one starts from silence, with no fade. That is what a
            // node that rested and cleared its state does, and one that was called through the
            // silence does the same.
            let rung_out = match published.previous.ring_out(Idle::FLOOR) {
                Tail::Finite(tail) => tail.get(),
                _ => 0,
            };
            let frames = if self.quiet >= rung_out.max(1) {
                R::reset(&mut self.state);
                Samples::ZERO
            } else {
                self.fade
            };
            // The handle publishes no response during a fade, which is all that refuses one.
            let _ = current.fade_to(&mut self.state, frames);
        }
        let out = block(&mut Lent {
            published,
            state: &mut self.state,
            quiet: &mut self.quiet,
        });
        if current.is_on(&self.state) && !R::is_fading(&self.state) {
            self.applied.set(published.generation);
        }
        self.seen = published.generation;
        out
    }

    /// Whether a response was published that no block has lent.
    pub fn wakes(&mut self) -> bool {
        self.reader.lend().generation != self.seen
    }

    /// Silences the runner, ending a fade on the new response.
    pub fn reset(&mut self) {
        R::reset(&mut self.state);
        self.quiet = usize::MAX;
    }
}

/// The response lent for one block, and the runner over it.
pub struct Lent<'a, R: Response> {
    published: &'a Published<R>,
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
        self.published
            .current
            .process(self.state, &self.published.previous, block)
    }

    /// The ring-out to `floor` of the response, the longer of the two while a fade is under way.
    #[must_use]
    pub fn tail(&self, floor: Db) -> Tail {
        let tail = self.published.current.ring_out(floor);
        if self.is_fading() {
            tail.max(self.published.previous.ring_out(floor))
        } else {
            tail
        }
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
