//! The gain rules of a denoiser with their settings as controls.

use core::ops::RangeInclusive;
use tutti_buffers::Float;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spectral_mask::{
    GainRule, LogSpectralAmplitude, OverSubtraction, Smoothing, SpectralFloor, SpectralSubtraction,
    Wiener,
};
use tutti_graph_node::AudioInputs;
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::{Param, ParamValue};
use tutti_units::{Gain, Normalized, Quantity};

/// The cells an app writes to move a [`SpectralSubtraction`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct SubtractionControls {
    /// The over-subtraction factor, clamped to [`OverSubtraction::MIN`] up to
    /// [`OverSubtraction::MAX`]. A control input adds to it.
    pub over_subtraction: Param<Gain>,
    /// The spectral floor, the least gain a bin gets. A control input adds to it.
    pub floor: Param<Normalized>,
}

/// The cells an app writes to move a [`Wiener`] or a [`LogSpectralAmplitude`]; clones share the
/// cells.
#[derive(Clone, Debug)]
pub struct SmoothedControls {
    /// The weight of the decision-directed estimate, clamped to [`Smoothing::MIN`] up to
    /// [`Smoothing::MAX`]. A control input adds to it.
    pub smoothing: Param<Normalized>,
    /// The spectral floor, the least gain a bin gets. A control input adds to it.
    pub floor: Param<Normalized>,
}

/// A [`GainRule`] a [`Denoiser`](crate::Denoiser) takes, with its settings as controls: the three
/// of `tutti-dsp-spectral-mask`, or a rule of the app's own.
pub trait TunedRule: GainRule + Clone + Send + 'static {
    /// The cells an app writes.
    type Cells: Clone + Send + core::fmt::Debug + 'static;

    /// The controls of a prepared node, which read the cells and the control inputs.
    type Wired: Send + 'static;

    /// New cells at the rule's settings.
    fn cells(&self) -> Self::Cells;

    /// Adds a control input to `ports` for each control of `cells`.
    fn wire(cells: &Self::Cells, ports: &mut Ports) -> Self::Wired;

    /// Whether every control input is silent in this block.
    fn is_silent<F: Float>(wired: &Self::Wired, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// Reads the controls, at `at` (the inputs and a frame of the block) or, with `None`, from the
    /// cells alone, and gives the rule the settings that moved. It neither allocates nor resets
    /// what the rule keeps of earlier frames.
    fn aim<F: Float>(
        &mut self,
        wired: &mut Self::Wired,
        at: Option<(&AudioInputs<'_, '_, F>, usize)>,
    );
}

/// Two controls of a rule, the second its spectral floor.
#[derive(Debug)]
pub struct RuleWiring<U: ParamValue> {
    first: Control<U>,
    floor: Control<Normalized>,
    designed: DesignedValues<2>,
}

impl<U: ParamValue + Quantity + Send + Sync + 'static> RuleWiring<U> {
    fn new(
        ports: &mut Ports,
        first: &Param<U>,
        range: RangeInclusive<U>,
        floor: &Param<Normalized>,
    ) -> Self {
        Self {
            first: Control::declare(ports, first.clone(), Offset::Linear, range),
            floor: Control::declare(
                ports,
                floor.clone(),
                Offset::Linear,
                Normalized::clamped(SpectralFloor::MIN.get())
                    ..=Normalized::clamped(SpectralFloor::MAX.get()),
            ),
            // No cell reads as NaN, so the first read is taken as a move.
            designed: DesignedValues::new([f64::NAN; 2]),
        }
    }

    fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.first.is_silent(inputs) && self.floor.is_silent(inputs)
    }

    /// The first control and the floor, if either moved.
    fn moved<F: Float>(
        &mut self,
        at: Option<(&AudioInputs<'_, '_, F>, usize)>,
    ) -> Option<[f64; 2]> {
        let values = match at {
            Some((inputs, frame)) => [
                self.first.value_at(inputs, frame),
                self.floor.value_at(inputs, frame),
            ],
            None => [self.first.value(), self.floor.value()],
        };
        self.designed.update(values).then_some(values)
    }
}

impl TunedRule for SpectralSubtraction {
    type Cells = SubtractionControls;
    type Wired = RuleWiring<Gain>;

    fn cells(&self) -> SubtractionControls {
        SubtractionControls {
            over_subtraction: Param::new(Gain::new(self.over_subtraction().get())),
            floor: Param::new(Normalized::clamped(self.floor().get())),
        }
    }

    fn wire(cells: &SubtractionControls, ports: &mut Ports) -> RuleWiring<Gain> {
        RuleWiring::new(
            ports,
            &cells.over_subtraction,
            Gain::new(OverSubtraction::MIN.get())..=Gain::new(OverSubtraction::MAX.get()),
            &cells.floor,
        )
    }

    fn is_silent<F: Float>(wired: &RuleWiring<Gain>, inputs: &AudioInputs<'_, '_, F>) -> bool {
        wired.is_silent(inputs)
    }

    fn aim<F: Float>(
        &mut self,
        wired: &mut RuleWiring<Gain>,
        at: Option<(&AudioInputs<'_, '_, F>, usize)>,
    ) {
        if let Some([over_subtraction, floor]) = wired.moved(at) {
            self.set_over_subtraction(OverSubtraction::clamped(over_subtraction));
            self.set_floor(SpectralFloor::clamped(floor));
        }
    }
}

/// The rules of `tutti-dsp-spectral-mask` over the decision-directed estimate.
macro_rules! smoothed_rule {
    ($rule:ty) => {
        impl TunedRule for $rule {
            type Cells = SmoothedControls;
            type Wired = RuleWiring<Normalized>;

            fn cells(&self) -> SmoothedControls {
                SmoothedControls {
                    smoothing: Param::new(Normalized::clamped(self.smoothing().get())),
                    floor: Param::new(Normalized::clamped(self.floor().get())),
                }
            }

            fn wire(cells: &SmoothedControls, ports: &mut Ports) -> RuleWiring<Normalized> {
                RuleWiring::new(
                    ports,
                    &cells.smoothing,
                    Normalized::clamped(Smoothing::MIN.get())
                        ..=Normalized::clamped(Smoothing::MAX.get()),
                    &cells.floor,
                )
            }

            fn is_silent<F: Float>(
                wired: &RuleWiring<Normalized>,
                inputs: &AudioInputs<'_, '_, F>,
            ) -> bool {
                wired.is_silent(inputs)
            }

            fn aim<F: Float>(
                &mut self,
                wired: &mut RuleWiring<Normalized>,
                at: Option<(&AudioInputs<'_, '_, F>, usize)>,
            ) {
                if let Some([smoothing, floor]) = wired.moved(at) {
                    self.set_smoothing(Smoothing::clamped(smoothing));
                    self.set_floor(SpectralFloor::clamped(floor));
                }
            }
        }
    };
}

smoothed_rule!(Wiener);
smoothed_rule!(LogSpectralAmplitude);
