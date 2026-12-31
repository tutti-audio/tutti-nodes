//! The controls of an effect node: a struct of parameters, listed once.

use core::ops::RangeInclusive;

use tutti_buffers::Float;
use tutti_dsp_interpolation::Modulation;
use tutti_graph_controls::Fits;
use tutti_graph_node::AudioInputs;
use tutti_param::{Controls, Param, ParamValue, Stepped};
use tutti_units::{Quantity, SampleRate, Unit};

use crate::runner::ControlPort;

/// The controls of an effect node.
///
/// Derive it beside [`Controls`], on a struct with named fields. It is not implemented by hand.
///
/// | Field | Becomes |
/// |---|---|
/// | `Param<U>` with `#[control(..)]` | a number with a modulation input |
/// | `Vec<Param<U>>` with `#[control(..)]` | one such number for each |
/// | `Option<Param<U>>` with `#[control(..)]` | one such number, or none |
/// | `Param<S>` with no attribute | a choice or switch, `S` being [`Stepped`]: no input |
/// | another struct of controls, or a `Vec` or `Option` of one | its controls, as a group |
/// | a field with `#[controls(skip)]` | nothing, as for [`Controls`] |
///
/// `#[control(Law, LOW..=HIGH)]` says how modulation moves the value and the range it is kept in.
///
/// `Law` is `Linear`, `Octaves` or `Decibels` ([`LinearLaw`](crate::LinearLaw),
/// [`OctaveLaw`](crate::OctaveLaw), [`DecibelLaw`](crate::DecibelLaw)), and compiles only for a
/// unit it [fits](crate::Fits): a value in decibels takes `Linear`, which adds decibels to
/// decibels.
///
/// The range may use `rate`, the [`SampleRate`] the node is prepared for. `LOW` must not be above
/// `HIGH`. A range whose ends are literals, constants and `new` of those is checked when you
/// compile, so those ends need a `const` `new` and `get`, as the units of `tutti-units` have. Any
/// other range is checked when the node is prepared, which then fails.
///
/// The `new` of a unit that refuses some numbers, such as
/// [`Amplitude`](crate::tutti_units::Amplitude), gives an `Option`. Write its ends with `clamped`:
///
/// ```
/// use tutti_nodes_effect::{EffectControls, tutti_units::Amplitude};
/// use tutti_param::{Controls, Param};
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct LevelControls {
///     #[control(Decibels, Amplitude::clamped(0.0)..=Amplitude::clamped(4.0))]
///     level: Param<Amplitude>,
/// }
/// ```
///
/// A new value arrives at once. A state that ramps to it must say so in
/// [`is_ramping`](crate::StatefulProcessor::is_ramping) until it arrives.
///
/// `per_frame` after the range means that the effect applies the modulation itself, frame by frame,
/// from [`BlockPart::modulation`](crate::BlockPart::modulation). The value handed to
/// [`set_controls`](crate::AudioEffect::set_controls) then has no modulation in it. **The range is
/// not applied to the sum of that value and the modulation**: the effect keeps the sum in its own
/// limits.
///
/// An effect that never reads a value or a `per_frame` modulation gets a `dead_code` warning, if
/// the struct of controls is not public.
///
/// The derive writes `NameValues`, the values under the same names and in their units, and
/// `NameModulations`, the `per_frame` modulation inputs under theirs.
///
/// # Examples
///
/// ```
/// use tutti_nodes_effect::{EffectControls, tutti_units::{Db, Hz}};
/// use tutti_param::{Controls, Param, Stepped};
///
/// #[derive(Clone, Copy, PartialEq, Stepped)]
/// enum Shape {
///     Peak,
///     Shelf,
/// }
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct BandControls {
///     #[control(Octaves, Hz::new(20.0)..=Hz::new(rate.get() / 2.0))]
///     cutoff: Param<Hz>,
///     #[control(Linear, Db::new(-24.0)..=Db::new(24.0), per_frame)]
///     gain: Param<Db>,
///     shape: Param<Shape>,
/// }
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct EqualizerControls {
///     bands: Vec<BandControls>,
/// }
///
/// let band = BandControls {
///     cutoff: Param::new(Hz::new(1_000.0)),
///     gain: Param::new(Db::new(0.0)),
///     shape: Param::new(Shape::Peak),
/// };
/// let equalizer = EqualizerControls { bands: vec![band] };
/// assert_eq!(equalizer.values().bands[0].cutoff, Hz::new(1_000.0));
/// ```
///
/// A number needs its law and range:
///
/// ```compile_fail
/// use tutti_nodes_effect::{EffectControls, tutti_units::Db};
/// use tutti_param::{Controls, Param};
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct VolumeControls {
///     volume: Param<Db>,
/// }
/// ```
///
/// A law must fit the unit:
///
/// ```compile_fail
/// use tutti_nodes_effect::{EffectControls, tutti_units::Db};
/// use tutti_param::{Controls, Param};
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct VolumeControls {
///     #[control(Decibels, Db::new(-60.0)..=Db::new(0.0))]
///     volume: Param<Db>,
/// }
/// ```
///
/// A range written with constants must not be reversed:
///
/// ```compile_fail
/// use tutti_nodes_effect::{EffectControls, tutti_units::Db};
/// use tutti_param::{Controls, Param};
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct VolumeControls {
///     #[control(Linear, Db::new(12.0)..=Db::new(-60.0))]
///     volume: Param<Db>,
/// }
/// ```
///
/// [`Controls`] must be derived too:
///
/// ```compile_fail
/// use tutti_nodes_effect::{EffectControls, tutti_units::Db};
/// use tutti_param::Param;
///
/// #[derive(Clone, EffectControls)]
/// struct VolumeControls {
///     #[control(Linear, Db::new(-60.0)..=Db::new(0.0))]
///     volume: Param<Db>,
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a struct of effect controls",
    label = "derive `Controls` and `EffectControls` on it"
)]
pub trait EffectControls: Controls {
    /// The values, under the controls' names.
    type Values: Send + 'static;
    /// Which port each control is.
    #[doc(hidden)]
    type PortIndices: Send + 'static;
    /// The modulation inputs of the `per_frame` controls, under their names.
    type Modulations<'s, F: Float>;

    /// Lists the controls, in the order of their ports.
    #[doc(hidden)]
    fn list_ports<L: PortList>(&self, rate: SampleRate, list: &mut L);

    /// Reads every control.
    fn values(&self) -> Self::Values;

    #[doc(hidden)]
    fn read_values(values: &mut Self::Values, from: &mut ValuesInOrder<'_>);

    #[doc(hidden)]
    fn port_indices(&self, next: &mut usize) -> Self::PortIndices;

    #[doc(hidden)]
    fn modulations<'s, F: Float>(
        port_indices: &'s Self::PortIndices,
        source: ModulationSource<'s, F>,
    ) -> Self::Modulations<'s, F>;
}

/// The values in the order of the ports, taken one by one. Used by the derive.
#[doc(hidden)]
#[derive(Debug)]
pub struct ValuesInOrder<'v> {
    values: core::slice::Iter<'v, f64>,
}

impl<'v> ValuesInOrder<'v> {
    pub(crate) fn new(values: &'v [f64]) -> Self {
        Self {
            values: values.iter(),
        }
    }

    fn next_value(&mut self) -> f64 {
        // As many values as `list_ports` listed: the derive writes both from the same fields. A
        // `Vec` of controls has the length it had then, since the node owns its clone.
        self.values.next().copied().unwrap_or_default()
    }

    pub fn number<U: Unit>(&mut self) -> U {
        U::from_raw(self.next_value())
    }

    pub fn choice<S: Stepped>(&mut self) -> S {
        S::from_step(self.next_value() as u32)
    }
}

/// What [`EffectControls::list_ports`] tells the node. Used by the derive.
#[doc(hidden)]
pub trait PortList {
    fn number<L: Fits<U>, U>(
        &mut self,
        cell: &Param<U>,
        law: L,
        range: RangeInclusive<U>,
        is_per_frame: bool,
    ) where
        U: ParamValue + Quantity + Send + Sync + 'static;

    fn choice<S: Stepped + Send + Sync + 'static>(&mut self, cell: &Param<S>);
}

/// A value that is one of a few steps, so a control with no modulation input. A number is not one.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is a number: say its law and its range",
    label = "needs `#[control(Linear, LOW..=HIGH)]` above this field"
)]
pub trait ChoiceValue: Stepped + Send + Sync + 'static {}

// Not recommended, so that the message of the trait is the one given.
#[diagnostic::do_not_recommend]
impl<S: Stepped + Send + Sync + 'static> ChoiceValue for S {}

/// What the derive calls for a field with no `#[control]`.
#[doc(hidden)]
pub fn require_choice_param<S: ChoiceValue>(param: &Param<S>) -> &Param<S> {
    param
}

/// A value with a unit, so a control with a law and a range. A choice is not one.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a number with a unit, so it takes no law",
    label = "a choice has no `#[control(..)]`; a number is a `Param` of a unit of `tutti-units`"
)]
pub trait NumberValue: ParamValue + Quantity + Send + Sync + 'static {}

#[diagnostic::do_not_recommend]
impl<U: ParamValue + Quantity + Send + Sync + 'static> NumberValue for U {}

/// What the derive calls for a field with `#[control]`.
#[doc(hidden)]
pub fn require_number_param<U: NumberValue>(param: &Param<U>) -> &Param<U> {
    param
}

/// The modulation inputs over one part of a block.
#[doc(hidden)]
pub struct ModulationSource<'s, F: Float> {
    pub(crate) ports: &'s [Box<dyn ControlPort<F>>],
    pub(crate) inputs: &'s AudioInputs<'s, 's, F>,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl<F: Float> Clone for ModulationSource<'_, F> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F: Float> Copy for ModulationSource<'_, F> {}

impl<F: Float> core::fmt::Debug for ModulationSource<'_, F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ModulationSource")
            .field("start", &self.start)
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

impl<'s, F: Float> ModulationSource<'s, F> {
    pub fn modulation_at_port(self, port_index: usize) -> Modulation<'s, F> {
        self.ports[port_index].modulation(self.inputs, self.start..self.end)
    }
}

/// The modulation inputs of a `Vec` of `per_frame` controls.
///
/// # Examples
///
/// ```
/// use tutti_nodes_effect::{ModulationList, tutti_buffers::Float};
///
/// /// The sum of the offsets of every input at `frame` of the part.
/// fn total<F: Float>(list: &ModulationList<'_, F>, frame: usize) -> f64 {
///     (0..list.len())
///         .map(|index| Into::<f64>::into(list.get(index).frames[frame]))
///         .filter(|offset| offset.is_finite())
///         .sum()
/// }
/// ```
#[derive(Debug)]
pub struct ModulationList<'s, F: Float> {
    port_indices: &'s [usize],
    source: ModulationSource<'s, F>,
}

impl<'s, F: Float> ModulationList<'s, F> {
    #[doc(hidden)]
    pub fn new(port_indices: &'s [usize], source: ModulationSource<'s, F>) -> Self {
        Self {
            port_indices,
            source,
        }
    }

    /// Returns how many controls the `Vec` has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.port_indices.len()
    }

    /// Returns whether the `Vec` has none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.port_indices.is_empty()
    }

    /// Returns the modulation of control `index` over the part.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`len`](Self::len).
    #[must_use]
    pub fn get(&self, index: usize) -> Modulation<'s, F> {
        self.source.modulation_at_port(self.port_indices[index])
    }
}

/// The modulation inputs of a `Vec` of groups of controls.
///
/// # Examples
///
/// ```
/// use tutti_nodes_effect::{EffectControls, GroupModulations, tutti_buffers::Float};
///
/// /// The modulation inputs of the group at `index`, if there is one.
/// fn group<'s, C: EffectControls, F: Float>(
///     groups: &GroupModulations<'s, C, F>,
///     index: usize,
/// ) -> Option<C::Modulations<'s, F>> {
///     (index < groups.len()).then(|| groups.get(index))
/// }
/// ```
pub struct GroupModulations<'s, C: EffectControls, F: Float> {
    port_indices: &'s [C::PortIndices],
    source: ModulationSource<'s, F>,
}

impl<C: EffectControls, F: Float> core::fmt::Debug for GroupModulations<'_, C, F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GroupModulations")
            .field("len", &self.port_indices.len())
            .finish_non_exhaustive()
    }
}

impl<'s, C: EffectControls, F: Float> GroupModulations<'s, C, F> {
    /// Returns how many groups the `Vec` has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.port_indices.len()
    }

    /// Returns whether the `Vec` has none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.port_indices.is_empty()
    }

    /// Returns the modulation inputs of group `index`.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`len`](Self::len).
    #[must_use]
    pub fn get(&self, index: usize) -> C::Modulations<'s, F> {
        C::modulations(&self.port_indices[index], self.source)
    }
}

impl<C: EffectControls> EffectControls for Option<C> {
    type Values = Option<C::Values>;
    type PortIndices = Option<C::PortIndices>;
    type Modulations<'s, F: Float> = Option<C::Modulations<'s, F>>;

    fn list_ports<L: PortList>(&self, rate: SampleRate, list: &mut L) {
        if let Some(controls) = self {
            controls.list_ports(rate, list);
        }
    }

    fn values(&self) -> Self::Values {
        self.as_ref().map(C::values)
    }

    fn read_values(values: &mut Self::Values, from: &mut ValuesInOrder<'_>) {
        if let Some(values) = values {
            C::read_values(values, from);
        }
    }

    fn port_indices(&self, next: &mut usize) -> Self::PortIndices {
        self.as_ref().map(|controls| controls.port_indices(next))
    }

    fn modulations<'s, F: Float>(
        port_indices: &'s Self::PortIndices,
        source: ModulationSource<'s, F>,
    ) -> Self::Modulations<'s, F> {
        port_indices
            .as_ref()
            .map(|port_indices| C::modulations(port_indices, source))
    }
}

impl<C: EffectControls> EffectControls for Vec<C> {
    type Values = Vec<C::Values>;
    type PortIndices = Vec<C::PortIndices>;
    type Modulations<'s, F: Float> = GroupModulations<'s, C, F>;

    fn list_ports<L: PortList>(&self, rate: SampleRate, list: &mut L) {
        for controls in self {
            controls.list_ports(rate, list);
        }
    }

    fn values(&self) -> Self::Values {
        self.iter().map(C::values).collect()
    }

    fn read_values(values: &mut Self::Values, from: &mut ValuesInOrder<'_>) {
        for values in values {
            C::read_values(values, from);
        }
    }

    fn port_indices(&self, next: &mut usize) -> Self::PortIndices {
        self.iter()
            .map(|controls| controls.port_indices(next))
            .collect()
    }

    fn modulations<'s, F: Float>(
        port_indices: &'s Self::PortIndices,
        source: ModulationSource<'s, F>,
    ) -> Self::Modulations<'s, F> {
        GroupModulations {
            port_indices,
            source,
        }
    }
}
