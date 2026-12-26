//! The gain node.

use crate::scale::Scale;
use crate::weigh::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Samples};

/// The cell an app writes to move a [`Gain`]; clones share the cell.
///
/// The gain is clamped to [`MIN`](Self::MIN) up to [`MAX`](Self::MAX) where the node reads it,
/// after the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct GainControls {
    /// The gain in decibels. A control input adds decibels to it.
    pub gain: Param<Db>,
}

/// A signal times a gain in decibels that ramps to each new value.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the gain control input, mono, an offset in decibels added to the gain;
/// 3. audio output 0: the signal times the gain, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The gain is [`GainControls::MIN`] up to [`GainControls::MAX`] (-144 dB up to +60 dB). A gain at
/// [`GainControls::MIN`] is exactly silence: the amplitude is 0, not 10^(-144/20). Every other gain is the amplitude
/// 10^(dB/20).
///
/// The gain is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value the
/// control has at that frame, and the amplitude moves in a straight line to it in [`GRID`] frames
/// (`tutti_dsp_interpolation::Ramp`): frame `k` of the ramp, counted from 1 at the first frame
/// after the aim, is the fraction `k / 16` of the way from the old amplitude to the new, and the
/// amplitude is the new one from `k = 16` on. A block that starts between two points keeps the
/// aim of the block before. With the control input silent the cell is read once a block, at its first
/// such frame, so a write made while a block renders is heard from the next one on. A control input
/// that is NaN or infinite at that frame moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with the signal and the control input silent, and the
/// amplitude arrived at its aim, the node reports idle. Its output is silence for silent input
/// whatever the amplitude, so a report before the ramp has arrived would change what the next
/// loud block hears. A write to the cell wakes a skipped node (`Processor::wakes`), so from the
/// write's block on it plays as a node called all along does, the ramp the write starts with it. A
/// node first called past frame 0 takes the amplitude to its aim at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_gain::Gain;
/// use tutti_units::Db;
///
/// let (mut gain, controls) = Gain::<f32>::new(ChannelMap::STEREO, Db::new(-6.0));
/// controls.gain.store(Db::new(-12.0));
/// let (declaration, _processor) = prepare_alone(&mut gain, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Gain<F> {
    map: ChannelMap,
    gain: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl GainControls {
    /// The lowest gain, -144 dB (`Db::FLOOR`), which is silence.
    pub const MIN: Db = Db::FLOOR;

    /// The highest gain, +60 dB.
    pub const MAX: Db = Db::new(60.0);
}

impl<F: Float> Gain<F> {
    /// A gain over `map` at `gain`, and the cell that moves it.
    #[must_use]
    pub fn new(map: ChannelMap, gain: Db) -> (Self, GainControls) {
        let controls = GainControls {
            gain: Param::new(gain),
        };
        let node = Self {
            map,
            gain: controls.gain.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The amplitude of a gain of `db` decibels: 0 at the lowest gain.
fn amplitude(db: f64) -> f64 {
    if db <= Db::FLOOR.get() {
        0.0
    } else {
        Db::new(db).to_amplitude().get()
    }
}

impl<F: Float> Node<F> for Gain<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let gain = Control::declare(
            &mut ports,
            self.gain.clone(),
            Offset::Linear,
            GainControls::MIN..=GainControls::MAX,
        );
        let out = ports.audio_output(self.map);
        let processor = Scale::new(gain, amplitude, Samples::new(GRID), signal, out);
        Ok(ports.finish(processor))
    }
}
