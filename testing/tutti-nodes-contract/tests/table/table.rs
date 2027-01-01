//! Every node of the repository, one entry each, by family.
//!
//! `docs/check-nodes.sh` reads the `node:` lines: each node type under `crates/` needs one, by its own name.
//!
//! An entry's latency is the processing latency only: a musical delay (an echo, a reverb's tap) is
//! not latency. A figure that is not 0 says where it comes from.

#[cfg(feature = "fft")]
use crate::row::centre_on;
use crate::row::{ANOTHER_ROW, Release, centre, group_delay, no_impulse, onset, row, set, writes};
use crate::sinks::{
    audio_tap, event_tap, feedback_send, level_meter, loudness_meter, stereo_meter, true_peak_meter,
};
use arc_lend::Publisher;
use core::num::NonZeroUsize;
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
use tutti_dsp_spatial::{DistanceDesign, SpeakerLayout, SpreadAngle};
use tutti_dsp_time_varying_delay::SweepRange;
use tutti_events::Timed;
use tutti_graph_contract::{Change, Check, Instance, Source};
use tutti_graph_node::{
    BackgroundWork, Declaration, Due, Node, PrepareContext, PrepareError, Processor, WorkContext,
};
use tutti_nodes_clip::tutti_stream::MemorySource;
use tutti_nodes_clip::{Clip, ClipAudio, ClipConfig, ClipSound, Player, PlayerValue};
#[cfg(feature = "fft")]
use tutti_nodes_clip::{ClipPitch, VocoderSettings};
use tutti_nodes_contract::midi::{
    control_change, first_address, midi1_ump, midi2_ump, note_number, note_off, note_on,
    pitch_bend, timed,
};
use tutti_nodes_contract::song::Song;
use tutti_nodes_convolution::{
    Convolver, Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, SwapSettings,
};
use tutti_nodes_cv::{ControllersToCv, NoteToCv, PolyToCv, Signal as CvSignal};
use tutti_nodes_delay::{FeedbackDelay, Phaser, SweptDelay, Vibrato};
use tutti_nodes_distortion::{
    BitCrusher, DiodeClipper, Hysteresis, Quantizer, TubeStage, Waveshaper,
};
use tutti_nodes_dynamics::{
    Brickwall, Compressor, Detection, DynamicEq, DynamicMode, EnvelopeFilter, Expander,
    FilterResponse, Gate, Key, Leveller, Limiter, Lookahead, Multiband, TransientShaper,
    TransientTime, TransientTimes, UpwardCompressor, UpwardExpander,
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
    Arpeggiator, ClipTimeline, ClockOut, MidiClip, MidiClipConfig, MidiDelay, MidiFilter, MtcOut,
    NoteRepeat, Pass, Routes, ToMidi1, ToMidi2, Translation, TransportSource, Transpose,
    VelocityCurve, VelocityLaw,
};
use tutti_nodes_modulation::{
    Automation, Breakpoint, BreakpointCurve, Envelope, EnvelopeFollower, Law, Lfo,
    LfoWave as ModWave,
};
use tutti_nodes_modulator::{AutoPan, FrequencyShifter, LfoWave, RingModulator, Tremolo};
use tutti_nodes_oscillator::{
    Chaos, ChaosSystem, LogisticRate, MinBlepTable, MinBlepWave, Noise, NoiseColour, Oscillator,
    OscillatorWave, PulseOscillator, SyncedOscillator, Wavetable, WavetableOscillator,
};
use tutti_nodes_resonator::{FormantFilter, ModalResonator, Mode, Modes, Voice, Vowel};
#[cfg(feature = "fft")]
use tutti_nodes_reverb::{ConvolutionReverb, PitchShift, Shimmer};
use tutti_nodes_reverb::{Decorrelator, EarlyReflections, Fdn, Freeverb, Plate, Spring};
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzConfig, SfzNode};
use tutti_nodes_soundfont::{
    SoundFontConfig, SoundFontPatch, SoundFontVoice, soundfont_instrument,
};
use tutti_nodes_spatial::{
    AmbisonicDecoder, AmbisonicEncoder, AmbisonicRotator, Conversion, Decoding, Distance, Fold,
    MidSide, PanLaw, Panner, Polarity, Vbap, Width,
};
#[cfg(feature = "fft")]
use tutti_nodes_spatial::{Hrtf, HrtfMeasurement, HrtfSet};
#[cfg(feature = "fft")]
use tutti_nodes_spectral::{
    Bin, CrossSynthesizer, Denoiser, HopSize, Hpss, HpssConfig, Lifter, Margin, MaskRule,
    NoiseProfile, PitchShifter, SpectralSubtraction, Spectrum, WindowLength,
};
use tutti_nodes_synthesis::{
    Additive, Algorithm, Fm, FmPatch, Fof, GrainSource, Grains, MaxGrains, Operator, OperatorCount,
    OperatorFrequency, OperatorSpec, Partial, Partials, PulseCount, Route, Vosim,
};
use tutti_nodes_tap::{AudioTap, EventTap};
use tutti_rt_notify::Notifiers;
use tutti_sfz_file::{Limits, NoIncludes};
use tutti_soundfont::BankLoader;
use tutti_ump::{Group, Ump, sysex7};
#[cfg(feature = "fft")]
use tutti_units::Semitones;
use tutti_units::{
    Amplitude, ArcDegrees, Azimuth, Beat, BeatDuration, Bipolar, Cents, Db, Direction, Drive,
    Elevation, Feedback, Frame, FrequencyRatio, Gain, HoldFactor, Hz, Metres, Normalized, Pan, Q,
    Resonance, SampleRate, SampleSpan, Samples, Seconds, Semitones as Semis, StereoWidth,
};
use tutti_voice_allocation::VoiceConfig;

const STEREO: ChannelMap = ChannelMap::STEREO;
const MONO: ChannelMap = ChannelMap::MONO;

/// A sine of 10 Hz and half of full scale at 48 kHz.
const SWELL: Source = Source::Tone {
    amplitude: 0.5,
    cycles: 10.0 / 48_000.0,
};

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
    Convolver::new(STEREO, response, SwapSettings::default())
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
        node: Convolver<F, MatrixImpulseResponse<F>>,
        spec: onset("matrix convolver", 1, 0),
        knobs: {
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
            Convolver::from_matrix(STEREO, STEREO, response, SwapSettings::default())
                .expect("a convolver")

        },
    }
    #[cfg(feature = "fft")]
    row! {
        node: ConvolutionReverb<F, ImpulseResponse<F>>,
        spec: onset("convolution reverb", 1, 0),
        knobs: {
            let room = taps_of(&[1.0, 0.0, 0.5], Head::Direct, 0);
            ConvolutionReverb::new(STEREO, room, SwapSettings::default()).expect("a reverb")
        },
        // The dry knob starts all but off.
        writes: [("dry", -6.0)],
    }
}

#[test]
fn delays() {
    row! {
        node: FeedbackDelay<F>,
        spec: no_impulse("feedback delay", 1, 0, "its only path is the delay, which is musical"),
        knobs: {
            let half = Feedback::new(0.5).expect("a feedback");
            FeedbackDelay::new(STEREO, DelayTime::new(Seconds::new(0.1)).expect("a delay"), Seconds::new(0.01), half).expect("a delay")
        },
    }
    row! {
        node: Phaser<F>,
        spec: onset("phaser", 1, 0),
        knobs: Phaser::new(STEREO, NonZeroUsize::new(4).expect("four"), SweepRange::DEFAULT),
    }
    row! {
        node: SweptDelay<F>,
        spec: no_impulse("chorus", 1, 0, "its output is the swept delay alone, which is musical"),
        knobs: SweptDelay::chorus(STEREO),
    }
    row! {
        node: SweptDelay<F>,
        spec: no_impulse("flanger", 1, 0, "its output is the swept delay alone, which is musical"),
        knobs: SweptDelay::flanger(STEREO),
    }
    row! {
        node: Vibrato<F>,
        spec: no_impulse("vibrato", 1, 0, "its only path is the swept delay, which is the effect"),
        knobs: Vibrato::new(STEREO, Seconds::new(0.002), Cents::new(50.0), Hz::new(5.0)),
    }
    row! {
        node: Vibrato<F>,
        spec: no_impulse("synced vibrato", 1, 0, "its only path is the swept delay, which is the effect"),
        knobs: Vibrato::synced(
            STEREO,
            Seconds::new(0.005),
            Cents::new(50.0),
            Publisher::new(Song::Lines.transport()),
            BeatDuration::new(0.25),
        ),
    }
}

// The oversampled ones come down through linear-phase half-bands whose round trip is 65 frames at
// X2, 72 at X4 and 75 at X8 (`tutti_dsp_fir::OversamplingPlan::latency` at 48 kHz).

#[test]
fn distortion() {
    row! {
        node: BitCrusher<F>,
        // A staircase turns a rounding into a step, so the two widths are compared on samples
        // away from its steps, of 2^-7 at 8 bits, where they are equal.
        spec: onset("bit crusher", 1, 0)
            .within(0.0)
            .sounding(Source::BetweenSteps { amplitude: 0.5, step: 1.0 / 128.0 }),
        knobs: BitCrusher::new(STEREO),
        // At a hold of 1 its control input, in octaves, asks for the same hold: the row below.
        writes: [("hold", ANOTHER_ROW)],
    }
    // An impulse between two captures is lost, so the row above measures the latency.
    row! {
        node: BitCrusher<F>,
        spec: no_impulse("bit crusher, holding", 1, 0, "the row above measures it")
            .within(0.0)
            .sounding(Source::BetweenSteps { amplitude: 0.5, step: 1.0 / 128.0 }),
        knobs: set(BitCrusher::new(STEREO), |c| c.hold.store(HoldFactor::new(4.0).expect("a hold"))),
        writes: [("hold", 8.0)],
    }
    row! {
        node: Quantizer<F>,
        // As the bit crusher, on the steps of 2^-15 of a 16-bit sample.
        spec: onset("quantizer", 1, 0)
            .within(0.0)
            .sounding(Source::BetweenSteps { amplitude: 0.5, step: 1.0 / 32_768.0 }),
        knobs: Quantizer::new(STEREO, None, 0),
    }
    row! {
        node: Waveshaper<F>,
        spec: onset("waveshaper", 1, 0),
        knobs: Waveshaper::new(STEREO, Waveshape::new(Curve::Tanh), None),
    }
    // Antialiasing of the second order delays by (2 + 1) / 2, rounded to 1 frame.
    row! {
        node: Waveshaper<F>,
        spec: centre("waveshaper, second-order antialiasing", 1, 1),
        knobs: Waveshaper::new(STEREO, Waveshape::second_order(SecondOrderCurve::Softsign), None),
    }
    row! {
        node: Waveshaper<F>,
        spec: centre("waveshaper, X4", 1, 72),
        knobs: Waveshaper::new(STEREO, Waveshape::new(Curve::Tanh), Some(OversamplingFactor::X4)),
    }
}

#[test]
fn diode_and_tube() {
    row! {
        node: DiodeClipper<F>,
        spec: onset("diode clipper", 1, 0).within(1e-3),
        knobs: DiodeClipper::new(STEREO, None),
    }
    row! {
        node: DiodeClipper<F>,
        spec: centre("diode clipper, X2", 1, 65).within(1e-3),
        knobs: DiodeClipper::new(STEREO, Some(OversamplingFactor::X2)),
    }
    row! {
        node: TubeStage<F>,
        spec: centre("tube stage", 1, 0).within(1e-3),
        knobs: TubeStage::new(STEREO, None),
    }
    row! {
        node: TubeStage<F>,
        spec: centre("tube stage, X4", 1, 72).within(1e-3),
        knobs: TubeStage::new(STEREO, Some(OversamplingFactor::X4)),
    }
}

#[test]
fn hysteresis() {
    row! {
        node: Hysteresis<F>,
        spec: onset("hysteresis", 1, 0).never_rests("what the material keeps never fades").within(1e-3),
        knobs: Hysteresis::new(STEREO, Default::default(), None),
    }
    row! {
        node: Hysteresis<F>,
        spec: group_delay("hysteresis, X8", 1, 75).never_rests("what the material keeps never fades").within(1e-3),
        knobs: Hysteresis::new(STEREO, Default::default(), Some(OversamplingFactor::X8)),
    }
}

#[test]
fn dynamics() {
    row! {
        node: Brickwall<F>,
        spec: onset("brickwall", 1, 0),
        // The ceiling is under the noise, so that it is asked.
        knobs: set(Brickwall::new(STEREO), |c| c.ceiling.store(Db::new(-12.0))),
    }
    row! {
        node: Compressor<F>,
        spec: onset("compressor", 1, 0).joins_at(48_640),
        knobs: Compressor::new(STEREO, Key::Own),
    }
    row! {
        node: DynamicEq<F>,
        spec: onset("dynamic eq", 1, 0),
        // A range under what the noise is cut by, so that its control input is heard.
        knobs: set(DynamicEq::new(STEREO, Key::Own, DynamicMode::Downward), |c| c.range.store(Db::new(2.0))),
        // The noise is cut by under 6 dB, so no range over that is heard.
        writes: [("range", 0.0)],
    }
    row! {
        node: EnvelopeFilter<F>,
        spec: onset("envelope filter", 1, 0),
        knobs: EnvelopeFilter::new(STEREO, FilterResponse::LowPass),
    }
    row! {
        node: Expander<F>,
        spec: onset("expander", 1, 0),
        knobs: set(Expander::new(STEREO, Key::Own), |c| c.threshold.store(Db::new(-12.0))),
        // A slow sine falls under the threshold and comes back over it, which asks for the hold
        // and the release.
        with: |instance: tutti_graph_contract::Instance<_>| instance.with_sound(0, SWELL),
    }
    // Its threshold at the floor lets silence open it: one added late must start open, as one that
    // heard the silence before is. The release is short, so that after a write of the threshold it
    // closes and rests within the 200 blocks the check of waking gives it.
    row! {
        node: Gate<F>,
        spec: onset("gate, opened by silence", 1, 0),
        knobs: set(Gate::new(STEREO, Key::Own), |c| {
            c.threshold.store(Db::FLOOR);
            c.release.store(Seconds::new(0.005));
        }),
        // Open on the noise, it asks for none of these: the row below does.
        writes: [
            ("threshold", 0.0),
            ("attack", ANOTHER_ROW),
            ("release", ANOTHER_ROW),
            ("hold", ANOTHER_ROW),
            ("range", ANOTHER_ROW),
        ],
        unread: [
            ("release", "The threshold is at the level of silence, so the gate never closes and has no release."),
            ("hold", "The threshold is at the level of silence, so the level never falls under it and nothing is held."),
        ],
    }
    row! {
        node: Gate<F>,
        spec: onset("gate", 1, 0),
        knobs: set(Gate::new(STEREO, Key::Own), |c| c.threshold.store(Db::new(-12.0))),
        with: |instance: tutti_graph_contract::Instance<_>| instance.with_sound(0, SWELL),
    }
}

#[test]
fn leveller_and_limiters() {
    row! {
        node: Leveller<F>,
        spec: onset("leveller", 1, 0).leaves_out(Check::FirstCall, "joined 0.4 s or more into the stream, its gain differs from the fifth or sixth digit on from that of one that ran all along; joined at 0.2 s or earlier, it does not"),
        // A cut that holds the loud noise alone and not the loud and quiet noise read together, so
        // that the control inputs of the target and of the cut are both heard.
        knobs: set(Leveller::new(STEREO), |c| c.max_cut.store(Db::new(14.0))),
        // Loud noise is turned down, which asks for neither a boost nor the gate under it.
        writes: [("max_boost", ANOTHER_ROW), ("gate", ANOTHER_ROW), ("release", ANOTHER_ROW)],
        unread: [
            ("max_boost", "Loud noise is only turned down, so no limit on the boost is reached."),
            ("gate", "The gate only stops a rise, and loud noise is never turned up."),
            ("release", "The release is the time of a rise, and the gain only falls."),
        ],
    }
    row! {
        node: Leveller<F>,
        spec: onset("leveller, quiet", 1, 0),
        knobs: Leveller::new(STEREO),
        // Quiet noise is raised, which asks for no cut.
        // The gate stays under the noise however it is written: the row below hears it.
        writes: [
            ("target", ANOTHER_ROW),
            ("max_cut", ANOTHER_ROW),
            ("attack", ANOTHER_ROW),
            ("gate", ANOTHER_ROW),
            ("gate", -50.5),
        ],
        unread: [
            ("target", "The noise is further under the target than the boost reaches, so a decibel of target changes nothing."),
            ("max_cut", "Quiet noise is only turned up, so no limit on the cut is reached."),
            ("gate", "The noise is well over the gate, so a decibel of gate either way leaves it open."),
            ("attack", "The attack is the time of a fall, and the gain only rises."),
        ],
        with: |instance: tutti_graph_contract::Instance<_>| instance.with_sound(0, Source::Noise(0.01)),
    }
    row! {
        node: Leveller<F>,
        spec: onset("leveller, gated", 1, 0).leaves_out(Check::FirstCall, "joined 0.4 s or more into the stream, its gain differs from the fifth or sixth digit on from that of one that ran all along; joined at 0.2 s or earlier, it does not"),
        // The gate at the level of the quiet noise, over which it holds the gain where it is, so that
        // the knob and its control input are heard.
        knobs: set(Leveller::new(STEREO), |c| c.gate.store(Db::new(-40.0))),
        writes: [
            ("gate", -70.0),
            ("target", ANOTHER_ROW),
            ("max_boost", ANOTHER_ROW),
            ("max_cut", ANOTHER_ROW),
            ("attack", ANOTHER_ROW),
            ("release", ANOTHER_ROW),
        ],
        unread: [
            ("target", "The noise is further under the target than the boost reaches, so a decibel of target changes nothing."),
            ("max_cut", "The gain only rises or stays, so no limit on the cut is reached."),
            ("attack", "The attack is the time of a fall, and the gain never falls."),
        ],
        with: |instance: tutti_graph_contract::Instance<_>| instance.with_sound(0, Source::Noise(0.01)),
    }
    // The lookahead: `Lookahead::DEFAULT` is 5 ms, 240 frames.
    row! {
        node: Limiter<F>,
        spec: onset("limiter", 1, 240),
        // Over its threshold where the sine swells, so that it limits and then releases.
        knobs: set(Limiter::new(STEREO, Lookahead::DEFAULT, Detection::SamplePeak), |c| {
            c.threshold.store(Db::new(-12.0));
            c.release.store(Seconds::new(0.002));
        }),
        with: |instance: tutti_graph_contract::Instance<_>| instance.with_sound(0, SWELL),
    }
    // A true-peak detector reads a peak the oversampler's up delay late, rounded up, and a frame:
    // 38 frames on top of the 240 of lookahead.
    row! {
        node: Limiter<F>,
        spec: onset("limiter, true peak", 1, 278),
        knobs: set(Limiter::new(STEREO, Lookahead::DEFAULT, Detection::TruePeak), |c| c.release.store(Seconds::new(0.002))),
    }
}

#[test]
fn multiband_and_upward() {
    row! {
        node: Multiband<F>,
        spec: onset("multiband", 1, 0),
        // Little of the noise is in the band under 200 Hz: its threshold is under that.
        knobs: set(Multiband::new(STEREO, &[Hz::new(200.0), Hz::new(2_000.0)]), |c| c.bands[0].threshold.store(Db::new(-40.0))),
    }
    row! {
        node: TransientShaper<F>,
        spec: onset("transient shaper", 1, 0),
        // A slow time shorter than the default's 30 ms: with that one the check of waking waits
        // longer for a second rest than it allows.
        knobs: TransientShaper::new(STEREO, short_transient_times()),
    }
    row! {
        node: UpwardCompressor<F>,
        spec: onset("upward compressor", 1, 0).leaves_out(Check::FirstCall, "it starts at 0 dB, and silence brings its lift in"),
        knobs: set(UpwardCompressor::new(STEREO, Key::Own), |c| c.release.store(Seconds::new(0.002))),
    }
    row! {
        node: UpwardExpander<F>,
        spec: onset("upward expander", 1, 0).joins_at(48_640),
        knobs: UpwardExpander::new(STEREO, Key::Own),
    }
}

#[test]
fn filters() {
    row! {
        node: Bell<F>,
        spec: onset("bell", 1, 0),
        knobs: Bell::new(STEREO, Hz::new(1_000.0), Q::BUTTERWORTH, Db::new(6.0)),
    }
    row! {
        node: Comb<F>,
        spec: onset("comb, feedforward", 1, 0),
        knobs: Comb::new(STEREO, CombForm::Feedforward, NonZeroUsize::new(480).expect("a delay"), half()),
    }
    row! {
        node: Crossover<F>,
        spec: onset("crossover", 1, 0),
        knobs: Crossover::new(STEREO, &[Hz::new(300.0), Hz::new(3_000.0)]).expect("two splits"),
    }
    row! {
        node: Cut<F>,
        spec: onset("cut", 1, 0),
        knobs: {
            let order = Order::new(4).expect("an order");
            let design = CutDesign::new(FilterType::LowPass, CutAlignment::Butterworth(order))
                .expect("a design");
            Cut::new(STEREO, design, Hz::new(2_000.0))
        },
    }
    row! {
        node: DcBlocker<F>,
        spec: onset("dc blocker", 1, 0),
        // The corner is at least 20 Hz.
        knobs: DcBlocker::new(STEREO, Hz::new(20.0)),
        writes: [("corner", 200.0)],
    }
    row! {
        node: DiodeLadder<F>,
        spec: onset("diode ladder", 1, 0),
        knobs: DiodeLadder::new(STEREO, DiodeSaturation::Tanh, Hz::new(800.0), Resonance::new(0.5).expect("a resonance"), Drive::UNITY),
    }
    row! {
        node: EqBand<F>,
        spec: onset("eq band", 1, 0),
        knobs: EqBand::new(STEREO, BandShape::Peak, Hz::new(1_000.0), Q::BUTTERWORTH, Db::new(6.0)),
    }
    row! {
        node: GraphicEq<F>,
        spec: onset("graphic eq", 1, 0),
        knobs: GraphicEq::new(STEREO, GraphicBands::Octave),
    }
    row! {
        node: Ladder<F>,
        spec: onset("ladder", 1, 0),
        knobs: Ladder::new(STEREO, LadderType::LP24, LadderSaturation::PerStage, Hz::new(800.0), Resonance::new(0.5).expect("a resonance"), Drive::UNITY),
    }
    row! {
        node: SallenKey<F>,
        spec: onset("sallen key", 1, 0),
        knobs: SallenKey::new(STEREO, SallenKeyMode::LowPass, SallenKeySaturation::Linear, Hz::new(800.0), Resonance::new(0.5).expect("a resonance"), Drive::UNITY),
    }
    row! {
        node: Slew<F>,
        spec: onset("slew", 1, 0),
        knobs: Slew::new(STEREO, Seconds::new(0.001), Seconds::new(0.002)),
    }
    row! {
        node: Svf<F>,
        spec: onset("svf", 1, 0),
        knobs: Svf::new(STEREO, Response::LowPass, Hz::new(800.0), Q::BUTTERWORTH),
    }
    row! {
        node: Tilt<F>,
        spec: onset("tilt", 1, 0),
        knobs: Tilt::new(STEREO, Hz::new(1_000.0), Db::new(6.0)),
    }
}

#[test]
fn gains() {
    row! {
        node: Crossfade<F>,
        spec: onset("crossfade", 2, 0),
        knobs: Crossfade::new(STEREO, FadeLaw::EqualPower, unit(0.5)),
    }
    row! {
        node: Fade<F>,
        spec: onset("fade", 1, 0),
        knobs: Fade::new(STEREO, Samples::new(480), Normalized::MAX),
    }
    row! {
        node: tutti_nodes_gain::Gain<F>,
        spec: onset("gain", 1, 0),
        knobs: tutti_nodes_gain::Gain::new(STEREO, Db::new(-6.0)),
    }
    row! {
        node: Mix<F>,
        spec: onset("mix", 2, 0),
        knobs: Mix::new(STEREO, &[Gain::UNITY, Gain::new(0.5)]),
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
        knobs: AutoPan::new(LfoWave::Sine, Hz::new(5.0), half()),
    }
    row! {
        node: AutoPan<F>,
        spec: onset("auto pan, synced", 1, 0),
        knobs: AutoPan::synced(LfoWave::Sine, Publisher::new(Song::Lines.transport()), BeatDuration::new(0.125), half()),
    }
    row! {
        node: FrequencyShifter<F>,
        spec: onset("frequency shifter", 1, 0),
        knobs: FrequencyShifter::new(STEREO, Hz::new(200.0)),
    }
    row! {
        node: RingModulator<F>,
        spec: onset("ring modulator", 1, 0),
        knobs: RingModulator::new(STEREO, Hz::new(200.0)),
    }
    row! {
        node: Tremolo<F>,
        spec: onset("tremolo", 1, 0),
        knobs: Tremolo::new(STEREO, LfoWave::Sine, Hz::new(5.0), half()),
    }
}

#[test]
fn reverbs() {
    row! {
        node: Decorrelator<F>,
        spec: no_impulse("decorrelator", 1, 0, "its first tap is some frames in, which is the sound"),
        make: Decorrelator::new(STEREO, VelvetDensity::DEFAULT, VelvetLength::DEFAULT, 1),
    }
    // A tap at no delay, which the impulse is read from, one on each channel after it, and one
    // between two frames.
    row! {
        node: EarlyReflections<F>,
        spec: onset("early reflections", 1, 0),
        make: {
            let taps = [(0.0, 0.5, 0), (480.0, 0.4, 0), (911.0, 0.3, 1), (1_322.5, 0.2, 0)]
                .map(|(delay, gain, channel)| Tap {
                    delay: SampleSpan::new(delay).expect("a delay"),
                    gain: Gain::new(gain),
                    channel: ChannelIndex::new(channel).expect("a channel"),
                });
            EarlyReflections::new(STEREO, &taps).expect("the taps")
        },
        with: |instance: tutti_graph_contract::Instance<_>| {
            instance.with_longest_delay(Samples::new(1_323))
        },
    }
    row! {
        node: Fdn<F>,
        spec: no_impulse("fdn", 1, 0, "its output is wet alone, whose first reflection is musical"),
        knobs: set(Fdn::new(STEREO, 8, MaxDecay::DEFAULT), |c| {
            for time in [&c.low, &c.mid, &c.high] {
                time.store(Seconds::new(0.25));
            }
            c.depth.store(tutti_units::Mix::new(1.0).expect("a depth"));
        }),
    }
}

#[test]
fn freeverb_and_spring() {
    row! {
        node: Freeverb<F>,
        spec: no_impulse("freeverb", 1, 0, "its output is wet alone, whose first reflection is musical"),
        knobs: set(Freeverb::new(STEREO), |c| c.room.store(tutti_units::Mix::new(0.0).expect("dry"))),
    }
    row! {
        node: Spring<F>,
        spec: no_impulse("spring", 1, 0, "its output is wet alone, whose first reflection is musical"),
        knobs: set(Spring::new(STEREO, Default::default()), |c| c.decay.store(Seconds::new(0.25))),
    }
}

#[test]
fn plate() {
    row! {
        node: Plate<F>,
        spec: no_impulse("plate", 1, 0, "its output is wet alone, whose first reflection is musical"),
        // Some depth of modulation, so that its rate is heard.
        knobs: set(Plate::new(STEREO, MaxDecay::DEFAULT), |c| {
            c.decay.store(Seconds::new(2.0));
            c.depth.store(tutti_units::Mix::new(1.0).expect("a depth"));
        }),
        // A decay long enough that a knob read wrong is heard: a loop of one near the shortest gives
        // back next to nothing.
        writes: [("decay", 1.0), ("damping", 0.9)],
        rest: short_plate,
    }
}

/// The shimmer for the cases of a written rest, with four lines, a short reverberation and little of
/// it through the shifter: with its own it comes to rest after 1.6 million frames, and they take
/// five minutes.
#[cfg(feature = "fft")]
fn short_shimmer() -> (Instance<f64>, Vec<Change>) {
    let shift = PitchShift::new(1_200.0).expect("an octave");
    let (node, controls) = set(
        Shimmer::<f64>::new(STEREO, 4, MaxDecay::DEFAULT, shift),
        |c| {
            c.depth.store(tutti_units::Mix::new(1.0).expect("a depth"));
            c.amount.store(tutti_units::Mix::new(0.1).expect("a share"));
            for time in [&c.low, &c.mid, &c.high] {
                time.store(Seconds::new(0.1));
            }
        },
    );
    let changes = writes(&controls, &[]);
    (Instance::new(node), changes)
}

/// The plate for the cases of a written rest, with a short decay and its other knobs as in its row.
fn short_plate() -> (Instance<f64>, Vec<Change>) {
    let (node, controls) = set(Plate::<f64>::new(STEREO, MaxDecay::DEFAULT), |c| {
        c.decay.store(Seconds::new(0.5));
        c.depth.store(tutti_units::Mix::new(1.0).expect("a depth"));
    });
    let changes = writes(&controls, &[]);
    (Instance::new(node), changes)
}

#[cfg(feature = "fft")]
#[test]
fn shimmer() {
    row! {
        node: Shimmer<F>,
        spec: no_impulse("shimmer", 1, 0, "its output is wet alone, whose first reflection is musical"),
        knobs: set(Shimmer::new(STEREO, 8, MaxDecay::DEFAULT, PitchShift::new(1_200.0).expect("an octave")), |c| {
            c.depth.store(tutti_units::Mix::new(1.0).expect("a depth"));
        }),
        rest: short_shimmer,
    }
}

/// 1 ms fast and 10 ms slow.
fn short_transient_times() -> TransientTimes {
    let time = |seconds| TransientTime::new(Seconds::new(seconds)).expect("a time");
    TransientTimes::new(time(0.001), time(0.01)).expect("the fast one shorter")
}

/// The direction at `azimuth` degrees on the horizon.
fn at(azimuth: f32) -> Direction {
    Direction::new(Azimuth::new(azimuth.into()), Elevation::default())
}

/// The four speakers of a square.
/// The direction at `azimuth` degrees, 45 degrees up.
fn above(azimuth: f32) -> Direction {
    Direction::new(
        Azimuth::new(azimuth.into()),
        Elevation::new(45.0).expect("45 degrees"),
    )
}

/// The corners of a cube.
fn cube() -> SpeakerLayout {
    let low = [45.0, 135.0, -135.0, -45.0].map(at);
    let high = [45.0, 135.0, -135.0, -45.0].map(above);
    let corners: Vec<_> = low.into_iter().chain(high).collect();
    SpeakerLayout::new(&corners).expect("a layout")
}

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
        knobs: AmbisonicEncoder::new(first_order(), at(30.0)).expect("an encoder"),
    }
    row! {
        node: AmbisonicRotator<F>,
        spec: onset("ambisonic rotator", 1, 0),
        knobs: AmbisonicRotator::new(first_order(), at(30.0), ArcDegrees::new(0.0)).expect("a rotator"),
    }
    row! {
        node: AmbisonicRotator<F>,
        spec: onset("ambisonic rotator, seventh order", 1, 0),
        knobs: AmbisonicRotator::new(highest_order(), at(30.0), ArcDegrees::new(0.0)).expect("a rotator"),
    }
    // The delay of the distance is the air's, not the node's processing.
    row! {
        node: Distance<F>,
        spec: no_impulse("distance", 1, 0, "its delay is the travel time, which is musical"),
        knobs: Distance::new(MONO, DistanceDesign::new(Metres::new(50.0).expect("a distance")), Metres::new(10.0).expect("a distance")),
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
        knobs: Panner::new(PanLaw::Sine, Pan::default()),
    }
    row! {
        node: Polarity<F>,
        spec: onset("polarity", 1, 0),
        make: Polarity::new(STEREO, [ChannelIndex::new(1).expect("a channel")]).expect("in range"),
    }
    row! {
        node: Vbap<F>,
        spec: onset("vbap", 1, 0),
        // Speakers above as well as around, so that the elevation is heard.
        // Spread wide, so that every speaker is given something.
        knobs: set(
            Vbap::new(cube(), ChannelMap::default_for(8.into()), at(10.0)).expect("eight speakers"),
            |c| c.spread.store(SpreadAngle::new(90.0).expect("a spread")),
        ),
        // A quarter of a degree of spread adds next to nothing.
        writes: [("elevation", 30.0), ("spread", 10.0)],
    }
    row! {
        node: Width<F>,
        spec: onset("width", 1, 0),
        knobs: Width::new(StereoWidth::MONO),
    }
    #[cfg(feature = "fft")]
    row! {
        node: Hrtf<F>,
        spec: onset("hrtf", 1, 0),
        knobs: {
            // Another response for each direction, at each ear.
            let responses = [1usize, 2, 3, 4, 5, 6].map(|taps| {
                let mut response = [0.0f32; 8];
                response[0] = 1.0;
                response[taps] = 0.5;
                response
            });
            let directions = [at(30.0), at(-30.0), above(30.0)];
            let measurements = [0, 1, 2].map(|k| HrtfMeasurement {
                direction: directions[k],
                left: &responses[2 * k],
                right: &responses[2 * k + 1],
            });
            let rate = SampleRate::HZ_48000;
            let set = HrtfSet::new(&measurements, rate, rate, Samples::new(8)).expect("a set");
            Hrtf::new(Arc::new(set), at(10.0))
        },
        writes: [("elevation", 30.0)],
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
        knobs: Denoiser::new(
            STEREO,
            window(),
            hop(),
            SpectralSubtraction::default(),
            // Noise as loud as a third of the noise the check plays, in every bin.
            NoiseProfile::from_magnitudes(Spectrum::<F, Bin>::new(&[F::from_design(2.0); 129])).expect("a profile"),
        )
        .expect("a denoiser"),
    }
    row! {
        node: CrossSynthesizer<F>,
        spec: centre("cross synthesizer", 2, 256),
        knobs: CrossSynthesizer::new(STEREO, window(), hop(), Lifter::new(30).expect("a lifter"))
            .expect("a vocoder"),
    }
    // The window and the frames the median looks ahead: 8 hops at its default of 17.
    row! {
        node: Hpss<F>,
        spec: centre_on("harmonic and percussive separation", 1, 768, 1),
        knobs: Hpss::new(STEREO, window(), hop(), HpssConfig::default()).expect("a separation"),
        // A soft mask reads no margin: the row below does.
        writes: [("margin", ANOTHER_ROW)],
        unread: [("margin", "A soft mask shares each frequency by the power and reads no margin.")],
    }
    row! {
        node: Hpss<F>,
        spec: centre_on("harmonic and percussive separation, binary", 1, 768, 1),
        knobs: {
            let binary = HpssConfig { rule: MaskRule::Binary(Margin::NONE), ..HpssConfig::default() };
            Hpss::new(STEREO, window(), hop(), binary).expect("a separation")
        },
        // A binary mask reads no power: the row above does.
        writes: [("power", ANOTHER_ROW), ("margin", 4.0)],
        unread: [("power", "A binary mask gives each frequency to one side by the margin and reads no power.")],
    }
    // The window and the stream's lead: 2 * 256 / 64 frames of lookahead, 2, and 16 of rounding.
    row! {
        node: PitchShifter<F>,
        spec: centre("pitch shifter", 1, 282),
        knobs: {
            let mix = tutti_units::Mix::new(1.0).expect("a mix");
            PitchShifter::new(STEREO, window(), hop(), Semitones::new(0.0), mix)
                .expect("a geometry")
        },
        // Without a shift the mix has one sound to choose between: the row below writes it.
        writes: [("mix", ANOTHER_ROW)],
    }
    row! {
        node: PitchShifter<F>,
        spec: no_impulse("pitch shifter, shifting", 1, 282, "a shifted impulse is not centred at the latency; the row above measures it"),
        knobs: {
            let mix = tutti_units::Mix::new(1.0).expect("a mix");
            PitchShifter::new(STEREO, window(), hop(), Semitones::new(7.0), mix)
                .expect("a geometry")
        },
    }
}

#[test]
fn modulation() {
    row! {
        node: EnvelopeFollower<F>,
        spec: onset("envelope follower", 1, 0),
        knobs: EnvelopeFollower::new(STEREO, Seconds::new(0.001), Seconds::new(0.05)),
    }
    row! {
        node: Lfo<F>,
        spec: no_impulse("lfo", 0, 0, "a generator").never_rests("it sounds on its own"),
        knobs: Lfo::new(ModWave::Sine, Hz::new(5.0)),
    }
    row! {
        node: Automation<F>,
        spec: no_impulse("automation", 0, 0, "a generator").never_rests("it follows the song").joins_at(1_003),
        knobs: {
            let point = |at, value| Breakpoint { at: Beat::new(at), value, to_next: Law::Linear };
            let fall = BreakpointCurve::try_from(vec![point(0.0, 0.5), point(2.0, 0.0)])
                .expect("points in order");
            Automation::new(Publisher::new(Song::Lines.transport()), fall)
        },
    }
    row! {
        node: Envelope<F>,
        // Its two signals are the gate and the trigger.
        spec: no_impulse("envelope", 2, 0, "its input is a gate, and its output rises over the attack"),
        knobs: Envelope::new(Seconds::new(0.005), Seconds::new(0.005), unit(0.5), Seconds::new(0.005)),
        // Noise of half scale opens no gate.
        with: |instance: tutti_graph_contract::Instance<_>| instance.with_sound(0, Source::Constant(1.0)),
    }
    row! {
        node: Metronome<F>,
        spec: no_impulse("metronome", 0, 0, "a generator").never_rests("it follows the song").joins_at(1_003),
        knobs: Metronome::new(Publisher::new(Song::Lines.transport())),
    }
    row! {
        node: Clip<F>,
        spec: no_impulse("clip", 0, 0, "a generator").leaves_out(Check::Release, "its final call sends no event").leaves_out(Check::FirstCall, "it fades in where it joins its sound"),
        make: clip_node(ClipSound::from(ClipAudio::Float(clip_take::<F>())), |config| config),
    }
    #[cfg(feature = "fft")]
    row! {
        node: Clip<F>,
        spec: no_impulse("clip, pitch kept", 0, 0, "a generator").leaves_out(Check::Release, "its final call sends no event").leaves_out(Check::FirstCall, "it fades in where it joins its sound"),
        make: clip_node(ClipSound::from(ClipAudio::Float(clip_take::<F>())), |config| {
            config.with_pitch(ClipPitch::Kept(VocoderSettings::new()))
        }),
    }
    row! {
        node: Loaded<F>,
        spec: no_impulse("streamed clip", 0, 0, "a generator").leaves_out(Check::Release, "its final call sends no event").leaves_out(Check::FirstCall, "it fades in where it joins its sound"),
        make: Loaded::new(clip_node(streamed_take::<F>(), |config| config)),
    }
    #[cfg(feature = "fft")]
    row! {
        node: Loaded<F>,
        spec: no_impulse("streamed clip, pitch kept", 0, 0, "a generator").leaves_out(Check::Release, "its final call sends no event").leaves_out(Check::FirstCall, "it fades in where it joins its sound"),
        make: Loaded::new(clip_node(streamed_take::<F>(), |config| {
            config.with_pitch(ClipPitch::Kept(VocoderSettings::new()))
        })),
    }
    row! {
        node: Player<F>,
        spec: onset("player", 3, 0).leaves_out(Check::Release, "its final call sends no event").leaves_out(Check::FirstCall, "one added after its trigger has not been started"),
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
        // One trigger pulse starts it; noise on its release would end it at once.
        with: |instance: tutti_graph_contract::Instance<_>| {
            instance
                .with_sound(0, Source::Impulse(0))
                .with_sound(1, Source::Silence)
                .with_sound(2, Source::Silence)
        },
    }
}

/// A thousand stereo frames of 0.25.
fn clip_take<F: crate::row::Width>() -> Arc<AudioBuf<F>> {
    let samples = vec![<F as tutti_buffers::Float>::from_f32(0.25); 2_000];
    Arc::new(AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
    ))
}

/// The take read from a source, which is shorter than one page.
fn streamed_take<F: crate::row::Width>() -> ClipSound<F> {
    let take = clip_take::<F>();
    ClipSound::streamed(move || {
        Ok::<_, std::convert::Infallible>(MemorySource::new(Arc::clone(&take)))
    })
    .expect("a source")
}

fn clip_node<F: crate::row::Width>(
    sound: ClipSound<F>,
    set_up: fn(ClipConfig) -> ClipConfig,
) -> Clip<F> {
    let transport = Publisher::new(Song::Lines.transport());
    let config = ClipConfig::new(Beat::new(0.01));
    Clip::new(&transport, sound, set_up(config))
        .expect("a clip")
        .0
}

/// A streamed clip that has read its pages by the time it is prepared: an entry has no graph to
/// run its work.
struct Loaded<F: crate::row::Width> {
    clip: Clip<F>,
    work: Option<Box<dyn BackgroundWork>>,
}

impl<F: crate::row::Width> Loaded<F> {
    fn new(clip: Clip<F>) -> Self {
        Self { clip, work: None }
    }
}

impl<F: crate::row::Width> Node<F> for Loaded<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let prepared = self.clip.prepare(cx)?;
        let mut work = Node::<F>::take_work(&mut self.clip).expect("a streamed clip has work");
        let (notifiers, _) = Notifiers::new();
        let notifier = notifiers.notifier().0;
        let mut at = WorkContext::new(Frame::ZERO, &notifier);
        loop {
            work.step(&mut at).expect("a step");
            if !matches!(work.due(&mut at), Due::Now { .. }) {
                break;
            }
        }
        self.work = Some(work);
        Ok(prepared)
    }
}

#[test]
fn oscillators() {
    row! {
        node: Chaos<F>,
        // The logistic map at 3.9 takes a step a sample and has a Lyapunov exponent of 0.49, so
        // the widths, a rounding of 6e-8 apart at the first step, are under 4e-5 apart for 12
        // steps and unrelated by the 40th.
        spec: no_impulse("chaos", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins").within(1e-4).over(12),
        knobs: {
            let system = ChaosSystem::logistic(LogisticRate::new(3.9).expect("a rate"));
            Chaos::new(system, Amplitude::new(0.5).expect("an amplitude")).expect("a system")
        },
    }
    row! {
        node: Oscillator<F>,
        spec: no_impulse("minblep oscillator", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: {
            let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).expect("a table"));
            Oscillator::with_min_blep(MinBlepWave::Saw, table, Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude"))
        },
    }
    row! {
        node: SyncedOscillator<F>,
        spec: no_impulse("minblep synced oscillator", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: {
            let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).expect("a table"));
            SyncedOscillator::with_min_blep(MinBlepWave::Saw, table, Hz::new(440.0), Hz::new(990.0), Amplitude::new(0.5).expect("an amplitude"))
        },
    }
    row! {
        node: Noise<F>,
        spec: no_impulse("noise", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its random stream begins where it joins"),
        knobs: Noise::new(NoiseColour::White, 1, Amplitude::new(0.5).expect("an amplitude")),
    }
    row! {
        node: Oscillator<F>,
        spec: no_impulse("oscillator", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: Oscillator::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude")),
    }
    row! {
        node: PulseOscillator<F>,
        spec: no_impulse("pulse oscillator", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: PulseOscillator::new(Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude"), unit(0.5)),
    }
    row! {
        node: SyncedOscillator<F>,
        spec: no_impulse("synced oscillator", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: SyncedOscillator::new(OscillatorWave::Saw, Hz::new(440.0), Hz::new(990.0), Amplitude::new(0.5).expect("an amplitude")),
    }
    row! {
        node: WavetableOscillator<F>,
        spec: no_impulse("wavetable oscillator", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: {
            let cycle: Vec<F> = (0..64)
                .map(|i| F::from_design((core::f64::consts::TAU * f64::from(i) / 64.0).sin()))
                .collect();
            // A second waveform, so that the position is heard.
            let square: Vec<F> = (0..64).map(|i| F::from_design(if i < 32 { 0.5 } else { -0.5 })).collect();
            let table = Arc::new(Wavetable::new(&[&cycle, &square]).expect("a table"));
            WavetableOscillator::new(table, Hz::new(440.0), Amplitude::new(0.5).expect("an amplitude"), Normalized::MIN)
        },
    }
}

#[test]
fn resonators() {
    row! {
        node: FormantFilter<F>,
        spec: onset("formant filter", 1, 0),
        // Another vowel to move toward, half way there, so that each of the two knobs is heard.
        knobs: set(FormantFilter::new(STEREO, Voice::Alto, Vowel::A), |c| {
            c.toward.store(Vowel::I);
            c.mix.store(tutti_units::Mix::new(0.5).expect("a mix"));
        }),
    }
    row! {
        node: ModalResonator<F>,
        spec: no_impulse("modal resonator", 1, 0, "a mode answers as a sine, which is 0 on its first frame"),
        knobs: {
            let mode = Mode::new(Hz::new(440.0), Seconds::new(0.5), Gain::new(0.05));
            ModalResonator::new(STEREO, Modes::try_from([mode].as_slice()).expect("a mode"))
        },
    }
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
    // The modulator also moves itself, so that the feedback is heard.
    let count = OperatorCount::new(2).expect("two");
    let [first, second] = [0, 1].map(|at| Operator::new(at).expect("an operator"));
    let routes =
        [(first, first), (first, second)].map(|(modulator, target)| Route { modulator, target });
    let algorithm = Algorithm::try_from((count, &routes[..], &[second][..])).expect("an algorithm");
    FmPatch::new(algorithm).with_operators(&[ratio(1.0), ratio(5.0)])
}

#[test]
fn synthesis() {
    row! {
        node: Additive<F>,
        spec: no_impulse("additive", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: Additive::new(partials(), Hz::new(440.0)),
    }
    // The down half of the X2 oversampler, 32.5 frames, rounded up.
    row! {
        node: Fm<F>,
        spec: no_impulse("fm, X2", 0, 33, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        // An index to begin with, so that the modulator's feedback is heard.
        knobs: set(Fm::new(two_operators(), Hz::new(440.0)), |c| c.index.store(tutti_units::ModulationIndex::new(1.0).expect("an index"))),
    }
    row! {
        node: Fof<F>,
        spec: no_impulse("fof", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: Fof::new(MaxGrains::new(8).expect("8"), Hz::new(480.0), Hz::new(3_000.0)),
    }
    row! {
        node: Grains<F>,
        spec: no_impulse("grains", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its random stream begins where it joins"),
        knobs: Grains::new(STEREO, recording(), MaxGrains::new(8).expect("8"), 11, Hz::new(480.0), Seconds::new(0.005)),
    }
    row! {
        node: Vosim<F>,
        spec: no_impulse("vosim", 0, 0, "a generator").never_rests("it sounds on its own").leaves_out(Check::FirstCall, "its phase begins where it joins"),
        knobs: Vosim::new(PulseCount::new(3).expect("3"), Hz::new(480.0), Hz::new(4_800.0)),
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
        spec: no_impulse("inlet", 0, 0, "it has no input").never_rests("it cannot know when the application sends again").leaves_out(Check::FirstCall, "it drains what the application sends, from whichever call comes first"),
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
        spec: no_impulse("following inlet", 0, 0, "it has no input").never_rests("it cannot know when the application sends again").leaves_out(Check::FirstCall, "it drains what the application sends, from whichever call comes first")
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
        spec: no_impulse("event inlet", 0, 0, "it has no input").never_rests("it cannot know when the application sends again").leaves_out(Check::FirstCall, "it drains what the application sends, from whichever call comes first"),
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
        spec: no_impulse("feedback return", 0, 0, "it has no input")
            .silent_alone("it gives what a send in the same graph wrote: tutti-nodes-feedback's graph tests drive the pair"),
        make: feedback(STEREO, Samples::new(8_192)).expect("a delay").1,
    }
}

#[test]
fn taps_and_the_feedback_send() {
    row! {
        node: AudioTap<F>,
        spec: no_impulse("audio tap", 1, 0, "a sink").never_rests("a sink never reports idle").within(EPSILON).read_over(2_400, 768),
        make: AudioTap::new(STEREO, Samples::new(40)).0,
        sink: audio_tap,
    }
    row! {
        node: EventTap<F>,
        spec: no_impulse("event tap", 0, 0, "a sink").never_rests("a sink never reports idle").within(0.0).read_over(2_400, 768),
        make: EventTap::new(64).0,
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        sink: event_tap,
    }
    // The loop's delay is the point of the pair, not a latency.
    row! {
        node: FeedbackSend<F>,
        // Its readings are what the return of its pair plays, and the losses of the two.
        spec: no_impulse("feedback send", 1, 0, "a sink").never_rests("a sink never reports idle").within(EPSILON).read_over(2_400, 768),
        make: feedback(STEREO, Samples::new(8_192)).expect("a delay").0,
        sink: feedback_send,
    }
}

#[test]
fn level_and_stereo_meters() {
    row! {
        node: LevelMeter<F>,
        spec: no_impulse("level meter", 1, 0, "a sink").never_rests("a meter reads all along").within(1e-3),
        knobs: LevelMeter::new(STEREO, Level::Rms),
        sink: level_meter,
    }
    row! {
        node: StereoMeter<F>,
        spec: no_impulse("stereo meter", 1, 0, "a sink").never_rests("a meter reads all along").within(1e-3),
        knobs: StereoMeter::new(),
        sink: stereo_meter,
    }
    row! {
        node: TruePeakMeter<F>,
        spec: no_impulse("true peak meter", 1, 0, "a sink").never_rests("a meter reads all along").within(1e-3),
        knobs: TruePeakMeter::new(STEREO),
        sink: true_peak_meter,
    }
}

#[test]
fn loudness_meters() {
    row! {
        node: LoudnessMeter<F>,
        // 1.2 s in tenths of a second, so the momentary loudness has a value and the integrated
        // loudness is written at a whole second.
        spec: no_impulse("loudness meter", 1, 0, "a sink").never_rests("a meter reads all along")
            .within(1e-3)
            .read_over(57_600, 4_800),
        knobs: LoudnessMeter::new(STEREO).expect("a layout"),
        sink: loudness_meter,
    }
}

#[test]
fn midi_to_cv() {
    row! {
        node: NoteToCv,
        spec: no_impulse("note to cv", 0, 0, "events in"),
        make: NoteToCv::legato(note_number(69)),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
    }
    row! {
        node: PolyToCv,
        spec: no_impulse("poly to cv", 0, 0, "events in"),
        make: PolyToCv::new(NonZeroUsize::new(2).expect("2"), note_number(69)).expect("at most 16"),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase_pressed()),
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
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase_twice()),
    }
}

#[test]
fn instruments() {
    row! {
        node: Instrument<SynthVoice, MelodicPatch>,
        spec: no_impulse("instrument", 0, 0, "events in").quiet_at_join(),
        knobs: {
            let rules = VoiceConfig::poly(NonZeroUsize::new(8).expect("8"));
            Instrument::new(rules, MelodicPatch, SynthVoice::new().0)
        },
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, instrument_phrase()),
        release: Release::Nothing("its event output carries replies and no note"),
    }
    row! {
        node: Instrument<SoundFontVoice, SoundFontPatch>,
        spec: no_impulse("SoundFont instrument", 0, 0, "events in").quiet_at_join(),
        knobs: {
            let rules = VoiceConfig::poly(NonZeroUsize::new(8).expect("8"));
            soundfont_instrument(
                    SoundFontConfig {
                        voices: rules,
                        ..SoundFontConfig::default()
                    },
                    soundfont(),
                )
        },
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, instrument_phrase()),
        release: Release::Nothing("its event output carries replies and no note"),
    }
    row! {
        node: SfzNode<F>,
        spec: no_impulse("SFZ instrument", 0, 0, "events in"),
        knobs: SfzNode::new(sine_sfz(), SfzConfig::default()),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, instrument_phrase()),
    }
}

/// [`phrase`] with a Bulk Tuning Dump Request to all devices every 700 frames, so that an
/// instrument's event output gives replies in the frames a check plays.
fn instrument_phrase() -> Vec<Timed<Ump>> {
    let request = sysex7::Message::try_from(&[0xF0, 0x7E, 0x7F, 0x08, 0x00, 0x00, 0xF7][..])
        .expect("a System Exclusive message");
    // General MIDI 2's Global Parameter Control, for the outputs that give what it sets: the
    // reverb's time, and the chorus's rate, depth, feedback and send to the reverb.
    let settings = [(1, 1), (2, 1), (2, 2), (2, 3), (2, 4)].map(|(slot, parameter)| {
        [
            0xF0, 0x7F, 0x7F, 0x04, 0x05, 1, 1, 1, 1, slot, parameter, 100, 0xF7,
        ]
    });
    let settings = settings
        .each_ref()
        .map(|bytes| sysex7::Message::try_from(&bytes[..]).expect("a System Exclusive message"));
    let mut events = phrase();
    events.extend((0..24).flat_map(|k| {
        // The chorus send, which a channel starts with at 0.
        let chorus = timed(
            k * 700 + 3,
            midi2_ump(first_address(), control_change(93, u32::MAX)),
        );
        core::iter::once(&request)
            .chain(&settings)
            .flat_map(move |message| message.packets(Group::MIN))
            .map(move |packet| timed(k * 700 + 9, packet))
            .chain([chorus])
            .collect::<Vec<_>>()
    }));
    events.sort_by_key(|event| event.offset);
    events
}

/// An instrument of one generator, a sine, which asks for no file.
fn sine_sfz<F: tutti_buffers::Float>() -> std::sync::Arc<LoadedSfz<F>> {
    let text =
        b"<region> sample=*sine ampeg_release=0.1 effect1=50 effect2=50 effect3=50 effect4=50";
    let sfz = tutti_sfz_file::parse(text, &mut NoIncludes, &Limits::default()).expect("parses");
    LoadSfz::new(sfz, NoFiles).run().expect("an instrument")
}

struct NoFiles;

impl tutti_sfz::SampleSource for NoFiles {
    type Reader<'a> = std::io::Empty;
    type Error = std::io::Error;

    fn open(&self, _: &tutti_sfz_file::Text) -> Result<Self::Reader<'_>, Self::Error> {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

/// The testing crate's sound bank, one preset on one sample, looped.
fn soundfont() -> std::sync::Arc<tutti_soundfont::Bank> {
    let mut file = tutti_soundfont_file_testing::Bank::default();
    // sampleModes 1: the sample loops.
    let looped = tutti_soundfont_file_testing::amount(54, 1);
    file.instruments[0].zones[0].generators.insert(0, looped);
    // The default bank's sample peaks under a five hundredth of full scale.
    let loud = (1..=48_i16).map(|k| k * 600).chain([0; 46]);
    file.smpl = Some(loud.flat_map(i16::to_le_bytes).collect());
    let bank = BankLoader::new(file.bytes()).run();
    Arc::new(bank.expect("a sound bank"))
}

/// `notes` from the start of the song, under `transport`.
fn midi_clip(transport: impl Into<TransportSource>, notes: ClipTimeline) -> MidiClip {
    let config = MidiClipConfig::new(Beat::ZERO);
    MidiClip::new(transport, notes, config).expect("a clip").0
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
    // The writer outlives the node: a dropped one ends its notes.
    std::mem::forget(writer);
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
        // Steps short enough that a held pair of keys plays past its first octave.
        knobs: Arpeggiator::free(Hz::new(1_000.0), 7),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| {
            let (node, controls) = Arpeggiator::free(Hz::new(200.0), 7);
            controls.gate.store(unit(1.0));
            Box::new(node)
        }, keys),
    }
    row! {
        node: tutti_nodes_midi::ChannelMap,
        spec: no_impulse("channel map", 0, 0, "events in"),
        knobs: tutti_nodes_midi::ChannelMap::new(Routes::identity()),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(tutti_nodes_midi::ChannelMap::new(Routes::identity()).0), keys),
    }
    row! {
        node: MidiDelay,
        spec: no_impulse("midi delay", 0, 0, "events in"),
        knobs: MidiDelay::free(Seconds::new(0.002)),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(MidiDelay::free(Seconds::new(0.002)).0), keys),
    }
    row! {
        node: MidiFilter,
        spec: no_impulse("midi filter", 0, 0, "events in"),
        knobs: MidiFilter::new(Pass::default()),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(MidiFilter::new(Pass::default()).0), keys),
    }
    row! {
        node: NoteRepeat,
        spec: no_impulse("note repeat", 0, 0, "events in"),
        knobs: NoteRepeat::free(Hz::new(200.0)),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| {
            let (node, controls) = NoteRepeat::free(Hz::new(200.0));
            controls.gate.store(unit(1.0));
            Box::new(node)
        }, keys),
    }
    row! {
        node: ToMidi1,
        spec: no_impulse("to midi 1", 0, 0, "events in"),
        knobs: ToMidi1::new(Translation::Default),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(ToMidi1::new(Translation::Default).0), keys),
    }
    row! {
        node: ToMidi2,
        spec: no_impulse("to midi 2", 0, 0, "events in"),
        knobs: ToMidi2::new(Seconds::new(0.004)),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(ToMidi2::new(Seconds::new(0.004)).0), keys),
    }
    row! {
        node: Transpose,
        spec: no_impulse("transpose", 0, 0, "events in"),
        knobs: Transpose::new(Semis::new(3.0)),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(Transpose::new(Semis::new(3.0)).0), keys),
    }
    row! {
        node: VelocityCurve,
        spec: no_impulse("velocity curve", 0, 0, "events in"),
        knobs: VelocityCurve::new(VelocityLaw::default()),
        with: |i: tutti_graph_contract::Instance<F>| i.with_events(0, phrase()),
        release: Release::Notes(|| Box::new(VelocityCurve::new(VelocityLaw::default()).0), keys),
    }
    row! {
        node: MidiClip,
        spec: no_impulse("midi clip", 0, 0, "a generator of events").never_rests("it follows the song").leaves_out(Check::FirstCall, "on joining it sends the controller value of the running song"),
        make: midi_clip(Publisher::new(Song::Lines.transport()), clip()),
        release: Release::Notes(|| {
            let transport = Publisher::new(Song::Lines.transport());
            Box::new(midi_clip(&transport, long_notes()))
        }, Vec::new),
    }
    row! {
        node: ClockOut,
        spec: no_impulse("clock out", 0, 0, "a generator of events").never_rests("it follows the song").leaves_out(Check::FirstCall, "on joining it says where the song is"),
        knobs: ClockOut::new(Publisher::new(Song::Lines.transport())),
        release: Release::Stop(|| Box::new(ClockOut::new(Publisher::new(Song::Lines.transport())).0)),
    }
    row! {
        node: MtcOut,
        spec: no_impulse("mtc out", 0, 0, "a generator of events").never_rests("it follows the song").leaves_out(Check::FirstCall, "on joining it says where the song is"),
        knobs: MtcOut::new(Publisher::new(Song::Lines.transport()), time_code()),
        release: Release::Nak(|| {
            Box::new(MtcOut::new(Publisher::new(Song::Lines.transport()), time_code()).0)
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

/// [`phrase`] with each of its two notes pushed harder once it is down, for the outputs that give a
/// note's own pressure.
fn phrase_pressed() -> Vec<Timed<Ump>> {
    let mut events = phrase();
    events.extend((0..24).flat_map(|k| {
        [60, 64].map(|key| {
            let pressure = tutti_ump::midi2::ChannelVoice::PolyPressure {
                note: note_number(key),
                value: tutti_ump::midi2::ControlValue::new(u32::MAX),
            };
            timed(k * 700 + 170, midi2_ump(first_address(), pressure))
        })
    }));
    events.sort_by_key(|event| event.offset);
    events
}

/// [`phrase`], and again a second later, after a node added late has joined.
fn phrase_twice() -> Vec<Timed<Ump>> {
    let later = phrase()
        .into_iter()
        .map(|event| timed(event.offset.get() as u64 + 48_700, event.value));
    phrase().into_iter().chain(later).collect()
}
