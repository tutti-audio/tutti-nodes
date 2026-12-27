//! What a streamed clip wants loaded: the frames of its source that a span of output frames
//! reads, under a transport.
//!
//! The span is cut where a path through the source may break: at the transport's runs, where the
//! clip opens and where its map goes on to another segment. Between two cuts the position moves on
//! a line, so one place of the clip states the interval the whole piece reads.

use crate::check::LoadedAudio;
use crate::check::PreparedConfig;
use crate::place::{FrameState, next_path_break, read_rate_of_step, states_along_transport};
use crate::processor::COMPOSE_AHEAD_FRAMES;
use core::ops::Range;
use tutti_buffers::Float;
use tutti_dsp_sample::PlaybackPosition;
use tutti_timeline::Transport;
use tutti_units::{Frame, ReadPosition, Samples};

/// The pieces one plan looks at, at the most: under a short transport loop or a long tempo ramp
/// a very long lookahead is cut into more than are worth planning.
const MAX_PIECES_PER_PLAN: usize = 8192;

/// Adds to `spans` the stored frames that `clip` reads at the output frames `frames` under
/// `transport`, and past each cut for the [`AHEAD`] frames the old side of a jump runs on, in
/// the order they are needed. Returns the frame it got to: the end of `frames`, or short of it
/// where they are cut into more than [`PIECES`] pieces.
pub(crate) fn spans_read<F: Float>(
    transport: &Transport,
    clip: &PreparedConfig<F, LoadedAudio<F>>,
    frames: Range<u64>,
    spans: &mut Vec<Range<Samples>>,
) -> u64 {
    let end_of_all = frames.end;
    let mut pieces = 0;
    let mut view = transport.tempo_map().view(transport.sample_rate());
    let mut hint = 0;
    for run in transport.runs(Frame::new(frames.start)..Frame::new(frames.end)) {
        let (mut at, end) = (run.frames().start.get(), run.frames().end.get());
        // Each turn moves `at` on by a frame at the least.
        while at < end {
            if pieces == MAX_PIECES_PER_PLAN {
                return at;
            }
            pieces += 1;
            let next = next_path_break(&mut view, &run, clip, at).clamp(at + 1, end);
            // The place of the second frame states the piece, taken back a step: at the first,
            // rounding may still give the segment before the cut.
            let probe = (at + 1).min(next - 1);
            let mut state = [FrameState::default()];
            states_along_transport(
                transport,
                Some(clip),
                Frame::new(probe),
                &mut state,
                &mut hint,
            );
            let [mut state] = state;
            state.position = state.position_before((probe - at) as usize);
            add_piece_spans(clip, &state, next - at, spans);
            at = next;
        }
    }
    end_of_all
}

/// The frames read by a piece of `frames` output frames that starts at `state`, and by the run on
/// from its last.
fn add_piece_spans<F: Float>(
    clip: &PreparedConfig<F, LoadedAudio<F>>,
    state: &FrameState,
    frames: u64,
    spans: &mut Vec<Range<Samples>>,
) {
    if !state.sounds {
        return;
    }
    let at = |steps: f64| {
        PlaybackPosition::new(state.position.saturating_add((state.step * steps) as i128))
    };
    // What a vocoder reads behind a frame and ahead of it.
    let rate = state.step.abs() / ReadPosition::COUNTS_PER_FRAME;
    let (behind, ahead) = clip.vocoder_read_range.map_or((0, 0), |read_range| {
        (
            read_range.frames_before(rate),
            read_range.frames_after(rate),
        )
    });
    let shifted = |position: PlaybackPosition, by: i128| {
        PlaybackPosition::new(position.get().saturating_add(by))
    };
    // A step each side, for what rounding moves. The reader that runs on reads all that the
    // clip's does, and on past the region's end.
    let path = shifted(at(-1.0), -behind)
        ..=shifted(at(frames as f64 + COMPOSE_AHEAD_FRAMES as f64), ahead);
    let touched =
        clip.reader_to_file_end
            .touched(path, clip.interpolation(), read_rate_of_step(state.step));
    spans.extend_from_slice(touched.as_slice());
}
