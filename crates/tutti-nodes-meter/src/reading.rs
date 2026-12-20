//! The reading a gauge holds: a level and the output frame it covers, in one 8-byte word.

use bytemuck::NoUninit;
use core::marker::PhantomData;
use std::sync::Arc;
use tutti_graph_node::PrepareError;
use tutti_rt_metrics::{Gauge, GaugeWriter};
use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
use tutti_units::{Bipolar, Db, Frame};

/// A quantity a [`Reading`] holds in 16 bits.
///
/// The steps `i16::MIN` and `i16::MIN + 1` are the two readings every quantity has besides its
/// values: "nothing measured yet" and silence.
pub trait Quantised: Copy + 'static {
    /// The value at `steps`, or `None` for the step that stands for no reading. A step that
    /// stands for silence reads as the quantity's silence.
    #[must_use]
    fn from_steps(steps: i16) -> Option<Self>;

    /// The step nearest `self`: a value past the range saturates, and a silent or non-finite one
    /// is the silence step.
    #[must_use]
    fn to_steps(self) -> i16;
}

/// The step of "nothing measured yet".
const NONE: i16 = i16::MIN;
/// The step of silence.
const SILENCE: i16 = i16::MIN + 1;
/// The largest magnitude of a value's step.
const LARGEST: i16 = i16::MAX;

/// A level in steps of 0.01 dB, from -327.65 dB to 327.67 dB; silence is `-inf`.
impl Quantised for Db {
    fn from_steps(steps: i16) -> Option<Self> {
        match steps {
            NONE => None,
            SILENCE => Some(Self::new(f64::NEG_INFINITY)),
            steps => Some(Self::new(f64::from(steps) / 100.0)),
        }
    }

    fn to_steps(self) -> i16 {
        let db = self.get();
        if db.is_nan() || db <= f64::from(SILENCE) / 100.0 {
            SILENCE
        } else {
            // The cast saturates; the clamp keeps a step off the two the readings own.
            ((db * 100.0).round() as i16).clamp(SILENCE + 1, LARGEST)
        }
    }
}

/// A value from -1 to 1 in steps of 1/32000.
impl Quantised for Bipolar {
    fn from_steps(steps: i16) -> Option<Self> {
        match steps {
            NONE | SILENCE => None,
            steps => Some(Self::clamped(f64::from(steps) / 32_000.0)),
        }
    }

    fn to_steps(self) -> i16 {
        (self.get() * 32_000.0).round() as i16
    }
}

/// A quantity and the output frame it covers, in the one 8-byte word a
/// [`Gauge`] holds, so a reader never sees a level with another
/// reading's frame.
///
/// [`frame`](Self::frame) is the output frame the reading is current at: the measurement covers
/// every frame before it. It is the graph's output frame of the block's end, so an app compares
/// it with the frame the session is playing and delays what it shows by the difference. The frame
/// has 48 bits (186 years at 48 kHz) and saturates past them. The quantity has 16 bits
/// ([`Quantised`]): a level to 0.01 dB.
///
/// ```
/// use tutti_nodes_meter::Reading;
/// use tutti_units::{Db, Frame};
///
/// let reading = Reading::new(Frame::new(48_000), Some(Db::new(-3.01)));
/// assert_eq!(reading.frame(), Frame::new(48_000));
/// assert_eq!(reading.value(), Some(Db::new(-3.01)));
/// assert_eq!(Reading::<Db>::none().value(), None);
/// ```
#[repr(transparent)]
#[derive(Clone, Copy, Debug, NoUninit)]
pub struct Reading<Q>
where
    Q: Quantised,
{
    word: Word,
    quantity: PhantomData<fn() -> Q>,
}

/// The 8 bytes of a reading: the frame, low 32 bits then high 16, and the quantity's step.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
struct Word {
    frame_low: u32,
    frame_high: u16,
    steps: i16,
}

impl<Q: Quantised> PartialEq for Reading<Q> {
    fn eq(&self, other: &Self) -> bool {
        self.word == other.word
    }
}

impl<Q: Quantised> Reading<Q> {
    /// The reading of `value` at `frame`; `None` is a reading of nothing yet, as a loudness
    /// before its window has filled.
    #[must_use]
    pub fn new(frame: Frame, value: Option<Q>) -> Self {
        let frame = frame.get().min((1 << 48) - 1);
        Self {
            word: Word {
                frame_low: frame as u32,
                frame_high: (frame >> 32) as u16,
                steps: value.map_or(NONE, Q::to_steps),
            },
            quantity: PhantomData,
        }
    }

    /// Nothing measured, at frame 0: what a gauge holds until the node writes it.
    #[must_use]
    pub fn none() -> Self {
        Self::new(Frame::ZERO, None)
    }

    /// The output frame the reading is current at.
    #[must_use]
    pub fn frame(self) -> Frame {
        Frame::new(u64::from(self.word.frame_low) | u64::from(self.word.frame_high) << 32)
    }

    /// The quantity, to the step the reading holds it in, or `None` before anything was measured.
    #[must_use]
    pub fn value(self) -> Option<Q> {
        Q::from_steps(self.word.steps)
    }
}

/// The request flag a [`Reset`] raises.
const CLEAR: RequestFlag = RequestFlag::new(0).unwrap();

/// The request an app raises to start a meter's measurement again: a true peak's hold, a
/// loudness's integrated reading and loudness range. Clones share the request; the node takes it
/// at its next block.
///
/// ```
/// use tutti_nodes_meter::Reset;
///
/// let reset = Reset::new();
/// reset.request();
/// ```
#[derive(Clone, Debug, Default)]
pub struct Reset(Arc<AtomicRequestFlags>);

impl Reset {
    /// A request that nothing has raised. Allocates; call it on the control side.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the node to start again. Wait-free, from any thread.
    pub fn request(&self) {
        self.0.raise(CLEAR);
    }

    /// Whether a request was raised since the last call, and clears it. The audio thread calls
    /// it once per block.
    pub(crate) fn take(&self) -> bool {
        self.0.take().contains(CLEAR)
    }
}

/// A gauge whose writer is not taken yet: a node takes the writer with [`writer`] when it is
/// prepared. Allocates; call it on the control side.
pub(crate) fn cell<U: NoUninit>(initial: U) -> Gauge<U> {
    let (writer, gauge) = tutti_rt_metrics::gauge(initial);
    drop(writer);
    gauge
}

/// The writer of `gauge`, taken for the processor of a node being prepared.
///
/// # Errors
///
/// [`PrepareError`] when a processor already writes the gauge: a meter has one at a time.
pub(crate) fn writer<U: NoUninit>(gauge: &Gauge<U>) -> Result<GaugeWriter<U>, PrepareError> {
    gauge.reopen().ok_or_else(|| {
        PrepareError::failed("a meter has one processor at a time, and one still writes its gauges")
    })
}
