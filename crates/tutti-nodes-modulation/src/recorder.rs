//! Recording a control signal as breakpoints.

use std::fmt;
use tutti_buffers::{ChannelCount, ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::{Breakpoint, Law};
use tutti_nodes_tap::{AudioTap, AudioTapReader, Pull};
use tutti_timeline::{Playback, Transport};
use tutti_units::{Frame, Losses, Samples};

/// The frames one read of the tap's ring takes at the most.
const CHUNK: usize = 512;

/// Records a signal as a curve over the beats of a song.
///
/// The recorder comes with a *tap*, a node you wire the signal into. The tap copies the signal into
/// a buffer, and [`drain`](Self::drain), on your own thread, turns the buffer into points.
///
/// While the song plays, you get one [`Breakpoint`] for each frame that is a multiple of the
/// recorder's period, counted from frame 0 of the graph's outputs. It holds the beat of the song
/// there, the signal's value and a straight line to the next point. A sample that is not finite
/// gives no point. A period of one block gives a point for each block.
///
/// What you do with the points is up to your program. `BreakpointCurve::try_from` takes points
/// whose beats never go back, so split a take at a loop wrap or a seek back first.
///
/// # Which transport to give
///
/// [`drain`](Self::drain) asks the transport you give it for each frame's beat. It must be the one
/// the frames were rendered with, so drain before you publish another. Frames from before the song
/// started playing (`Playback::Playing::since`) and frames of a stopped song give no point.
///
/// # Examples
///
/// A signal that rises over two seconds is recorded at 120 beats a minute, and the 188 points
/// simplify to a line of two:
///
/// ```
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_modulation::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_modulation::{AutomationRecorder, BreakpointCurve};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let song = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
///
/// let (mut tap, mut recorder) =
///     AutomationRecorder::<f32>::new(Samples::new(4096), Samples::new(512));
/// let mut rig = NodeRig::prepare(&mut tap, RenderConfig::default())?;
/// let signal = rig.declaration().audio_inputs().iter().next().unwrap().0;
/// let mut points = Vec::new();
/// for block in 0..188_u64 {
///     let start = block * 512;
///     for (i, sample) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///         *sample = (start + i as u64) as f32 / 96_000.0;
///     }
///     # let at = OutputFrame::new(Frame::new(start), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), at)?; // the audio thread's part
///     recorder.drain(&song, &mut points); // yours, often enough that the buffer never fills
/// }
/// assert_eq!(points.len(), 188);
/// let curve = BreakpointCurve::try_from(points)?.simplify(1e-3);
/// assert_eq!(curve.points().len(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct AutomationRecorder<F: Float> {
    reader: AudioTapReader<F>,
    /// The frames between two points.
    every: u64,
    chunk: [F; CHUNK],
}

impl<F: Float> fmt::Debug for AutomationRecorder<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutomationRecorder")
            .field("every", &self.every)
            .field("reader", &self.reader)
            .finish_non_exhaustive()
    }
}

impl<F: Float> AutomationRecorder<F> {
    /// Creates a tap to wire a mono signal into, and its recorder.
    ///
    /// The tap's buffer holds `capacity` frames, and the recorder gives a point every `every`
    /// frames (at least 1). The buffer must hold what is rendered between two calls of
    /// [`drain`](Self::drain).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_modulation::AutomationRecorder;
    /// use tutti_units::{Losses, Samples};
    ///
    /// // Room for a second at 48 kHz, a point every 10 ms.
    /// let (_tap, recorder) = AutomationRecorder::<f32>::new(Samples::new(48_000), Samples::new(480));
    /// assert_eq!(recorder.losses(), Losses::ZERO);
    /// ```
    #[must_use]
    pub fn new(capacity: Samples, every: Samples) -> (AudioTap<F>, Self) {
        let (tap, reader) = AudioTap::new(ChannelMap::MONO, capacity);
        let recorder = Self {
            reader,
            every: every.get().max(1) as u64,
            chunk: [F::default(); CHUNK],
        };
        (tap, recorder)
    }

    /// Returns how many frames were lost because the buffer was full. They give no point.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.reader.losses()
    }

    /// Empties the buffer and appends the points of its frames to `points`, in order.
    ///
    /// It never waits. It can allocate, so do not call it on the audio thread.
    ///
    /// See [`AutomationRecorder`] for an example.
    pub fn drain(&mut self, transport: &Transport, points: &mut Vec<Breakpoint>) {
        while let Ok(into) = PlanesMut::new(&mut self.chunk, ChannelCount::MONO)
            && let Pull::Ready(span) = self.reader.pull(into)
        {
            let start = span.start;
            for (frames, now) in transport.spans(start..start + span.frames) {
                let Playback::Playing { since, .. } = now.playback() else {
                    continue;
                };
                let mut frame = frames.start.max(since).get().next_multiple_of(self.every);
                while frame < frames.end.get() {
                    let value = self.chunk[(frame - start.get()) as usize].to_f64();
                    if value.is_finite() {
                        points.push(Breakpoint {
                            at: now.position_at(Frame::new(frame)).beat,
                            value,
                            to_next: Law::Linear,
                        });
                    }
                    frame += self.every;
                }
            }
        }
    }
}
