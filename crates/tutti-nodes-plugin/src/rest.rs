//! When a plugin need not be called.

use tutti_graph_idle::RingOut;
use tutti_plugin::{Format, ProcessStatus};
use tutti_units::{Latency, Samples, Tail};

/// What a block was, as far as resting goes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FinishedBlock {
    /// `None` for a block that was lost.
    pub(crate) status: Option<ProcessStatus>,
    pub(crate) frames: Samples,
    /// Nothing came in: no sound and no event.
    pub(crate) input_silent: bool,
    /// Every sample that went out is zero, and no event went out or is still to go.
    pub(crate) output_silent: bool,
    /// A note is down, at the plugin's inputs or its outputs.
    pub(crate) has_notes: bool,
    pub(crate) playing: bool,
}

/// Decides when the plugin has nothing to do.
///
/// A CLAP plugin says so itself, with the status of each block. A VST 3 plugin and an Audio Unit
/// have their latency and tail alone: they rest when both have passed since the last input. One
/// with no audio input may play by the transport, as a drum machine does, and nothing it says tells
/// that from an instrument at rest: it is called for as long as the song plays. If it sends events
/// too, it may have a note to send later, as a note delay does, and its tail is of sound alone: it
/// is always called.
///
/// A plugin that is late holds that much sound after its input stops, while its output may be
/// silent: its tail is counted after its latency, and a quiet output is not believed before the
/// latency has passed. Only a plugin that says it sleeps is taken at its word at once.
///
/// Whatever the plugin says, it is called while there is a sound in its output, since the output of
/// a node at rest is silence.
#[derive(Debug)]
pub(crate) struct Rest {
    format: Format,
    has_audio_input: bool,
    has_event_output: bool,
    ring: RingOut,
    /// The latency alone: what a quiet output waits for.
    past_latency: RingOut,
}

impl Rest {
    pub(crate) fn new(
        format: Format,
        has_audio_input: bool,
        has_event_output: bool,
        latency: Latency,
        tail: Tail,
    ) -> Self {
        Self {
            format,
            has_audio_input,
            has_event_output,
            ring: RingOut::new(latency, tail),
            past_latency: RingOut::new(latency, Tail::None),
        }
    }

    pub(crate) fn set_tail(&mut self, tail: Tail) {
        self.ring.set_tail(tail);
    }

    /// Whether the plugin need not be called until something comes in.
    pub(crate) fn count_block(&mut self, block: FinishedBlock) -> bool {
        let is_quiet_in = block.input_silent && !block.has_notes;
        let rung_out = self.ring.count_block(is_quiet_in, block.frames);
        let is_past_latency = self.past_latency.count_block(is_quiet_in, block.frames);
        let done = match (block.status, self.format) {
            (Some(ProcessStatus::Sleep), _) => true,
            (Some(ProcessStatus::ContinueIfNotQuiet), _) => is_past_latency,
            (Some(ProcessStatus::Tail), _) => rung_out,
            (Some(ProcessStatus::Continue), Format::Vst3 | Format::Au) => {
                rung_out && (self.has_audio_input || !block.playing && !self.has_event_output)
            }
            _ => false,
        };
        done && block.input_silent && block.output_silent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMES: Samples = Samples::new(64);

    fn silence(status: ProcessStatus) -> FinishedBlock {
        FinishedBlock {
            status: Some(status),
            frames: FRAMES,
            input_silent: true,
            output_silent: true,
            has_notes: false,
            playing: false,
        }
    }

    /// How many blocks run before it rests, 100 at most, with a tail of four.
    fn blocks(format: Format, has_audio_input: bool, block: FinishedBlock) -> Option<usize> {
        let tail = Tail::Finite(Samples::new(256));
        let mut rest = Rest::new(format, has_audio_input, false, Latency::ZERO, tail);
        (0..100).find(|_| rest.count_block(block))
    }

    #[test]
    fn a_clap_plugin_rests_when_it_says_so() {
        let blocks = |status| blocks(Format::Clap, true, silence(status));
        assert_eq!(blocks(ProcessStatus::Sleep), Some(0));
        assert_eq!(blocks(ProcessStatus::ContinueIfNotQuiet), Some(0));
        assert_eq!(blocks(ProcessStatus::Tail), Some(3));
        assert_eq!(blocks(ProcessStatus::Continue), None);
    }

    #[test]
    fn a_plugin_that_has_only_a_tail_rests_after_it() {
        let silence = silence(ProcessStatus::Continue);
        let playing = FinishedBlock {
            playing: true,
            ..silence
        };
        let with_notes = FinishedBlock {
            has_notes: true,
            ..silence
        };
        for format in [Format::Vst3, Format::Au] {
            assert_eq!(blocks(format, true, silence), Some(3));
            assert_eq!(blocks(format, true, with_notes), None);
            // A generator may play by the transport.
            assert_eq!(blocks(format, true, playing), Some(3));
            assert_eq!(blocks(format, false, playing), None);
            assert_eq!(blocks(format, false, silence), Some(3));
        }
    }

    #[test]
    fn a_plugin_that_has_only_a_tail_and_makes_events_from_events_does_not_rest() {
        let tail = Tail::Finite(Samples::ZERO);
        let rests = |format, has_audio_input| {
            let mut rest = Rest::new(format, has_audio_input, true, Latency::ZERO, tail);
            (0..100).any(|_| rest.count_block(silence(ProcessStatus::Continue)))
        };
        for format in [Format::Vst3, Format::Au] {
            assert!(!rests(format, false));
            assert!(rests(format, true));
        }
    }

    #[test]
    fn a_plugin_with_sound_or_a_lost_block_does_not_rest() {
        let silence = silence(ProcessStatus::Sleep);
        for block in [
            FinishedBlock {
                input_silent: false,
                ..silence
            },
            FinishedBlock {
                output_silent: false,
                ..silence
            },
            FinishedBlock {
                status: None,
                ..silence
            },
        ] {
            assert_eq!(blocks(Format::Clap, true, block), None, "{block:?}");
        }
    }

    /// A plugin that is 512 frames late and has no tail, as a lookahead does: one burst goes in,
    /// and comes out four blocks of 128 later. Its output is silent until then.
    #[test]
    fn a_plugin_does_not_rest_while_its_sound_is_still_inside() {
        const BLOCKS: usize = 4;
        let block = |input_silent, output_silent, status| FinishedBlock {
            status: Some(status),
            frames: Samples::new(128),
            input_silent,
            output_silent,
            has_notes: false,
            playing: false,
        };
        let cases = [
            (Format::Clap, ProcessStatus::Tail),
            (Format::Clap, ProcessStatus::ContinueIfNotQuiet),
            (Format::Vst3, ProcessStatus::Continue),
            (Format::Au, ProcessStatus::Continue),
        ];
        for (format, status) in cases {
            let latency = Latency::new(Samples::new(BLOCKS * 128)).expect("short");
            let mut rest = Rest::new(format, true, false, latency, Tail::None);
            assert!(!rest.count_block(block(false, true, status)), "the burst");
            for at in 1..BLOCKS {
                assert!(
                    !rest.count_block(block(true, true, status)),
                    "{format:?} {status:?} rests {at} blocks after the burst, which is still inside"
                );
            }
            assert!(
                !rest.count_block(block(true, false, status)),
                "it comes out"
            );
            assert!(
                rest.count_block(block(true, true, status)),
                "{format:?} {status:?}"
            );
        }
    }
}
