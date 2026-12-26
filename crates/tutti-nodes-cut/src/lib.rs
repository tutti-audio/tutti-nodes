//! Stops a sound at once without a click, by fading out what it would have played next.
//!
//! An instrument sometimes has to take a *voice* (the part that plays one note) away immediately,
//! say to give it to a new note. If the voice just goes silent, the jump is heard as a click. With
//! a [`CutFade`] the node computes a few more samples of the old voice, hands them over, and reuses
//! the voice right away. The samples then fall in a straight line to silence.
//!
//! # Examples
//!
//! A node that plays a steady value until it is told to stop, run alone, without a graph:
//!
//! ```
//! use std::sync::Arc;
//! use std::sync::atomic::{AtomicBool, Ordering};
//! use tutti_nodes_cut::tutti_buffers::ChannelMap;
//! use tutti_graph_node::{
//!     AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
//! };
//! use tutti_nodes_cut::CutFade;
//! use tutti_nodes_cut::tutti_units::Samples;
//!
//! /// A steady tone, here just the value 1.0, that can be stopped at once.
//! struct Steady(Arc<AtomicBool>);
//!
//! struct SteadyProcessor {
//!     stop: Arc<AtomicBool>,
//!     sounding: bool,
//!     fade: CutFade<f32, 1>,
//!     output: AudioOutput,
//! }
//!
//! impl Node<f32> for Steady {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         let processor = SteadyProcessor {
//!             stop: Arc::clone(&self.0),
//!             sounding: true,
//!             fade: CutFade::new(Samples::new(4)), // allocates, so it is made here
//!             output,
//!         };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//!
//! impl Processor<f32> for SteadyProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let (_, mut outputs) = io.audio();
//!         let mut output = outputs.get_mut(self.output);
//!         let samples = output.plane_mut(0);
//!         if self.sounding && self.stop.load(Ordering::Relaxed) {
//!             // The four samples the tone would have played next.
//!             self.fade.add([&[1.0; 4]], |_, _| 1.0);
//!             self.sounding = false; // the voice is free at once
//!         }
//!         samples.fill(if self.sounding { 1.0 } else { 0.0 });
//!         self.fade.mix_into([samples]);
//!     }
//! }
//! # use tutti_graph_node::testing::NodeRig;
//! # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
//! # use tutti_nodes_cut::tutti_units::Frame;
//!
//! let stop = Arc::new(AtomicBool::new(false));
//! let mut rig = NodeRig::prepare(&mut Steady(Arc::clone(&stop)), RenderConfig::default())?;
//! let [output] = rig.declaration().audio_outputs().indices()?;
//! # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
//!
//! rig.run(Samples::new(4), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [1.0; 4]);
//!
//! stop.store(true, Ordering::Relaxed);
//! rig.run(Samples::new(6), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [1.0, 0.75, 0.5, 0.25, 0.0, 0.0]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The crate is `no_std` and uses `alloc`. Only [`CutFade::new`] allocates.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]
#![no_std]

extern crate alloc;

/// The sample types a [`CutFade`] works on, re-exported.
pub use tutti_buffers;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

use alloc::vec;
use alloc::vec::Vec;

use tutti_buffers::Float;
use tutti_units::Samples;

/// The fade-outs of voices that were stopped at once, on `N` output channels.
///
/// Make one with the length of a fade. Give it each stopped voice with [`add`](Self::add), and call
/// [`mix_into`](Self::mix_into) in every block to add what is left of the fades to the output.
/// Fades that overlap are summed.
///
/// # Examples
///
/// A fade over four frames (a *frame* is one sample of every channel):
///
/// ```
/// use tutti_nodes_cut::CutFade;
/// use tutti_units::Samples;
///
/// let mut fade = CutFade::<f32, 1>::new(Samples::new(4));
/// fade.add([&[1.0; 4]], |_, _| 1.0);
///
/// let mut out = [0.0; 5];
/// fade.mix_into([&mut out]);
/// assert_eq!(out, [1.0, 0.75, 0.5, 0.25, 0.0]);
/// assert!(fade.is_empty());
/// ```
#[derive(Debug)]
pub struct CutFade<F, const N: usize> {
    planes: [Vec<F>; N],
    /// The frame of the ring that comes out next.
    at: usize,
    /// The frames from there that hold a fade.
    left: usize,
}

impl<F: Float, const N: usize> CutFade<F, N> {
    /// Creates an empty fade that falls over `frames` frames. This allocates.
    ///
    /// With 0 frames nothing is ever faded.
    ///
    /// See [`CutFade`] for an example.
    #[must_use]
    pub fn new(frames: Samples) -> Self {
        Self {
            planes: core::array::from_fn(|_| vec![F::ZERO; frames.get()]),
            at: 0,
            left: 0,
        }
    }

    /// Adds `voice`, the samples a stopped voice would have played next on each channel.
    ///
    /// They start on the next frame and fall in a straight line to silence over the length of the
    /// fade. `gain` is asked for the volume of a channel (its first argument) on a frame of `voice`
    /// (its second).
    ///
    /// Give each channel at least as many samples as the fade is long. With fewer the sound stops
    /// where they end, before it has faded. More are not read.
    ///
    /// # Examples
    ///
    /// Two channels, the right one at half volume, then a second voice on top of the first:
    ///
    /// ```
    /// use tutti_nodes_cut::CutFade;
    /// use tutti_units::Samples;
    ///
    /// let mut fade = CutFade::<f32, 2>::new(Samples::new(4));
    /// let voice = [1.0; 4];
    /// let gain = |channel, _frame| if channel == 0 { 1.0 } else { 0.5 };
    /// fade.add([&voice, &voice], gain);
    ///
    /// let (mut left, mut right) = ([0.0; 2], [0.0; 2]);
    /// fade.mix_into([&mut left, &mut right]);
    /// assert_eq!((left, right), ([1.0, 0.75], [0.5, 0.375]));
    ///
    /// fade.add([&voice, &voice], gain); // overlaps the two frames left of the first
    /// let (mut left, mut right) = ([0.0; 2], [0.0; 2]);
    /// fade.mix_into([&mut left, &mut right]);
    /// assert_eq!(left, [1.5, 1.0]); // 0.5 + 1.0, then 0.25 + 0.75
    /// ```
    pub fn add(&mut self, voice: [&[F]; N], gain: impl Fn(usize, usize) -> f64) {
        let length = self.planes.first().map_or(0, Vec::len);
        for (output, (plane, voice)) in self.planes.iter_mut().zip(voice).enumerate() {
            for (frame, &sample) in voice.iter().take(length).enumerate() {
                let fall = (length - frame) as f64 / length as f64;
                let index = (self.at + frame) % length;
                plane[index] += sample * F::from_design(gain(output, frame) * fall);
            }
        }
        self.left = length;
    }

    /// Adds the next frames of the fades to `outputs`, one slice for each channel.
    ///
    /// The number of frames is the length of the first slice, so give slices of one length. A
    /// channel with a shorter one loses the rest of those frames. What is in the slices is kept and
    /// added to.
    ///
    /// # Examples
    ///
    /// A fade read in two pieces, on top of another signal:
    ///
    /// ```
    /// use tutti_nodes_cut::CutFade;
    /// use tutti_units::Samples;
    ///
    /// let mut fade = CutFade::<f32, 1>::new(Samples::new(4));
    /// fade.add([&[1.0; 4]], |_, _| 1.0);
    /// let mut out = [10.0; 4];
    /// let (first, rest) = out.split_at_mut(1);
    /// fade.mix_into([first]);
    /// fade.mix_into([rest]);
    /// assert_eq!(out, [11.0, 10.75, 10.5, 10.25]);
    /// ```
    pub fn mix_into(&mut self, mut outputs: [&mut [F]; N]) {
        let asked = outputs.first().map_or(0, |output| output.len());
        let frames = asked.min(self.left);
        for (plane, output) in self.planes.iter_mut().zip(&mut outputs) {
            let length = plane.len();
            for frame in 0..frames {
                let index = (self.at + frame) % length;
                let faded = core::mem::replace(&mut plane[index], F::ZERO);
                if let Some(sample) = output.get_mut(frame) {
                    *sample += faded;
                }
            }
        }
        if frames > 0 {
            self.at = (self.at + frames) % self.planes.first().map_or(1, Vec::len);
            self.left -= frames;
        }
    }

    /// Returns whether no fade is left to play.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.left == 0
    }

    /// Drops every fade.
    ///
    /// ```
    /// use tutti_nodes_cut::CutFade;
    /// use tutti_units::Samples;
    ///
    /// let mut fade = CutFade::<f32, 1>::new(Samples::new(4));
    /// fade.add([&[1.0; 4]], |_, _| 1.0);
    /// fade.clear();
    /// assert!(fade.is_empty());
    /// ```
    pub fn clear(&mut self) {
        for plane in &mut self.planes {
            plane.fill(F::ZERO);
        }
        self.left = 0;
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
