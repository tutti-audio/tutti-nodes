//! Recording a control signal as breakpoints.

use std::fmt;
use tutti_buffers::{ChannelCount, ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::{Breakpoint, Law};
use tutti_nodes_tap::{AudioTap, AudioTapReader, Pull};
use tutti_timeline::{Playback, Transport};
use tutti_units::{Frame, Losses, Samples};

/// The frames one read of the tap's ring takes at the most.
const CHUNK: usize = 512;

/// Records a mono control signal as breakpoints on the beat timeline: the reading end of an
/// [`AudioTap`] the signal is wired into.
///
/// While the transport plays, [`drain`](Self::drain) gives one [`Breakpoint`] for each frame of the
/// signal that is a multiple of the recorder's period, counted from frame 0 of the graph's
/// outputs: the beat the transport reads at the frame, the signal's value there, and
/// [`Law::Linear`] to the next. A period of one block gives a point a block. A sample that is not
/// finite gives none.
///
/// What the points become is the app's: `BreakpointCurve::try_from` takes a list whose beats do not
/// go back, so a list recorded over a loop wrap or a seek back is split there first. How a take
/// replaces the points of a curve (touch, latch) is the app's too.
///
/// # The transport to give
///
/// `drain` reads a frame's beat from the transport it is given, so it must be the one the frames
/// were rendered under: drain before publishing another. Frames from before the frame a playing
/// transport counts from (`Playback::Playing::since`), which were rendered under one before it, and
/// frames drained under a stopped transport give no point.
///
/// Nothing here is for the audio thread: the tap's node does the realtime part.
///
/// # Example
///
/// A signal that rises over two seconds, recorded while the song plays at 120 BPM and turned into a
/// curve of two points:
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
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO, recording: true })?;
///
/// let (mut tap, mut recorder) = AutomationRecorder::<f32>::new(Samples::new(4096), Samples::new(512));
/// let mut rig = NodeRig::prepare(&mut tap, RenderConfig::default())?;
/// let signal = rig.declaration().audio_inputs().iter().next().unwrap().0;
/// let mut points = Vec::new();
/// for block in 0..188_u64 {
///     let start = block * 512;
///     for (i, sample) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///         *sample = (start + i as u64) as f32 / 96_000.0;
///     }
///     let at = OutputFrame::new(Frame::new(start), Alignment::new(Samples::ZERO), Arrival::new(Samples::ZERO));
///     rig.run(Samples::new(512), at)?;
///     recorder.drain(&song, &mut points);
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
    /// A mono tap whose ring holds `capacity` frames, to wire the signal into, and its recorder,
    /// which gives a point every `every` frames (at least one).
    ///
    /// The ring must hold the frames rendered between two drains; see [`losses`](Self::losses).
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

    /// The frames the full ring refused since the recorder was made, as `lost`. No point comes
    /// from them.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.reader.losses()
    }

    /// Empties the ring, appending to `points` those of the frames read, in the order of their
    /// frames. It never waits.
    pub fn drain(&mut self, transport: &Transport, points: &mut Vec<Breakpoint>) {
        let since = match transport.playback() {
            Playback::Playing { since, .. } => Some(since.get()),
            Playback::Stopped { .. } => None,
        };
        while let Ok(into) = PlanesMut::new(&mut self.chunk, ChannelCount::MONO)
            && let Pull::Ready(span) = self.reader.pull(into)
        {
            let Some(since) = since else {
                continue;
            };
            let start = span.start.get();
            let end = start + span.frames.get() as u64;
            let mut frame = start.max(since).next_multiple_of(self.every);
            while frame < end {
                let value = self.chunk[(frame - start) as usize].to_f64();
                if value.is_finite() {
                    points.push(Breakpoint {
                        at: transport.position_at(Frame::new(frame)).beat,
                        value,
                        to_next: Law::Linear,
                    });
                }
                frame += self.every;
            }
        }
    }
}
