//! The state-variable filter node.

use crate::design::{GRID, Response, cutoff_range, shape};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_section::{
    ModulatedSvf, ModulatedSvfSignals, Svf as Design, SvfControls as DspControls,
};
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, BlockPart, EffectControls};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Q, Samples};

/// The knobs of a [`Svf`]: its cutoff, resonance and response.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits the cutoff to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// and the resonance to 0.01 up to 1000, when it reads them; a knob keeps what you wrote. A control
/// input is limited to the same ranges, except that it may take the cutoff down to 1 Hz.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct SvfControls {
    /// The cutoff, or the centre of a band. A control input moves it in octaves.
    #[control(Octaves, cutoff_range(rate), per_frame)]
    pub cutoff: Param<Hz>,
    /// The quality factor, `Q`. A control input adds to it.
    #[control(Linear, Design::<f32>::MIN_Q..=Design::<f32>::MAX_Q, per_frame)]
    pub resonance: Param<Q>,
    /// What the filter keeps. No control input moves it.
    ///
    /// A change glides over 16 frames, and the filter keeps its state.
    pub response: Param<Response>,
}

/// A clean filter for sweeping: low-pass, high-pass, band-pass, notch or all-pass.
///
/// It is a *state-variable* filter of 12 dB an octave, the one to try first. It stays well behaved
/// while its cutoff moves fast. For an analog character use [`Ladder`](crate::Ladder), and for a
/// steeper cut [`Cut`](crate::Cut). It runs `tutti_dsp_section::ModulatedSvf`.
///
/// # Choosing the settings
///
/// The [`Response`] is what it keeps. `Q::BUTTERWORTH` (about 0.707) is a flat low-pass with no
/// peak at the cutoff. A higher `Q` adds a peak there.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the cutoff control input, mono: octaves to add |
/// | audio input 2 | the resonance control input, mono: what to add to `Q` |
/// | audio output 0 | the filtered signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With all inputs silent it rests once it has rung out to 120 dB down, or
/// once every value inside it is exactly 0. Writing a knob wakes it.
///
/// # Changing the controls
///
/// Knobs are read every [`GRID`] frames (16), and the filter glides there over 16
/// frames. The control inputs are read every 8 frames, counted from frame 0 of the graph's
/// outputs: the value of that frame applies up to the next one. They are added to the gliding
/// value, so they can sweep fast.
///
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
///
/// # Examples
///
/// A constant signal is at 0 Hz, so a low-pass keeps it and a high-pass removes it:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{Response, Svf};
/// use tutti_units::{Hz, Q};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// for (response, kept) in [(Response::LowPass, 1.0), (Response::HighPass, 0.0)] {
///     let (mut filter, _controls) =
///         Svf::<f32>::new(ChannelMap::MONO, response, Hz::new(1_000.0), Q::BUTTERWORTH);
///
///     let mut rig = NodeRig::prepare(&mut filter, RenderConfig::default())?;
///     let [signal, _cutoff, _resonance] = rig.declaration().audio_inputs().indices()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
///     # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     assert!((rig.audio_output(out).plane(0)[511] - kept).abs() < 1e-4);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, AudioEffectNode)]
pub struct Svf<F> {
    map: ChannelMap,
    controls: SvfControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Svf<F> {
    /// Creates a filter for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{Response, Svf};
    /// use tutti_units::{Hz, Q};
    ///
    /// let (_node, controls) = Svf::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     Response::LowPass,
    ///     Hz::new(1_000.0),
    ///     Q::BUTTERWORTH,
    /// );
    /// controls.cutoff.store(Hz::new(2_000.0));
    /// controls.response.store(Response::Notch);
    /// assert_eq!(controls.response.load(), Response::Notch);
    /// ```
    #[must_use]
    pub fn new(
        map: ChannelMap,
        response: Response,
        cutoff: Hz,
        resonance: Q,
    ) -> (Self, SvfControls) {
        let controls = SvfControls {
            cutoff: Param::new(cutoff),
            resonance: Param::new(resonance),
            response: Param::new(response),
        };
        let node = Self {
            map,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The sound of an [`Svf`].
#[doc(hidden)]
#[derive(Debug)]
pub struct SvfEffect;

fn svf_controls(values: &SvfControlsValues) -> DspControls {
    DspControls {
        shape: shape(values.response),
        cutoff: values.cutoff,
        q: values.resonance,
    }
}

impl<F: Float> AudioEffect<F> for SvfEffect {
    type Controls = SvfControls;
    type State = ModulatedSvf<F>;

    fn set_controls(&mut self, filter: &mut ModulatedSvf<F>, values: &SvfControlsValues) {
        filter.retarget(svf_controls(values));
    }

    fn process(
        &mut self,
        filter: &mut ModulatedSvf<F>,
        part: BlockPart<'_, '_, '_, F, SvfControls>,
    ) {
        let modulation = part.modulation();
        let signals = ModulatedSvfSignals {
            cutoff: modulation.cutoff,
            q: modulation.resonance,
        };
        part.run(|block, _| filter.process(signals, block));
    }
}

impl<F: Float> AudioEffectNode<F> for Svf<F> {
    type Effect = SvfEffect;

    fn controls(&self) -> SvfControls {
        self.controls.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn new_effect(
        &self,
        config: &RenderConfig,
        _: ChannelMap,
    ) -> Result<(SvfEffect, ModulatedSvf<F>), PrepareError> {
        let filter = ModulatedSvf::new(
            self.map.channels(),
            svf_controls(&self.controls.values()),
            config.sample_rate(),
            Samples::new(GRID),
        );
        Ok((SvfEffect, filter))
    }
}
