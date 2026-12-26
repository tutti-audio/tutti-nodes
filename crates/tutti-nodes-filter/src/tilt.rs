//! The tilt equalizer node.

use crate::design::{cutoff_range, series, write_series};
use crate::runner::{Aim, Runner, series_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_recursive_design::Tilt as Design;
use tutti_dsp_section::{MAX_GAIN, Series, SeriesFilter, SvfCoefficients};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, SampleRate};

/// The cells an app writes to move a [`Tilt`]; clones share the cells.
///
/// The centre is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate and
/// the gain to the dsp's `MAX_GAIN` (200 dB) either way, where the filter reads them, after the
/// control input has moved them; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct TiltControls {
    /// The pivot, where the gain is 0 dB. A control input moves it in octaves.
    pub centre: Param<Hz>,
    /// The gain between DC and Nyquist: the low end moves by half of it down and the high end by
    /// half of it up. A control input moves it linearly, in decibels.
    pub gain: Param<Db>,
}

/// A tilt equalizer over tutti-dsp-recursive-design: a first-order shelf pivoting about a centre,
/// of a width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the centre control input, mono, an offset in octaves;
/// 3. audio input 2: the gain control input, mono, an offset added to the gain in decibels;
/// 4. audio output 0: the equalized signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// The gain is 0 dB at the centre, `-gain / 2` dB at DC and `+gain / 2` dB at Nyquist: a positive
/// gain makes the signal brighter, a negative one darker, and 0 dB is the identity.
///
/// # Controls
///
/// The filter is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value each control has at that frame, and the dsp ramps to it in [`GRID`](crate::GRID)
/// frames. A control input that is NaN or infinite at that frame moves nothing. The design is made
/// again only when a value it is made from moved.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and both control inputs silent for the filter's tail to
/// 120 dB down (`Filter::tail`) the node reports idle and clears the filter's state in that call.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::Tilt;
/// use tutti_units::{Db, Hz};
///
/// let (mut tilt, controls) = Tilt::<f32>::new(ChannelMap::STEREO, Hz::new(1_000.0), Db::new(6.0));
/// controls.gain.store(Db::new(-6.0));
/// let (declaration, _processor) = prepare_alone(&mut tilt, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Tilt<F> {
    map: ChannelMap,
    cells: TiltControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Tilt<F> {
    /// A tilt over `map`, pivoting at `centre` with `gain` between DC and Nyquist, and the cells
    /// that move them.
    #[must_use]
    pub fn new(map: ChannelMap, centre: Hz, gain: Db) -> (Self, TiltControls) {
        let controls = TiltControls {
            centre: Param::new(centre),
            gain: Param::new(gain),
        };
        let node = Self {
            map,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Tilt<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let aim = TiltAim {
            centre: Control::declare(
                &mut ports,
                self.cells.centre.clone(),
                Offset::Octaves,
                cutoff_range(rate),
            ),
            gain: Control::declare(
                &mut ports,
                self.cells.gain.clone(),
                Offset::Linear,
                Db::new(-MAX_GAIN.get())..=MAX_GAIN,
            ),
        };
        let out = ports.audio_output(self.map);
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct TiltAim {
    centre: Control<Hz>,
    gain: Control<Db>,
}

impl<F: Float> Aim<F, 2> for TiltAim {
    type Design = Series<SvfCoefficients<F>>;
    type Engine = SeriesFilter<SvfCoefficients<F>>;

    fn engine(&self, initial: &Self::Design, width: ChannelCount) -> Self::Engine {
        series_engine(initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.centre.is_silent(inputs) && self.gain.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 2] {
        [
            self.centre.value_at(inputs, frame),
            self.gain.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 2] {
        [self.centre.value(), self.gain.value()]
    }

    fn design(&self, values: [f64; 2], rate: SampleRate) -> Self::Design {
        series(
            &Design::new(Db::new(values[1])).design_clamped(Hz::new(values[0]), rate),
            1,
        )
    }

    fn redesign(&self, values: [f64; 2], rate: SampleRate, into: &mut Self::Design) {
        write_series(
            &Design::new(Db::new(values[1])).design_clamped(Hz::new(values[0]), rate),
            into,
        );
    }
}
