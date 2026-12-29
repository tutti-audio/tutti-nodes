//! A parameter with a control input.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_controls::Control;
use tutti_graph_node::AudioInputs;
use tutti_plugin::param::ParamId;
use tutti_plugin::{ParamChange, ParamModulation};
use tutti_units::{Bipolar, Normalized, Samples};

use crate::hosted::Hosted;

/// How many frames apart the control inputs are read.
pub(crate) const GRID_FRAMES: usize = 16;

/// A parameter with a control input, and what the plugin was last given of it.
#[derive(Debug)]
pub(crate) struct ParamControl {
    id: ParamId,
    modulatable: bool,
    control: Control<Normalized>,
    /// `None` when the plugin may not have it.
    value: Option<Normalized>,
    offset: Option<Bipolar>,
    /// The app wrote the value, and it has not been pushed since.
    pub(crate) is_written: bool,
    /// The value pushed last had the control input's signal in it.
    is_driven: bool,
}

impl ParamControl {
    /// The control of the parameter `id`, whose value the plugin has now.
    pub(crate) fn new(id: ParamId, modulatable: bool, control: Control<Normalized>) -> Self {
        let value = Some(Normalized::clamped(control.value()));
        Self {
            id,
            modulatable,
            control,
            value,
            offset: Some(Bipolar::default()),
            is_written: false,
            is_driven: false,
        }
    }

    /// Has a modulation sent again in this block: a plugin may drop it when it takes a preset or a
    /// state, and does not say so.
    pub(crate) fn begin_block(&mut self) {
        self.offset = self.offset.filter(|&offset| offset == Bipolar::default());
    }

    /// Whether the plugin was never given the value, or a block that had it was lost.
    pub(crate) fn is_unsent(&self) -> bool {
        self.value.is_none() || self.is_written
    }

    /// Forgets what the plugin was given, after a block that may have had it was lost.
    pub(crate) fn forget(&mut self) {
        self.value = None;
        self.offset = None;
    }

    /// Pushes what changed at `frame` of the inputs, for the frame `at` of the plugin's call. A
    /// change the plugin refuses is tried again at the next point.
    pub(crate) fn push<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        inputs: &AudioInputs<'_, '_, F>,
        frame: usize,
        at: Samples,
    ) {
        let id = self.id;
        let value = if self.modulatable {
            self.control.value()
        } else {
            self.control.value_at(inputs, frame)
        };
        let value = Normalized::clamped(value);
        // The cell follows the plugin too: what it has then is not given back to it. So a value
        // goes to the plugin when the app wrote it, when the signal moves it, or when the plugin
        // may not have it.
        let is_driven = !self.modulatable && !self.control.is_silent(inputs);
        let is_moved = (is_driven || self.is_driven) && self.value != Some(value);
        if (self.value.is_none() || self.is_written || is_moved)
            && plugin.param(Timed::new(at, ParamChange { id, value }))
        {
            self.value = Some(value);
            self.is_written = false;
            self.is_driven = is_driven;
        }
        if !self.modulatable {
            return;
        }
        let amount = if self.control.is_silent(inputs) {
            Bipolar::default()
        } else {
            let offset: f64 = inputs.get(self.control.port()).plane(0)[frame].into();
            // An offset that is not finite moves nothing.
            if offset.is_finite() {
                Bipolar::clamped(offset)
            } else {
                Bipolar::default()
            }
        };
        let modulation = Timed::new(at, ParamModulation { id, amount });
        if self.offset != Some(amount) && plugin.modulation(modulation) {
            self.offset = Some(amount);
        }
    }
}
