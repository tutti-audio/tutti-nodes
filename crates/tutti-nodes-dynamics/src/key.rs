//! The key of a dynamics node, and the filter its detector reads it through.

use tutti_buffers::Float;
use tutti_dsp_dynamics::KeyFilter;
use tutti_dsp_section::Svf;
use tutti_graph_controls::{Control, LinearLaw, OctaveLaw, Ports};
use tutti_graph_node::AudioInputs;
use tutti_nodes_effect::EffectControls;
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Q, SampleRate};

/// Which signal a node measures to decide how much to change the volume.
///
/// The choice is made when the node is built. See the [crate page](crate#examples) for a side-chain
/// wired in a graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Key {
    /// The signal itself.
    Own,
    /// A *side-chain*: a second signal, on its own input of the node, with the signal's channels.
    ///
    /// The change of volume it asks for is made to the signal. With nothing wired to it the key is
    /// silence: a compressor then leaves the signal alone and a gate closes.
    SideChain,
}

/// A filter on what a node listens to, so that only some frequencies drive it.
///
/// Only the measurement is filtered: the sound you hear is not. Ask for one with `with_key_filter`
/// on the node.
///
/// # Examples
///
/// A *de-esser* turns a voice down only on its harsh "s" sounds. It is a compressor that listens to
/// the band around 6.5 kHz:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Compressor, Key, KeyFilterKind};
/// use tutti_units::{Db, Hz, Q};
///
/// let (de_esser, knobs) = Compressor::<f32>::new(ChannelMap::MONO, Key::Own);
/// let (de_esser, band) = de_esser.with_key_filter(KeyFilterKind::BandPass);
/// knobs.threshold.store(Db::new(-30.0));
/// band.cutoff.store(Hz::new(6_500.0));
/// band.quality.store(Q::clamped(2.0));
/// # let _ = de_esser;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum KeyFilterKind {
    /// Removes the low frequencies, so that a bass note does not drive the node.
    ///
    /// It is a second-order high-pass. Its cutoff starts at 100 Hz.
    HighPass,
    /// Keeps only the frequencies around the cutoff.
    ///
    /// It is a second-order band-pass of unity gain at its centre. Its cutoff starts at 6 kHz.
    BandPass,
}

/// The knobs of a node's key filter.
///
/// Clones are the same knobs, so any thread can have them. Both start with a quality of
/// [`Q::BUTTERWORTH`], and each has a control input after the node's other ones.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct KeyFilterControls {
    /// The corner of a high-pass, or the centre of a band-pass. A control input moves it in
    /// octaves.
    ///
    /// It is kept in the range the filter allows at the graph's sample rate (`Svf::cutoff_range`).
    #[control(Octaves, Svf::<f32>::cutoff_range(rate), steps)]
    pub cutoff: Param<Hz>,
    /// How sharp the filter is, called its *quality* or Q. A control input adds to it.
    ///
    /// It is kept from `Svf::MIN_Q` to `Svf::MAX_Q`. [`Q::BUTTERWORTH`] gives the flattest
    /// high-pass.
    #[control(Linear, Svf::<f32>::MIN_Q..=Svf::<f32>::MAX_Q, steps)]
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
    /// The clones of the knobs, for a node that lists them.
    pub(crate) fn controls(&self) -> KeyFilterControls {
        self.cells.clone()
    }

    pub(crate) const fn kind(&self) -> KeyFilterKind {
        self.kind
    }

    pub(crate) fn declare<F: Float>(&self, ports: &mut Ports, rate: SampleRate) -> KeyFilterPorts {
        KeyFilterPorts {
            kind: self.kind,
            cutoff: Control::declare(
                ports,
                self.cells.cutoff.clone(),
                OctaveLaw,
                Svf::<F>::cutoff_range(rate),
            ),
            quality: Control::declare(
                ports,
                self.cells.quality.clone(),
                LinearLaw,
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
    key_filter_at_values(
        ports.map(|ports| ports.kind),
        Hz::new(cutoff),
        Q::clamped(quality),
    )
}

/// The key filter of a node of `kind`, at the values of its controls.
pub(crate) fn key_filter_from_controls(
    kind: Option<KeyFilterKind>,
    values: Option<&KeyFilterControlsValues>,
) -> KeyFilter {
    values.map_or(KeyFilter::Off, |values| {
        key_filter_at_values(kind, values.cutoff, values.quality)
    })
}

fn key_filter_at_values(kind: Option<KeyFilterKind>, cutoff: Hz, q: Q) -> KeyFilter {
    match kind {
        None => KeyFilter::Off,
        Some(KeyFilterKind::HighPass) => KeyFilter::HighPass { cutoff, q },
        Some(KeyFilterKind::BandPass) => KeyFilter::BandPass { cutoff, q },
    }
}
