//! [`VocoderSettings`]: how a stretched clip's vocoder is built.

use crate::error::ClipError;
use crate::handle::Reach;
use crate::processor::AHEAD;
use tutti_dsp_stft::{ColaGeometry, HopOffset, HopSize, StftGeometry, WindowLength};
use tutti_units::{SampleRate, Samples};

/// The default window and hop, in frames.
const WINDOW: usize = 1024;
const HOP: usize = 256;

/// The fastest a stretched clip reads, in whole source frames an output frame.
pub(crate) const FASTEST: usize = 4;

/// The source frames the detector reads in a priming at a speed of `speed`: what the frames over
/// the first output composed ahead reach, a margin past them, and a window and three hops more.
pub(crate) fn detector_span(window: usize, hop: usize, speed: usize) -> usize {
    let margin = window + 2 * hop;
    speed * (AHEAD + window / 2 + margin + window) + window + 3 * hop
}

/// How a stretched clip's *phase vocoder* is built: its window, hop and offset.
///
/// A phase vocoder changes the speed of a sound without its pitch, by working on short, overlapping
/// pieces of it. A piece is a *window*, and the *hop* is how far apart pieces start.
///
/// # Examples
///
/// The default window of 1024 frames takes about 4000 frames to prepare:
///
/// ```
/// use tutti_dsp_stft::HopOffset;
/// use tutti_nodes_clip::VocoderSettings;
/// use tutti_units::Samples;
///
/// let settings = VocoderSettings::new(HopOffset::spread(0));
/// let lead = settings.lead(Samples::new(512)).get();
/// assert!((3_000..6_000).contains(&lead));
/// ```
///
/// # The offset
///
/// The vocoder does its work a window at a time, one each hop. [`HopOffset`] says where in the hop
/// that falls, so it is required: clips that share one all work in the same block. Number the clips
/// of your program and give each [`HopOffset::spread`] of its number.
///
/// With 32 stereo streamed clips at speed 1 and 64-frame blocks (1.33 ms) on one thread, the
/// 99th-percentile block took 1.6 ms with one offset for all, over the block, and 0.54 ms with the
/// offsets spread (`cargo bench -p tutti-nodes-clip --features fft --bench stretched`, on a loaded
/// 32-core machine).
///
/// # Lead
///
/// Before the first frame it sounds, a stretched clip *primes*: it reads ahead for *transients*
/// (the sharp attacks of drums and plucked notes) and runs the windows that lie over that first
/// frame, a step at a time. [`lead`](Self::lead) is how long that takes.
#[derive(Clone, Copy, Debug)]
pub struct VocoderSettings {
    offset: HopOffset,
    geometry: Option<ColaGeometry>,
}

impl VocoderSettings {
    /// Creates settings with a window of 1024 frames and a hop of 256.
    ///
    /// See the [type's example](VocoderSettings#examples).
    #[must_use]
    pub fn new(offset: HopOffset) -> Self {
        Self {
            offset,
            geometry: None,
        }
    }

    /// Uses the window and hop of `geometry` in place of the default.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError::Hop`] for a hop over a quarter of the window: a speed of four would
    /// then step more than a window at a time.
    ///
    /// # Examples
    ///
    /// A window of 2048 frames with a hop of 512:
    ///
    /// ```
    /// use tutti_dsp_stft::{ColaGeometry, HopOffset, HopSize, StftGeometry, WindowLength};
    /// use tutti_nodes_clip::VocoderSettings;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let window = WindowLength::new(Samples::new(2048)).ok_or("a window")?;
    /// let hop = HopSize::new(Samples::new(512)).ok_or("a hop")?;
    /// let geometry = ColaGeometry::try_from(StftGeometry::new(SampleRate::HZ_48000, window, hop))?;
    /// let default = VocoderSettings::new(HopOffset::spread(0));
    /// let larger = default.with_geometry(geometry)?;
    /// // A larger window takes longer to prepare.
    /// assert!(larger.lead(Samples::new(512)) > default.lead(Samples::new(512)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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

    /// Returns where in its hop the vocoder works.
    #[must_use]
    pub fn offset(&self) -> HopOffset {
        self.offset
    }

    /// The window and hop, in frames.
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
