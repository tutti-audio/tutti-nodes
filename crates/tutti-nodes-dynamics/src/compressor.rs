//! The compressor node.

use crate::key::{KeyFilterCells, key_filter_from_controls};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    CompressorCurve, Dynamics, DynamicsControls, DynamicsSignals, GAIN_RAMP, MAX_MAKEUP,
    MAX_THRESHOLD,
};
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, EffectControls, Stretch};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Seconds};

/// The frames between two reads of the cells and the ratio's control input, at every frame that is
/// a multiple of it.
/// The knobs of a [`Compressor`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct CompressorControls {
    /// The level above which the signal is turned down, in dB. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    #[control(Linear, Db::FLOOR..=MAX_THRESHOLD, per_frame, steps)]
    pub threshold: Param<Db>,
    /// How hard it holds back: at 4, every 4 dB over the threshold comes out as 1 dB.
    ///
    /// 1 does nothing, and it is never lower. A control input moves it in octaves: +1 doubles it.
    #[control(Octaves, CompressionRatio::MIN..=CompressionRatio::MAX, steps)]
    pub ratio: Param<CompressionRatio>,
    /// How fast the volume comes down when the sound gets loud, as a time constant.
    ///
    /// Zero or more. A control input moves it in octaves.
    #[control(Octaves, Seconds::ZERO..=Seconds::new(f64::MAX), per_frame, steps)]
    pub attack: Param<Seconds>,
    /// How fast the volume comes back, as a time constant.
    ///
    /// Zero or more. A control input moves it in octaves.
    #[control(Octaves, Seconds::ZERO..=Seconds::new(f64::MAX), per_frame, steps)]
    pub release: Param<Seconds>,
    /// A gain in dB added afterwards, to make up for what was turned down.
    ///
    /// It is kept within 400 dB either way. A control input adds dB.
    #[control(Linear, -MAX_MAKEUP..=MAX_MAKEUP, per_frame, ramped)]
    pub makeup: Param<Db>,
}

/// A compressor: turns loud parts down, to even out a voice or an instrument.
///
/// The level where it starts is the *threshold*, and how hard it holds back is the *ratio*. The
/// corner between them is sharp (a *hard knee*). One gain is applied to every channel, so a stereo
/// image does not move.
///
/// It starts at -18 dB, 4:1, an attack of 10 ms, a release of 100 ms and no makeup.
///
/// # Examples
///
/// A constant signal at full scale (0 dB) is 20 dB over a threshold of -20 dB. At 4:1 it comes out
/// 5 dB over, so it drops by 15 dB:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Compressor, Key};
/// use tutti_units::{Db, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut compressor, knobs) = Compressor::<f32>::new(ChannelMap::MONO, Key::Own);
/// knobs.threshold.store(Db::new(-20.0));
/// knobs.attack.store(Seconds::ZERO); // react at once
///
/// let mut rig = NodeRig::prepare(&mut compressor, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<6>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(256), start)?;
///
/// // -15 dB is a factor of about 0.178.
/// assert!((rig.audio_output(out).plane(0)[255] - 0.178).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one that ducks music under a voice, through a side-chain.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | only with [`Key::SideChain`]: the key, with the signal's channels |
/// | then | a mono control input each: threshold, ratio, attack, release, makeup |
/// | then | only with a key filter: cutoff and quality |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Changing settings while it plays
///
/// The threshold, makeup and time inputs act at every sample; the ratio's and the key filter's
/// every 16 samples. The makeup knob glides over 5 ms. The key filter's knobs take effect at once,
/// as the filter is not heard.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests after silence, once its release has faded to 120 dB down and
/// any glide of the makeup is over.
/// A compressor that has only heard silence rests at once.
///
/// With a key filter, the rest time assumes a key within full scale. A louder key can still be
/// ringing when the node rests, and that ring is dropped.
#[derive(Debug, AudioEffectNode)]
pub struct Compressor<F> {
    map: ChannelMap,
    key: Key,
    controls: CompressorControls,
    filter: Option<KeyFilterCells>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Compressor<F> {
    /// Creates a compressor for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// `key` says what it listens to. See [`Compressor`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, CompressorControls) {
        let controls = CompressorControls {
            threshold: Param::new(Db::new(-18.0)),
            ratio: Param::new(CompressionRatio::clamped(4.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            makeup: Param::new(Db::new(0.0)),
        };
        let node = Self {
            map,
            key,
            controls: controls.clone(),
            filter: None,
            float: PhantomData,
        };
        (node, controls)
    }

    /// Makes the compressor listen through a filter, and returns the filter's knobs.
    ///
    /// The sound you hear is not filtered.
    ///
    /// # Examples
    ///
    /// A high-pass keeps very low sound from driving the compressor. A constant signal, the lowest
    /// of all, then passes untouched:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_dynamics::{Compressor, Key, KeyFilterKind};
    /// use tutti_units::{Db, Seconds};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    ///
    /// let (compressor, knobs) = Compressor::<f32>::new(ChannelMap::MONO, Key::Own);
    /// let (mut compressor, _filter) = compressor.with_key_filter(KeyFilterKind::HighPass);
    /// knobs.threshold.store(Db::new(-20.0));
    /// knobs.release.store(Seconds::new(0.001));
    ///
    /// let mut rig = NodeRig::prepare(&mut compressor, RenderConfig::default())?;
    /// let [signal, ..] = rig.declaration().audio_inputs().indices::<8>()?;
    /// let [out] = rig.declaration().audio_outputs().indices()?;
    /// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
    /// for block in 0..20 {
    /// #     let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
    ///     rig.run(Samples::new(512), start)?;
    /// }
    ///
    /// assert!((rig.audio_output(out).plane(0)[511] - 1.0).abs() < 0.001);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.filter = Some(filter);
        (self, controls)
    }
}

/// The dsp controls for the threshold, ratio, attack, release, makeup and the key filter's cutoff
/// and quality, in that order.
/// The controls of a [`Compressor`] and of its key filter, if it has one.
#[doc(hidden)]
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct CompressorAndKeyControls {
    compressor: CompressorControls,
    key_filter: Option<KeyFilterControls>,
}

/// The sound of a [`Compressor`].
#[doc(hidden)]
#[derive(Debug)]
pub struct CompressorEffect {
    filter: Option<KeyFilterKind>,
}

impl<F: Float> AudioEffect<F> for CompressorEffect {
    type Controls = CompressorAndKeyControls;
    type State = Dynamics<F, CompressorCurve>;

    fn set_controls(
        &mut self,
        dynamics: &mut Self::State,
        values: &CompressorAndKeyControlsValues,
    ) {
        let compressor = &values.compressor;
        let curve =
            CompressorCurve::clamped(compressor.threshold, Some(compressor.ratio), Db::new(0.0));
        let mut controls = DynamicsControls::new(curve);
        controls.times = Ballistics::clamped(compressor.attack, compressor.release);
        controls.makeup = compressor.makeup;
        controls.key_filter = key_filter_from_controls(self.filter, values.key_filter.as_ref());
        dynamics.retarget_clamped(&controls);
    }

    fn process(
        &mut self,
        dynamics: &mut Self::State,
        now: Stretch<'_, '_, '_, F, CompressorAndKeyControls>,
    ) {
        let modulation = now.modulation().compressor;
        let signals = DynamicsSignals {
            threshold: modulation.threshold,
            makeup: modulation.makeup,
            attack: modulation.attack,
            release: modulation.release,
        };
        now.run(|block, key| dynamics.process(signals, key, block));
    }
}

impl<F: Float> AudioEffectNode<F> for Compressor<F> {
    type Effect = CompressorEffect;

    fn controls(&self) -> CompressorAndKeyControls {
        CompressorAndKeyControls {
            compressor: self.controls.clone(),
            key_filter: self.filter.as_ref().map(KeyFilterCells::controls),
        }
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn output_channels(&self) -> ChannelMap {
        self.map
    }

    fn has_side_chain(&self) -> bool {
        self.key == Key::SideChain
    }

    fn new_effect(
        &self,
        config: &RenderConfig,
    ) -> Result<(CompressorEffect, Dynamics<F, CompressorCurve>), PrepareError> {
        let rate = config.sample_rate();
        let dynamics = Dynamics::new(
            self.map.channels(),
            rate,
            GAIN_RAMP.to_samples_ceil(rate),
            CompressorCurve::default(),
        );
        let filter = self.filter.as_ref().map(KeyFilterCells::kind);
        Ok((CompressorEffect { filter }, dynamics))
    }
}
