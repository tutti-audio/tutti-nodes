//! The clip's level at each frame of its window: its gain times its fades.

use tutti_dsp_interpolation::Law;
use tutti_units::{Gain, Seconds};

/// A fade of a clip: how long it lasts, and the curve it follows.
///
/// A fade-in ([`ClipConfig::with_fade_in`](crate::ClipConfig::with_fade_in)) runs the curve forward
/// from the clip's first frame. A fade-out
/// ([`ClipConfig::with_fade_out`](crate::ClipConfig::with_fade_out)) runs it backward, to silence
/// on the clip's end. [`Law::Hold`] is silence and then full at once, a step.
///
/// # Examples
///
/// See [`ClipConfig`](crate::ClipConfig#examples).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClipFade {
    /// How long the fade lasts. Zero is no fade.
    pub length: Seconds,
    /// The level at each share of the length, from silence.
    pub law: Law,
}

impl ClipFade {
    /// Creates a fade of `length` along the curve `law`.
    ///
    /// See [`ClipConfig`](crate::ClipConfig#examples).
    #[must_use]
    pub fn new(length: Seconds, law: Law) -> Self {
        Self { length, law }
    }
}

/// A clip's gain and fades at the session's rate.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GainEnvelope {
    gain: f64,
    /// Each fade's length in frames, and its curve.
    fade_in: Option<(f64, Law)>,
    fade_out: Option<(f64, Law)>,
}

impl GainEnvelope {
    pub(crate) fn new(
        gain: Gain,
        fade_in: Option<ClipFade>,
        fade_out: Option<ClipFade>,
        rate: f64,
    ) -> Self {
        let frames = |fade: Option<ClipFade>| {
            fade.map(|fade| (fade.length.get() * rate, fade.law))
                .filter(|(frames, _)| *frames > 0.0)
        };
        Self {
            gain: gain.get(),
            fade_in: frames(fade_in),
            fade_out: frames(fade_out),
        }
    }

    /// The factor of the frame `since` frames after the clip's first and `until` frames before
    /// its end. A frame at or past the end is where a fade-out has reached silence.
    pub(crate) fn factor_at(&self, since: i64, until: i64) -> f64 {
        // A law clamps its argument to 0..=1.
        let curve = |fade: Option<(f64, Law)>, frames: i64| {
            fade.map_or(1.0, |(length, law)| law.eval_in(frames as f64 / length))
        };
        self.gain * curve(self.fade_in, since) * curve(self.fade_out, until)
    }
}
