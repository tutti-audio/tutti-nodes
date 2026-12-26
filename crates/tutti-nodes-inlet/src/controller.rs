//! The loop that turns a ring's fill into the ratio the following inlet reads it at.

use tutti_units::{Hz, SampleRate, Samples, Unit};

/// The input frames the following inlet reads for each output frame: `1` is the producer's
/// nominal rate, and the clock drift the inlet corrects is the distance from it.
///
/// The range is `0.999..=1.001`, that is 1000 ppm either way: a crystal is within some tens of ppm of
/// its nominal rate, so the band holds every real clock with room to spare, and the resampler
/// behind it stays so close to unity that its response does not move. The drift the loop follows
/// as its model says is about 880 ppm: its ratio overshoots a drift `d` by 13.5%, and a drift past
/// the band pins the ratio at its end. [`new`](Self::new) refuses
/// NaN and anything outside the range; [`clamped`](Self::clamped) limits a number to it.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Unit, bytemuck::NoUninit)]
#[unit(range(min = 0.999, max = 1.001, neutral = 1.0), Atomic)]
pub struct ClockRatio(f64);

impl ClockRatio {
    /// The ratio of a producer that runs at the nominal rate.
    pub const UNITY: Self = Self(1.0);

    /// The ratio as parts per million away from [`UNITY`](Self::UNITY): positive when the inlet
    /// reads faster than the nominal rate, which is when its producer's clock runs fast.
    #[must_use]
    pub fn to_ppm(self) -> f64 {
        (self.0 - 1.0) * 1e6
    }
}

/// The corner of each pole of the low-pass on the error, in natural frequencies of the loop.
/// Ten leaves the loop's poles real or well damped and takes the sawtooth of 2048-frame pushes
/// at 48 kHz under 10 ppm at the default bandwidth; twice that would leave it at 31 ppm.
const FILTER_CORNER: f64 = 10.0;

/// The most a block may span of the loop's time constant: `w B` is kept to at most this,
/// so the integration step stays small against the loop's own time.
const MAX_STEP: f64 = 0.25;

/// The natural frequency of a [`FillController`]'s loop: `0.001..=1` Hz.
/// [`new`](Self::new) refuses NaN and anything outside the range.
#[derive(Clone, Copy, Debug, PartialEq, Unit)]
#[unit(range(
    what = "a bandwidth from 0.001 to 1 Hz",
    valid = |raw| raw.get() >= 0.001 && raw.get() <= 1.0
))]
#[cfg_attr(feature = "serde", unit(Serde))]
pub struct LoopBandwidth(Hz);

impl LoopBandwidth {
    /// The slowest bandwidth, 0.001 Hz.
    pub const MIN: Self = Self(Hz::new(0.001));
    /// The fastest bandwidth, 1 Hz.
    pub const MAX: Self = Self(Hz::new(1.0));
    /// The bandwidth of a controller that is given none: 0.05 Hz, slow enough to follow the
    /// drift of a clock and not the jitter of a block.
    pub const DEFAULT: Self = Self(Hz::new(0.05));
}

impl Default for LoopBandwidth {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A PI loop from a buffer's fill to a read ratio.
///
/// # Model
///
/// Per output frame the fill `f` gains what the producer writes and loses what the
/// resampler reads, `r` input frames, so with `e = f - target` and a producer that writes
/// `1 + d` frames per output frame, `e' = (1 + d) - r` per frame. The controller reads
/// `r = 1 + u`, with `e` measured from the set point, the fill the loop keeps, and
///
/// ```text
/// v = e through two one-pole low-passes, each with its corner at 10 w
/// u = kp v + ki * (sum of v over the frames so far)
/// ```
///
/// where `w = 2 pi bandwidth / rate` radians per frame is the loop's natural frequency,
/// `kp = 2 w` and `ki = w^2`: a critically damped second-order loop, behind a filter fast enough
/// not to move it far. A block of `B` frames moves each pole by `1 - e^(-10 w B)` of its distance
/// and adds `ki B v` to the sum. The form is Fons Adriaensen's for adaptive resampling
/// ("Controlling adaptive resampling", Linux Audio Conference 2012, section 3.3, and
/// zita-ajbridge's `Jackclient::setloop`), with the filter's corner at half the figure used there.
///
/// # The set point
///
/// The controller takes its set point from the fill itself: for the first second of frames it
/// observes (`rate` of them, to the end of the block that completes them) it answers `1` plus
/// what it has learned, without closing the loop, and then keeps the mean of the fills it saw,
/// each weighted by its block, to the nearest frame: the fill is in whole frames, and a loop
/// asked for a fraction of one would move the read to and fro to make it. The loop closes on an
/// error of nothing and an empty low-pass, so the ratio does not jump. A reader that starts on a full ring is at the top of the sawtooth of
/// its producer's pushes, and a set point there would raise the whole sawtooth at the end of the
/// band for as long as that takes; the mean is where the fill already is.
///
/// A sawtooth of depth `D` frames and period `T` frames moves the mean of `W` frames by at most
/// `D T / (8 W)`: 11 frames for pushes of 2048 and `W` of 48 000. A producer `d` fast moves the
/// fill `d W` frames in the second, so the set point is `d W / 2` under the fill at which the loop
/// closes, 24 frames at 1000 ppm, which the loop takes back with the drift it then learns.
///
/// [`hold`](Self::hold) gives the set point instead, and the loop is closed from then.
///
/// # Response
///
/// With `x = s / w`, the error of a producer that starts `d` fast, against a set point the loop
/// has from its first block, is `E = d (1 + x / 10)^2 /
/// (w^2 q(x))`, `q(x) = x^2 (1 + x / 10)^2 + 2 x + 1`, so `e(t) = (d / w) * sum of
/// R e^(x w t)` over the four roots `x` of `q`, with `R = (1 + x / 10)^2 / q'(x)`:
///
/// | root `x` | `R` |
/// |---|---|
/// | -0.727560 | 1.014993 |
/// | -2.763932 +- 1.536450 j | -0.503115 +- 0.378508 j |
/// | -13.744576 | -0.008762 |
///
/// The error peaks at `0.452 d / w` frames at `w t = 0.82` (3.5 frames for 50 ppm at 48 kHz and
/// the default bandwidth), is under 1% of that after `8 / w`, and the ratio approaches `1 + d`,
/// overshooting it by up to 22% of `d`. So a producer that drifts by more than 810 ppm drives the
/// ratio into the end of the [`ClockRatio`] band and the response is no longer the one above. The
/// time constant is `1 / w`, 3.2 seconds by default. An error `e0` already there when the loop
/// closes adds `e0` times the derivative of that response with respect to `w t`, in frames.
///
/// # What the fill's steps do to the ratio
///
/// The fill is read in whole frames at the start of a block, so it steps: by a frame as the
/// resampler reads, and by the whole of a producer's push when one arrives. The filter's corner,
/// 0.5 Hz at the default, takes out the steps that come faster than that: the sawtooth of pushes
/// of up to 2048 frames at 48 kHz (23 Hz and up) swings the ratio by under 10 ppm peak to peak,
/// where the fill read without the filter swings it by the whole band.
///
/// It cannot take out a slow beat. A push is seen at the first block that starts after it, so
/// where the producer's clock drifts against the graph's, or its pushes and the blocks have
/// lengths near a whole ratio, the block in which pushes are seen moves through the pattern
/// slowly and the fill carries a second sawtooth, as deep as the block (or the difference of the
/// lengths, up to a whole push where they are equal) and as slow as the drift. The ratio swings
/// with it: several hundred ppm for a producer 500 ppm off in blocks of 64 frames, and 1000 ppm
/// and more where pushes and blocks are of one length. No filter of the fill removes it; it needs
/// the times of the pushes, finer than a block, which this controller is not given.
///
/// The bandwidth moves the filter with it, and the pushes get through a wider loop: level with the
/// graph in blocks of 64, pushes of 1024 frames swing the ratio by 1 ppm at 0.05 Hz, 60 ppm at
/// 0.2 Hz and nearly half the band at 0.5 Hz; at 1 Hz pushes of 512 frames swing it by half the
/// band and pushes of 1024 by the whole of it. A bandwidth below the default has the swing under
/// 1 ppm.
///
/// # Range
///
/// The ratio is kept within the [`ClockRatio`] band, and the sum stops where the clamped ratio
/// stops so it does not wind up. A drift past the band is a fill that grows or falls without
/// bound, which a ring shows as a push it refuses or frames it lacks.
///
/// The ratio is input frames per output frame: the one quantity the fill loop and the
/// resampler share, with no sample rate or pitch in it. The rate in [`new`](Self::new) turns
/// the bandwidth in hertz into radians per frame; the block cadence is the argument of
/// [`observe`](Self::observe), so the controller holds no clock.
///
/// ```
/// use tutti_nodes_inlet::{ClockRatio, FillController};
/// use tutti_units::{SampleRate, Samples};
///
/// let mut controller = FillController::new(SampleRate::HZ_48000);
/// // A second of a fill of 512 frames is read at the nominal rate, and gives the set point.
/// for _ in 0..750 {
///     assert_eq!(controller.observe(Samples::new(512), Samples::new(64)), ClockRatio::UNITY);
/// }
/// assert_eq!(controller.set_point(), Some(Samples::new(512)));
/// assert_eq!(controller.observe(Samples::new(512), Samples::new(64)), ClockRatio::UNITY);
/// // A fill over it reads faster, to draw it down.
/// assert!(controller.observe(Samples::new(600), Samples::new(64)) > ClockRatio::UNITY);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FillController {
    /// The fill the loop keeps, frames; `None` while the first second is averaged.
    set_point: Option<f64>,
    /// The fills observed times their blocks, and the blocks, while there is no set point.
    sum: f64,
    span: f64,
    rate: SampleRate,
    bandwidth: LoopBandwidth,
    /// `ki` times the filtered error summed over the frames so far: the ratio offset the loop
    /// has learned, dimensionless.
    integral: f64,
    /// The error behind the first and the second pole of the low-pass, frames.
    filtered: [f64; 2],
}

impl FillController {
    /// A controller at the output `rate`, with the [`LoopBandwidth::DEFAULT`], which takes its
    /// set point from the first second of fills it observes.
    #[must_use]
    pub const fn new(rate: SampleRate) -> Self {
        Self {
            set_point: None,
            sum: 0.0,
            span: 0.0,
            rate,
            bandwidth: LoopBandwidth::DEFAULT,
            integral: 0.0,
            filtered: [0.0; 2],
        }
    }

    /// The loop bandwidth, its natural frequency.
    #[must_use]
    pub const fn with_bandwidth(mut self, bandwidth: LoopBandwidth) -> Self {
        self.bandwidth = bandwidth;
        self
    }

    /// The fill the loop keeps: `None` until the controller has one.
    #[must_use]
    pub fn set_point(&self) -> Option<Samples> {
        self.set_point.map(|frames| Samples::new(frames as usize))
    }

    /// Keeps `fill` from the next observation on, with no averaging, and keeps what the loop
    /// learned.
    pub fn hold(&mut self, fill: Samples) {
        self.restart();
        self.set_point = Some(fill.get() as f64);
    }

    /// Forgets the set point and the errors in the low-pass and keeps what the loop learned, the
    /// producer's clock: for a fill that starts again after a gap. The next second of fills gives
    /// the set point, read at the learned ratio.
    pub fn restart(&mut self) {
        self.set_point = None;
        self.sum = 0.0;
        self.span = 0.0;
        self.filtered = [0.0; 2];
    }

    /// Forgets the set point and what the loop learned.
    pub fn reset(&mut self) {
        self.integral = 0.0;
        self.restart();
    }

    /// The ratio to read the next block at, given the `fill` observed and the `block` of
    /// output frames the last ratio ran for. No allocation.
    ///
    /// The bandwidth is kept under a quarter of the block rate (`w B <= 1/4`) so a long
    /// block does not make the loop unstable.
    #[must_use]
    pub fn observe(&mut self, fill: Samples, block: Samples) -> ClockRatio {
        let span = block.get() as f64;
        let Some(set_point) = self.set_point else {
            self.sum += fill.get() as f64 * span;
            self.span += span;
            if self.span >= self.rate.get() {
                self.set_point = Some((self.sum / self.span).round());
            }
            return ClockRatio::clamped(1.0 + self.integral);
        };
        let error = fill.get() as f64 - set_point;
        let omega = self
            .bandwidth
            .get()
            .to_radians_per_frame(self.rate)
            .get()
            .min(MAX_STEP / span.max(1.0));
        let pole = -(-FILTER_CORNER * omega * span).exp_m1();
        let [first, second] = &mut self.filtered;
        *first += pole * (error - *first);
        *second += pole * (*first - *second);
        let error = *second;
        let limit = ClockRatio::MAX.get() - 1.0;
        self.integral = (self.integral + omega * omega * span * error).clamp(-limit, limit);
        let ratio = 1.0 + 2.0 * omega * error + self.integral;
        ClockRatio::clamped(ratio)
    }
}
