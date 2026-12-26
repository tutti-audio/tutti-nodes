//! Tells a graph node when it may stop being called, because it has nothing left to play.
//!
//! An audio graph is made of *nodes* joined by wires. A node whose input has gone silent can often
//! still be heard, as an echo can. How long it keeps sounding is its *tail*. After that the node
//! may report that it is *idle*, and the graph skips it until there is sound again.
//!
//! # Examples
//!
//! A node that plays its input four frames late, run alone, without a graph. A *frame* is one
//! sample of every channel:
//!
//! ```
//! use tutti_buffers::ChannelMap;
//! use tutti_graph_node::{
//!     AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
//! };
//! use tutti_nodes_idle::Idle;
//! use tutti_nodes_idle::tutti_units::{Samples, Tail};
//!
//! /// Plays its input four frames late.
//! struct Late;
//!
//! struct LateProcessor {
//!     input: AudioInput,
//!     output: AudioOutput,
//!     ring: [f32; 4],
//!     next: usize,
//!     idle: Idle,
//! }
//!
//! impl Node<f32> for Late {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let input = declaration.audio_input(ChannelMap::MONO);
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         // The node still plays for four frames after its input stops.
//!         let idle = Idle::new(Tail::Finite(Samples::new(4)));
//!         let processor = LateProcessor { input, output, ring: [0.0; 4], next: 0, idle };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//!
//! impl Processor<f32> for LateProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let quiet = io.audio_input_is_silent(self.input);
//!         let frames = io.block_frames();
//!         self.idle.start_block(io.output_frame(), frames);
//!
//!         let (inputs, mut outputs) = io.audio();
//!         let input = inputs.get(self.input);
//!         let mut output = outputs.get_mut(self.output);
//!         for (x, y) in input.plane(0).iter().zip(output.plane_mut(0)) {
//!             *y = self.ring[self.next];
//!             self.ring[self.next] = *x;
//!             self.next = (self.next + 1) % self.ring.len();
//!         }
//!
//!         // Counts the silence, and empties the ring in the call that may rest.
//!         if self.idle.rest(quiet, frames, || self.ring = [0.0; 4]) {
//!             io.report_idle();
//!         }
//!     }
//! }
//! # use tutti_graph_node::testing::NodeRig;
//! # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
//! # use tutti_nodes_idle::tutti_units::Frame;
//!
//! let mut rig = NodeRig::prepare(&mut Late, RenderConfig::default())?;
//! let [input] = rig.declaration().audio_inputs().indices()?;
//! let [output] = rig.declaration().audio_outputs().indices()?;
//! # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
//! rig.honour_idle(true); // skip the node when a graph would
//!
//! // One click in, and it comes out four frames later.
//! rig.audio_input_mut(input).plane_mut(0)[0] = 1.0;
//! rig.run(Samples::new(8), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
//!
//! // Silence in: the tail is over within this block, and the node reports idle.
//! rig.silence_audio_input(input);
//! rig.run(Samples::new(8), start)?;
//! assert!(rig.has_reported_idle());
//!
//! // From then on it is not called.
//! rig.silence_audio_input(input);
//! rig.run(Samples::new(8), start)?;
//! assert!(rig.is_skipped());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which type do you need?
//!
//! - [`Idle`]: the whole rule for a node. Start here.
//! - [`RingOut`]: only the count of silent frames, for a node that does the rest itself.
//!
//! # The rule
//!
//! A skipped node must sound just as if it had been called all along. So a node that reports idle:
//!
//! - would write only silence (+0.0) if it were called;
//! - has cleared any state that was still dying away;
//! - moves on whatever counts frames, such as a wave's position, by the frames it was skipped for
//!   ([`Idle::start_block`]).
//!
//! The tail comes from the DSP type the node runs, such as `Filter::tail`, measured down to
//! [`Idle::FLOOR`].
//!
//! This crate is `no_std`. It builds for targets without 64-bit atomics.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]
#![no_std]

/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

use tutti_units::{Db, Frame, Samples, Tail};

/// Counts how long an input has been silent, and says when a node's tail is over.
///
/// The *tail* is how long a node still sounds after its input stops. Call
/// [`count_block`](Self::count_block) once per block. Most nodes use [`Idle`], which adds what to
/// do when the count is reached.
///
/// | Tail | `count_block` returns `true` |
/// |---|---|
/// | `Tail::None` | on the first silent block |
/// | `Tail::Finite(n)` | once `n` frames of silence have been counted |
/// | `Tail::Unbounded`, `Tail::Unknown` | never |
///
/// # Examples
///
/// A tail of 100 frames, in blocks of 64:
///
/// ```
/// use tutti_nodes_idle::RingOut;
/// use tutti_units::{Samples, Tail};
///
/// let mut ring = RingOut::new(Tail::Finite(Samples::new(100)));
/// assert!(!ring.count_block(true, Samples::new(64))); // 64 frames of silence
/// assert!(ring.count_block(true, Samples::new(64))); // 128
/// assert!(!ring.count_block(false, Samples::new(64))); // sound: start again
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingOut {
    tail: Tail,
    silent: usize,
    /// Whether [`set_tail`](Self::set_tail) has stated a figure.
    stated: bool,
    /// Whether the next silent block is not counted.
    skip_next: bool,
}

impl RingOut {
    /// Creates a count at no silent frames, against `tail`.
    ///
    /// See [`RingOut`] for an example.
    #[must_use]
    pub const fn new(tail: Tail) -> Self {
        Self {
            tail,
            silent: 0,
            stated: false,
            skip_next: false,
        }
    }

    /// Measures against `tail` from now on, for a node whose tail changes with its settings.
    ///
    /// Call it before [`count_block`](Self::count_block) for the block at whose end you worked
    /// `tail` out.
    ///
    /// A longer tail keeps the count, and so do `Unbounded` and `Unknown`, which never report. A
    /// shorter tail, or a finite one after those two, starts the count at 0. If silence had been
    /// counted, or a tail set before, the next silent block is then not counted: the node's state
    /// may still have been moving during it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_idle::RingOut;
    /// use tutti_units::{Samples, Tail};
    ///
    /// let tail = |frames| Tail::Finite(Samples::new(frames));
    /// let block = Samples::new(64);
    /// let mut ring = RingOut::new(tail(100));
    /// assert!(!ring.count_block(true, block));
    ///
    /// // Longer: the 64 frames still count.
    /// ring.set_tail(tail(128));
    /// assert!(ring.count_block(true, block));
    ///
    /// // Shorter: the count starts again, one block later.
    /// ring.set_tail(tail(50));
    /// assert!(!ring.count_block(true, block));
    /// assert!(ring.count_block(true, block));
    /// ```
    pub const fn set_tail(&mut self, tail: Tail) {
        let covered = match (self.tail, tail) {
            (Tail::Finite(old), Tail::Finite(new)) => new.get() >= old.get(),
            (Tail::Unbounded | Tail::Unknown, Tail::Finite(_) | Tail::None) => false,
            (Tail::Finite(old), Tail::None) => old.get() == 0,
            _ => true,
        };
        if !covered && (self.stated || self.silent > 0) {
            self.silent = 0;
            self.skip_next = true;
        }
        self.tail = tail;
        self.stated = true;
    }

    /// Counts a block of `frames` frames, and returns whether the tail is over.
    ///
    /// A block with sound (`input_silent` is false) starts the count again and returns `false`.
    ///
    /// See [`RingOut`] for an example.
    pub const fn count_block(&mut self, input_silent: bool, frames: Samples) -> bool {
        if !input_silent {
            self.silent = 0;
            self.skip_next = false;
            return false;
        }
        if self.skip_next {
            self.skip_next = false;
        } else {
            self.silent = self.silent.saturating_add(frames.get());
        }
        match self.tail {
            Tail::None => true,
            Tail::Finite(tail) => self.silent >= tail.get(),
            Tail::Unbounded | Tail::Unknown => false,
        }
    }
}

/// The whole rule for when a node may report idle.
///
/// Call [`start_block`](Self::start_block) at the start of each block and [`rest`](Self::rest) at
/// its end. When `rest` returns `true`, call `Io::report_idle`. The [crate page](crate#examples)
/// has a whole node.
///
/// A report is never taken back while the input stays silent. So [`set_tail`](Self::set_tail) does
/// nothing until a call with sound. A tail worked out again after a setting moved might be longer,
/// and a node that sounded again in a call the graph does not skip would differ from a skipped one.
///
/// # Waking for a changed setting
///
/// The graph also calls a sleeping node when one of its settings changes. The node first moves its
/// state on over the skipped frames with the old values, and only then reads the new ones. The
/// report stands, unless the node calls [`end_report`](Self::end_report).
///
/// # Examples
///
/// A node with no tail:
///
/// ```
/// use tutti_nodes_idle::Idle;
/// use tutti_units::{Samples, Tail};
///
/// let mut idle = Idle::new(Tail::None);
/// let mut cleared = false;
/// assert!(!idle.take_resumed());
///
/// assert!(idle.rest(true, Samples::new(64), || cleared = true));
/// assert!(cleared);
///
/// // The next call is the first after a skip. This is answered once.
/// assert!(idle.take_resumed());
/// assert!(!idle.take_resumed());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    ring: RingOut,
    reported: bool,
    latched: bool,
    /// The graph output frame the last call ended at; `None` before the first.
    next: Option<u64>,
    /// Whether a report ended for a value that moved: the runner rests by its own word alone.
    rechecking: bool,
    /// Whether the next rest finds a ramp a clear would cut short.
    ramping: bool,
}

impl Idle {
    /// How far a tail is followed before a node reports idle: down to -120 dB.
    ///
    /// That is below what an `f32` sample can resolve next to full scale, so cutting there is not
    /// heard. Ask the DSP type for its tail to this level.
    pub const FLOOR: Db = Db::new(-120.0);

    /// Creates a rule that has not reported, against `tail`.
    ///
    /// See [`Idle`] for an example.
    #[must_use]
    pub const fn new(tail: Tail) -> Self {
        Self {
            ring: RingOut::new(tail),
            reported: false,
            latched: false,
            next: None,
            rechecking: false,
            ramping: false,
        }
    }

    /// Measures against `tail` from now on, as [`RingOut::set_tail`] does.
    ///
    /// It does nothing while the last call reported idle.
    ///
    /// A node whose state moves with its signal, and whose DSP type answers [`Tail::Unknown`]
    /// meanwhile, sets `Unknown` after [`rest`](Self::rest) in a call with sound. The tail of the
    /// first silent call then counts from the end of that call.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_idle::Idle;
    /// use tutti_units::{Samples, Tail};
    ///
    /// let block = Samples::new(64);
    /// let long = Tail::Finite(Samples::new(1_000));
    /// let mut idle = Idle::new(Tail::None);
    /// assert!(idle.rest(true, block, || {}));
    ///
    /// // Ignored: the node has reported.
    /// idle.set_tail(long);
    /// assert!(idle.rest(true, block, || {}));
    ///
    /// // After sound the new tail applies.
    /// assert!(!idle.rest(false, block, || {}));
    /// idle.set_tail(long);
    /// assert!(!idle.rest(true, block, || {}));
    /// ```
    pub const fn set_tail(&mut self, tail: Tail) {
        if !self.latched {
            self.ring.set_tail(tail);
        }
    }

    /// Returns whether this is the first call after a skip. It answers `true` once per report.
    ///
    /// For a node that must know its state is clear. After [`start_block`](Self::start_block) it
    /// also answers `true` on a first call that is not at frame 0.
    ///
    /// See [`Idle`] for an example.
    pub const fn take_resumed(&mut self) -> bool {
        core::mem::replace(&mut self.reported, false)
    }

    /// Returns whether no block has been started yet.
    ///
    /// Ask before [`start_block`](Self::start_block). A node first called past the graph's first
    /// frame takes its settings at once, without a glide: the values it was prepared with are from
    /// before.
    #[must_use]
    pub const fn is_first_call(&self) -> bool {
        self.next.is_none()
    }

    /// Withdraws the last report, because a setting read just now leaves something to do in
    /// silence.
    ///
    /// Say a gain that should now come to rest somewhere else. The next
    /// [`rest_runner`](Self::rest_runner) asks `at_rest` again, and reports once it says so,
    /// without clearing. It does nothing if no report stands. A node need not call it for a value
    /// that moving its state over the skipped frames covers.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_idle::Idle;
    /// use tutti_units::{Samples, Tail};
    ///
    /// let block = Samples::new(64);
    /// let mut idle = Idle::new(Tail::Unknown);
    /// let mut level = 0.0_f32; // the state: at rest at 0
    /// let at_rest = |level: &f32| *level == 0.0;
    /// assert!(idle.rest_runner(true, block, &mut level, at_rest, |l| *l = 0.0));
    ///
    /// // A new setting puts the state in motion.
    /// idle.end_report();
    /// level = 1.0;
    /// assert!(!idle.rest_runner(true, block, &mut level, at_rest, |l| *l = 0.0));
    /// level = 0.0;
    /// assert!(idle.rest_runner(true, block, &mut level, at_rest, |l| *l = 0.0));
    /// ```
    pub const fn end_report(&mut self) {
        if self.latched {
            self.latched = false;
            self.rechecking = true;
        }
    }

    /// Stops the next [`rest`](Self::rest) or [`rest_runner`](Self::rest_runner) from reporting.
    ///
    /// Call it with `true` while a value is still gliding (a *ramp*) that clearing the state would
    /// cut short. The silent frames still count, so the report follows once the glide ends. A
    /// report that already stands is not affected.
    ///
    /// # Examples
    ///
    /// It lasts for one call:
    ///
    /// ```
    /// use tutti_nodes_idle::Idle;
    /// use tutti_units::{Samples, Tail};
    ///
    /// let block = Samples::new(64);
    /// let mut idle = Idle::new(Tail::None);
    /// idle.set_ramping(true);
    /// assert!(!idle.rest(true, block, || {}));
    /// assert!(idle.rest(true, block, || {}));
    /// ```
    pub const fn set_ramping(&mut self, ramping: bool) {
        self.ramping = ramping;
    }

    /// Starts a block of `frames` frames at output frame `first`, and returns how many frames the
    /// node was not called for before it.
    ///
    /// On the first call that is every frame since 0. After a report it is the frames since the
    /// reporting call ended. Otherwise it is 0. A node whose state counts frames, such as a wave's
    /// position, moves it on by this many.
    ///
    /// Call it once per block, before [`take_resumed`](Self::take_resumed) and
    /// [`rest`](Self::rest).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_idle::Idle;
    /// use tutti_units::{Frame, Samples, Tail};
    ///
    /// let block = Samples::new(64);
    /// let mut idle = Idle::new(Tail::None);
    /// // First called on frame 100.
    /// assert_eq!(idle.start_block(Frame::new(100), block), Samples::new(100));
    /// idle.rest(true, block, || {}); // reports: the call ended at frame 164
    ///
    /// assert_eq!(idle.start_block(Frame::new(1_000), block), Samples::new(836));
    /// ```
    pub fn start_block(&mut self, first: Frame, frames: Samples) -> Samples {
        let first = first.get();
        let gap = match self.next {
            None => {
                self.reported = first > 0;
                first
            }
            Some(next) if self.latched => first.saturating_sub(next),
            Some(_) => 0,
        };
        self.next = Some(first.saturating_add(frames.get() as u64));
        Samples::new(usize::try_from(gap).unwrap_or(usize::MAX))
    }

    /// Ends a block of `frames` frames, and returns whether the node reports idle.
    ///
    /// `quiet` means the signal and every control input were silent. When the answer is `true`,
    /// `clear` has been called first to empty the node's state, and the node calls
    /// `Io::report_idle`. `clear` is called again on each later silent call.
    ///
    /// See [`Idle`] for an example.
    pub fn rest(&mut self, quiet: bool, frames: Samples, clear: impl FnOnce()) -> bool {
        let rung_out = self.ring.count_block(quiet, frames) && !self.ramping;
        self.ramping = false;
        self.latched = rung_out;
        if rung_out {
            clear();
            self.reported = true;
        }
        rung_out
    }

    /// Like [`rest`](Self::rest), for a DSP processor that can say when it has come to rest.
    ///
    /// Some processors come to rest where clearing them would move them, such as a compressor's
    /// gain. `runner` is the processor, `at_rest` asks whether one more silent frame would change
    /// nothing, and `clear` empties it. They are two arguments so that both can borrow the one
    /// processor.
    ///
    /// A quiet call reports:
    ///
    /// - when the tail is over, after calling `clear`;
    /// - or before that, if `at_rest` returns `true`, without clearing.
    ///
    /// A node whose rest is not where `clear` puts it sets [`Tail::Unknown`], so that only
    /// `at_rest` decides.
    ///
    /// `clear` is called once, in the call that first reports. Later silent calls report again
    /// without calling `clear` or `at_rest`, so that the processor of a node called all along and
    /// that of a skipped one stay the same. A call with sound ends the report.
    ///
    /// # Examples
    ///
    /// A tail of 100 frames, and a state that never rests by itself:
    ///
    /// ```
    /// use tutti_nodes_idle::Idle;
    /// use tutti_units::{Samples, Tail};
    ///
    /// let block = Samples::new(64);
    /// let mut idle = Idle::new(Tail::Finite(Samples::new(100)));
    /// let mut state = 0.5_f32;
    /// let never = |_: &f32| false;
    /// assert!(!idle.rest_runner(true, block, &mut state, never, |s| *s = 0.0));
    /// assert!(idle.rest_runner(true, block, &mut state, never, |s| *s = 0.0));
    /// assert_eq!(state, 0.0); // cleared
    ///
    /// state = 0.25;
    /// assert!(idle.rest_runner(true, block, &mut state, never, |s| *s = 0.0));
    /// assert_eq!(state, 0.25); // not cleared twice
    /// ```
    pub fn rest_runner<R>(
        &mut self,
        quiet: bool,
        frames: Samples,
        runner: &mut R,
        at_rest: impl FnOnce(&R) -> bool,
        clear: impl FnOnce(&mut R),
    ) -> bool {
        let ramping = core::mem::replace(&mut self.ramping, false);
        if quiet && self.latched {
            self.reported = true;
            return true;
        }
        self.rechecking &= quiet;
        if self.rechecking {
            // The count has already run and a clear has already been made, or was never needed.
            self.latched = !ramping && at_rest(runner);
        } else {
            let rung_out = self.ring.count_block(quiet, frames) && !ramping;
            if rung_out {
                clear(runner);
            }
            self.latched = rung_out || (quiet && !ramping && at_rest(runner));
        }
        self.reported |= self.latched;
        self.latched
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
