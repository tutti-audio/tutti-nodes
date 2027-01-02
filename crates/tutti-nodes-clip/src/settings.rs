//! [`VocoderSettings`]: how a stretched clip's vocoder is built.

use crate::check::{ReadRequirements, VocoderReadRange};
use crate::error::ClipError;
use crate::processor::COMPOSE_AHEAD_FRAMES;
use tutti_dsp_stft::{ColaGeometry, HopSize, PlacedReads, StftGeometry, Transients, WindowLength};
use tutti_units::{SampleRate, Samples};

/// The default window and hop, in frames.
const WINDOW: usize = 1024;
const HOP: usize = 256;

/// The fastest a stretched clip reads, in whole source frames an output frame.
pub(crate) const FASTEST: usize = 4;

/// The speeds a vocoder reads at, in source frames a frame.
const VOCODER_SPEED_RANGE: (f64, f64) = (0.25, 4.0);

/// The source frames the detector reads in a priming at a speed of `speed`: what the frames over
/// the first output composed ahead reach, a margin past them, and a window and three hops more.
pub(crate) fn detector_span(window: usize, hop: usize, speed: usize) -> usize {
    let margin = window + 2 * hop;
    speed * (COMPOSE_AHEAD_FRAMES + window / 2 + margin + window) + window + 3 * hop
}

/// How the vocoder of a clip that keeps its pitch ([`ClipPitch::Kept`](crate::ClipPitch::Kept))
/// is built, and what it looks for.
///
/// The default is a window of 1024 frames at a hop of 256, and transients are kept.
///
/// # How a clip keeps its pitch
///
/// It reads its sound through a *phase vocoder* (which changes speed without pitch, by working on
/// short pieces of the sound) that keeps *transients*, the sharp attacks of drums, whole. Its time
/// map reads a quarter of a frame to four frames of the sound for each frame of output, and the
/// pitch is the sound's at any speed: to change the pitch, put a pitch shifter after the node.
/// Its ports, gain, fades and [`CLIP_FADE`](crate::CLIP_FADE) are those of any
/// [`Clip`](crate::Clip), and it adds no latency. It costs much more than a clip that follows its
/// speed. Stopped, [`ClipControls::is_ready`](crate::ClipControls::is_ready) answers once the
/// vocoder is primed for the beat, which takes [`lead`](Self::lead) frames of blocks.
///
/// ## Priming
///
/// Before the first frame it sounds, the node reads ahead for transients and runs the vocoder
/// frames that lie over that first one, so that it is as whole as any. It does that a step each
/// time the graph passes a hop edge of its own, from the moment it knows
/// where the clip next sounds: stopped, from the transport's beat; rolling, ahead of the clip's
/// start or of a loop's wrap into it. A clip has to be in the graph
/// [`lead`](Self::lead) frames before it sounds, or it is filled at unit step.
///
/// ## Starts at unit step
///
/// Where a clip has to sound and its vocoder is not primed for it, no block primes it: after a
/// seek of a rolling transport [not known far enough ahead](#jumps-while-it-sounds), a change of
/// the graph's latency, a
/// [`set`](crate::ClipControls::set) of other audio or another layout while it sounds, and for a
/// clip that came too late. The source itself is played at unit step from where the position is,
/// at its own pitch and with every attack whole, while the vocoder primes for a frame a few hops
/// on; there the two are crossfaded onto the position, linearly with gains summing to 1, over
/// [`CLIP_FADE`](crate::CLIP_FADE). The source played so is the *unit-step fill*. Such a start
/// has no stretch in it: at the default
/// window and hop the unit-step fill is 768 frames, 16 ms at 48 kHz, after which a clip at speed 2
/// has skipped 16 ms of its source, one at speed 4 48 ms, and one at speed 0.5 plays 8 ms of it a
/// second time. At speed 1 it is heard as a plain clip. Each counts as a [unprepared
/// start](crate::ClipLosses::unprepared_starts). Another seek before the unit-step fill ends places
/// the source at its target at once, so a dragged playhead is heard as the source in pieces at its
/// own pitch. A clip that starts inside a unit-step fill starts on its own first sample.
///
/// The unit-step fill goes through its source at its own pace, not the clip's, so an attack shortly
/// after such a start can be heard twice, or be skipped. At the default window and hop that reaches
/// about 3,300 frames past the start at speed 0.25, where the fill's 768 source frames are 3,072
/// frames of the clip, about 1,800 at speed 0.5 and 1,300 at 0.65. From there on a clip below speed
/// 1 keeps sharp attacks, such as a click or a hit, as the vocoder that takes over has looked ahead
/// for them. The looking does not help faint steps, and loses many: of 63 steps of a quiet sawtooth
/// 768 to 3,700 frames past the start, 13 are kept at speed 0.65, 19 at 0.8 and 22 at 0.95, where a
/// clip filled without looking kept 59, 60 and 63, and one that had played from long before keeps
/// 7, 11 and 8. Which faint attacks are found at all depends on where the time stretcher was
/// primed, as after a late page, so one can be kept sharp after one start and smeared after
/// another. At speeds over 1 it has not looked, as that reads more than a fill has time for, and it
/// can smear some attacks up to about 3,200 frames past the start over a few hundred frames. An app
/// avoids all of this by avoiding the unit-step fill: it starts the transport once
/// [`is_ready`](crate::ClipControls::is_ready) says so, or queues a seek [`lead`](Self::lead)
/// frames ahead.
///
/// A clip whose pages are not in after a seek is silent, its frames counted as missing, and is
/// filled at unit step from the first frame whose pages are in, at the position of that frame.
/// A queued seek primed for in time avoids the unit-step fill.
///
/// This is this crate's design, not a published method: a time stretcher in real time leaves the
/// frames before its first output to its caller.
///
/// ## Jumps while it sounds
///
/// A clip has a second vocoder for the jumps of the position that are known ahead: a queued seek
/// ([`At`](tutti_timeline::At) a frame, a beat or a line), a loop's wrap and a jump of the time
/// map. It is primed for the place jumped to while the first sounds, and the two are crossfaded on
/// the frame of the jump as a clip that follows its speed splices it: no unit-step fill, and no
/// attack lost. Priming takes [`lead`](Self::lead) frames of blocks, so a jump known later than
/// that, as a seek for the next block, or one that follows another sooner, as jumps of a map closer
/// than the lead, is filled at unit step as above. Where playback wraps sooner than a priming
/// takes, as in a loop shorter than the lead, the unit-step fill goes on: the source plays at unit
/// step, not stretched, until playback is out of it.
///
/// A jump of the time map is a segment that does not start where the one before it ended in the
/// source. A warp marker that only changes the speed is no jump: it is stretched through, with no
/// second vocoder and no unit-step fill, however close the markers are.
///
/// The second vocoder has buffers of its own from the start, whether or not a jump ever comes, and
/// works only while it primes: a clip that primes for a jump costs about two while it does.
///
/// A locate then a roll is primed before it sounds, and has no unit-step fill.
///
/// ## Changes that move what is read
///
/// A change under the playhead may move the place in the source that is read now: a
/// [`set`](crate::ClipControls::set) that moves the clip or changes its map, or a tempo map that
/// moves it. A new tempo from the playhead on, or from further ahead, moves nothing: the clip goes
/// on at the new speed, with no jump. A change of the tempo before the playhead moves a clip
/// whose map is in seconds, or that has no map: its place in the source is its speed times the
/// seconds from its start, so at 120 BPM and 48 kHz a change of `d` beats a minute to the tempo of
/// the `b` beats played moves it by about `200 * speed * b * d` source frames. It moves nothing of
/// a clip whose map is in beats, which is what to use where the tempo is played with.
///
/// The vocoder follows where its next frame, a hop on, is then between a hop behind the last one
/// and a window ahead of it, counting all that changes have moved since that one. A frame that
/// would have to go back is taken where the last one was, until the path is past it. While a drag
/// is followed, what is heard is behind it by about what it moves in a window.
///
/// Any other change is filled at unit step, and a tempo dragged with such a change at every block
/// is heard as the source for all of the drag, at its own pitch and level and not stretched. The
/// source read is not placed on the path again at each change. It reads on from where it was placed
/// for a fill's length, or until the path is further from it than a fill's length covers at the
/// path's speed, or a fill's length at speeds under 1: so it lags or leads the position by no more
/// than 768 source frames at speeds up to 1, and 3 072 at speed 4, at the default window and hop. A
/// seek, a loop's wrap, a jump of the time map, a clip moved and other audio place it at once.
/// Within two fills' lengths of the drag's end the clip is stretched again. At speeds near four a
/// hop of the path is nearly a window, and a small drag forward is filled at unit step.
///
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
    pub fn geometry(&self) -> Option<ColaGeometry> {
        self.geometry
    }

    /// How a clip reads with these settings.
    pub(crate) fn read_requirements(&self) -> ReadRequirements {
        ReadRequirements {
            speeds: VOCODER_SPEED_RANGE,
            vocoder_read_range: Some(self.read_range(self.transients == Transients::Preserve)),
        }
    }

    /// Returns the same settings if both build the same vocoder.
    pub(crate) fn builds_same_vocoder(&self, other: &Self) -> bool {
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
    /// A clip that comes later is [filled at unit step](Self#starts-at-unit-step) and counted as a
    /// unprepared start. A queued seek needs this notice too. A locate then a play needs no lead:
    /// [`is_ready`](crate::ClipControls::is_ready) says when it is primed.
    ///
    /// # Examples
    ///
    /// See the [type's example](VocoderSettings#examples).
    #[must_use]
    pub fn lead(&self, max_block: Samples) -> Samples {
        let (window, hop) = self.shape();
        // The frames that lie over the first output composed ahead.
        let frames = (window + COMPOSE_AHEAD_FRAMES - 2) / hop + 1;
        // What the detector reads before them, at each speed a step takes a number of hops at.
        let detector = (1..=FASTEST)
            .map(|speed| {
                detector_span(window, hop, speed)
                    .div_ceil(hop)
                    .div_ceil(2 * speed)
            })
            .max()
            .unwrap_or(0);
        Samples::new((detector + frames) * hop + COMPOSE_AHEAD_FRAMES + max_block.get())
    }

    /// What a vocoder built so reads beside a clip's path, looking for transients or not.
    pub(crate) fn read_range(&self, detects: bool) -> VocoderReadRange {
        let transients = if detects {
            Transients::Preserve
        } else {
            Transients::Off
        };
        // The reads are counted in frames, whatever the rate.
        VocoderReadRange {
            reads: PlacedReads::new(self.geometry_at(SampleRate::HZ_48000), transients),
            has_transient_detector: detects,
            priming_frames: self.lead(Samples::ZERO).get(),
        }
    }

    /// The geometry at `rate`.
    pub(crate) fn geometry_at(&self, rate: SampleRate) -> ColaGeometry {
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
