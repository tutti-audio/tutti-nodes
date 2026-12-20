//! The Moog ladder filter node.

use crate::design::{cutoff_range, drive_range};
use crate::runner::{Aim, Runner};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analog_filter::{LadderCoefficients, LadderControls as Design};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, Offset};
use tutti_param::Param;
use tutti_units::{Drive, Hz, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::{LadderSaturation, LadderType};

/// The cells an app writes to move a [`Ladder`]; clones share the cells.
///
/// The cutoff is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate, the
/// resonance to 0 up to 1 and the drive to 0 up to [`MAX_DRIVE`](crate::MAX_DRIVE), where the
/// filter reads them, after the control input has moved them; a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct LadderControls {
    /// The cutoff. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
    /// The loop gain as a fraction of 4: at 1 the filter oscillates by itself at the cutoff. A
    /// control input moves it linearly.
    pub resonance: Param<Resonance>,
    /// The gain into the loop. A control input moves it linearly.
    pub drive: Param<Drive>,
}

/// A four-stage Moog ladder filter over tutti-dsp-analog-filter, of a tap, a saturation model and
/// a width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the cutoff control input, mono, an offset in octaves;
/// 3. audio input 2: the resonance control input, mono, an offset added to the resonance;
/// 4. audio input 3: the drive control input, mono, an offset added to the drive;
/// 5. audio output 0: the filtered signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// With the [`Linear`](LadderSaturation::Linear) model the response is the bilinear image of the
/// analog ladder `1 / ((1 + s)^4 + k)` with `k = 4 resonance`, prewarped at the cutoff: a 24 dB
/// low-pass has the gain `1 / |4 - k|` at the cutoff and `1 / (1 + k)` at DC, and a 12 dB or a
/// high-pass tap the gains [`LadderType`] gives. The saturating models differ for a loud signal.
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
/// The latency is none. With the signal and the three control inputs silent for the filter's tail
/// to 120 dB down (`Filter::tail`) the node reports idle and clears the filter's state in that
/// call. A resonance of 1 under the linear model never decays, and the node then never reports
/// idle.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_filter::{Ladder, LadderSaturation, LadderType};
/// use tutti_units::{Drive, Hz, Resonance};
///
/// let (mut filter, controls) = Ladder::<f32>::new(
///     ChannelMap::STEREO,
///     LadderType::LP24,
///     LadderSaturation::PerStage,
///     Hz::new(1_000.0),
///     Resonance::new(0.5).unwrap(),
///     Drive::UNITY,
/// );
/// controls.cutoff.store(Hz::new(2_000.0));
/// let (declaration, _processor) = filter.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Ladder<F> {
    map: ChannelMap,
    ty: LadderType,
    saturation: LadderSaturation,
    cells: LadderControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Ladder<F> {
    /// A ladder of `ty` and `saturation` over `map`, at `cutoff`, `resonance` and `drive`, and the
    /// cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        ty: LadderType,
        saturation: LadderSaturation,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
    ) -> (Self, LadderControls) {
        let controls = LadderControls {
            cutoff: Param::new(cutoff),
            resonance: Param::new(resonance),
            drive: Param::new(drive),
        };
        let node = Self {
            map,
            ty,
            saturation,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Ladder<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let aim = LadderAim {
            ty: self.ty,
            saturation: self.saturation,
            cutoff: Control::declare(
                &mut ports,
                self.cells.cutoff.clone(),
                Offset::Octaves,
                cutoff_range(rate),
            ),
            resonance: Control::declare(
                &mut ports,
                self.cells.resonance.clone(),
                Offset::Linear,
                Resonance::MIN..=Resonance::MAX,
            ),
            drive: Control::declare(
                &mut ports,
                self.cells.drive.clone(),
                Offset::Linear,
                drive_range(),
            ),
        };
        let out = ports.audio_output(self.map);
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok((ports, Box::new(runner)))
    }
}

struct LadderAim {
    ty: LadderType,
    saturation: LadderSaturation,
    cutoff: Control<Hz>,
    resonance: Control<Resonance>,
    drive: Control<Drive>,
}

impl<F: Float> Aim<F, 3> for LadderAim {
    type Design = LadderCoefficients<F>;

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cutoff.is_silent(inputs)
            && self.resonance.is_silent(inputs)
            && self.drive.is_silent(inputs)
    }

    fn at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 3] {
        [
            self.cutoff.at(inputs, frame),
            self.resonance.at(inputs, frame),
            self.drive.at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 3] {
        [
            self.cutoff.value(),
            self.resonance.value(),
            self.drive.value(),
        ]
    }

    fn design(&self, values: [f64; 3], rate: SampleRate) -> Option<LadderCoefficients<F>> {
        let controls = Design {
            ty: self.ty,
            cutoff: Hz::new(values[0]),
            resonance: Resonance::clamped(values[1]),
            drive: Drive::new(values[2]),
            saturation: self.saturation,
        };
        LadderCoefficients::new(&controls, rate).ok()
    }
}
