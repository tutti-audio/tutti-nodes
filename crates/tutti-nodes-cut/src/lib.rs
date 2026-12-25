#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![no_std]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use tutti_buffers::Float;
use tutti_units::Samples;

/// The frames still to come of the voices cut at once, on `N` outputs: a ring as long as one
/// fade, in which fades that overlap are summed.
#[derive(Debug)]
pub struct CutFade<F, const N: usize> {
    planes: [Vec<F>; N],
    /// The frame of the ring that comes out next.
    at: usize,
    /// The frames from there that hold a fade.
    left: usize,
}

impl<F: Float, const N: usize> CutFade<F, N> {
    /// An empty ring for fades of `frames` frames. This allocates.
    #[must_use]
    pub fn new(frames: Samples) -> Self {
        Self {
            planes: core::array::from_fn(|_| vec![F::ZERO; frames.get()]),
            at: 0,
            left: 0,
        }
    }

    /// Adds `voice`, what a cut voice would have given on each output, from the next frame on:
    /// it falls in a straight line to silence over the ring's length, at the gain `gain` gives an
    /// output (its first argument) at a frame of `voice` (its second). Frames of `voice` past one
    /// fade are not read.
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

    /// Adds the next frames of the fades to `outputs`, as many as the first of them holds.
    pub fn mix_into(&mut self, mut outputs: [&mut [F]; N]) {
        let asked = outputs.first().map_or(0, |output| output.len());
        let frames = asked.min(self.left);
        for (plane, output) in self.planes.iter_mut().zip(&mut outputs) {
            let length = plane.len();
            for (frame, sample) in output.iter_mut().take(frames).enumerate() {
                let index = (self.at + frame) % length;
                *sample += core::mem::replace(&mut plane[index], F::ZERO);
            }
        }
        if frames > 0 {
            self.at = (self.at + frames) % self.planes.first().map_or(1, Vec::len);
            self.left -= frames;
        }
    }

    /// Whether no fade is to come.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.left == 0
    }

    /// Drops every fade.
    pub fn clear(&mut self) {
        for plane in &mut self.planes {
            plane.fill(F::ZERO);
        }
        self.left = 0;
    }
}
