//! The modal resonator.

use crate::runner::{MAX_DECAY, Resonator, Runner};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis::{ModalBank, ModalControls, ModalSignals, Modes};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Samples, Seconds, Tail};

/// The lowest frequency the frequency cell reads as.
const LOWEST: Hz = Hz::new(1.0);

/// The shortest decay the decay cell reads as.
const SHORTEST: Seconds = Seconds::new(0.001);

/// The cells an app writes to move a [`ModalResonator`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct ModalResonatorControls {
    /// The first mode's frequency, clamped to 1 Hz up to 0.499 of the sample rate; the other modes
    /// keep their ratios to it. A control input adds octaves to it.
    pub frequency: Param<Hz>,
    /// The first mode's decay time (to -60 dB), clamped to 1 ms up to
    /// [`MAX_DECAY`]; the others keep their ratios to it. A control input adds
    /// seconds to it, and a sum of 0 or less plays the decay the modes were built with.
    pub decay: Param<Seconds>,
}

/// A bank of damped modes that the input strikes, over tutti-dsp-synthesis' `ModalBank`: bars,
/// plates and drums.
///
/// # Ports
///
/// 1. audio input 0: the excitation, of the [`ChannelMap`] given to [`new`](Self::new), each
///    channel through its own bank;
/// 2. audio input 1: the control input of the frequency, mono, in octaves;
/// 3. audio input 2: the control input of the decay, mono, in seconds;
/// 4. audio output 0: the sum of the modes, of the excitation's map.
///
/// A mode of frequency `f`, decay `T` and gain `g` answers an impulse with `g·rⁿ·sin(ωn)`,
/// `ω = 2πf/fs` and `r = 10^(-3/(T·fs))`.
///
/// The cells are read on the [`GRID`](crate::GRID) and the bank ramps to them over 5 ms; the
/// control inputs are read every 8 frames and added to the ramp.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once its inputs are silent and either the modes are
/// exactly at rest or the bank's ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) has
/// passed, which it clears the state after. A NaN or an infinity in the input is passed on and the
/// state is reset after it.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{Mode, ModalResonator, Modes};
/// use tutti_units::{Gain, Hz, Seconds};
///
/// let modes = Modes::try_from(
///     [
///         Mode::new(Hz::new(440.0), Seconds::new(1.5), Gain::UNITY),
///         Mode::new(Hz::new(1216.0), Seconds::new(0.6), Gain::new(0.4)),
///     ]
///     .as_slice(),
/// )
/// .expect("two modes");
/// let (mut bar, controls) = ModalResonator::<f32>::new(ChannelMap::MONO, modes);
/// controls.frequency.store(Hz::new(220.0));
/// let (declaration, _processor) = prepare_alone(&mut bar, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct ModalResonator<F> {
    map: ChannelMap,
    modes: Modes,
    cells: ModalResonatorControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> ModalResonator<F> {
    /// A resonator of `modes` over `map`, and the cells that move it, set to the first mode.
    #[must_use]
    pub fn new(map: ChannelMap, modes: Modes) -> (Self, ModalResonatorControls) {
        let first = ModalControls::from_first_mode(&modes);
        let controls = ModalResonatorControls {
            frequency: Param::new(first.frequency),
            decay: Param::new(first.decay),
        };
        let node = Self {
            map,
            modes,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for ModalResonator<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let frequency = Control::declare(
            &mut ports,
            self.cells.frequency.clone(),
            Offset::Octaves,
            LOWEST..=Hz::new(0.499 * rate.get()),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            Offset::Linear,
            SHORTEST..=MAX_DECAY,
        );
        let out = ports.audio_output(self.map);
        let values = [frequency.value(), decay.value()];
        let mut bank = ModalBank::new(&self.modes, self.map.channels(), rate);
        bank.retarget(&controls(values));
        bank.jump_to_target();
        let processor = Runner::new(
            Modal {
                bank,
                frequency,
                decay,
                designed: DesignedValues::new(values),
            },
            signal,
            out,
            cx.config(),
        );
        Ok(ports.finish(processor))
    }
}

fn controls([frequency, decay]: [f64; 2]) -> ModalControls {
    ModalControls {
        frequency: Hz::new(frequency),
        decay: Seconds::new(decay),
    }
}

struct Modal<F: Float> {
    bank: ModalBank<F>,
    frequency: Control<Hz>,
    decay: Control<Seconds>,
    designed: DesignedValues<2>,
}

impl<F: Float> Resonator<F> for Modal<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs) && self.decay.is_silent(inputs)
    }

    fn aim(&mut self, _at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        // The cells alone: the dsp adds the control inputs to its ramp.
        let values = [self.frequency.value(), self.decay.value()];
        if self.designed.update(values) {
            self.bank.retarget(&controls(values));
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.bank.advance(frames);
    }

    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        let signals = ModalSignals {
            frequency: self.frequency.modulation(inputs, range.clone()),
            decay: self.decay.modulation(inputs, range),
        };
        self.bank.process_modulated(signals, block)
    }

    fn tail(&self) -> Tail {
        self.bank.tail(Idle::FLOOR)
    }

    fn is_at_rest(&self) -> bool {
        self.bank.is_at_rest()
    }

    fn reset(&mut self) {
        self.bank.reset();
    }
}
