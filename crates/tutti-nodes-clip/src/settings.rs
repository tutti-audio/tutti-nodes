//! [`VocoderSettings`]: how a stretched clip's vocoder is built.

use crate::error::ClipError;
use crate::check::{Reach, Reading};
use crate::processor::AHEAD;
use tutti_dsp_stft::{ColaGeometry, HopSize, StftGeometry, Transients, WindowLength};
use tutti_units::{SampleRate, Samples};

/// The default window and hop, in frames.
const WINDOW: usize = 1024;
const HOP: usize = 256;

/// The fastest a stretched clip reads, in whole source frames an output frame.
pub(crate) const FASTEST: usize = 4;

/// The speeds a vocoder reads at, in source frames a frame.
const SPEEDS: (f64, f64) = (0.25, 4.0);

/// The source frames the detector reads in a priming at a speed of `speed`: what the frames over
/// the first output composed ahead reach, a margin past them, and a window and three hops more.
pub(crate) fn detector_span(window: usize, hop: usize, speed: usize) -> usize {
    let margin = window + 2 * hop;
    speed * (AHEAD + window / 2 + margin + window) + window + 3 * hop
}

/// How the vocoder of a clip that keeps its pitch ([`ClipPitch::Kept`](crate::ClipPitch::Kept))
/// is built, and what it looks for.
///
/// The default is a window of 1024 frames at a hop of 256, and transients are kept.
///
/// # Examples
///
/// ```
/// use tutti_nodes_clip::{ClipPitch, Transients, VocoderSettings};
///
/// let pitch = ClipPitch::Kept(VocoderSettings::new().with_transients(Transients::Off));
/// # let _ = pitch;
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "SavedSettings"))]
pub struct VocoderSettings {
    geometry: Option<ColaGeometry>,
    transients: Transients,
}

/// What is read back of the settings, before the hop is checked.
#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
#[serde(default)]
#[derive(Default)]
struct SavedSettings {
    geometry: Option<ColaGeometry>,
    transients: Transients,
}

#[cfg(feature = "serde")]
impl TryFrom<SavedSettings> for VocoderSettings {
    type Error = ClipError;

    fn try_from(saved: SavedSettings) -> Result<Self, ClipError> {
        let settings = Self::new().with_transients(saved.transients);
        saved
            .geometry
            .map_or(Ok(settings), |geometry| settings.with_geometry(geometry))
    }
}

impl VocoderSettings {
    /// Creates the default settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the window and the hop.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError::Hop`] for a hop over a quarter of the window.
    pub fn with_geometry(mut self, geometry: ColaGeometry) -> Result<Self, ClipError> {
        let shape = geometry.geometry();
        let (window, hop) = (shape.length().get(), shape.hop().get());
        if hop > window / FASTEST {
            return Err(ClipError::Hop {
                hop: Samples::new(hop),
                window: Samples::new(window),
            });
        }
        self.geometry = Some(geometry);
        Ok(self)
    }

    /// Sets whether the attacks of the sound are found and kept sharp.
    #[must_use]
    pub fn with_transients(mut self, transients: Transients) -> Self {
        self.transients = transients;
        self
    }

    /// Returns whether the attacks of the sound are found and kept sharp.
    #[must_use]
    pub fn transients(&self) -> Transients {
        self.transients
    }

    /// Returns what was given to [`with_geometry`](Self::with_geometry).
    #[must_use]
    pub fn geometry_set(&self) -> Option<ColaGeometry> {
        self.geometry
    }

    /// How a clip reads with these settings.
    pub(crate) fn reading(&self) -> Reading {
        Reading {
            speeds: SPEEDS,
            reach: Some(self.reach(self.transients == Transients::Preserve)),
        }
    }

    /// Returns the same settings if both build the same vocoder.
    pub(crate) fn builds_as(&self, other: &Self) -> bool {
        self.geometry == other.geometry
    }

    fn shape(&self) -> (usize, usize) {
        self.geometry.map_or((WINDOW, HOP), |geometry| {
            let shape = geometry.geometry();
            (shape.length().get(), shape.hop().get())
        })
    }

    /// Returns how many frames before it sounds a stretched clip has to be in the graph.
    ///
    /// The clip needs that long, with its value set, to prime a step at a time, in a graph whose
    /// blocks are `max_block` frames at most. It is the same at every speed, with transients kept:
    /// about 4000 frames at the default.
    ///
    /// A clip that comes later is [bridged](crate::StretchedClip#bridged-starts) and counted as a
    /// late priming. A queued seek needs this notice too. A locate then a play needs no lead:
    /// [`prepared`](crate::StretchedClipHandle::prepared) says when it is primed.
    ///
    /// # Examples
    ///
    /// See the [type's example](VocoderSettings#examples).
    #[must_use]
    pub fn lead(&self, max_block: Samples) -> Samples {
        let (window, hop) = self.shape();
        // The frames that lie over the first output composed ahead.
        let frames = (window + AHEAD - 2) / hop + 1;
        // What the detector reads before them, at each speed a step takes a number of hops at.
        let detector = (1..=FASTEST)
            .map(|speed| {
                detector_span(window, hop, speed)
                    .div_ceil(hop)
                    .div_ceil(2 * speed)
            })
            .max()
            .unwrap_or(0);
        Samples::new((detector + frames) * hop + AHEAD + max_block.get())
    }

    /// What a vocoder built so reads beside a clip's path, looking for transients or not.
    pub(crate) fn reach(&self, detects: bool) -> Reach {
        let (window, hop) = self.shape();
        Reach {
            window,
            hop,
            detects,
            lead: self.lead(Samples::ZERO).get(),
        }
    }

    /// The geometry at `rate`.
    pub(crate) fn geometry(&self, rate: SampleRate) -> ColaGeometry {
        self.geometry.unwrap_or_else(|| {
            let window = WindowLength::new(Samples::new(WINDOW));
            let shape = StftGeometry::new(
                rate,
                window.expect("a window of 1024 frames"),
                HopSize::new(Samples::new(HOP)).expect("a hop of 256 frames"),
            );
            // The default window's squares overlap-add to a constant at a quarter of it.
            ColaGeometry::try_from(shape).expect("a window of 1024 frames at a hop of 256")
        })
    }
}
