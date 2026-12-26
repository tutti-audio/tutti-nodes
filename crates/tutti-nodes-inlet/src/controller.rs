//! The loop that turns a queue's fill into the speed the following inlet reads it at.

use tutti_units::{Hz, SampleRate, Samples, Unit};

/// How fast a [`FollowingInlet`](crate::FollowingInlet) reads its queue: input samples for each
/// output sample.
///
/// 1 is the producer's nominal speed. A producer whose clock runs fast gives a ratio a little
/// above 1. It is kept from 0.999 to 1.001, which is 1000 parts per million (ppm) either way. A
/// sound card's clock is within some tens of ppm of its rate, so this has room to spare.
///
/// The loop goes past the ratio it is looking for before it comes to rest there, by up to 22% of
/// the drift. So a drift of up to about 810 ppm is followed smoothly, and a larger one holds the
/// ratio at the end of the range.
///
/// `new` returns `None` for NaN or a value outside the range, and `clamped` limits a number to it.
///
/// # Examples
///
/// ```
/// use tutti_nodes_inlet::ClockRatio;
///
/// let fast = ClockRatio::new(1.0001).unwrap(); // 100 ppm fast
/// assert!((fast.to_ppm() - 100.0).abs() < 1e-6);
/// assert_eq!(ClockRatio::new(1.01), None);
/// assert_eq!(ClockRatio::clamped(1.01).get(), 1.001);
/// ```
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Unit, bytemuck::NoUninit)]
#[unit(range(min = 0.999, max = 1.001, neutral = 1.0), Atomic)]
pub struct ClockRatio(f64);

impl ClockRatio {
    /// The ratio of a producer that runs at exactly its nominal speed.
    pub const UNITY: Self = Self(1.0);

    /// Returns the distance from [`UNITY`](Self::UNITY) in parts per million.
    ///
    /// Positive means that the producer's clock runs fast. See [`ClockRatio`] for an example.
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
/// How quickly a [`FollowingInlet`](crate::FollowingInlet) reacts to its producer: from 0.001 to
/// 1 Hz.
///
/// A low value follows the slow drift of a clock and ignores the unevenness of each write. A higher
/// one catches up sooner but lets more of that unevenness into the speed, and so into the pitch.
/// Keep the default unless you have a reason.
///
/// # Examples
///
/// ```
/// use tutti_nodes_inlet::LoopBandwidth;
/// use tutti_units::Hz;
///
/// assert_eq!(LoopBandwidth::default(), LoopBandwidth::DEFAULT);
/// assert!(LoopBandwidth::new(Hz::new(0.2)).is_some());
/// assert!(LoopBandwidth::new(Hz::new(5.0)).is_none());
/// ```
#[cfg_attr(feature = "serde", unit(Serde))]
pub struct LoopBandwidth(Hz);

impl LoopBandwidth {
    /// The slowest bandwidth, 0.001 Hz.
    pub const MIN: Self = Self(Hz::new(0.001));
    /// The fastest bandwidth, 1 Hz.
    pub const MAX: Self = Self(Hz::new(1.0));
    /// The default, 0.05 Hz.
    pub const DEFAULT: Self = Self(Hz::new(0.05));
}

impl Default for LoopBandwidth {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The control loop of a [`FollowingInlet`](crate::FollowingInlet): from how full a queue is, it
/// works out how fast to read it.
///
/// You need this only to build such a reader of your own. The *fill* is the number of samples
/// waiting in the queue. When it rises, the producer is running fast, and the controller answers
/// with a [`ClockRatio`] above 1.
///
/// Call [`observe`](Self::observe) once for each block of output. The controller first observes for
/// one second, answering 1, and takes the average fill of that second as the *set point*, the fill
/// it keeps from then on. [`hold`](Self::hold) gives it a set point instead.
///
/// # Examples
///
/// A queue with a steady 512 samples, then a fuller one:
///
/// ```
/// use tutti_nodes_inlet::{ClockRatio, FillController};
/// use tutti_units::{SampleRate, Samples};
///
/// let mut controller = FillController::new(SampleRate::HZ_48000);
/// let block = Samples::new(64);
///
/// // One second at 48 kHz is 750 blocks of 64. The ratio stays at 1.
/// for _ in 0..750 {
///     assert_eq!(controller.observe(Samples::new(512), block), ClockRatio::UNITY);
/// }
/// assert_eq!(controller.set_point(), Some(Samples::new(512)));
///
/// // More than the set point: read faster, to draw the queue down.
/// assert!(controller.observe(Samples::new(600), block) > ClockRatio::UNITY);
/// ```
///
/// # How fast it responds
///
/// The loop's time constant is `1 / (2 pi bandwidth)`, about 3.2 seconds by default. A producer
/// that drifts by a fraction `d` moves the fill at most `0.452 d / w` samples off the set point,
/// with `w = 2 pi bandwidth / rate` in radians per sample: 3.5 samples for 50 ppm at 48 kHz and
/// the default. The error is under 1% of that peak after `8 / w` samples.
///
/// The ratio approaches `1 + d` and overshoots it by up to 22% of `d`. Past the ends of the
/// [`ClockRatio`] range the ratio stays at the end, and the queue fills or runs dry.
///
/// A very long block lowers the bandwidth in use, so that `w` times the block is at most 1/4.
///
/// # Uneven writes
///
/// A producer writes in lumps, so the fill is a sawtooth. A filter keeps it out of the ratio: at
/// the default bandwidth, writes of up to 2048 samples at 48 kHz move the ratio by under 10 ppm.
///
/// A second, slow sawtooth remains when the producer drifts, or when its writes and the output
/// blocks have nearly a whole ratio of lengths. It can move the ratio by several hundred ppm (500
/// ppm of drift, blocks of 64), or about 1000 ppm where writes and blocks are equally long. No
/// filter of the fill removes it, since that needs the time of each write.
///
/// A wider bandwidth lets more of the writes through. In blocks of 64, a producer at the nominal
/// speed writing 1024 samples at a time swings the ratio by 1 ppm at 0.05 Hz, 60 ppm at 0.2 Hz and
/// nearly half the range at 0.5 Hz. At 1 Hz, writes of 512 samples swing it by half the range and
/// writes of 1024 by all of it. Below the default bandwidth the swing is under 1 ppm.
///
/// # Algorithm
///
/// The error is the fill minus the set point. It passes two one-pole low-passes, each with its
/// corner at `10 w`, giving `v`. The ratio is `1 + kp v + ki (sum of v over the samples so far)`,
/// with `kp = 2 w` and `ki = w^2`, a critically damped second-order loop. The sum stops growing
/// where the ratio reaches the end of its range.
///
/// The form is that of Fons Adriaensen, "Controlling adaptive resampling" (Linux Audio Conference
/// 2012, section 3.3, and `Jackclient::setloop` in zita-ajbridge), with the filter's corner at half
/// the figure used there.
///
/// With the set point given from the first block and a producer that starts `d` fast, the error is
/// `e(t) = (d / w) sum of R e^(x w t)` over the roots `x` of `x^2 (1 + x/10)^2 + 2x + 1`, with
/// `R = (1 + x/10)^2 / q'(x)` for that polynomial `q`:
///
/// | root `x` | `R` |
/// |---|---|
/// | -0.727560 | 1.014993 |
/// | -2.763932 +- 1.536450 j | -0.503115 +- 0.378508 j |
/// | -13.744576 | -0.008762 |
///
/// An error `e0` already there when the loop closes adds `e0` times the derivative of that
/// response with respect to `w t`, in samples.
///
/// The set point is rounded to a whole sample, as the fill is. A sawtooth `D` samples deep with
/// period `T` moves the average of `W` samples by at most `D T / (8 W)`: 11 samples for writes of
/// 2048 and one second at 48 kHz. A producer `d` fast moves the fill `d W` samples in that second,
/// so the set point is `d W / 2` under the fill where the loop closes (24 samples at 1000 ppm),
/// which the loop makes up once it has learned the drift.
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
    /// Creates a controller for output at `rate`, with the [`LoopBandwidth::DEFAULT`].
    ///
    /// See [`FillController`] for an example.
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

    /// Sets how quickly the loop reacts.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_inlet::{FillController, LoopBandwidth};
    /// use tutti_units::{Hz, SampleRate};
    ///
    /// let quick = LoopBandwidth::new(Hz::new(0.2)).unwrap();
    /// let controller = FillController::new(SampleRate::HZ_48000).with_bandwidth(quick);
    /// assert_eq!(controller.set_point(), None);
    /// ```
    #[must_use]
    pub const fn with_bandwidth(mut self, bandwidth: LoopBandwidth) -> Self {
        self.bandwidth = bandwidth;
        self
    }

    /// Returns the fill the loop keeps, or `None` while it has none yet.
    #[must_use]
    pub fn set_point(&self) -> Option<Samples> {
        self.set_point.map(|frames| Samples::new(frames as usize))
    }

    /// Keeps the queue at `fill` from the next observation on, without observing for a second
    /// first.
    ///
    /// What the loop learned about the producer's clock is kept.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_inlet::{ClockRatio, FillController};
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let mut controller = FillController::new(SampleRate::HZ_48000);
    /// controller.hold(Samples::new(512));
    ///
    /// // Under the set point: read slower, to let the queue fill.
    /// assert!(controller.observe(Samples::new(100), Samples::new(64)) < ClockRatio::UNITY);
    /// ```
    pub fn hold(&mut self, fill: Samples) {
        self.restart();
        self.set_point = Some(fill.get() as f64);
    }

    /// Forgets the set point, and keeps what the loop learned about the producer's clock.
    ///
    /// Use it when the queue starts again after a gap. The next second of observations gives a new
    /// set point, read at the learned speed.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_inlet::FillController;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let mut controller = FillController::new(SampleRate::HZ_48000);
    /// controller.hold(Samples::new(512));
    /// controller.restart();
    /// assert_eq!(controller.set_point(), None);
    /// ```
    pub fn restart(&mut self) {
        self.set_point = None;
        self.sum = 0.0;
        self.span = 0.0;
        self.filtered = [0.0; 2];
    }

    /// Forgets the set point and everything the loop learned.
    pub fn reset(&mut self) {
        self.integral = 0.0;
        self.restart();
    }

    /// Returns the ratio to read the next block at.
    ///
    /// `fill` is the number of samples in the queue now, and `block` the number of output samples
    /// the previous ratio was used for. It does not allocate. See [`FillController`] for an
    /// example.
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
