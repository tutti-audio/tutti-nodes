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

/// How a stretched clip's vocoder is built: its window and hop, and where in the hop it works.
///
/// # The offset
///
/// The vocoder does its work a frame at a time, one each hop. [`HopOffset`] says where in the hop
/// that falls, so it is required: clips that share one all work in the same block. With 32 stereo
/// streamed clips at speed 1 and 64-frame blocks (1.33 ms) on one thread, the 99th-percentile
/// block took 1.6 ms with one offset for all, over the block, and 0.54 ms with the offsets spread
/// (`cargo bench -p tutti-nodes-clip --features fft --bench stretched`, on a loaded 32-core
/// machine). Number the clips of an app and give each [`HopOffset::spread`] of its number.
///
/// # Lead
///
/// Before the first frame it sounds, a stretched clip primes: it reads ahead for transients and
/// runs the frames that lie over that first one, a step each time the graph passes a hop edge of
/// its own. [`lead`](Self::lead) is how long that takes.
#[derive(Clone, Copy, Debug)]
pub struct VocoderSettings {
    offset: HopOffset,
    geometry: Option<ColaGeometry>,
}

impl VocoderSettings {
    /// A window of 1 024 frames and a hop of 256, at the session's rate.
    #[must_use]
    pub fn new(offset: HopOffset) -> Self {
        Self {
            offset,
            geometry: None,
        }
    }

    /// The window and hop of `geometry` in place of the default.
    ///
    /// # Errors
    ///
    /// [`ClipError::Hop`] for a hop over a quarter of the window: a speed of four then steps more
    /// than a window a frame.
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

    /// Where in its hop the vocoder works.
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

    /// The output frames before a stretched clip first sounds that it has to be in the graph,
    /// with its value set, for its priming to be spread a step a hop, in a graph whose blocks are
    /// `max_block` frames at most. It is what the geometry gives at any speed, with transients
    /// kept: about 4 000 frames at the default.
    ///
    /// A clip that comes later sounds the same: what is left of its priming is done in the block
    /// that needs it, which for one stereo clip is some 150 µs at speed 1 and 330 µs at speed 4,
    /// and is counted as a late priming. A locate then a roll needs no lead:
    /// [`prepared`](crate::StretchedClipHandle::prepared) says when it is primed.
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
