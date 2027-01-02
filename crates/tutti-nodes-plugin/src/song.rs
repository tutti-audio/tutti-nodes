//! The transport as a plugin is told it.

use tutti_plugin_types::Transport as PluginTransport;
use tutti_timeline::{PlayState, Transport};
use tutti_units::{Frame, FrameOffset, LoopRange};

/// What `transport` reads at `frame`, and whether the host records, which a transport does not say.
pub(crate) fn transport_at(
    transport: &Transport,
    frame: Frame,
    recording: bool,
) -> PluginTransport {
    let position = transport.position_at(frame);
    let seconds = transport.tempo_map().seconds_at(position.beat);
    let samples = (seconds.get() * transport.sample_rate().get()).round();
    PluginTransport {
        playing: position.state == PlayState::Playing,
        recording,
        loop_range: transport
            .loop_region()
            .and_then(|region| LoopRange::new(region.start(), region.end())),
        tempo: Some(position.tempo),
        bar: Some(position.bar),
        beat: Some(position.beat),
        project_time: Some(FrameOffset::new(samples as i64)),
    }
}
