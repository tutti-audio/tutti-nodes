//! The modal resonator.

use crate::runner::{MAX_DECAY, Resonator, Runner};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_synthesis::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_synthesis::{ModalBank, ModalControls, ModalSignals, Modes};
use tutti_graph_controls::{Control, DesignedValues, LinearLaw, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Samples, Seconds, Tail};

/// The lowest frequency the frequency cell reads as.
const LOWEST: Hz = Hz::new(1.0);

/// The shortest decay the decay cell reads as.
const SHORTEST: Seconds = Seconds::new(0.001);

/// The knobs of a [`ModalResonator`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct ModalResonatorControls {
    /// The frequency of the first mode, from 1 Hz to 0.499 of the sample rate.
    ///
    /// The other modes keep their ratios to it, so this tunes the whole object. A control input
    /// moves it in octaves.
    pub frequency: Param<Hz>,
    /// How long the first mode rings: the time to fade by 60 dB, from 1 ms to [`MAX_DECAY`].
    ///
    /// The other modes keep their ratios to it. A control input adds seconds; if the sum is 0 or
    /// less, the decay the modes were made with is played.
    pub decay: Param<Seconds>,
}

/// A struck object, such as a bar, a plate or a drum head.
///
/// The input strikes it: a click or a short burst of noise works well. Each *mode* is one tone the
/// object rings at, with its frequency, how long it takes to fade and how loud it is. The node adds
/// the modes. Each channel strikes its own copy.
///
/// # Examples
///
/// One mode at 12 kHz, four samples a cycle, struck with a single click:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_resonator::{ModalResonator, Mode, Modes};
/// use tutti_units::{Gain, Hz, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // 12 kHz, fading by 60 dB in one second, at full height.
/// let mode = Mode::new(Hz::new(12_000.0), Seconds::new(1.0), Gain::UNITY);
/// let (mut bar, _knobs) =
///     ModalResonator::<f32>::new(ChannelMap::MONO, Modes::try_from([mode].as_slice())?);
///
/// let mut rig = NodeRig::prepare(&mut bar, RenderConfig::default())?;
/// let [strike, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(strike).plane_mut(0)[0] = 1.0; // the click
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(8), start)?;
///
/// // Each sample the ring shrinks by the factor 10^(-3 / 48000).
/// let fade = 10f32.powf(-3.0 / 48_000.0);
/// let ring = rig.audio_output(out).plane(0);
/// assert!((ring[1] - fade).abs() < 1e-5); // the first peak
/// assert!((ring[5] - fade.powi(5)).abs() < 1e-5); // the next one
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the strike (excitation), with the channels given to [`new`](Self::new) |
/// | audio input 1 | the frequency control input, mono: octaves |
/// | audio input 2 | the decay control input, mono: seconds |
/// | audio output 0 | the sum of the modes, with the input's channels |
///
/// The knobs are read every [`GRID`](crate::GRID) samples and glided to over 5 ms. The control
/// inputs are read every 8 samples.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests once its inputs are silent and the modes have rung down to
/// silence.
///
/// # What a mode computes
///
/// For a single click of height 1, a mode of frequency `f`, decay `T` and gain `g` gives
/// `g r^n sin(w n)` at sample `n`, with `w = 2 pi f / fs` and `r = 10^(-3 / (T fs))`, where `fs` is
/// the sample rate.
#[derive(Debug)]
pub struct ModalResonator<F> {
    map: ChannelMap,
    modes: Modes,
    cells: ModalResonatorControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> ModalResonator<F> {
    /// Creates a resonator with the tones of `modes`, and the knobs that tune it.
    ///
    /// The knobs start at the frequency and decay of the first mode. See [`ModalResonator`] for an
    /// example.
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
            OctaveLaw,
            Hz::new(LOWEST.get().min(0.499 * rate.get()))..=Hz::new(0.499 * rate.get()),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            LinearLaw,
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

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.bank)
    }

    fn reset(&mut self) {
        self.bank.reset();
    }
}
