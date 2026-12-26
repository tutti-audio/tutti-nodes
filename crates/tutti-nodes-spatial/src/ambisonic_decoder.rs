//! The ambisonic decoder node.

use crate::error::{DecoderError, SpeakerCount};
use crate::through::{Apply, Through};
use core::marker::PhantomData;
use tutti_buffers::{AmbisonicFormat, Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::{AmbisonicDecoder as Dsp, SpeakerLayout};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// How an [`AmbisonicDecoder`] works out what each speaker plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Decoding {
    /// Each speaker takes the field as heard from its own direction.
    ///
    /// It is exact for a regular layout, such as a cube at first order. On others the level and
    /// width change with direction. Speaker `s` takes `(2n + 1) Y(n, m)` of its direction, over the
    /// number of speakers, of channel `(n, m)`.
    Sampling,
    /// *All-round decoding*, for layouts that are not regular.
    ///
    /// The field is decoded to many virtual speakers, and each is panned to the real ones (Zotter
    /// and Frank, *JAES* 60(10), 2012).
    Allrad,
}

impl<F: Float> Apply<F> for Dsp {
    fn apply(&self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }
}

/// Plays an ambisonic sound field on a set of loudspeakers.
///
/// # Examples
///
/// A field with sound only in W, the channel with no direction, on four speakers in a square. Each
/// plays a quarter:
///
/// ```
/// use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelMap};
/// use tutti_nodes_spatial::{AmbisonicDecoder, Decoding, SpeakerLayout};
/// use tutti_units::{Azimuth, Direction, Elevation};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let square = SpeakerLayout::new(&[at(45.0), at(135.0), at(-135.0), at(-45.0)])?;
/// let first_order = AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap());
/// let mut decoder = AmbisonicDecoder::<f32>::new(
///     first_order,
///     &square,
///     ChannelMap::default_for(4.into()),
///     Decoding::Sampling,
/// )?;
///
/// let mut rig = NodeRig::prepare(&mut decoder, RenderConfig::default())?;
/// let [field] = rig.declaration().audio_inputs().indices()?;
/// let [feeds] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(field).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(feeds);
/// assert!((0..4).all(|speaker| (heard.plane(speaker)[63] - 0.25).abs() < 1e-6));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the field, with the channels of the format |
/// | audio output 0 | one channel for each speaker, in the layout's order |
///
/// # Convention
///
/// The field is in the AmbiX convention, as [`AmbisonicEncoder`](crate::AmbisonicEncoder) says. The
/// matrix is that of `AmbisonicDecoder::sampling` or `allrad` in `tutti-dsp-spatial`, made when the
/// node is built.
///
/// # Latency, tail and idle
///
/// The node has no latency, no tail and no control. It rests once the field is silent.
#[derive(Debug)]
pub struct AmbisonicDecoder<F> {
    format: AmbisonicFormat,
    speakers: ChannelMap,
    decoder: Dsp,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AmbisonicDecoder<F> {
    /// Creates a decoder of `format` to the speakers of `layout`, written to the channels of
    /// `speakers`.
    ///
    /// See [`AmbisonicDecoder`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`DecoderError::Speakers`] if `speakers` does not have one channel for each speaker
    /// of the layout, and [`DecoderError::Format`] for a format other than ACN order with SN3D or
    /// N3D scaling.
    pub fn new(
        format: AmbisonicFormat,
        layout: &SpeakerLayout,
        speakers: ChannelMap,
        decoding: Decoding,
    ) -> Result<Self, DecoderError> {
        if speakers.channels().count() != layout.len() {
            return Err(DecoderError::Speakers(SpeakerCount {
                speakers: layout.len(),
                channels: speakers.channels(),
            }));
        }
        let decoder = match decoding {
            Decoding::Sampling => Dsp::sampling(format, layout),
            Decoding::Allrad => Dsp::allrad(format, layout),
        }
        .map_err(DecoderError::Format)?;
        Ok(Self {
            format,
            speakers,
            decoder,
            float: PhantomData,
        })
    }
}

impl<F: Float> Node<F> for AmbisonicDecoder<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::Ambisonic(self.format));
        let out = ports.audio_output(self.speakers);
        Ok((
            ports,
            Box::new(Through::new(self.decoder.clone(), signal, out)),
        ))
    }
}
