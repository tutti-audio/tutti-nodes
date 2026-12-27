//! [`Hosted`]: how a block runs in each of the two hostings.

use std::time::Duration;

use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_plugin::web_time::Instant;
use tutti_plugin::{
    Event, Output, ParamChange, ParamModulation, Process, ProcessStatus, ProcessorCounts,
    PushErrorKind,
    Transport, in_process, server,
};
use tutti_units::{Frame, Samples};

mod sealed {
    pub trait Sealed {}
    impl<F: tutti_buffers::Float> Sealed for tutti_plugin::in_process::Processor<F> {}
    impl<F: tutti_buffers::Float> Sealed for tutti_plugin::server::Processor<F> {}
    impl<P, Q> Sealed for crate::processor::PluginProcessor<P, Q> {}
}

/// The wait for a limit that no clock has room for, such as `Duration::MAX`.
const A_YEAR: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// A block for the plugin, but for what was pushed.
#[derive(Debug)]
pub struct Block<'a> {
    pub(crate) frames: Samples,
    pub(crate) steady_time: Frame,
    pub(crate) transport: Transport,
    pub(crate) limit: Duration,
    /// When the wait for the plugin ends, set by the first call of the node's block: the calls of
    /// one block share the limit.
    pub(crate) deadline: &'a mut Option<Instant>,
}

/// Why there is no block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockLost {
    /// The plugin did not get what was pushed, or failed the block. What it had sounding was reset.
    Refused,
    /// It was not ready in time. The plugin has what was pushed.
    Late,
}

/// The processor of a plugin whose samples are `F`.
///
/// It is implemented for [`in_process::Processor`] and [`server::Processor`], and cannot be
/// implemented outside this crate.
pub trait Hosted<F: Float>: sealed::Sealed + Send + 'static {
    /// Pushes an event for the next block, and returns `false` where there was no room for it in
    /// this one. A refusal is in [`counts`](Self::counts).
    #[doc(hidden)]
    fn event(&mut self, event: Timed<Event<'_>>) -> bool;
    /// Ends everything the plugin has sounding, with no note-off.
    #[doc(hidden)]
    fn clear_sound(&mut self);
    /// Pushes a value for the next block, and returns whether it was taken.
    #[doc(hidden)]
    fn param(&mut self, change: Timed<ParamChange>) -> bool;
    /// Pushes a modulation for the next block, and returns whether it was taken.
    #[doc(hidden)]
    fn modulation(&mut self, modulation: Timed<ParamModulation>) -> bool;
    /// Sets the value of a parameter that takes no automation, and returns whether it was taken.
    #[doc(hidden)]
    fn set(&mut self, change: ParamChange) -> bool;
    #[doc(hidden)]
    fn has_pending(&mut self) -> bool;
    #[doc(hidden)]
    fn counts(&self) -> ProcessorCounts;
    /// Runs a block of what was pushed. On an error the outputs hold nothing of meaning, and `out`
    /// holds nothing.
    #[doc(hidden)]
    fn run<'c>(
        &mut self,
        block: Block<'_>,
        inputs: &[Planes<'c, F>],
        outputs: &mut [PlanesMut<'c, F>],
        out: &mut Output,
    ) -> Result<ProcessStatus, BlockLost>;
}

impl<F: Float> Hosted<F> for in_process::Processor<F> {
    fn event(&mut self, event: Timed<Event<'_>>) -> bool {
        // Any other refusal would be given again.
        let pushed = self.push_event(event);
        !pushed.is_err_and(|refused| refused.kind() == PushErrorKind::Full)
    }

    fn clear_sound(&mut self) {
        // A reset that fails leaves the plugin as it is.
        let _ = self.reset();
    }

    fn param(&mut self, change: Timed<ParamChange>) -> bool {
        self.push_param(change).is_ok()
    }

    fn modulation(&mut self, modulation: Timed<ParamModulation>) -> bool {
        self.push_modulation(modulation).is_ok()
    }

    fn set(&mut self, change: ParamChange) -> bool {
        self.set_value(change).is_ok()
    }

    fn has_pending(&mut self) -> bool {
        self.has_pending_values()
    }

    fn counts(&self) -> ProcessorCounts {
        self.counts()
    }

    fn run<'c>(
        &mut self,
        block: Block<'_>,
        inputs: &[Planes<'c, F>],
        outputs: &mut [PlanesMut<'c, F>],
        out: &mut Output,
    ) -> Result<ProcessStatus, BlockLost> {
        let process = Process::new(block.frames)
            .steady_time(block.steady_time)
            .transport(block.transport)
            .audio_in(inputs)
            .audio_out(outputs);
        self.process(process, out).map_err(|_| {
            // A note-off may be among what was lost. A reset that fails too leaves the plugin as it is.
            let _ = self.reset();
            out.clear();
            BlockLost::Refused
        })
    }
}

impl<F: Float> Hosted<F> for server::Processor<F> {
    fn event(&mut self, event: Timed<Event<'_>>) -> bool {
        // Any other refusal would be given again.
        let pushed = self.push_event(event);
        !pushed.is_err_and(|refused| refused.kind() == PushErrorKind::Full)
    }

    fn clear_sound(&mut self) {
        self.reset();
    }

    fn param(&mut self, change: Timed<ParamChange>) -> bool {
        self.push_param(change).is_ok()
    }

    fn modulation(&mut self, modulation: Timed<ParamModulation>) -> bool {
        self.push_modulation(modulation).is_ok()
    }

    /// Only its controller can: the plugin's background work does it.
    fn set(&mut self, _: ParamChange) -> bool {
        false
    }

    fn has_pending(&mut self) -> bool {
        self.has_pending_values()
    }

    fn counts(&self) -> ProcessorCounts {
        self.counts()
    }

    fn run<'c>(
        &mut self,
        block: Block<'_>,
        inputs: &[Planes<'c, F>],
        outputs: &mut [PlanesMut<'c, F>],
        out: &mut Output,
    ) -> Result<ProcessStatus, BlockLost> {
        let deadline = *block.deadline.get_or_insert_with(|| {
            let now = Instant::now();
            now.checked_add(block.limit).unwrap_or(now + A_YEAR)
        });
        let process = Process::new(block.frames)
            .steady_time(block.steady_time)
            .transport(block.transport)
            .audio_in(inputs);
        let lost = if self.send(process).is_err() {
            BlockLost::Refused
        } else {
            match self.recv_deadline(deadline, outputs, out) {
                // Only a flush has no status, and this was a block.
                Ok(status) => return Ok(status.unwrap_or(ProcessStatus::Continue)),
                Err(error) if error.kind() == tutti_plugin::ErrorKind::TimedOut => BlockLost::Late,
                Err(_) => BlockLost::Refused,
            }
        };
        if lost == BlockLost::Refused {
            self.reset();
        }
        // A `send` that fails leaves what the block before it wrote.
        out.clear();
        Err(lost)
    }
}
