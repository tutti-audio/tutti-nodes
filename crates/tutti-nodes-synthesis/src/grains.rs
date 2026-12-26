//! The granular player.

use crate::fof::AlreadyPrepared;
use crate::source::{Generator, SourceProcessor};
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis::{GrainSettings, GrainSource, Granular, MaxGrains};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Cents, Hz, Losses, Normalized, Seconds};

/// What an app reads of a [`Grains`] node. A clone reads the same count.
#[derive(Clone, Debug)]
pub struct GrainReadings {
    /// The grains that found every place taken and were not started ([`Losses::refused`]), since
    /// the node was built.
    pub losses: Counter<Losses>,
}

/// The cells an app writes to move a [`Grains`] node, and what it reads of it; clones share
/// both.
#[derive(Clone, Debug, Controls)]
pub struct GrainControls {
    /// The grains started each second, clamped to 0.01 up to the sample rate. A control input adds
    /// octaves to it.
    pub density: Param<Hz>,
    /// How long a grain lasts, clamped to 0 up to 10 s. A control input adds seconds to it.
    pub length: Param<Seconds>,
    /// Where in the source a grain starts, a share of its length. A control input adds to it.
    pub position: Param<Normalized>,
    /// How far a grain is transposed, clamped to two octaves either way. A control input adds
    /// cents to it.
    pub pitch: Param<Cents>,
    /// How far a grain's start is scattered. A control input adds to it.
    pub position_jitter: Param<Normalized>,
    /// How far a grain's onset is scattered. A control input adds to it.
    pub timing_jitter: Param<Normalized>,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: GrainReadings,
}

/// Grains of a recording under Hann windows, over tutti-dsp-synthesis' `Granular`.
///
/// # Ports
///
/// 1. audio inputs 0 to 5: the control inputs of the density (octaves), the length (seconds), the
///    position, the pitch (cents), the position jitter and the timing jitter, mono;
/// 2. audio output 0: the grains, of the [`ChannelMap`] given to [`new`](Self::new).
///
/// The controls are read on the [`GRID`](crate::GRID), and shape the grains that start from then
/// on. The grains are scattered by the seed given to [`new`](Self::new): every prepare starts the
/// same stream again.
///
/// # Latency, tail and idle
///
/// The latency is none. The node never reports idle.
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{ChannelMap, PlanesBuf};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_synthesis::{GrainSource, Grains, MaxGrains};
/// use tutti_units::{Hz, SampleRate, Seconds};
///
/// let recording = Arc::new(PlanesBuf::from_mono(&[0.0_f32; 48_000]));
/// let source = GrainSource::new(recording, SampleRate::new(48_000.0).unwrap());
/// let (mut cloud, _controls) = Grains::new(
///     ChannelMap::STEREO,
///     source,
///     MaxGrains::new(64).unwrap(),
///     7,
///     Hz::new(20.0),
///     Seconds::new(0.08),
/// );
/// let (declaration, _processor) = prepare_alone(&mut cloud, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Grains<F: Float> {
    map: ChannelMap,
    source: GrainSource<F>,
    grains: MaxGrains,
    seed: u64,
    cells: GrainControls,
}

impl<F: Float> Grains<F> {
    /// Grains of `source` over `map`, at most `grains` at once, `density` a second and `length`
    /// long, and the cells that move them: the start of the source, no transposing and no
    /// scatter.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        source: GrainSource<F>,
        grains: MaxGrains,
        seed: u64,
        density: Hz,
        length: Seconds,
    ) -> (Self, GrainControls) {
        let (_, losses) = counter::<Losses>();
        let controls = GrainControls {
            density: Param::new(density),
            length: Param::new(length),
            position: Param::new(Normalized::MIN),
            pitch: Param::new(Cents::new(0.0)),
            position_jitter: Param::new(Normalized::MIN),
            timing_jitter: Param::new(Normalized::MIN),
            readings: GrainReadings { losses },
        };
        let node = Self {
            map,
            source,
            grains,
            seed,
            cells: controls.clone(),
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Grains<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let Some(losses) = self.cells.readings.losses.reopen() else {
            return Err(PrepareError::failed(AlreadyPrepared));
        };
        let mut ports = Ports::new();
        let density = Control::declare(
            &mut ports,
            self.cells.density.clone(),
            Offset::Octaves,
            Hz::new(0.01)..=Hz::new(rate.get()),
        );
        let length = Control::declare(
            &mut ports,
            self.cells.length.clone(),
            Offset::Linear,
            Seconds::ZERO..=Seconds::new(10.0),
        );
        let share = |ports: &mut Ports, cell: &Param<Normalized>| {
            Control::declare(
                ports,
                cell.clone(),
                Offset::Linear,
                Normalized::MIN..=Normalized::MAX,
            )
        };
        let position = share(&mut ports, &self.cells.position);
        let pitch = Control::declare(
            &mut ports,
            self.cells.pitch.clone(),
            Offset::Linear,
            Cents::new(-2_400.0)..=Cents::new(2_400.0),
        );
        let position_jitter = share(&mut ports, &self.cells.position_jitter);
        let timing_jitter = share(&mut ports, &self.cells.timing_jitter);
        let out = ports.audio_output(self.map);
        let processor = SourceProcessor::new(
            Scatter {
                granular: Granular::new(self.source.clone(), rate, self.grains, self.seed),
                settings: GrainSettings::new(
                    Hz::new(density.value()),
                    Seconds::new(length.value()),
                ),
                density,
                length,
                position,
                pitch,
                position_jitter,
                timing_jitter,
                losses,
                counted: 0,
            },
            out,
        );
        Ok(ports.finish(processor))
    }
}

struct Scatter<F: Float> {
    granular: Granular<F>,
    /// The settings as of the last point of the grid.
    settings: GrainSettings,
    density: Control<Hz>,
    length: Control<Seconds>,
    position: Control<Normalized>,
    pitch: Control<Cents>,
    position_jitter: Control<Normalized>,
    timing_jitter: Control<Normalized>,
    losses: CounterWriter<Losses>,
    /// The dsp's count of dropped grains as of the last block counted.
    counted: u64,
}

impl<F: Float> Generator<F> for Scatter<F> {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, _at_once: bool) {
        self.settings = GrainSettings {
            density: Hz::new(self.density.value_at(inputs, frame)),
            length: Seconds::new(self.length.value_at(inputs, frame)),
            position: Normalized::clamped(self.position.value_at(inputs, frame)),
            pitch: Cents::new(self.pitch.value_at(inputs, frame)),
            position_jitter: Normalized::clamped(self.position_jitter.value_at(inputs, frame)),
            timing_jitter: Normalized::clamped(self.timing_jitter.value_at(inputs, frame)),
        };
    }

    fn render(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        mut out: PlanesMut<'_, F>,
    ) {
        self.granular.process(&self.settings, &mut out);
        let refused = self.granular.losses().refused;
        if refused > self.counted {
            self.losses.add(Losses::refused(refused - self.counted));
            self.counted = refused;
        }
    }
}
