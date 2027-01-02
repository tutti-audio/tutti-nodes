//! The parameters with a control input.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_controls::Control;
use tutti_graph_node::AudioInputs;
use tutti_plugin_slot::{Instance, SlotBlock};
use tutti_plugin_types::{ParamChange, ParamId, ParamModulation};
use tutti_units::{Bipolar, Normalized, Samples};

/// How many frames apart the control inputs are read.
pub(crate) const GRID_FRAMES: usize = 16;

/// A parameter with a control input, and what the plugin was last given of it.
///
/// The slot gives the plugin what the app writes to the knob, at the start of a block. This gives
/// it what the signal adds: as modulation where the plugin takes that, which leaves its value the
/// knob's, and as the value where it does not.
#[derive(Debug)]
pub(crate) struct KnobInput {
    id: ParamId,
    control: Control<Normalized>,
    /// The value pushed last, if the plugin may still have it.
    pushed_value: Option<Normalized>,
    /// The modulation pushed last, which the plugin keeps until it is given another.
    pushed_offset: Option<Bipolar>,
    /// The plugin may have dropped that modulation.
    is_offset_unsure: bool,
    /// The knob as the signal was last added to it.
    knob: f64,
    /// The value pushed last had the signal in it.
    is_driven: bool,
    /// The signal as it was read last.
    signal: f64,
    /// The plugin has nothing from this, or may not have it: the signal is read at the next
    /// push, on the grid or not.
    is_unsent: bool,
}

impl KnobInput {
    pub(crate) fn new(id: ParamId, control: Control<Normalized>) -> Self {
        let knob = control.value();
        Self {
            id,
            control,
            pushed_value: None,
            pushed_offset: None,
            is_offset_unsure: false,
            knob,
            is_driven: false,
            signal: 0.0,
            is_unsent: true,
        }
    }

    /// Has a modulation sent again: a plugin may drop it when it takes a preset or a state, and
    /// does not say so.
    pub(crate) fn begin_block(&mut self) {
        self.is_offset_unsure = true;
    }

    /// Forgets what the plugin was given, which it may not have.
    pub(crate) fn forget_pushed(&mut self) {
        self.pushed_value = None;
        self.is_offset_unsure = true;
        self.is_unsent = true;
    }

    /// Pushes what changed by `frame` of the inputs, for the frame `at` of the plugin's block.
    /// The signal is read at `frame` if that is on the grid, so that how the blocks are cut does
    /// not change what is heard, or if the plugin has nothing of it. A change the plugin refuses
    /// is tried again at the next point.
    pub(crate) fn push<P: Instance, F: Float>(
        &mut self,
        block: &mut SlotBlock<'_, P, F>,
        inputs: &AudioInputs<'_, '_, F>,
        (frame, on_grid): (usize, bool),
        at: Samples,
    ) {
        let id = self.id;
        if on_grid || self.is_unsent {
            self.signal = if self.control.is_silent(inputs) {
                0.0
            } else {
                let signal: f64 = inputs.get(self.control.port()).plane(0)[frame].into();
                // A signal that is not finite moves nothing.
                if signal.is_finite() { signal } else { 0.0 }
            };
            self.is_unsent = false;
        }
        if block.accepts().check_modulation(id).is_ok() {
            let amount = Bipolar::clamped(self.signal);
            // A plugin that was given none has none.
            let is_none = amount == Bipolar::default();
            let is_new = match self.pushed_offset {
                Some(given) => given != amount || (self.is_offset_unsure && !is_none),
                None => !is_none,
            };
            let modulation = Timed::new(at, ParamModulation { id, amount });
            if is_new && block.push_modulation(modulation).is_ok() {
                self.pushed_offset = Some(amount);
                self.is_offset_unsure = false;
            }
            return;
        }
        let knob = self.control.value();
        // The slot has given the plugin a knob that was written, over what was pushed.
        let is_written = knob != self.knob;
        self.knob = knob;
        let is_moved = self.signal != 0.0;
        if !is_moved && !self.is_driven {
            return;
        }
        let value = Normalized::clamped(knob + self.signal);
        if (is_written || self.pushed_value != Some(value))
            && block
                .push_param(Timed::new(at, ParamChange { id, value }))
                .is_ok()
        {
            self.pushed_value = Some(value);
            self.is_driven = is_moved;
        }
    }
}
