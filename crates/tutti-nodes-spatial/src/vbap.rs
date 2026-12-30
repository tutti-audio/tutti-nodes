//! The VBAP node.

use crate::angles::{bearings, direction};
use crate::error::SpeakerCount;
use crate::fan::Fan;
use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{SpeakerLayout, SpreadAngle, VbapGains};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Azimuth, Direction, Elevation, Latency, Samples};

/// The knobs of a [`Vbap`]: the direction of the source and its width.
///
/// Clones are the same knobs. A knob keeps what you wrote, and the node limits or wraps it when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct VbapControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input adds
    /// degrees.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal, -90 to 90 degrees. A control input adds
    /// degrees.
    pub elevation: Param<Elevation>,
    /// How wide the source is, 0 (a point) to 180 degrees. A control input adds degrees.
    pub spread: Param<SpreadAngle>,
}

/// Places a mono source at a direction over a set of loudspeakers.
///
/// You describe where the speakers stand, as a [`SpeakerLayout`]. The source is shared between the
/// two or three speakers around its direction (*vector base amplitude panning*). Its loudness stays
/// the same wherever it goes.
///
/// # Examples
///
/// Two speakers at 30 degrees either side. A source on the left one plays there alone:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_spatial::{SpeakerLayout, Vbap};
/// use tutti_units::{Azimuth, Direction, Elevation};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let layout = SpeakerLayout::new(&[at(30.0), at(-30.0)])?;
/// let (mut vbap, _knobs) = Vbap::<f32>::new(layout, ChannelMap::STEREO, at(30.0))?;
///
/// let mut rig = NodeRig::prepare(&mut vbap, RenderConfig::default())?;
/// let [source, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [feeds] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(source).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(feeds);
/// assert!((heard.plane(0)[63] - 1.0).abs() < 1e-6);
/// assert!(heard.plane(1)[63].abs() < 1e-6);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the source, mono |
/// | audio input 1 | the bearing control input, mono: degrees |
/// | audio input 2 | the height control input, mono: degrees |
/// | audio input 3 | the spread control input, mono: degrees |
/// | audio output 0 | one channel for each speaker, in the layout's order |
///
/// # How the gains are made
///
/// The squares of the gains sum to 1. Half way between two speakers each gets `1/sqrt(2)`. A
/// direction that no pair or triplet of speakers surrounds goes to the nearest speaker, at full
/// level. A bearing that is NaN or infinite counts as the front.
///
/// A spread above 0 adds virtual sources around the direction (*multiple-direction panning*): two
/// on a flat layout, eight otherwise.
///
/// # Algorithm
///
/// Pulkki, "Virtual Sound Source Positioning Using Vector Base Amplitude Panning", *JAES* 45(6),
/// 1997, and for the spread Pulkki 1999. The gains are those of `SpeakerLayout::mdap_gains`.
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once its inputs are silent. See
/// [Resting and skipping](crate#resting-and-skipping).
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
    /// Creates a panner over `layout`, writing to the channels of `speakers`, and its knobs.
    ///
    /// The source starts at `direction`, as a point.
    ///
    /// # Errors
    ///
    /// Returns [`SpeakerCount`] if `speakers` does not have one channel for each speaker of the
    /// layout.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spatial::{SpeakerLayout, Vbap};
    /// use tutti_units::{Azimuth, Direction, Elevation};
    ///
    /// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
    /// let layout = SpeakerLayout::new(&[at(30.0), at(-30.0)])?;
    ///
    /// // Two speakers do not fit one channel.
    /// let wrong = Vbap::<f32>::new(layout, ChannelMap::MONO, at(0.0));
    /// assert!(wrong.is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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
        Ok(ports.finish(Steered::new::<F>(steer, Latency::ZERO, signal, out)))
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
