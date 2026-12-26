//! The key of a dynamics node, and the filter its detector reads it through.

use tutti_buffers::Float;
use tutti_dsp_dynamics::KeyFilter;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::Svf;
use tutti_graph_node::AudioInputs;
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Q, SampleRate};

/// Which signal a node measures to decide how much gain to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Key {
    /// The signal itself.
    Own,
    /// A side-chain: a second audio input of the signal's map, which the node declares. The gain
    /// it asks for is applied to the signal; a key with nothing on it reads as silence, which a
    /// compressor leaves alone and a gate closes on.
    SideChain,
}

/// The filter a detector reads its key through, chosen when a node is built (`with_key_filter`): a
/// node built without it reads the key as it is.
///
/// The filter is on the detector's side alone, so the signal is not filtered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum KeyFilterKind {
    /// A second-order high-pass: the key without its low frequencies, so that a bass note does not
    /// drive the gain.
    HighPass,
    /// A second-order band-pass of unity gain at its centre: only the band around the cutoff. A
    /// compressor with it on its own signal is a de-esser.
    BandPass,
}

/// The cells an app writes to move the key filter of a node; clones share the cells.
///
/// The cutoff is kept inside the dsp's `Svf::cutoff_range` at the sample rate the node is prepared
/// for, and the quality from `Svf::MIN_Q` up to `Svf::MAX_Q`.
#[derive(Clone, Debug, Controls)]
pub struct KeyFilterControls {
    /// The corner of a high-pass, the centre of a band-pass. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
    /// The quality at the cutoff; [`Q::BUTTERWORTH`] is the flattest high-pass. A control input
    /// adds to it.
    pub quality: Param<Q>,
}

/// The key filter a node was built with.
#[derive(Clone, Debug)]
pub(crate) struct KeyFilterCells {
    kind: KeyFilterKind,
    cells: KeyFilterControls,
}

impl KeyFilterCells {
    /// A filter of `kind` at 100 Hz (high-pass) or 6 kHz (band-pass) and a Butterworth quality,
    /// and the cells that move it.
    pub(crate) fn new(kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let cutoff = match kind {
            KeyFilterKind::HighPass => 100.0,
            KeyFilterKind::BandPass => 6_000.0,
        };
        let cells = KeyFilterControls {
            cutoff: Param::new(Hz::new(cutoff)),
            quality: Param::new(Q::BUTTERWORTH),
        };
        let filter = Self {
            kind,
            cells: cells.clone(),
        };
        (filter, cells)
    }

    /// Adds the control inputs of the cutoff and the quality to `ports`.
    pub(crate) fn declare<F: Float>(&self, ports: &mut Ports, rate: SampleRate) -> KeyFilterPorts {
        KeyFilterPorts {
            kind: self.kind,
            cutoff: Control::declare(
                ports,
                self.cells.cutoff.clone(),
                Offset::Octaves,
                Svf::<F>::cutoff_range(rate),
            ),
            quality: Control::declare(
                ports,
                self.cells.quality.clone(),
                Offset::Linear,
                Svf::<F>::MIN_Q..=Svf::<F>::MAX_Q,
            ),
        }
    }
}

/// The controls of a prepared key filter.
pub(crate) struct KeyFilterPorts {
    kind: KeyFilterKind,
    cutoff: Control<Hz>,
    quality: Control<Q>,
}

impl KeyFilterPorts {
    pub(crate) fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cutoff.is_silent(inputs) && self.quality.is_silent(inputs)
    }

    /// The cutoff and the quality of the cells.
    pub(crate) fn values(&self) -> [f64; 2] {
        [self.cutoff.value(), self.quality.value()]
    }

    /// The cutoff and the quality at `frame`, control inputs included.
    pub(crate) fn values_at<F: Float>(
        &self,
        inputs: &AudioInputs<'_, '_, F>,
        frame: usize,
    ) -> [f64; 2] {
        [
            self.cutoff.value_at(inputs, frame),
            self.quality.value_at(inputs, frame),
        ]
    }
}

/// The dsp filter for `ports` at `values` (cutoff, quality); off with no filter.
pub(crate) fn key_filter(ports: Option<&KeyFilterPorts>, values: [f64; 2]) -> KeyFilter {
    let [cutoff, quality] = values;
    ports.map_or(KeyFilter::Off, |ports| {
        let (cutoff, q) = (Hz::new(cutoff), Q::clamped(quality));
        match ports.kind {
            KeyFilterKind::HighPass => KeyFilter::HighPass { cutoff, q },
            KeyFilterKind::BandPass => KeyFilter::BandPass { cutoff, q },
        }
    })
}
