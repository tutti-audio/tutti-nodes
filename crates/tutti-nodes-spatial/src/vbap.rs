//! The VBAP node.

use crate::angles::{bearings, direction};
use crate::error::SpeakerCount;
use crate::fan::Fan;
use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::SpeakerLayout;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::{Azimuth, Direction, Elevation, Samples};

/// The cells an app writes to move a [`Vbap`]; clones share the cells.
///
/// The bearing is clamped to -360 up to 360 degrees and wrapped to -180 up to 180 where the node
/// reads it, after the control input has moved it, and the height to -90 up to 90 degrees; the
/// cells keep what was written.
#[derive(Clone, Debug)]
pub struct VbapControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input
    /// adds degrees to it.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal plane in degrees. A control input adds
    /// degrees to it.
    pub elevation: Param<Elevation>,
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
/// 4. audio output 0: one feed for each speaker of the layout, in the layout's order, of the
///    [`ChannelMap`] given to [`new`](Self::new).
///
/// The input and the output differ in width, so the node declares both maps and the graph refuses
/// a wire to a port of another width. A control input left unwired reads silence, which moves
/// nothing.
///
/// # Controls
///
/// The gains are those of `SpeakerLayout::gains` for the direction the controls give: the speakers
/// of the pair or triplet the direction lies in carry the source, scaled to unit power
/// (`sum g^2 = 1`), and every other speaker is silent. A source on a speaker is that speaker
/// alone; a source half way between two speakers of a pair is `1/sqrt(2)` on each.
///
/// The gains are solved at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut),
/// when a control moved, and each gain moves in a straight line to its new value in
/// [`GRID`](crate::GRID) frames. A direction no pair or triplet of the layout contains is panned
/// to the speaker nearest it by angle, at gain 1, and every direction has gains (a bearing that is
/// NaN or infinite is the front). A control input that is NaN or infinite at that frame moves
/// nothing.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with the source and both control inputs silent the node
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
/// use tutti_dsp_spatial::SpeakerLayout;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_spatial::Vbap;
/// use tutti_units::{Azimuth, Direction, Elevation};
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let layout = SpeakerLayout::new(&[at(30.0), at(-30.0)])?;
/// let (mut vbap, controls) = Vbap::<f32>::new(layout, ChannelMap::STEREO, at(10.0))?;
/// controls.azimuth.store(Azimuth::new(-10.0));
/// let (declaration, _processor) = vbap.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Vbap<F> {
    layout: SpeakerLayout,
    speakers: ChannelMap,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vbap<F> {
    /// A panner over `layout`, writing the feeds of `speakers`, with the source at `direction`,
    /// and the cells that move it.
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
        };
        let node = Self {
            layout,
            speakers,
            azimuth: controls.azimuth.clone(),
            elevation: controls.elevation.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

impl<F: Float> Node<F> for Vbap<F> {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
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
        let out = ports.audio_output(self.speakers);
        let gains = self
            .layout
            .gains(direction(azimuth.value(), elevation.value()));
        let steer = VbapSteer {
            layout: self.layout.clone(),
            fan: Fan::new(gains.as_slice()),
            azimuth,
            elevation,
        };
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
    }
}

struct VbapSteer {
    layout: SpeakerLayout,
    fan: Fan,
    azimuth: Control<Azimuth>,
    elevation: Control<Elevation>,
}

impl<F: Float> Steer<F, 2> for VbapSteer {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.azimuth.is_silent(inputs) && self.elevation.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 2] {
        [
            self.azimuth.value_at(inputs, frame),
            self.elevation.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 2] {
        [self.azimuth.value(), self.elevation.value()]
    }

    fn aim(&mut self, values: [f64; 2]) {
        let gains = self.layout.gains(direction(values[0], values[1]));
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
