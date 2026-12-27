//! [`Clip`]: the node.

use crate::error::ClipError;
use crate::handle::{ClipHandle, Shared};
use crate::material::{Material, Memory};
use crate::processor::{ClipProcessor, Direct, Engine, Sleep, Voice};
use crate::value::ClipAudio;
use core::fmt;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::SamplePoint;
use tutti_graph_node::{
    Declaration, FixedRate, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{SyncedTransport, TransportSource};
use tutti_rt_metrics::shared_counter;

/// A piece of audio in memory, placed on the timeline.
///
/// Its [`ClipHandle`] sets what it plays. Until a value is set it is silent. For a file too long to
/// keep in memory, use [`StreamedClip`](crate::StreamedClip).
///
/// # Examples
///
/// A clip that starts a few frames into the song, here run alone, without a graph:
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_nodes_clip::{Clip, ClipAudio, ClipValue, TransportPublisher};
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
/// # use tutti_graph_node::testing::NodeRig;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
///
/// let config = RenderConfig::default();
/// let transport = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
/// let transport = TransportPublisher::new(transport);
///
/// let (mut clip, mut handle) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
/// let layout = SampleLayout::new(take.frames())?;
/// // A beat is 24 000 frames at 120 BPM, so this clip starts on frame 6.
/// let set = handle.set(ClipValue::new(ClipAudio::Float(take), layout, Beat::new(0.00025)))?;
///
/// let mut rig = NodeRig::prepare(&mut clip, config)?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(16), start)?;
/// let [port] = rig.declaration().audio_outputs().indices()?;
/// let out = rig.audio_output(port);
/// assert_eq!(out.plane(0)[5..7], [0.0, 0.5]);
/// assert!(handle.applied().has_reached(set));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio output 0 | the clip, with the channels given to [`new`](Self::new) |
///
/// The audio a clip is set to must have the same number of channels.
///
/// # Latency, tail and idle
///
/// The node has no latency. It rests once the fade is done and the transport is stopped, or plays
/// with the clip not about to sound: outside its window, or with its audio run out, under a time
/// map on the map's last segment. It wakes for a new transport or value, and 64 frames before the
/// clip may sound, at its start or where a loop brings it round.
///
/// # What it plays
///
/// Which frame of the audio sounds depends only on the transport's position and the value. So a
/// seek, a loop, a late start and an export to a file need no special care, and the output does not
/// depend on where blocks are cut.
///
/// A clip sounds only while the transport plays, from the first frame at or after its start beat to
/// the one at or after its end. A start between two frames is the next one, so a clip at speed 1
/// reads its samples exactly.
///
/// Without a time map the clip plays at its own speed. A [`ClipMap`](crate::ClipMap) changes the
/// speed, and speed and pitch move together.
///
/// # Jumps
///
/// Nothing is cut hard. Where what plays changes at once, the old signal runs on for
/// [`CLIP_FADE`](crate::CLIP_FADE) frames as a fading tail, and the new one takes what the tail
/// leaves (`tutti-dsp-splice`). That covers a stop, a start, a seek, a loop's wrap, a jump of the
/// time map, an end of the window or the region, a [`set`](ClipHandle::set) and a change of the
/// graph's latency.
///
/// A new sound that starts on the sample's first frame enters at full, so its attack is kept. The
/// node prepares 64 frames ahead, which is no latency, since the transport at those frames is
/// known. A node removed from a graph fades as much as its last block has room for.
///
/// # Locate
///
/// To move a stopped song and start it only when every clip is ready, use
/// [`Locate`](tutti_timeline::Locate) with [`ClipHandle::prepared`]: stop the transport, seek,
/// report each clip's answer, and play when the locate says so. From the frame playback starts, the
/// output does not depend on how long that took.
///
/// While the transport is stopped, the answer is about the place it plays from next: where a queued
/// change starts it, or where the last one queued leaves it.
///
/// # A queued change
///
/// A clip follows each change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) on its frame, wherever in a
/// block that is. One published after the clip has prepared that frame, up to 64 frames ahead of
/// its output, is faded in from the next block on.
pub struct Clip<F: Float> {
    shared: Shared<F, ClipAudio<F>>,
}

impl<F: Float> fmt::Debug for Clip<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clip")
            .field("rate", &self.shared.rate)
            .field("channels", &self.shared.channels)
            .finish_non_exhaustive()
    }
}

impl<F: Float> Clip<F> {
    /// Creates a clip node and its handle.
    ///
    /// The node has an output of `channels`, is for a graph at the rate of `config`, and follows
    /// the transport published through `transport`. See the [type's example](Clip#examples).
    #[must_use]
    pub fn new(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: impl Into<TransportSource>,
    ) -> (Self, ClipHandle<F>) {
        let (shared, handle) = ClipHandle::pair(config, channels, transport);
        (Self { shared }, handle)
    }
}

impl<F: Float + SamplePoint<F>> Node<F> for Clip<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.shared.prepare(cx, Direct, |_| Ok(Memory))
    }
}

impl<F: Float, A: Send + Sync + 'static> Shared<F, A> {
    /// The declaration and the processor of either clip node, which reads its frames from what
    /// `material` gives.
    pub(crate) fn prepare<M: Material<F, Audio = A>, E: Engine<F, M>>(
        &mut self,
        cx: &mut PrepareContext<'_>,
        engine: E,
        material: impl FnOnce(&mut PrepareContext<'_>) -> Result<M, ClipError>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let prepared = cx.config().sample_rate();
        if prepared != self.rate {
            return Err(PrepareError::failed(ClipError::PreparedRate {
                prepared,
                built: self.rate,
            }));
        }
        let writers = (
            self.applied.reopen(),
            self.out_of_range.reopen(),
            self.other_rate.reopen(),
            self.prepared.reopen(),
        );
        let (Some(applied), Some(out_of_range), Some(other_rate), Some(mut located)) = writers
        else {
            return Err(PrepareError::failed(ClipError::InUse));
        };
        let material = material(cx).map_err(PrepareError::failed)?;
        // A processor that has not rendered is prepared for nothing, whatever the one before
        // was.
        located.set(0);
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(self.channels);
        declaration.set_final_call(FixedRate::ZERO);
        // This node keeps no count of what `SyncedTransport` loses.
        let (losses, _) = shared_counter();
        let transport = SyncedTransport::new(self.transport.clone(), losses, cx)
            .map_err(PrepareError::failed)?;
        let mut values = cx.reader(&self.values);
        let (value_seen, content, place) = {
            let value = values.lend();
            (value.seq(), value.content, value.place)
        };
        let processor = ClipProcessor {
            engine,
            output,
            transport,
            values,
            value_seen,
            content,
            place,
            material,
            voice: Voice::new(self.channels.channels()),
            applied,
            out_of_range,
            other_rate,
            prepared: located,
            sleep: Sleep::UNTIL_NEWS,
        };
        Ok((declaration, Box::new(processor)))
    }
}
