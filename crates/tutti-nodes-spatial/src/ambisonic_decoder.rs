//! The ambisonic decoder node.

use crate::error::{DecoderError, SpeakerCount};
use crate::through::{Apply, Through};
use core::marker::PhantomData;
use tutti_buffers::{AmbisonicFormat, Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::{AmbisonicDecoder as Dsp, SpeakerLayout};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// How the decoding matrix of an [`AmbisonicDecoder`] is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Decoding {
    /// Speaker `s` takes `(2n + 1) Y(n, m)` of its direction, over the number of speakers, of
    /// channel `(n, m)`: the harmonics sampled at the speaker. Exact for a layout that is a
    /// spherical `2 order + 1`-design (a cube at first order); for another layout the level and
    /// the width depend on the direction.
    Sampling,
    /// All-round ambisonic decoding (Zotter and Frank, JAES 60(10), 2012): the field is decoded to
    /// a dense set of virtual speakers and each is panned to the layout by vector base amplitude
    /// panning. For layouts that are not regular.
    Allrad,
}

impl<F: Float> Apply<F> for Dsp {
    fn apply(&self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }
}

/// An ambisonic field decoded to the speakers of a layout.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the field, of the ambisonic map of the [`AmbisonicFormat`] given to
///    [`new`](Self::new);
/// 2. audio output 0: one feed for each speaker of the layout, in the layout's order, of the
///    [`ChannelMap`] given to `new`.
///
/// The input and the output differ in width, so the node declares both maps and the graph refuses
/// a wire to a port of another width. The node has no control: the matrix is made when the node
/// is built.
///
/// # Convention
///
/// The field is in the AmbiX convention, ACN order with SN3D or N3D scaling, as
/// [`AmbisonicEncoder`](crate::AmbisonicEncoder) documents. Speaker `s` is the sum over the
/// channels `c` of `matrix[s][c]` times channel `c`, the matrix of `tutti_dsp_spatial`'s
/// `AmbisonicDecoder::sampling` or `allrad`.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the field silent the node reports idle.
///
/// # Example
///
/// ```
/// use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelMap};
/// use tutti_dsp_spatial::SpeakerLayout;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::{AmbisonicDecoder, Decoding};
/// use tutti_units::{Azimuth, Direction, Elevation};
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let layout = SpeakerLayout::new(&[at(45.0), at(135.0), at(-135.0), at(-45.0)])?;
/// let format = AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap());
/// let mut decoder =
///     AmbisonicDecoder::<f32>::new(format, &layout, ChannelMap::default_for(4.into()), Decoding::Allrad)?;
/// let (declaration, _processor) = prepare_alone(&mut decoder, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct AmbisonicDecoder<F> {
    format: AmbisonicFormat,
    speakers: ChannelMap,
    decoder: Dsp,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AmbisonicDecoder<F> {
    /// A decoder of `format` to the speakers of `layout`, written as the channels of `speakers`,
    /// by `decoding`.
    ///
    /// # Errors
    ///
    /// [`DecoderError::Format`] for a format other than ACN order with SN3D or N3D scaling, and
    /// [`DecoderError::Speakers`] when `speakers` is not as wide as the layout has speakers.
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
