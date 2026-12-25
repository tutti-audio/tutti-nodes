//! [`Clip`]: the node.

use crate::error::ClipError;
use crate::handle::{ClipHandle, Shared};
use crate::material::{Material, Memory};
use crate::processor::{ClipProcessor, Direct, Engine, Sleep, Voice};
use crate::value::ClipAudio;
use arc_lend::Publisher;
use core::fmt;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::SamplePoint;
use tutti_graph_node::{
    Declaration, FixedRate, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_timeline::Transport;

/// A clip: audio in memory placed on the transport, read at the speed its time map gives, so that
/// speed and pitch move together.
///
/// Its [`ClipHandle`] sets what it plays. Until a value is set it is silent.
///
/// # Ports
///
/// One audio output of the [`ChannelMap`] given to [`new`](Self::new), which the audio set must
/// be as wide as.
///
/// # What it plays
///
/// The place in the source is a function of the transport's position and the value, so a seek, a
/// loop's wrap, a late start and an offline render need no case of their own, and no output frame
/// depends on where blocks are cut. A clip sounds only while the transport rolls, from the first
/// frame at or after its start beat to the one at or after its end.
///
/// # Jumps
///
/// Nothing is cut hard. Where what plays changes at once (a stop, a start, a seek, a wrap, a jump
/// of the map, an end of the window or the region, a [`set`](ClipHandle::set), a change of the
/// graph's latency), the old signal runs on for [`CLIP_FADE`](crate::CLIP_FADE) frames as a fading
/// tail and the new one takes what the tail leaves (`tutti-dsp-splice`). A new side that starts on the sample's first frame
/// enters at full, so its attack is kept. The node composes 64 frames ahead, which is no latency:
/// the transport at those frames is known. A node removed from a graph fades as much as its last
/// block has room for.
///
/// # Locate
///
/// [`ClipHandle::prepared`] is what a [`Locate`](tutti_timeline::Locate) waits on: stop the
/// transport, seek, report each clip's reading, and play when the locate says to roll. From the
/// frame playback rolls on, the output does not depend on how long that took.
///
/// While the transport is stopped, the reading is of the place it plays from next: where a queued
/// change starts it, or where the last one queued leaves it.
///
/// # A queued change
///
/// A clip follows each change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) on its frame, wherever in
/// a block that is. One published after the clip has composed that frame, which is up to 64
/// frames ahead of what it has output, is faded in from the next block on.
///
/// # Latency and idle
///
/// No latency. It reports idle once the fade is done and the transport is stopped, or rolls with
/// the clip not about to sound: outside its window, or with its audio run out, under a time map
/// on the map's last segment. It wakes for a new transport or value, and 64 frames before the
/// clip may sound: at its start, or where a loop's wrap brings it round.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_clip::{Clip, ClipAudio, ClipValue, Publisher};
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let config = RenderConfig::default();
/// let transport = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
/// let transport = Publisher::new(transport);
///
/// let (mut clip, mut handle) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
/// let layout = SampleLayout::new(take.frames())?;
/// // A beat is 24 000 frames at 120 BPM, so this clip starts on frame 6.
/// let set = handle.set(ClipValue::new(ClipAudio::Float(take), layout, Beat::new(0.00025)))?;
///
/// let mut rig = NodeRig::prepare(&mut clip, config)?;
/// rig.run(Samples::new(16), OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
/// let [port] = rig.declaration().audio_outputs().indices()?;
/// let out = rig.audio_output(port);
/// assert_eq!(out.plane(0)[5..7], [0.0, 0.5]);
/// assert!(handle.applied().has_reached(set));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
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
    /// A clip node with an output of `channels`, for a graph at the rate of `config`, that
    /// follows the transport published through `transport`, and its handle.
    #[must_use]
    pub fn new(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: &Publisher<Transport>,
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
        let mut transport = cx.reader(&self.transport);
        let mut values = cx.reader(&self.values);
        let transport_seen = transport.lend().seq();
        let (value_seen, content, place) = {
            let value = values.lend();
            (value.seq(), value.content, value.place)
        };
        let processor = ClipProcessor {
            engine,
            output,
            rate: self.rate,
            transport,
            transport_seen,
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
