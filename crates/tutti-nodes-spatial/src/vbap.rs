//! The VBAP node.

use crate::angles::{bearings, direction};
use crate::error::SpeakerCount;
use crate::fan::Fan;
use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{SpeakerLayout, SpreadAngle, VbapGains};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Azimuth, Direction, Elevation, Samples};

/// The cells an app writes to move a [`Vbap`]; clones share the cells.
///
/// The bearing is clamped to -360 up to 360 degrees and wrapped to -180 up to 180 where the node
/// reads it, after the control input has moved it, the height to -90 up to 90 degrees and the
/// spread to 0 up to 180; the cells keep what was written.
#[derive(Clone, Debug, Controls)]
pub struct VbapControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input
    /// adds degrees to it.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal plane in degrees. A control input adds
    /// degrees to it.
    pub elevation: Param<Elevation>,
    /// How wide the source is: the angle of its virtual sources from its direction, in degrees,
    /// 0 for a point. A control input adds degrees to it.
    pub spread: Param<SpreadAngle>,
}

/// A mono source panned to the speakers of a layout by vector base amplitude panning (Pulkki,
/// "Virtual Sound Source Positioning Using Vector Base Amplitude Panning", JAES 45(6), 1997).
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the source, mono;
/// 2. audio input 1: the bearing control input, mono, an offset in degrees;
/// 3. audio input 2: the height control input, mono, an offset in degrees;
/// 4. audio input 3: the spread control input, mono, an offset in degrees;
/// 5. audio output 0: one feed for each speaker of the layout, in the layout's order, of the
///    [`ChannelMap`] given to [`new`](Self::new).
///
/// The input and the output differ in width, so the node declares both maps and the graph refuses
/// a wire to a port of another width. A control input left unwired reads silence, which moves
/// nothing.
///
/// # Controls
///
/// The gains are those of `SpeakerLayout::mdap_gains` for the direction and the spread the
/// controls give. With a spread of 0, where the cell starts, they are the gains of a point
/// (`SpeakerLayout::gains`): the speakers of the pair or triplet the direction lies in carry the
/// source, scaled to unit power (`sum g^2 = 1`), and every other speaker is silent. A source on a
/// speaker is that speaker alone; a source half way between two speakers of a pair is `1/sqrt(2)`
/// on each. A wider source is panned by multiple-direction amplitude panning (Pulkki 1999) over
/// virtual sources `spread` degrees from the direction, two to the sides on a planar layout and
/// eight round it otherwise, their powers averaged.
///
/// The gains are solved at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut),
/// when a control moved, and each gain moves in a straight line to its new value in
/// [`GRID`](crate::GRID) frames. A direction no pair or triplet of the layout contains is panned
/// to the speaker nearest it by angle, at gain 1, and every direction has gains (a bearing that is
/// NaN or infinite is the front). A control input that is NaN or infinite at that frame moves
/// nothing.
///
/// With the control inputs silent the cells are read once a block, at its first such frame, so a
/// write made while a block renders is heard from the next one on.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with the source and all three control inputs silent the node
/// reports idle, whether or not every gain has arrived at its aim.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the gains on by the
/// frames skipped before it reads a cell, so the output is that of a node called all along. A node
/// first called past frame 0 of the graph's outputs takes its cells' direction at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_spatial::{SpeakerLayout, SpreadAngle, VbapGains};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::Vbap;
/// use tutti_units::{Azimuth, Direction, Elevation};
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let layout = SpeakerLayout::new(&[at(30.0), at(-30.0)])?;
/// let (mut vbap, controls) = Vbap::<f32>::new(layout, ChannelMap::STEREO, at(10.0))?;
/// controls.azimuth.store(Azimuth::new(-10.0));
/// let (declaration, _processor) = prepare_alone(&mut vbap, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Vbap<F> {
    layout: SpeakerLayout,
    speakers: ChannelMap,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
    spread: Param<SpreadAngle>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vbap<F> {
    /// A panner over `layout`, writing the feeds of `speakers`, with a point source at
    /// `direction`, and the cells that move and widen it.
    ///
    /// # Errors
    ///
    /// [`SpeakerCount`] when `speakers` is not as wide as the layout has speakers.
    pub fn new(
        layout: SpeakerLayout,
        speakers: ChannelMap,
        direction: Direction,
    ) -> Result<(Self, VbapControls), SpeakerCount> {
        if speakers.channels().count() != layout.len() {
            return Err(SpeakerCount {
                speakers: layout.len(),
                channels: speakers.channels(),
            });
        }
        let controls = VbapControls {
            azimuth: Param::new(direction.azimuth),
            elevation: Param::new(direction.elevation),
            spread: Param::new(SpreadAngle::POINT),
        };
        let node = Self {
            layout,
            speakers,
            azimuth: controls.azimuth.clone(),
            elevation: controls.elevation.clone(),
            spread: controls.spread.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

impl<F: Float> Node<F> for Vbap<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let azimuth =
            Control::declare(&mut ports, self.azimuth.clone(), Offset::Linear, bearings());
        let elevation = Control::declare(
            &mut ports,
            self.elevation.clone(),
            Offset::Linear,
            Elevation::DOWN..=Elevation::UP,
        );
        let spread = Control::declare(
            &mut ports,
            self.spread.clone(),
            Offset::Linear,
            SpreadAngle::MIN..=SpreadAngle::MAX,
        );
        let out = ports.audio_output(self.speakers);
        let gains = spread_gains(
            &self.layout,
            [azimuth.value(), elevation.value(), spread.value()],
        );
        let steer = VbapSteer {
            layout: self.layout.clone(),
            fan: Fan::new(gains.as_slice()),
            azimuth,
            elevation,
            spread,
        };
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
    }
}

struct VbapSteer {
    layout: SpeakerLayout,
    fan: Fan,
    azimuth: Control<Azimuth>,
    elevation: Control<Elevation>,
    spread: Control<SpreadAngle>,
}

/// The gains of `layout` for the controls' values `[bearing, height, spread]`.
fn spread_gains(layout: &SpeakerLayout, values: [f64; 3]) -> VbapGains {
    layout.mdap_gains(
        direction(values[0], values[1]),
        SpreadAngle::clamped(values[2]),
    )
}

impl<F: Float> Steer<F, 3> for VbapSteer {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.azimuth.is_silent(inputs)
            && self.elevation.is_silent(inputs)
            && self.spread.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 3] {
        [
            self.azimuth.value_at(inputs, frame),
            self.elevation.value_at(inputs, frame),
            self.spread.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 3] {
        [
            self.azimuth.value(),
            self.elevation.value(),
            self.spread.value(),
        ]
    }

    fn aim(&mut self, values: [f64; 3]) {
        let gains = spread_gains(&self.layout, values);
        self.fan.aim(gains.as_slice());
    }

    fn jump(&mut self) {
        self.fan.jump();
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.fan.process(block)
    }

    fn advance(&mut self, frames: Samples) {
        self.fan.advance(frames);
    }
}
