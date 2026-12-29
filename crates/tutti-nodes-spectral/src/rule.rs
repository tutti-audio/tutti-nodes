//! The rules of a denoiser, with their settings as knobs.

use core::ops::RangeInclusive;
use tutti_buffers::Float;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spectral_mask::{
    GainRule, LogSpectralAmplitude, OverSubtraction, Smoothing, SpectralFloor, SpectralSubtraction,
    Wiener,
};
use tutti_graph_controls::{Control, DesignedValues, Ports};
use tutti_graph_node::AudioInputs;
use tutti_param::{Controls, Param, ParamValue};
use tutti_units::Quantity;

/// The knobs of [`SpectralSubtraction`]. Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct SubtractionControls {
    /// How many times the noise is taken off, from 1 to 20: more removes more noise and more of the
    /// signal. Its control input is added, and the sum kept in that range.
    pub over_subtraction: Param<OverSubtraction>,
    /// The least gain a frequency gets, from 0 to 1. A little above 0 leaves some noise, which
    /// hides odd leftovers. Its control input is added to it.
    pub floor: Param<SpectralFloor>,
}

/// The knobs of [`Wiener`] and [`LogSpectralAmplitude`]. Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct SmoothedControls {
    /// How much the last piece counts in the estimate of the noise against the signal, from 0 to
    /// 0.999. More sounds calmer and blurs the starts of notes. Its control input is added, and the
    /// sum kept in that range.
    pub smoothing: Param<Smoothing>,
    /// The least gain a frequency gets, from 0 to 1. Its control input is added to it.
    pub floor: Param<SpectralFloor>,
}

/// A [`GainRule`] that a [`Denoiser`](crate::Denoiser) can use, with its settings as knobs.
///
/// The three rules of `tutti-dsp-spectral-mask` implement it:
/// [`SpectralSubtraction`], [`Wiener`] and
/// [`LogSpectralAmplitude`]. Implement it for a rule of your own.
///
/// # Examples
///
/// What the node does with a rule when it is added to a graph:
///
/// ```
/// use tutti_nodes_spectral::{Ports, SpectralSubtraction, TunedRule};
///
/// let rule = SpectralSubtraction::default();
/// let knobs = rule.cells();
/// let mut ports = Ports::new();
/// let _wired = SpectralSubtraction::wire(&knobs, &mut ports);
/// // One control input for each of its two settings.
/// assert_eq!(ports.audio_inputs().len(), 2);
/// ```
pub trait TunedRule: GainRule + Clone + Send + 'static {
    /// The knobs of the rule.
    type Cells: Controls + Clone + Send + Sync + core::fmt::Debug + 'static;

    /// What the running node reads the knobs and control inputs with.
    type Wired: Send + 'static;

    /// Returns new knobs set to the rule's settings.
    fn cells(&self) -> Self::Cells;

    /// Adds a control input to `ports` for each knob of `cells`. See [`TunedRule`] for an example.
    fn wire(cells: &Self::Cells, ports: &mut Ports) -> Self::Wired;

    /// Returns whether every control input is silent in this block.
    ///
    /// See [`TunedRule`] for how `wired` is made.
    fn is_silent<F: Float>(wired: &Self::Wired, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// Reads the settings and gives the rule those that changed.
    ///
    /// `at` is the inputs and a frame of the block, or `None` to read the knobs alone. It runs on
    /// the audio thread, so it must not allocate, and it must keep what the rule remembers of
    /// earlier pieces. See [`TunedRule`] for how `wired` is made.
    fn aim<F: Float>(
        &mut self,
        wired: &mut Self::Wired,
        at: Option<(&AudioInputs<'_, '_, F>, usize)>,
    );
}

/// The two control inputs of a built-in rule: its own setting and the floor.
#[derive(Debug)]
pub struct RuleWiring<U: ParamValue> {
    first: Control<U>,
    floor: Control<SpectralFloor>,
    designed: DesignedValues<2>,
}

impl<U: ParamValue + Quantity + Send + Sync + 'static> RuleWiring<U> {
    fn new(
        ports: &mut Ports,
        first: &Param<U>,
        range: RangeInclusive<U>,
        floor: &Param<SpectralFloor>,
    ) -> Self {
        Self {
            first: Control::declare(ports, first.clone(), Offset::Linear, range),
            floor: Control::declare(
                ports,
                floor.clone(),
                Offset::Linear,
                SpectralFloor::MIN..=SpectralFloor::MAX,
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
    type Wired = RuleWiring<OverSubtraction>;

    fn cells(&self) -> SubtractionControls {
        SubtractionControls {
            over_subtraction: Param::new(self.over_subtraction()),
            floor: Param::new(self.floor()),
        }
    }

    fn wire(cells: &SubtractionControls, ports: &mut Ports) -> RuleWiring<OverSubtraction> {
        RuleWiring::new(
            ports,
            &cells.over_subtraction,
            OverSubtraction::MIN..=OverSubtraction::MAX,
            &cells.floor,
        )
    }

    fn is_silent<F: Float>(
        wired: &RuleWiring<OverSubtraction>,
        inputs: &AudioInputs<'_, '_, F>,
    ) -> bool {
        wired.is_silent(inputs)
    }

    fn aim<F: Float>(
        &mut self,
        wired: &mut RuleWiring<OverSubtraction>,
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
            type Wired = RuleWiring<Smoothing>;

            fn cells(&self) -> SmoothedControls {
                SmoothedControls {
                    smoothing: Param::new(self.smoothing()),
                    floor: Param::new(self.floor()),
                }
            }

            fn wire(cells: &SmoothedControls, ports: &mut Ports) -> RuleWiring<Smoothing> {
                RuleWiring::new(
                    ports,
                    &cells.smoothing,
                    Smoothing::MIN..=Smoothing::MAX,
                    &cells.floor,
                )
            }

            fn is_silent<F: Float>(
                wired: &RuleWiring<Smoothing>,
                inputs: &AudioInputs<'_, '_, F>,
            ) -> bool {
                wired.is_silent(inputs)
            }

            fn aim<F: Float>(
                &mut self,
                wired: &mut RuleWiring<Smoothing>,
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
