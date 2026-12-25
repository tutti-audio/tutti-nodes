//! Every node of the repository, one entry each, by family.
//!
//! `docs/check-nodes.sh` reads the `node:` lines: each node type under `crates/` needs one, by its own name.
//!
//! An entry's latency is the processing latency only: a musical delay (an echo, a reverb's tap) is
//! not latency. A figure that is not 0 says where it comes from.

#[cfg(feature = "fft")]
use crate::row::centre_on;
use crate::row::{Release, centre, group_delay, no_impulse, onset, row};
use crate::sinks::{
    audio_tap, event_tap, feedback_send, level_meter, loudness_meter, stereo_meter, true_peak_meter,
};
use core::num::NonZeroUsize;
use std::borrow::Cow;
use std::sync::Arc;
use tutti_buffers::{
    AmbisonicFormat, AmbisonicOrder, AudioBuf, ChannelCount, ChannelIndex, ChannelMap, Interleaved,
    Planes, PlanesBuf, SoundSystem,
};
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{Curve, SecondOrderCurve, Waveshape};
use tutti_dsp_recursive_design::{CutAlignment, CutDesign, FilterType, Order};
use tutti_dsp_reverb::{MaxDecay, Tap, VelvetDensity, VelvetLength};
use tutti_dsp_sample::SampleLayout;
use tutti_dsp_spatial::{DistanceDesign, SpeakerLayout};
use tutti_dsp_time_varying_delay::SweepRange;
use tutti_events::Timed;
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    Clip, ClipAudio, ClipValue, Filled, Player, PlayerValue, StreamCapacity, StreamedClip,
};
#[cfg(feature = "fft")]
use tutti_nodes_clip::{
    StretchedClip, StretchedClipValue, StretchedStreamedClip, VocoderSettings,
    tutti_dsp_stft::HopOffset,
};
use tutti_nodes_contract::Source;
use tutti_nodes_contract::midi::{
    control_change, first_address, midi1_ump, midi2_ump, note_number, note_off, note_on,
    pitch_bend, timed,
};
use tutti_nodes_contract::song::Song;
use tutti_nodes_convolution::{
    Convolver, Head, ImpulseResponse, MatrixConvolver, MatrixImpulseResponse, Partitioning, Swap,
};
use tutti_nodes_cv::{ControllersToCv, NoteToCv, PolyToCv, Signal as CvSignal};
use tutti_nodes_delay::{FeedbackDelay, Phaser, Publisher, SweptDelay, Vibrato};
use tutti_nodes_distortion::{
    BitCrusher, DiodeClipper, Hysteresis, Quantizer, TubeStage, Waveshaper,
};
use tutti_nodes_dynamics::{
    Brickwall, Compressor, Detection, DynamicEq, DynamicMode, EnvelopeFilter, Expander,
    FilterResponse, Gate, Key, Leveller, Limiter, Lookahead, Multiband, TransientShaper,
    TransientTimes, UpwardCompressor, UpwardExpander,
};
use tutti_nodes_feedback::{FeedbackReturn, FeedbackSend, feedback};
use tutti_nodes_filter::{
    BandShape, Bell, Comb, CombForm, Crossover, Cut, DcBlocker, DiodeLadder, DiodeSaturation,
    EqBand, GraphicBands, GraphicEq, Ladder, LadderSaturation, LadderType, Response, SallenKey,
    SallenKeyMode, SallenKeySaturation, Slew, Svf, Tilt,
};
use tutti_nodes_gain::{Crossfade, Fade, FadeLaw, Mix, Vca};
use tutti_nodes_inlet::{EventInlet, FollowingInlet, Inlet};
use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
use tutti_nodes_meter::{Level, LevelMeter, LoudnessMeter, StereoMeter, TruePeakMeter};
use tutti_nodes_metronome::Metronome;
use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
use tutti_nodes_midi::tutti_universal_sysex::mtc::{Rate, TimeCode};
use tutti_nodes_midi::{
    Arpeggiator, ClipPlayer, ClipTimeline, ClockOut, MidiDelay, MidiFilter, MtcOut, NoteRepeat,
    Pass, Routes, ToMidi1, ToMidi2, Translation, Transpose, VelocityCurve, VelocityLaw,
};
use tutti_nodes_modulation::{
    Automation, Breakpoint, BreakpointCurve, Envelope, EnvelopeFollower, Law, Lfo,
    LfoWave as ModWave,
};
use tutti_nodes_modulator::{AutoPan, FrequencyShifter, LfoWave, RingModulator, Tremolo};
use tutti_nodes_oscillator::{
    Chaos, ChaosSystem, LogisticRate, MinBlepOscillator, MinBlepSynced, MinBlepTable, MinBlepWave,
    Noise, NoiseColour, Oscillator, OscillatorWave, PulseOscillator, SyncedOscillator, Wavetable,
    WavetableOscillator,
};
use tutti_nodes_resonator::{
    BowedString, Brass, Clarinet, DoubleReed, Flute, FormantFilter, HighestPitch, LowestPitch,
    ModalResonator, Mode, Modes, PianoNote, PickComb, PluckedString, StringCount, Voice, Vowel,
    WaveguideString,
};
#[cfg(feature = "fft")]
use tutti_nodes_reverb::{ConvolutionReverb, PitchShift, Shimmer};
use tutti_nodes_reverb::{Decorrelator, EarlyReflections, Fdn, Freeverb, Plate, Spring};
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzConfig, SfzNode};
use tutti_nodes_soundfont::{LoadBank, SoundFontPatch, SoundFontVoice, soundfont_instrument};
use tutti_nodes_spatial::{
    AmbisonicDecoder, AmbisonicEncoder, AmbisonicRotator, Conversion, Decoding, Distance, Fold,
    MidSide, PanLaw, Panner, Polarity, Vbap, Width,
};
#[cfg(feature = "fft")]
use tutti_nodes_spatial::{Hrtf, HrtfMeasurement, HrtfSet};
#[cfg(feature = "fft")]
use tutti_nodes_spectral::{
    Bin, ColumnCount, CrossSynthesizer, Denoiser, HopSize, Hpss, HpssConfig, Lifter, NoiseProfile,
    PitchShifter, SpectralSubtraction, WindowLength,
};
use tutti_nodes_synthesis::{
    Additive, Algorithm, Fm, FmPatch, Fof, GrainSource, Grains, MaxGrains, OperatorCount,
    OperatorFrequency, OperatorSpec, Partial, Partials, PulseCount, Vosim,
};
use tutti_nodes_tap::{AudioTap, EventTap};
use tutti_sfz_file::{Limits, NoIncludes};
use tutti_ump::{Group, Ump, sysex7};
#[cfg(feature = "fft")]
use tutti_units::Semitones;
use tutti_units::{
    Amplitude, ArcDegrees, Azimuth, Beat, BeatDuration, Bipolar, Cents, Db, Direction, Drive,
    Elevation, Feedback, Frame, FrequencyRatio, Gain, Hz, Metres, Normalized, Pan, Q, Resonance,
    SampleRate, SampleSpan, Samples, Seconds, Semitones as Semis, StereoWidth,
};
use tutti_voice_allocation::VoiceConfig;

const STEREO: ChannelMap = ChannelMap::STEREO;
const MONO: ChannelMap = ChannelMap::MONO;

fn unit(x: f64) -> Normalized {
    Normalized::new(x).expect("in 0..=1")
}

fn half() -> Bipolar {
    Bipolar::new(0.5).expect("a depth")
}

fn taps_of<F: crate::row::Width>(taps: &[f32], head: Head, delay: usize) -> ImpulseResponse<F> {
    let cut = Partitioning {
        partition: Samples::new(16),
        head,
    };
    ImpulseResponse::new(&Planes::mono(taps), SampleRate::HZ_48000, cut)
        .and_then(|r| r.with_delay(Samples::new(delay)))
        .expect("a response")
}

/// A delta `delay` frames in.
fn delta(delay: usize) -> Vec<f32> {
    let mut taps = vec![0.0; delay + 1];
    taps[delay] = 1.0;
    taps
}

fn convolver<F: crate::row::Width>(head: Head, delay: usize) -> Convolver<F> {
    let response = taps_of(&delta(delay), head, delay);
    Convolver::new(STEREO, response, Swap::default())
        .expect("a convolver")
        .0
}

#[test]
fn convolution() {
    // The latency is the partition of a latent head (16 frames here, 0 for a direct one) and the
    // delay the response declares.
    row! {
        node: Convolver<F>,
        spec: onset("convolver, direct head", 1, 0),
        make: convolver(Head::Direct, 0),
    }
    row! {
        node: Convolver<F>,
        spec: onset("convolver, direct head and a delay of 9", 1, 9),
        make: convolver(Head::Direct, 9),
    }
    row! {
        node: Convolver<F>,
        spec: centre("convolver, latent head", 1, 16),
        make: convolver(Head::Latent, 0),
    }
    row! {
        node: Convolver<F>,
        spec: centre("convolver, latent head and a delay of 9", 1, 25),
        make: convolver(Head::Latent, 9),
    }
    row! {
        node: MatrixConvolver<F>,
        spec: onset("matrix convolver", 1, 0),
        make: {
            // Left to left and right to right.
            let taps = [1.0f32, 0.0, 0.0, 1.0];
            let response = MatrixImpulseResponse::<F>::new(
                ChannelCount::STEREO,
                ChannelCount::STEREO,
                &Planes::new(&taps, ChannelCount::clamped(4)).expect("planes"),
                SampleRate::HZ_48000,
                Partitioning::default(),
            )
            .expect("a response");
            MatrixConvolver::new(STEREO, STEREO, response, Swap::default())
                .expect("a convolver")
                .0
        },
    }
    #[cfg(feature = "fft")]
    row! {
        node: ConvolutionReverb<F, ImpulseResponse<F>>,
        spec: onset("convolution reverb", 1, 0),
        make: {
            let room = taps_of(&[1.0, 0.0, 0.5], Head::Direct, 0);
            ConvolutionReverb::new(STEREO, room, Swap::default()).expect("a reverb").0
        },
    }
}

#[test]
fn delays() {
    row! {
        node: FeedbackDelay<F>,
        spec: no_impulse("feedback delay", 1, 0, "its only path is the delay, which is musical"),
        make: {
            let half = Feedback::new(0.5).expect("a feedback");
            FeedbackDelay::new(STEREO, DelayTime::new(Seconds::new(0.1)).expect("a delay"), Seconds::new(0.01), half).0
        },
    }
    row! {
        node: Phaser<F>,
        spec: onset("phaser", 1, 0),
        make: Phaser::new(STEREO, NonZeroUsize::new(4).expect("four"), SweepRange::DEFAULT).0,
    }
    row! {
        node: SweptDelay<F>,
        spec: no_impulse("chorus", 1, 0, "its output is the swept delay alone, which is musical"),
        make: SweptDelay::chorus(STEREO).0,
    }
    row! {
        node: SweptDelay<F>,
        spec: no_impulse("flanger", 1, 0, "its output is the swept delay alone, which is musical"),
        make: SweptDelay::flanger(STEREO).0,
    }
    row! {
        node: Vibrato<F>,
        spec: no_impulse("vibrato", 1, 0, "its only path is the swept delay, which is the effect"),
        make: Vibrato::new(STEREO, Seconds::new(0.002), Cents::new(50.0), Hz::new(5.0)).0,
    }
    row! {
        node: Vibrato<F>,
        spec: no_impulse("synced vibrato", 1, 0, "its only path is the swept delay, which is the effect"),
        make: Vibrato::synced(
            STEREO,
            Seconds::new(0.005),
            Cents::new(50.0),
            &Publisher::new(Song::Lines.transport()),
            BeatDuration::new(0.25),
        )
        .0,
    }
}

#[test]
fn distortion() {
    // The oversampled ones come down through linear-phase half-bands whose round trip is 65 frames
    // at X2, 72 at X4 and 75 at X8 (`tutti_dsp_fir::OversamplingPlan::latency` at 48 kHz).
    row! {
        node: BitCrusher<F>,
        // A staircase turns a rounding into a step, so the two widths are compared on samples
        // away from its steps, of 2^-7 at 8 bits, where they are equal.
        spec: onset("bit crusher", 1, 0)
            .within(0.0)
            .sounding(Source::BetweenSteps { amplitude: 0.5, step: 1.0 / 128.0 }),
        make: BitCrusher::new(STEREO).0,
    }
    row! {
        node: Quantizer<F>,
        // As the bit crusher, on the steps of 2^-15 of a 16-bit sample.
        spec: onset("quantizer", 1, 0)
            .within(0.0)
            .sounding(Source::BetweenSteps { amplitude: 0.5, step: 1.0 / 32_768.0 }),
        make: Quantizer::new(STEREO, None, 0).0,
    }
    row! {
        node: Waveshaper<F>,
        spec: onset("waveshaper", 1, 0),
        make: Waveshaper::new(STEREO, Waveshape::new(Curve::Tanh), None).0,
    }
    // Antialiasing of the second order delays by (2 + 1) / 2, rounded to 1 frame.
    row! {
        node: Waveshaper<F>,
        spec: centre("waveshaper, second-order antialiasing", 1, 1),
        make: Waveshaper::new(STEREO, Waveshape::second_order(SecondOrderCurve::Softsign), None).0,
    }
    row! {
        node: Waveshaper<F>,
        spec: centre("waveshaper, X4", 1, 72),
        make: Waveshaper::new(STEREO, Waveshape::new(Curve::Tanh), Some(OversamplingFactor::X4)).0,
    }
    row! {
        node: DiodeClipper<F>,
        spec: onset("diode clipper", 1, 0).within(1e-3),
        make: DiodeClipper::new(STEREO, None).0,
    }
    row! {
        node: DiodeClipper<F>,
        spec: centre("diode clipper, X2", 1, 65).within(1e-3),
        make: DiodeClipper::new(STEREO, Some(OversamplingFactor::X2)).0,
    }
    row! {
        node: TubeStage<F>,
        spec: centre("tube stage", 1, 0).within(1e-3),
        make: TubeStage::new(STEREO, None).0,
    }
    row! {
        node: TubeStage<F>,
        spec: centre("tube stage, X4", 1, 72).within(1e-3),
        make: TubeStage::new(STEREO, Some(OversamplingFactor::X4)).0,
    }
    row! {
        node: Hysteresis<F>,
        spec: onset("hysteresis", 1, 0).within(1e-3),
        make: Hysteresis::new(STEREO, Default::default(), None).0,
    }
    row! {
        node: Hysteresis<F>,
        spec: group_delay("hysteresis, X8", 1, 75).within(1e-3),
        make: Hysteresis::new(STEREO, Default::default(), Some(OversamplingFactor::X8)).0,
    }
}

#[test]
fn dynamics() {
    row! {
        node: Brickwall<F>,
        spec: onset("brickwall", 1, 0),
        make: Brickwall::new(STEREO).0,
    }
    row! {
        node: Compressor<F>,
        spec: onset("compressor", 1, 0),
        make: Compressor::new(STEREO, Key::Own).0,
    }
    row! {
        node: DynamicEq<F>,
        spec: onset("dynamic eq", 1, 0),
        make: DynamicEq::new(STEREO, Key::Own, DynamicMode::Downward).0,
    }
    row! {
        node: EnvelopeFilter<F>,
        spec: onset("envelope filter", 1, 0),
        make: EnvelopeFilter::new(STEREO, FilterResponse::LowPass).0,
    }
    row! {
        node: Expander<F>,
        spec: onset("expander", 1, 0),
        make: Expander::new(STEREO, Key::Own).0,
    }
    row! {
        node: Gate<F>,
        spec: onset("gate", 1, 0),
        make: Gate::new(STEREO, Key::Own).0,
    }
    row! {
        node: Leveller<F>,
        spec: onset("leveller", 1, 0),
        make: Leveller::new(STEREO).0,
    }
    // The lookahead: `Lookahead::DEFAULT` is 5 ms, 240 frames.
    row! {
        node: Limiter<F>,
        spec: onset("limiter", 1, 240),
        make: Limiter::new(STEREO, Lookahead::DEFAULT, Detection::SamplePeak).0,
    }
    // A true-peak detector reads a peak the oversampler's up delay late, rounded up, and a frame:
    // 38 frames on top of the 240 of lookahead.
    row! {
        node: Limiter<F>,
        spec: onset("limiter, true peak", 1, 278),
        make: Limiter::new(STEREO, Lookahead::DEFAULT, Detection::TruePeak).0,
    }
    row! {
        node: Multiband<F>,
        spec: onset("multiband", 1, 0),
        make: Multiband::new(STEREO, &[Hz::new(200.0), Hz::new(2_000.0)]).0,
    }
    row! {
        node: TransientShaper<F>,
        spec: onset("transient shaper", 1, 0),
        make: TransientShaper::new(STEREO, TransientTimes::default()).0,
    }
    row! {
        node: UpwardCompressor<F>,
        spec: onset("upward compressor", 1, 0),
        make: UpwardCompressor::new(STEREO, Key::Own).0,
    }
    row! {
        node: UpwardExpander<F>,
        spec: onset("upward expander", 1, 0),
        make: UpwardExpander::new(STEREO, Key::Own).0,
    }
}

#[test]
fn filters() {
    row! {
        node: Bell<F>,
        spec: onset("bell", 1, 0),
        make: Bell::new(STEREO, Hz::new(1_000.0), Q::BUTTERWORTH, Db::new(6.0)).0,
    }
    row! {
        node: Comb<F>,
        spec: onset("comb, feedforward", 1, 0),
        make: Comb::new(STEREO, CombForm::Feedforward, NonZeroUsize::new(480).expect("a delay"), half()).0,
    }
    row! {
        node: Crossover<F>,
        spec: onset("crossover", 1, 0),
        make: Crossover::new(STEREO, &[Hz::new(300.0), Hz::new(3_000.0)]).expect("two splits").0,
    }
    row! {
        node: Cut<F>,
        spec: onset("cut", 1, 0),
        make: {
            let order = Order::new(4).expect("an order");
            let design = CutDesign::new(FilterType::LowPass, CutAlignment::Butterworth(order))
                .expect("a design");
            Cut::new(STEREO, design, Hz::new(2_000.0)).0
        },
    }
    row! {
        node: DcBlocker<F>,
        spec: onset("dc blocker", 1, 0),
        make: DcBlocker::new(STEREO, Hz::new(20.0)).0,
    }
    row! {
        node: DiodeLadder<F>,
        spec: onset("diode ladder", 1, 0),
        make: DiodeLadder::new(STEREO, DiodeSaturation::Tanh, Hz::new(800.0), Resonance::new(0.5).expect("a resonance"), Drive::UNITY).0,
    }
    row! {
        node: EqBand<F>,
        spec: onset("eq band", 1, 0),
        make: EqBand::new(STEREO, BandShape::Peak, Hz::new(1_000.0), Q::BUTTERWORTH, Db::new(6.0)).0,
    }
    row! {
        node: GraphicEq<F>,
        spec: onset("graphic eq", 1, 0),
        make: GraphicEq::new(STEREO, GraphicBands::Octave).0,
    }
    row! {
        node: Ladder<F>,
        spec: onset("ladder", 1, 0),
        make: Ladder::new(STEREO, LadderType::LP24, LadderSaturation::PerStage, Hz::new(800.0), Resonance::new(0.5).expect("a resonance"), Drive::UNITY).0,
    }
    row! {
        node: SallenKey<F>,
        spec: onset("sallen key", 1, 0),
        make: SallenKey::new(STEREO, SallenKeyMode::LowPass, SallenKeySaturation::Linear, Hz::new(800.0), Resonance::new(0.5).expect("a resonance"), Drive::UNITY).0,
    }
    row! {
        node: Slew<F>,
        spec: onset("slew", 1, 0),
        make: Slew::new(STEREO, Seconds::new(0.001), Seconds::new(0.002)).0,
    }
    row! {
        node: Svf<F>,
        spec: onset("svf", 1, 0),
        make: Svf::new(STEREO, Response::LowPass, Hz::new(800.0), Q::BUTTERWORTH).0,
    }
    row! {
        node: Tilt<F>,
        spec: onset("tilt", 1, 0),
        make: Tilt::new(STEREO, Hz::new(1_000.0), Db::new(6.0)).0,
    }
}

#[test]
fn gains() {
    row! {
        node: Crossfade<F>,
        spec: onset("crossfade", 2, 0),
        make: Crossfade::new(STEREO, FadeLaw::EqualPower, unit(0.5)).0,
    }
    row! {
        node: Fade<F>,
        spec: onset("fade", 1, 0),
        make: Fade::new(STEREO, Samples::new(480), Normalized::MAX).0,
    }
    row! {
        node: tutti_nodes_gain::Gain<F>,
        spec: onset("gain", 1, 0),
        make: tutti_nodes_gain::Gain::new(STEREO, Db::new(-6.0)).0,
    }
    row! {
        node: Mix<F>,
        spec: onset("mix", 2, 0),
        make: Mix::new(STEREO, &[Gain::UNITY, Gain::new(0.5)]).0,
    }
    row! {
        node: Vca<F>,
        spec: onset("vca", 2, 0),
        make: Vca::new(STEREO),
    }
}

#[test]
fn modulators() {
    row! {
        node: AutoPan<F>,
        spec: onset("auto pan", 1, 0),
        make: AutoPan::new(LfoWave::Sine, Hz::new(5.0), half()).0,
    }
    row! {
        node: AutoPan<F>,
        spec: onset("auto pan, synced", 1, 0),
        make: AutoPan::synced(LfoWave::Sine, &Publisher::new(Song::Lines.transport()), BeatDuration::new(0.125), half()).0,
    }
    row! {
        node: FrequencyShifter<F>,
        spec: onset("frequency shifter", 1, 0),
        make: FrequencyShifter::new(STEREO, Hz::new(200.0)).0,
    }
    row! {
        node: RingModulator<F>,
        spec: onset("ring modulator", 1, 0),
        make: RingModulator::new(STEREO, Hz::new(200.0)).0,
    }
    row! {
        node: Tremolo<F>,
        spec: onset("tremolo", 1, 0),
        make: Tremolo::new(STEREO, LfoWave::Sine, Hz::new(5.0), half()).0,
    }
}

#[test]
fn reverbs() {
    row! {
        node: Decorrelator<F>,
        spec: no_impulse("decorrelator", 1, 0, "its first tap is some frames in, which is the sound"),
        make: Decorrelator::new(STEREO, VelvetDensity::DEFAULT, VelvetLength::DEFAULT, 1),
    }
    row! {
        node: EarlyReflections<F>,
        spec: onset("early reflections, a tap at no delay", 1, 0),
        make: {
            let tap = Tap {
                delay: SampleSpan::new(0.0).expect("a delay"),
                gain: Gain::new(0.5),
                channel: ChannelIndex::new(0).expect("a channel"),
            };
            EarlyReflections::new(STEREO, &[tap]).expect("a tap")
        },
    }
    row! {
        node: Fdn<F>,
        spec: no_impulse("fdn", 1, 0, "its output is wet alone, whose first reflection is musical"),
        make: Fdn::new(STEREO, 8, MaxDecay::DEFAULT).0,
    }
    row! {
        node: Freeverb<F>,
        spec: no_impulse("freeverb", 1, 0, "its output is wet alone, whose first reflection is musical"),
        make: Freeverb::new(STEREO).0,
    }
    row! {
        node: Plate<F>,
        spec: no_impulse("plate", 1, 0, "its output is wet alone, whose first reflection is musical"),
        make: Plate::new(STEREO, MaxDecay::DEFAULT).0,
    }
    row! {
        node: Spring<F>,
        spec: no_impulse("spring", 1, 0, "its output is wet alone, whose first reflection is musical"),
        make: Spring::new(STEREO, Default::default()).0,
    }
    #[cfg(feature = "fft")]
    row! {
        node: Shimmer<F>,
        spec: no_impulse("shimmer", 1, 0, "its output is wet alone, whose first reflection is musical"),
        make: Shimmer::new(STEREO, 8, MaxDecay::DEFAULT, PitchShift::new(1_200.0).expect("an octave")).0,
    }
}

/// The direction at `azimuth` degrees on the horizon.
fn at(azimuth: f32) -> Direction {
    Direction::new(Azimuth::new(azimuth.into()), Elevation::default())
}

/// The four speakers of a square.
fn square() -> SpeakerLayout {
    SpeakerLayout::new(&[at(45.0), at(135.0), at(-135.0), at(-45.0)]).expect("a layout")
}

/// The highest order, 64 channels.
fn highest_order() -> AmbisonicFormat {
    AmbisonicFormat::ambix(AmbisonicOrder::new(7).expect("an order"))
}

fn first_order() -> AmbisonicFormat {
    AmbisonicFormat::ambix(AmbisonicOrder::new(1).expect("an order"))
}

#[test]
fn spatial() {
    row! {
        node: AmbisonicDecoder<F>,
        spec: onset("ambisonic decoder", 1, 0),
        make: {
            let speakers = ChannelMap::default_for(4.into());
            AmbisonicDecoder::new(first_order(), &square(), speakers, Decoding::Allrad)
                .expect("a decoder")
        },
    }
    row! {
        node: AmbisonicEncoder<F>,
        spec: onset("ambisonic encoder", 1, 0),
        make: AmbisonicEncoder::new(first_order(), at(30.0)).expect("an encoder").0,
    }
    row! {
        node: AmbisonicRotator<F>,
        spec: onset("ambisonic rotator", 1, 0),
        make: AmbisonicRotator::new(first_order(), at(30.0), ArcDegrees::new(0.0)).expect("a rotator").0,
    }
    row! {
        node: AmbisonicRotator<F>,
        spec: onset("ambisonic rotator, seventh order", 1, 0),
        make: AmbisonicRotator::new(highest_order(), at(30.0), ArcDegrees::new(0.0)).expect("a rotator").0,
    }
    // The delay of the distance is the air's, not the node's processing.
    row! {
        node: Distance<F>,
        spec: no_impulse("distance", 1, 0, "its delay is the travel time, which is musical"),
        make: Distance::new(MONO, DistanceDesign::new(Metres::new(50.0).expect("a distance")), Metres::new(10.0).expect("a distance")).0,
    }
    row! {
        node: Fold<F>,
        spec: onset("fold", 1, 0),
        make: Fold::new(&ChannelMap::from(SoundSystem::Surround51), &STEREO).expect("a fold"),
    }
    row! {
        node: MidSide<F>,
        spec: onset("mid side", 1, 0),
        make: MidSide::new(Conversion::Encode),
    }
    row! {
        node: Panner<F>,
        spec: onset("panner", 1, 0),
        make: Panner::new(PanLaw::Sine, Pan::default()).0,
    }
    row! {
        node: Polarity<F>,
        spec: onset("polarity", 1, 0),
        make: Polarity::new(STEREO, [ChannelIndex::new(1).expect("a channel")]).expect("in range"),
    }
    row! {
        node: Vbap<F>,
        spec: onset("vbap", 1, 0),
        make: Vbap::new(square(), ChannelMap::default_for(4.into()), at(10.0)).expect("four speakers").0,
    }
    row! {
        node: Width<F>,
        spec: onset("width", 1, 0),
        make: Width::new(StereoWidth::MONO).0,
    }
    #[cfg(feature = "fft")]
    row! {
        node: Hrtf<F>,
        spec: onset("hrtf", 1, 0),
        make: {
            let loud = [1.0f32, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.25];
            let measurements = [30.0, -30.0].map(|azimuth| HrtfMeasurement {
                direction: at(azimuth),
                left: &loud,
                right: &loud,
            });
            let rate = SampleRate::HZ_48000;
            let set = HrtfSet::new(&measurements, rate, rate, Samples::new(8)).expect("a set");
            Hrtf::new(Arc::new(set), at(10.0)).0
        },
    }
}

#[cfg(feature = "fft")]
fn window() -> WindowLength {
    WindowLength::new(Samples::new(256)).expect("a window")
}

#[cfg(feature = "fft")]
fn hop() -> HopSize {
    HopSize::new(Samples::new(64)).expect("a hop")
}

/// The transforms of 256 frames in hops of 64.
#[cfg(feature = "fft")]
#[test]
fn spectral() {
    // The window.
    row! {
        node: Denoiser<F, SpectralSubtraction>,
        spec: centre("denoiser", 1, 256),
        make: Denoiser::new(
            STEREO,
            window(),
            hop(),
            SpectralSubtraction::default(),
            NoiseProfile::silent(ColumnCount::<Bin>::new(129)),
        )
        .expect("a denoiser")
        .0,
    }
    row! {
        node: CrossSynthesizer<F>,
        spec: centre("cross synthesizer", 2, 256),
        make: CrossSynthesizer::new(STEREO, window(), hop(), Lifter::new(30).expect("a lifter"))
            .expect("a vocoder")
            .0,
    }
    // The window and the frames the median looks ahead: 8 hops at its default of 17.
    row! {
        node: Hpss<F>,
        spec: centre_on("harmonic and percussive separation", 1, 768, 1),
        make: Hpss::new(STEREO, window(), hop(), HpssConfig::default()).expect("a separation").0,
    }
    // The window and the stream's lead: 2 * 256 / 64 frames of lookahead, 2, and 16 of rounding.
    row! {
        node: PitchShifter<F>,
        spec: centre("pitch shifter", 1, 282),
        make: {
            let mix = tutti_units::Mix::new(1.0).expect("a mix");
            PitchShifter::new(STEREO, window(), hop(), Semitones::new(0.0), mix)
                .expect("a geometry")
                .0
        },
    }
}

#[test]
fn modulation() {
    row! {
        node: EnvelopeFollower<F>,
        spec: onset("envelope follower", 1, 0),
        make: EnvelopeFollower::new(STEREO, Seconds::new(0.001), Seconds::new(0.05)).0,
    }
    row! {
        node: Lfo<F>,
        spec: no_impulse("lfo", 0, 0, "a generator"),
        make: Lfo::new(ModWave::Sine, Hz::new(5.0)).0,
    }
    row! {
        node: Automation<F>,
        spec: no_impulse("automation", 0, 0, "a generator"),
        make: {
            let point = |at, value| Breakpoint { at: Beat::new(at), value, to_next: Law::Linear };
            let fall = BreakpointCurve::try_from(vec![point(0.0, 0.5), point(2.0, 0.0)])
                .expect("points in order");
            Automation::new(&Publisher::new(Song::Lines.transport()), fall).0
        },
    }
    row! {
        node: Envelope<F>,
        spec: no_impulse("envelope", 1, 0, "its input is a gate, and its output rises over the attack"),
        make: Envelope::new(Seconds::new(0.005), Seconds::new(0.005), unit(0.5), Seconds::new(0.005)).0,
    }
    row! {
        node: Metronome<F>,
        spec: no_impulse("metronome", 0, 0, "a generator"),
        make: Metronome::new(&Publisher::new(Song::Lines.transport())).0,
    }
    row! {
        node: Clip<F>,
        spec: no_impulse("clip", 0, 0, "a generator"),
        make: {
            let transport = Publisher::new(Song::Lines.transport());
            let (node, mut handle) =
                Clip::<F>::new(&tutti_graph_node::RenderConfig::default(), STEREO, &transport);
            let samples = vec![<F as tutti_buffers::Float>::from_f32(0.25); 2_000];
            let take = Arc::new(AudioBuf::from_planes(
                SampleRate::HZ_48000,
                Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
            ));
            let layout = SampleLayout::new(take.frames()).expect("a layout");
            let value = ClipValue::new(ClipAudio::Float(take), layout, Beat::new(0.01));
            handle.set(value).expect("a clip");
            node
        },
    }
    #[cfg(feature = "fft")]
    row! {
        node: StretchedClip<F>,
        spec: no_impulse("stretched clip", 0, 0, "a generator"),
        make: {
            let transport = Publisher::new(Song::Lines.transport());
            let settings = VocoderSettings::new(HopOffset::spread(1));
            let (node, mut handle) = StretchedClip::<F>::new(
                &tutti_graph_node::RenderConfig::default(),
                STEREO,
                &transport,
                settings,
            );
            let samples = vec![<F as tutti_buffers::Float>::from_f32(0.25); 2_000];
            let take = Arc::new(AudioBuf::from_planes(
                SampleRate::HZ_48000,
                Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
            ));
            let layout = SampleLayout::new(take.frames()).expect("a layout");
            let value =
                StretchedClipValue::new(ClipAudio::Float(take), layout, Beat::new(0.01));
            handle.set(value).expect("a clip");
            node
        },
    }
    row! {
        node: StreamedClip<F>,
        spec: no_impulse("streamed clip", 0, 0, "a generator"),
        make: {
            let transport = Publisher::new(Song::Lines.transport());
            let samples = vec![<F as tutti_buffers::Float>::from_f32(0.25); 2_000];
            let take = Arc::new(AudioBuf::from_planes(
                SampleRate::HZ_48000,
                Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
            ));
            let layout = SampleLayout::new(take.frames()).expect("a layout");
            let (node, mut handle, mut feeder) = StreamedClip::<F>::new(
                &tutti_graph_node::RenderConfig::default(),
                STEREO,
                &transport,
                MemorySource::new(take),
                StreamCapacity::default(),
            )
            .expect("a streamed clip");
            let value = ClipValue::streamed(layout, Beat::new(0.01));
            handle.set(value).expect("a clip");
            // Its pages, loaded whole: the take is shorter than one.
            assert!(matches!(feeder.fill(), Ok(Filled::Read { .. })));
            assert!(matches!(feeder.fill(), Ok(Filled::Ready { .. })));
            node
        },
    }
    #[cfg(feature = "fft")]
    row! {
        node: StretchedStreamedClip<F>,
        spec: no_impulse("stretched streamed clip", 0, 0, "a generator"),
        make: {
            let transport = Publisher::new(Song::Lines.transport());
            let samples = vec![<F as tutti_buffers::Float>::from_f32(0.25); 2_000];
            let take = Arc::new(AudioBuf::from_planes(
                SampleRate::HZ_48000,
                Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
            ));
            let layout = SampleLayout::new(take.frames()).expect("a layout");
            let (node, mut handle, mut feeder) = StretchedStreamedClip::<F>::new(
                &tutti_graph_node::RenderConfig::default(),
                STEREO,
                &transport,
                MemorySource::new(take),
                VocoderSettings::new(HopOffset::spread(1)),
                StreamCapacity::default(),
            )
            .expect("a streamed clip");
            let value = StretchedClipValue::streamed(layout, Beat::new(0.01));
            handle.set(value).expect("a clip");
            // Its pages, loaded whole: the take is shorter than one.
            assert!(matches!(feeder.fill(), Ok(Filled::Read { .. })));
            assert!(matches!(feeder.fill(), Ok(Filled::Ready { .. })));
            node
        },
    }
    row! {
        node: Player<F>,
        spec: no_impulse("player", 3, 0, "its inputs are a trigger, a release and a speed"),
        make: {
            let (node, mut handle) =
                Player::<F>::new(&tutti_graph_node::RenderConfig::default(), STEREO);
            let samples = vec![<F as tutti_buffers::Float>::from_f32(0.25); 2_000];
            let take = Arc::new(AudioBuf::from_planes(
                SampleRate::HZ_48000,
                Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
            ));
            let layout = SampleLayout::new(take.frames()).expect("a layout");
            let value = PlayerValue::new(ClipAudio::Float(take), layout);
            handle.set(value).expect("a player");
            node
        },
    }
}

#[test]
fn oscillators() {
    row! {
        node: Chaos<F>,
        // The logistic map at 3.9 takes a step a sample and has a Lyapunov exponent of 0.49, so
        // the widths, a rounding of 6e-8 apart at the first step, are under 4e-5 apart for 12
        // steps and unrelated by the 40th.
        spec: no_impulse("chaos", 0, 0, "a generator").within(1e-4).over(12),
        make: {
            let system = ChaosSystem::logistic(LogisticRate::new(3.9).expect("a rate"));
            Chaos::new(system, Amplitude::new(0.5).expect("an amplitude")).expect("a system").0
        },
    }
    row! {
        node: MinBlepOscillator<F>,
        spec: no_impulse("minblep oscillator", 0, 0, "a generator"),
        make: {
            let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).expect("a table"));
            MinBlepOscillator::new(MinBlepWave::Saw, table, Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude")).0
        },
    }
    row! {
        node: MinBlepSynced<F>,
        spec: no_impulse("minblep synced oscillator", 0, 0, "a generator"),
        make: {
            let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).expect("a table"));
            MinBlepSynced::new(MinBlepWave::Saw, table, Hz::new(440.0), Hz::new(990.0), Amplitude::new(0.5).expect("an amplitude")).0
        },
    }
    row! {
        node: Noise<F>,
        spec: no_impulse("noise", 0, 0, "a generator"),
        make: Noise::new(NoiseColour::White, 1, Amplitude::new(0.5).expect("an amplitude")).0,
    }
    row! {
        node: Oscillator<F>,
        spec: no_impulse("oscillator", 0, 0, "a generator"),
        make: Oscillator::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude")).0,
    }
    row! {
        node: PulseOscillator<F>,
        spec: no_impulse("pulse oscillator", 0, 0, "a generator"),
        make: PulseOscillator::new(Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude"), unit(0.5)).0,
    }
    row! {
        node: SyncedOscillator<F>,
        spec: no_impulse("synced oscillator", 0, 0, "a generator"),
        make: SyncedOscillator::new(OscillatorWave::Saw, Hz::new(440.0), Hz::new(990.0), Amplitude::new(0.5).expect("an amplitude")).0,
    }
    row! {
        node: WavetableOscillator<F>,
        spec: no_impulse("wavetable oscillator", 0, 0, "a generator"),
        make: {
            let cycle: Vec<F> = (0..64)
                .map(|i| F::from_design((core::f64::consts::TAU * f64::from(i) / 64.0).sin()))
                .collect();
            let table = Arc::new(Wavetable::new(&[&cycle]).expect("a table"));
            WavetableOscillator::new(table, Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude"), Normalized::MIN).0
        },
    }
}

#[test]
fn resonators() {
    // The half-bands of an oversampled string: at a factor of 1 (up to 1 kHz) none, at a violin's
    // factor of 4 36 frames, at the factor of 8 of a range up to 6 kHz 38. A brass bore takes the
    // same half-bands.
    row! {
        node: BowedString<F>,
        spec: no_impulse("bowed string, a cello's range", 1, 0, BOWED),
        make: bowed(1_000.0),
    }
    row! {
        node: BowedString<F>,
        spec: no_impulse("bowed string, a violin's range", 1, 36, BOWED),
        make: bowed(3_500.0),
    }
    row! {
        node: BowedString<F>,
        spec: no_impulse("bowed string, a range to 6 kHz", 1, 38, BOWED),
        make: bowed(6_000.0),
    }
    row! {
        node: Brass<F>,
        spec: no_impulse("brass instrument", 1, 0, "its input is a breath, which lips answer nonlinearly"),
        make: brass(1_200.0),
    }
    row! {
        node: Brass<F>,
        spec: no_impulse("brass instrument, a range to 6 kHz", 1, 36, "its input is a breath, which lips answer nonlinearly"),
        make: brass(6_000.0),
    }
    row! {
        node: Clarinet<F>,
        spec: no_impulse("clarinet", 1, 0, "its input is a breath, which a reed answers nonlinearly"),
        make: Clarinet::new(Hz::new(220.0)).0,
    }
    row! {
        node: DoubleReed<F>,
        spec: no_impulse("double reed", 1, 0, "its input is a breath, which a reed answers nonlinearly"),
        make: DoubleReed::new(
            Hz::new(440.0),
            LowestPitch::DEFAULT,
            HighestPitch::new(Hz::new(2_000.0)).expect("a pitch"),
        ).0,
    }
    row! {
        node: Flute<F>,
        spec: no_impulse("flute", 1, 0, "its input is a breath, which a jet answers nonlinearly"),
        make: Flute::new(Hz::new(220.0)).0,
    }
    row! {
        node: FormantFilter<F>,
        spec: onset("formant filter", 1, 0),
        make: FormantFilter::new(STEREO, Voice::Alto, Vowel::A).0,
    }
    row! {
        node: ModalResonator<F>,
        spec: no_impulse("modal resonator", 1, 0, "a mode answers as a sine, which is 0 on its first frame"),
        make: {
            let mode = Mode::new(Hz::new(440.0), Seconds::new(0.5), Gain::new(0.05));
            ModalResonator::new(STEREO, Modes::try_from([mode].as_slice()).expect("a mode")).0
        },
    }
    row! {
        node: PickComb<F>,
        spec: onset("pick comb", 1, 0),
        make: PickComb::new(unit(0.2), Hz::new(220.0)).0,
    }
    row! {
        node: PluckedString<F>,
        spec: onset("plucked string", 1, 0),
        make: PluckedString::new(Hz::new(220.0), Seconds::new(0.5)).0,
    }
    row! {
        node: PianoNote<F>,
        spec: no_impulse("piano note", 1, 0, "its input is a strike, whose blow reaches the bridge along the strings"),
        make: piano(1_000.0),
    }
    row! {
        node: PianoNote<F>,
        spec: no_impulse("piano note, a range to 4186 Hz", 1, 38, "its input is a strike, whose blow reaches the bridge along the strings"),
        make: piano(4_186.0),
    }
    row! {
        node: WaveguideString<F>,
        spec: no_impulse("waveguide string", 1, 0, "the wave reaches the pickup along the string, which is musical"),
        make: WaveguideString::new(Hz::new(220.0), Seconds::new(0.5)).0,
    }
}

fn piano<F: crate::row::Width>(highest: f64) -> PianoNote<F> {
    let highest = HighestPitch::new(Hz::new(highest)).expect("a pitch");
    PianoNote::new(
        Hz::new(261.63),
        LowestPitch::DEFAULT,
        highest,
        StringCount::Three,
    )
    .0
}

fn brass<F: crate::row::Width>(highest: f64) -> Brass<F> {
    let highest = HighestPitch::new(Hz::new(highest)).expect("a pitch");
    Brass::new(Hz::new(466.0), LowestPitch::DEFAULT, highest).0
}

/// Why no impulse is read through a bowed string: its output is at the bridge.
const BOWED: &str = "the wave reaches the bridge along the string, which is musical";

/// A bowed string at 50 Hz, sticking at any speed.
fn bowed<F: crate::row::Width>(highest: f64) -> BowedString<F> {
    let highest = HighestPitch::new(Hz::new(highest)).expect("a pitch");
    let (node, controls) = BowedString::new(Hz::new(50.0), LowestPitch::DEFAULT, highest);
    controls.bow.store(unit(0.5));
    controls.force.store(unit(0.9));
    controls.capture.store(Amplitude::clamped(1_000.0));
    node
}

fn partials() -> Partials {
    let partial = Partial::new(
        FrequencyRatio::new(1.0).expect("a ratio"),
        Amplitude::clamped(0.5),
    );
    Partials::try_from([partial].as_slice()).expect("a partial")
}

fn recording<F: crate::row::Width>() -> GrainSource<F> {
    let samples: Vec<F> = (0..1_000)
        .map(|i| F::from_design(f64::from(i) / 1_000.0))
        .collect();
    let audio = PlanesBuf::from_mono(&samples);
    GrainSource::new(Arc::new(audio), SampleRate::HZ_48000)
}

fn two_operators() -> FmPatch {
    let ratio = |r| {
        OperatorSpec::new(OperatorFrequency::Ratio(
            FrequencyRatio::new(r).expect("a ratio"),
        ))
    };
    FmPatch::new(Algorithm::chain(OperatorCount::new(2).expect("two")))
        .with_operators(&[ratio(1.0), ratio(5.0)])
}

#[test]
fn synthesis() {
    row! {
        node: Additive<F>,
        spec: no_impulse("additive", 0, 0, "a generator"),
        make: Additive::new(partials(), Hz::new(440.0)).0,
    }
    // The down half of the X2 oversampler, 32.5 frames, rounded up.
    row! {
        node: Fm<F>,
        spec: no_impulse("fm, X2", 0, 33, "a generator"),
        make: Fm::new(two_operators(), Hz::new(440.0)).0,
    }
    row! {
        node: Fof<F>,
        spec: no_impulse("fof", 0, 0, "a generator"),
        make: Fof::new(MaxGrains::new(8).expect("8"), Hz::new(480.0), Hz::new(3_000.0)).0,
    }
    row! {
        node: Grains<F>,
        spec: no_impulse("grains", 0, 0, "a generator"),
        make: Grains::new(STEREO, recording(), MaxGrains::new(8).expect("8"), 11, Hz::new(480.0), Seconds::new(0.005)).0,
    }
    row! {
        node: Vosim<F>,
        spec: no_impulse("vosim", 0, 0, "a generator"),
        make: Vosim::new(PulseCount::new(3).expect("3"), Hz::new(480.0), Hz::new(4_800.0)).0,
    }
}

/// The frames of a ring that holds every script of the checks.
const RING: usize = 16_384;

const EPSILON: f64 = f32::EPSILON as f64;

/// The frames a ring is filled with: more than a script of the checks plays.
const PREFILL: usize = 12_000;

fn sine<F: crate::row::Width>(map: ChannelMap) -> Vec<F> {
    (0..PREFILL)
        .flat_map(|n| {
            (0..map.channels().count()).map(move |c| {
                <F as tutti_buffers::Float>::from_f32((0.01 * (n * (c + 1)) as f32).sin() * 0.5)
            })
        })
        .collect()
}

#[test]
fn inlets_and_the_feedback_return() {
    // A ring's frames are the producer's, which the node plays as it finds them.
    row! {
        node: Inlet<F>,
        spec: no_impulse("inlet", 0, 0, "it has no input"),
        make: {
            let (node, mut writer) = Inlet::new(STEREO, Samples::new(RING), SampleRate::HZ_48000);
            writer
                .push(Interleaved::new(&sine::<F>(STEREO), STEREO.channels()).expect("frames"))
                .expect("room");
            node
        },
    }
    // The delay behind the producer is a reading, `FollowReadings::lead`, not a latency.
    row! {
        node: FollowingInlet<F>,
        spec: no_impulse("following inlet", 0, 0, "it has no input")
            .within(1e-5)
            // The bound across cuts is the inlet's own test,
            // `a_drifting_producer_is_read_within_a_frame_at_any_cut`.
            .uncut("its ratio follows the ring's fill once a block"),
        make: {
            let (node, mut writer, _) =
                FollowingInlet::new(STEREO, Samples::new(RING), SampleRate::HZ_48000, Samples::new(256));
            writer
                .push(Interleaved::new(&sine::<F>(STEREO), STEREO.channels()).expect("frames"))
                .expect("room");
            node
        },
    }
    row! {
        node: EventInlet,
        spec: no_impulse("event inlet", 0, 0, "it has no input"),
        make: {
            let (node, mut writer) = EventInlet::new(64);
            for n in 0..16u32 {
                let note = Ump::from_words(&[0x2090_0040 | (n << 8)]).expect("a note on");
                writer.push(Frame::new(3 + 37 * u64::from(n)), note).expect("room");
            }
            node
        },
        release: Release::Notes(keys_in_an_inlet, Vec::new),
    }
    row! {
        node: FeedbackReturn<F>,
        spec: no_impulse("feedback return", 0, 0, "it has no input"),
        make: feedback(STEREO, Samples::new(8_192)).1,
    }
}

#[test]
fn taps_and_the_feedback_send() {
    row! {
        node: AudioTap<F>,
        spec: no_impulse("audio tap", 1, 0, "a sink").within(EPSILON).read_over(2_400, 768),
        make: AudioTap::new(STEREO, Samples::new(40)).0,
        sink: audio_tap,
    }
    row! {
        node: EventTap<F>,
        spec: no_impulse("event tap", 0, 0, "a sink").within(0.0).read_over(2_400, 768),
        make: EventTap::new(64).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        sink: event_tap,
    }
    // The loop's delay is the point of the pair, not a latency.
    row! {
        node: FeedbackSend<F>,
        // Its readings are what the return of its pair plays, and the losses of the two.
        spec: no_impulse("feedback send", 1, 0, "a sink").within(EPSILON).read_over(2_400, 768),
        make: feedback(STEREO, Samples::new(8_192)).0,
        sink: feedback_send,
    }
}

#[test]
fn level_and_stereo_meters() {
    row! {
        node: LevelMeter<F>,
        spec: no_impulse("level meter", 1, 0, "a sink").within(1e-3),
        make: LevelMeter::new(STEREO, Level::Rms).0,
        sink: level_meter,
    }
    row! {
        node: StereoMeter<F>,
        spec: no_impulse("stereo meter", 1, 0, "a sink").within(1e-3),
        make: StereoMeter::new().0,
        sink: stereo_meter,
    }
    row! {
        node: TruePeakMeter<F>,
        spec: no_impulse("true peak meter", 1, 0, "a sink").within(1e-3),
        make: TruePeakMeter::new(STEREO).0,
        sink: true_peak_meter,
    }
}

#[test]
fn loudness_meters() {
    row! {
        node: LoudnessMeter<F>,
        // 1.2 s in tenths of a second, so the momentary loudness has a value and the integrated
        // loudness is written at a whole second.
        spec: no_impulse("loudness meter", 1, 0, "a sink")
            .within(1e-3)
            .read_over(57_600, 4_800),
        make: LoudnessMeter::new(STEREO).expect("a layout").0,
        sink: loudness_meter,
    }
}

#[test]
fn midi_to_cv() {
    row! {
        node: NoteToCv,
        spec: no_impulse("note to cv", 0, 0, "events in"),
        make: NoteToCv::legato(note_number(69)),
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
    }
    row! {
        node: PolyToCv,
        spec: no_impulse("poly to cv", 0, 0, "events in"),
        make: PolyToCv::new(NonZeroUsize::new(2).expect("2"), note_number(69)).expect("at most 16"),
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
    }
    row! {
        node: ControllersToCv,
        spec: no_impulse("controllers to cv", 0, 0, "events in"),
        make: {
            let brightness =
                tutti_ump::midi1::control_change::ControllerNumber::new(74).expect("74");
            ControllersToCv::new([
                CvSignal::Controller(brightness),
                CvSignal::PitchBend,
                CvSignal::ChannelPressure,
            ])
            .expect("signals")
        },
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
    }
}

#[test]
fn instruments() {
    row! {
        node: Instrument<SynthVoice, MelodicPatch>,
        spec: no_impulse("instrument", 0, 0, "events in"),
        make: {
            let rules = VoiceConfig::poly(NonZeroUsize::new(8).expect("8"));
            Instrument::new(rules, MelodicPatch, SynthVoice::new().0).0
        },
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, instrument_phrase()),
        release: Release::Nothing("its event output carries replies and no note"),
    }
    row! {
        node: Instrument<SoundFontVoice, SoundFontPatch>,
        spec: no_impulse("SoundFont instrument", 0, 0, "events in"),
        make: {
            let rules = VoiceConfig::poly(NonZeroUsize::new(8).expect("8"));
            soundfont_instrument(rules, soundfont()).0
        },
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, instrument_phrase()),
        release: Release::Nothing("its event output carries replies and no note"),
    }
    row! {
        node: SfzNode<F>,
        spec: no_impulse("SFZ instrument", 0, 0, "events in"),
        make: SfzNode::new(sine_sfz(), SfzConfig::default()).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, instrument_phrase()),
    }
}

/// [`phrase`] with a Bulk Tuning Dump Request to all devices every 700 frames, so that an
/// instrument's event output gives replies in the frames a check plays.
fn instrument_phrase() -> Vec<Timed<Ump>> {
    let request = sysex7::Message::try_from(&[0xF0, 0x7E, 0x7F, 0x08, 0x00, 0x00, 0xF7][..])
        .expect("a System Exclusive message");
    let mut events = phrase();
    events.extend((0..24).flat_map(|k| {
        request
            .packets(Group::MIN)
            .map(move |packet| timed(k * 700 + 9, packet))
            .collect::<Vec<_>>()
    }));
    events.sort_by_key(|event| event.offset);
    events
}

/// An instrument of one generator, a sine, which asks for no file.
fn sine_sfz<F: tutti_buffers::Float>() -> std::sync::Arc<LoadedSfz<F>> {
    let text = b"<region> sample=*sine ampeg_release=0.1";
    let sfz = tutti_sfz_file::parse(text, &mut NoIncludes, &Limits::default()).expect("parses");
    LoadSfz::new(sfz, NoFiles).run().expect("an instrument")
}

struct NoFiles;

impl tutti_sfz::SampleSource for NoFiles {
    type Error = std::io::Error;

    fn sample(&mut self, _: &tutti_sfz_file::Text) -> Result<Cow<'_, [u8]>, Self::Error> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

/// The testing crate's sound bank, one preset on one sample, looped.
fn soundfont() -> std::sync::Arc<tutti_soundfont::Bank> {
    let mut file = tutti_soundfont_file_testing::Bank::default();
    // sampleModes 1: the sample loops.
    let looped = tutti_soundfont_file_testing::amount(54, 1);
    file.instruments[0].zones[0].generators.insert(0, looped);
    LoadBank::new(file.bytes()).run().expect("a sound bank")
}

/// A note in the first hundredth of a beat, 222 frames.
fn clip() -> ClipTimeline {
    let note = |note| midi2_ump(first_address(), note);
    let mut timeline = Timeline::default();
    timeline.packets = [
        (0.001, note(note_on(60, u16::MAX))),
        (0.002, note(control_change(1, 40))),
        (0.01, note(note_off(60))),
    ]
    .into_iter()
    .map(|(beat, packet)| (Beat::new(beat), packet))
    .collect();
    ClipTimeline::try_from(&timeline).expect("a clip")
}

/// Two keys that stay down.
fn keys_in_an_inlet() -> Box<dyn tutti_graph_node::Node<f32>> {
    let (node, mut writer) = EventInlet::new(64);
    for (frame, packet) in keys() {
        writer.push(Frame::new(frame), packet).expect("room");
    }
    Box::new(node)
}

fn keys() -> Vec<(u64, Ump)> {
    let note = |note| midi2_ump(first_address(), note);
    vec![
        (10, note(note_on(60, u16::MAX))),
        (20, note(note_on(64, u16::MAX))),
    ]
}

/// Two notes a hundred beats long.
fn long_notes() -> ClipTimeline {
    let note = |note| midi2_ump(first_address(), note);
    let mut timeline = Timeline::default();
    timeline.packets = [
        (0.0, note(note_on(60, u16::MAX))),
        (0.0, note(note_on(64, u16::MAX))),
        (100.0, note(note_off(60))),
        (100.0, note(note_off(64))),
    ]
    .into_iter()
    .map(|(beat, packet)| (Beat::new(beat), packet))
    .collect();
    ClipTimeline::try_from(&timeline).expect("a clip")
}

#[test]
fn midi_effects() {
    row! {
        node: Arpeggiator,
        spec: no_impulse("arpeggiator", 0, 0, "events in"),
        make: Arpeggiator::free(Hz::new(200.0), 7).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| {
            let (node, controls) = Arpeggiator::free(Hz::new(200.0), 7);
            controls.gate.store(unit(1.0));
            Box::new(node)
        }, keys),
    }
    row! {
        node: tutti_nodes_midi::ChannelMap,
        spec: no_impulse("channel map", 0, 0, "events in"),
        make: tutti_nodes_midi::ChannelMap::new(Routes::identity()).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(tutti_nodes_midi::ChannelMap::new(Routes::identity()).0), keys),
    }
    row! {
        node: MidiDelay,
        spec: no_impulse("midi delay", 0, 0, "events in"),
        make: MidiDelay::free(Seconds::new(0.002)).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(MidiDelay::free(Seconds::new(0.002)).0), keys),
    }
    row! {
        node: MidiFilter,
        spec: no_impulse("midi filter", 0, 0, "events in"),
        make: MidiFilter::new(Pass::default()).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(MidiFilter::new(Pass::default()).0), keys),
    }
    row! {
        node: NoteRepeat,
        spec: no_impulse("note repeat", 0, 0, "events in"),
        make: NoteRepeat::free(Hz::new(200.0)).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| {
            let (node, controls) = NoteRepeat::free(Hz::new(200.0));
            controls.gate.store(unit(1.0));
            Box::new(node)
        }, keys),
    }
    row! {
        node: ToMidi1,
        spec: no_impulse("to midi 1", 0, 0, "events in"),
        make: ToMidi1::new(Translation::Default).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(ToMidi1::new(Translation::Default).0), keys),
    }
    row! {
        node: ToMidi2,
        spec: no_impulse("to midi 2", 0, 0, "events in"),
        make: ToMidi2::new(Seconds::new(0.004)).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(ToMidi2::new(Seconds::new(0.004)).0), keys),
    }
    row! {
        node: Transpose,
        spec: no_impulse("transpose", 0, 0, "events in"),
        make: Transpose::new(Semis::new(3.0)).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(Transpose::new(Semis::new(3.0)).0), keys),
    }
    row! {
        node: VelocityCurve,
        spec: no_impulse("velocity curve", 0, 0, "events in"),
        make: VelocityCurve::new(VelocityLaw::default()).0,
        with: |i: tutti_nodes_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(VelocityCurve::new(VelocityLaw::default()).0), keys),
    }
    row! {
        node: ClipPlayer,
        spec: no_impulse("clip player", 0, 0, "a generator of events"),
        make: ClipPlayer::new(&Publisher::new(Song::Lines.transport()), clip()).0,
        release: Release::Notes(|| {
            let transport = Publisher::new(Song::Lines.transport());
            Box::new(ClipPlayer::new(&transport, long_notes()).0)
        }, Vec::new),
    }
    row! {
        node: ClockOut,
        spec: no_impulse("clock out", 0, 0, "a generator of events"),
        make: ClockOut::new(&Publisher::new(Song::Lines.transport())).0,
        release: Release::Stop(|| Box::new(ClockOut::new(&Publisher::new(Song::Lines.transport())).0)),
    }
    row! {
        node: MtcOut,
        spec: no_impulse("mtc out", 0, 0, "a generator of events"),
        make: MtcOut::new(&Publisher::new(Song::Lines.transport()), time_code()).0,
        release: Release::Nak(|| {
            Box::new(MtcOut::new(&Publisher::new(Song::Lines.transport()), time_code()).0)
        }),
    }
}

/// Time code zero at 25 frames a second.
fn time_code() -> TimeCode {
    TimeCode::from_frame_count(0, Rate::Fps25)
}

/// Notes, controllers, pressure and bend every 700 frames, in both protocols.
pub(crate) fn phrase() -> Vec<Timed<Ump>> {
    let message = |frame, message| timed(frame, midi2_ump(first_address(), message));
    let pressure = |value| {
        tutti_ump::midi2::ChannelVoice::ChannelPressure(tutti_ump::midi2::ControlValue::new(value))
    };
    let midi1 = |frame, key: u8, velocity: u8| {
        let velocity = tutti_ump::midi1::U7::new(velocity).expect("7 bits");
        let note = tutti_ump::midi1::channel_voice::Message::note_on(note_number(key), velocity);
        timed(frame, midi1_ump(first_address(), note))
    };
    (0..24)
        .flat_map(|k| {
            let at = k * 700;
            [
                message(at + 5, note_on(60, u16::MAX)),
                midi1(at + 40, 64, 90),
                message(at + 101, control_change(74, u32::MAX / 2)),
                message(at + 150, pitch_bend(u32::MAX)),
                message(at + 160, pressure(u32::MAX)),
                midi1(at + 300, 64, 0),
                message(at + 333, note_off(60)),
            ]
        })
        .collect()
}
