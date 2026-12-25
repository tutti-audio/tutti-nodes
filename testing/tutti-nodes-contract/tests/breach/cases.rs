//! Every node of the repository that reports idle, one test for each family.

use crate::rig::{Case, Made, Signal, assert_honest, case, plain, render, stopped};
use core::num::NonZeroUsize;
use std::borrow::Cow;
use std::sync::Arc;
use tutti_buffers::{
    AmbisonicFormat, AmbisonicOrder, ChannelCount, ChannelIndex, ChannelMap, Planes, SoundSystem,
};
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_nonlinear::{Curve, Waveshape};
use tutti_dsp_recursive_design::{CutAlignment, CutDesign, FilterType, Order};
use tutti_dsp_reverb::{MaxDecay, Tap, VelvetDensity, VelvetLength};
use tutti_dsp_spatial::{DistanceDesign, SpeakerLayout};
use tutti_dsp_time_varying_delay::SweepRange;
use tutti_nodes_contract::midi::{
    control_change, first_address, midi2_ump, note_number, note_off, note_on, pitch_bend, timed,
};
use tutti_nodes_contract::song::{self, Song};
use tutti_nodes_convolution::{
    Convolver, ImpulseResponse, MatrixConvolver, MatrixImpulseResponse, Partitioning, Swap,
};
use tutti_nodes_cv::{ControllersToCv, NoteToCv, PolyToCv, Signal as CvSignal};
use tutti_nodes_delay::{FeedbackDelay, Phaser, Publisher, SweptDelay, SyncedSweep, Vibrato};
use tutti_nodes_distortion::{
    BitCrusher, DiodeClipper, Hysteresis, OversamplingFactor, Quantizer, TubeStage, Waveshaper,
};
use tutti_nodes_dynamics::{
    Brickwall, Compressor, Detection, DynamicEq, DynamicMode, EnvelopeFilter, Expander,
    FilterResponse, Gate, Key, KeyFilterKind, Leveller, Limiter, Lookahead, Multiband,
    TransientShaper, TransientTimes, UpwardCompressor, UpwardExpander,
};
use tutti_nodes_filter::{
    BandShape, Bell, Comb, CombForm, Crossover, Cut, DcBlocker, DiodeLadder, DiodeSaturation,
    EqBand, GraphicBands, GraphicEq, Ladder, LadderSaturation, LadderType, Response, SallenKey,
    SallenKeyMode, SallenKeySaturation, Slew, Svf, Tilt,
};
use tutti_nodes_gain::{Crossfade, Fade, FadeLaw, Gain as GainNode, Mix, Vca};
use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
use tutti_nodes_metronome::Metronome;
use tutti_nodes_modulation::{
    Automation, Breakpoint, BreakpointCurve, Envelope, EnvelopeFollower, Law,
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
use tutti_nodes_reverb::ConvolutionReverb;
use tutti_nodes_reverb::{Decorrelator, EarlyReflections, Fdn, Freeverb, Plate, Spring};
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzConfig, SfzNode};
use tutti_nodes_soundfont::{LoadBank, soundfont_instrument};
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
use tutti_sfz_file::{Limits, NoIncludes};
#[cfg(feature = "fft")]
use tutti_units::Semitones;
use tutti_units::{
    Amplitude, ArcDegrees, Azimuth, Beat, BeatDuration, Bipolar, Db, Direction, Drive, Elevation,
    Feedback, Gain, Hz, Metres, Normalized, Pan, Phase, Q, Resonance, SampleRate, SampleSpan,
    Samples, Seconds, StereoWidth,
};
use tutti_voice_allocation::VoiceConfig;

const NOISE: Signal = Signal::Noise(0.5);

/// A node of one signal input.
fn one(name: &'static str, make: impl Fn() -> Made + 'static) -> Case {
    case(name, &[NOISE], make)
}

/// A node of a signal and a key.
fn keyed(name: &'static str, make: impl Fn() -> Made + 'static) -> Case {
    case(name, &[NOISE, NOISE], make)
}

fn stereo() -> ChannelMap {
    ChannelMap::STEREO
}

fn response(taps: &[f32]) -> ImpulseResponse<f32> {
    ImpulseResponse::new(
        &Planes::mono(taps),
        SampleRate::HZ_48000,
        Partitioning::default(),
    )
    .expect("a response")
}

#[test]
fn convolvers() {
    assert_honest(vec![
        one("convolver", || {
            plain(
                Convolver::<f32>::new(stereo(), response(&[1.0, 0.5, 0.25]), Swap::default())
                    .expect("a convolver")
                    .0,
            )
        }),
        one("matrix convolver", || {
            let taps = [1.0f32, 0.0, 0.0, 0.3, 0.0, 0.3, 1.0, 0.0];
            let response = MatrixImpulseResponse::<f32>::new(
                ChannelCount::STEREO,
                ChannelCount::STEREO,
                &Planes::new(&taps, ChannelCount::clamped(4)).expect("planes"),
                SampleRate::HZ_48000,
                Partitioning::default(),
            )
            .expect("a response");
            plain(
                MatrixConvolver::new(stereo(), stereo(), response, Swap::default())
                    .expect("a convolver")
                    .0,
            )
        }),
    ]);
}

#[test]
fn delays() {
    assert_honest(vec![
        one("feedback delay", || {
            let longest = DelayTime::new(Seconds::new(0.1)).expect("a delay");
            let half = Feedback::new(0.5).expect("a feedback");
            plain(FeedbackDelay::<f32>::new(stereo(), longest, Seconds::new(0.01), half).0)
        }),
        one("phaser", || {
            let stages = NonZeroUsize::new(4).expect("four");
            plain(Phaser::<f32>::new(stereo(), stages, SweepRange::DEFAULT).0)
        }),
        one("chorus", || plain(SweptDelay::<f32>::chorus(stereo()).0)),
        one("synced phaser", || {
            let stages = NonZeroUsize::new(4).expect("four");
            let song = Publisher::new(Song::Lines.transport());
            let beat = BeatDuration::new(0.125);
            plain(Phaser::<f32>::synced(stereo(), stages, SweepRange::DEFAULT, &song, beat).0)
        }),
        one("synced swept delay", || {
            let longest = DelayTime::new(Seconds::new(0.05)).expect("a delay");
            let spread = Phase::new(0.25).expect("a phase");
            let song = Publisher::new(Song::Lines.transport());
            let beat = BeatDuration::new(0.125);
            let sweep = SyncedSweep::CHORUS;
            plain(SweptDelay::<f32>::synced(stereo(), longest, sweep, spread, &song, beat).0)
        }),
        one("synced vibrato", || {
            let song = Publisher::new(Song::Lines.transport());
            let (centre, swing) = (Seconds::new(0.002), tutti_units::Cents::new(50.0));
            let beat = BeatDuration::new(0.125);
            plain(Vibrato::<f32>::synced(stereo(), centre, swing, &song, beat).0)
        }),
        one("flanger", || plain(SweptDelay::<f32>::flanger(stereo()).0)),
        one("vibrato", || {
            let (centre, rate) = (Seconds::new(0.002), Hz::new(5.0));
            let swing = tutti_units::Cents::new(50.0);
            plain(Vibrato::<f32>::new(stereo(), centre, swing, rate).0)
        }),
    ]);
}

#[test]
fn distortions() {
    let over = Some(OversamplingFactor::X4);
    let mut cases = vec![
        one("bit crusher", || plain(BitCrusher::<f32>::new(stereo()).0)),
        one("bit crusher with a hold", || {
            let (node, controls) = BitCrusher::<f32>::new(stereo());
            controls
                .hold
                .store(tutti_units::HoldFactor::new(100.0).expect("a hold"));
            plain(node)
        }),
        one("quantizer", || {
            plain(Quantizer::<f32>::new(stereo(), None, 0).0)
        }),
    ];
    for factor in [None, over] {
        cases.push(one("diode clipper", move || {
            plain(DiodeClipper::<f32>::new(stereo(), factor).0)
        }));
        cases.push(one("tube stage", move || {
            plain(TubeStage::<f32>::new(stereo(), factor).0)
        }));
        cases.push(one("waveshaper", move || {
            plain(Waveshaper::<f32>::new(stereo(), Waveshape::new(Curve::Tanh), factor).0)
        }));
    }
    assert_honest(cases);
}

/// A hysteresis stage keeps the magnetization it was left at for ever, so its tail has no end and it
/// is called on every block.
#[test]
fn a_hysteresis_stage_is_never_skipped() {
    let stage = one("hysteresis", || {
        plain(Hysteresis::<f32>::new(stereo(), Default::default(), None).0)
    });
    let rendered = render(&stage, false, Some(48_000));
    assert_eq!((rendered.skipped, rendered.breaches), (0, 0));
}

#[test]
fn dynamics() {
    let mut cases = vec![
        one("brickwall", || plain(Brickwall::<f32>::new(stereo()).0)),
        one("envelope filter", || {
            plain(EnvelopeFilter::<f32>::new(stereo(), FilterResponse::BandPass).0)
        }),
        one("leveller", || plain(Leveller::<f32>::new(stereo()).0)),
        one("limiter", || {
            let detection = Detection::SamplePeak;
            plain(Limiter::<f32>::new(stereo(), Lookahead::DEFAULT, detection).0)
        }),
        one("multiband", || {
            plain(Multiband::<f32>::new(stereo(), &[Hz::new(200.0), Hz::new(2_000.0)]).0)
        }),
        one("transient shaper", || {
            plain(TransientShaper::<f32>::new(stereo(), TransientTimes::default()).0)
        }),
    ];
    for key in [Key::Own, Key::SideChain] {
        let make = |name, make: fn(Key) -> Made| {
            let signals: &[Signal] = if key == Key::Own {
                &[NOISE]
            } else {
                &[NOISE, NOISE]
            };
            case(name, signals, move || make(key))
        };
        cases.push(make("compressor", |key| {
            plain(Compressor::<f32>::new(stereo(), key).0)
        }));
        cases.push(make("dynamic eq", |key| {
            plain(DynamicEq::<f32>::new(stereo(), key, DynamicMode::Downward).0)
        }));
        cases.push(make("gate", |key| plain(Gate::<f32>::new(stereo(), key).0)));
        cases.push(make("expander", |key| {
            plain(Expander::<f32>::new(stereo(), key).0)
        }));
        cases.push(make("upward compressor", |key| {
            plain(UpwardCompressor::<f32>::new(stereo(), key).0)
        }));
        cases.push(make("upward expander", |key| {
            plain(UpwardExpander::<f32>::new(stereo(), key).0)
        }));
    }
    cases.push(keyed("compressor with a filtered key", || {
        let (node, _) = Compressor::<f32>::new(stereo(), Key::SideChain);
        plain(node.with_key_filter(KeyFilterKind::HighPass).0)
    }));
    cases.push(one("gate with a filtered key", || {
        let (node, _) = Gate::<f32>::new(stereo(), Key::Own);
        plain(node.with_key_filter(KeyFilterKind::BandPass).0)
    }));
    assert_honest(cases);
}

#[test]
fn envelopes() {
    assert_honest(vec![case("envelope", &[Signal::Level(1.0)], || {
        let stage = Seconds::new(0.005);
        let sustain = Normalized::new(0.5).expect("a level");
        plain(Envelope::<f32>::new(stage, stage, sustain, stage).0)
    })]);
}

#[test]
fn filters() {
    let cutoff = Hz::new(800.0);
    let resonance = Resonance::new(0.5).expect("a resonance");
    assert_honest(vec![
        one("slew", || {
            let (rise, fall) = (Seconds::new(0.001), Seconds::new(0.002));
            plain(Slew::<f32>::new(stereo(), rise, fall).0)
        }),
        one("bell", || {
            plain(Bell::<f32>::new(stereo(), Hz::new(1_000.0), Q::BUTTERWORTH, Db::new(6.0)).0)
        }),
        one("comb", || {
            let delay = NonZeroUsize::new(480).expect("a delay");
            let gain = Bipolar::new(0.5).expect("a gain");
            plain(Comb::<f32>::new(stereo(), CombForm::Feedback, delay, gain).0)
        }),
        one("crossover", || {
            let splits = [Hz::new(300.0), Hz::new(3_000.0)];
            plain(
                Crossover::<f32>::new(stereo(), &splits)
                    .expect("two splits")
                    .0,
            )
        }),
        one("cut", || {
            let order = Order::new(4).expect("an order");
            let design = CutDesign::new(FilterType::LowPass, CutAlignment::Butterworth(order))
                .expect("a design");
            plain(Cut::<f32>::new(stereo(), design, Hz::new(2_000.0)).0)
        }),
        one("dc blocker", || {
            plain(DcBlocker::<f32>::new(stereo(), Hz::new(20.0)).0)
        }),
        one("diode ladder", move || {
            let saturation = DiodeSaturation::Tanh;
            plain(DiodeLadder::<f32>::new(stereo(), saturation, cutoff, resonance, Drive::UNITY).0)
        }),
        one("eq band", || {
            let (centre, gain) = (Hz::new(1_000.0), Db::new(6.0));
            plain(EqBand::<f32>::new(stereo(), BandShape::Peak, centre, Q::BUTTERWORTH, gain).0)
        }),
        one("graphic eq", || {
            plain(GraphicEq::<f32>::new(stereo(), GraphicBands::Octave).0)
        }),
        one("ladder", move || {
            let (kind, saturation) = (LadderType::LP24, LadderSaturation::PerStage);
            plain(Ladder::<f32>::new(stereo(), kind, saturation, cutoff, resonance, Drive::UNITY).0)
        }),
        one("sallen key", move || {
            let (mode, saturation) = (SallenKeyMode::BandPass, SallenKeySaturation::Linear);
            plain(
                SallenKey::<f32>::new(stereo(), mode, saturation, cutoff, resonance, Drive::UNITY)
                    .0,
            )
        }),
        one("svf", move || {
            plain(Svf::<f32>::new(stereo(), Response::LowPass, cutoff, Q::BUTTERWORTH).0)
        }),
        one("tilt", || {
            plain(Tilt::<f32>::new(stereo(), Hz::new(1_000.0), Db::new(6.0)).0)
        }),
    ]);
}

#[test]
fn gains() {
    assert_honest(vec![
        keyed("crossfade", || {
            let middle = Normalized::new(0.5).expect("a position");
            plain(Crossfade::<f32>::new(stereo(), FadeLaw::EqualPower, middle).0)
        }),
        one("fade", || {
            let (node, controls) = Fade::<f32>::new(stereo(), Samples::new(480), Normalized::MIN);
            controls.level.store(Normalized::MAX);
            plain(node)
        }),
        one("gain", || {
            plain(GainNode::<f32>::new(stereo(), Db::new(-6.0)).0)
        }),
        keyed("mix", || {
            plain(Mix::<f32>::new(stereo(), &[Gain::UNITY, Gain::new(0.5)]).0)
        }),
        case("vca", &[NOISE, Signal::Level(0.5)], || {
            plain(Vca::<f32>::new(stereo()))
        }),
    ]);
}

#[test]
fn modulators() {
    let half = Bipolar::new(0.5).expect("a depth");
    assert_honest(vec![
        one("auto pan", move || {
            plain(AutoPan::<f32>::new(LfoWave::Sine, Hz::new(5.0), half).0)
        }),
        one("ring modulator", || {
            plain(RingModulator::<f32>::new(stereo(), Hz::new(200.0)).0)
        }),
        one("frequency shifter", || {
            plain(FrequencyShifter::<f32>::new(stereo(), Hz::new(200.0)).0)
        }),
        one("tremolo", move || {
            plain(Tremolo::<f32>::new(stereo(), LfoWave::Sine, Hz::new(5.0), half).0)
        }),
        one("synced auto-pan", move || {
            let song = Publisher::new(Song::Lines.transport());
            let beat = BeatDuration::new(0.125);
            plain(AutoPan::<f32>::synced(LfoWave::Sine, &song, beat, half).0)
        }),
        one("synced tremolo", move || {
            let song = Publisher::new(Song::Lines.transport());
            let beat = BeatDuration::new(0.125);
            plain(Tremolo::<f32>::synced(stereo(), LfoWave::Sine, &song, beat, half).0)
        }),
    ]);
}

#[test]
fn metronomes() {
    assert_honest(vec![case("metronome", &[], || {
        let song = Publisher::new(Song::Lines.transport());
        let (node, _) = Metronome::<f32>::new(&song);
        stopped(node, move || song.publish(song::stopped_on(2.25)))
    })]);
}

#[test]
fn modulation() {
    assert_honest(vec![
        one("envelope follower", || {
            let (attack, release) = (Seconds::new(0.001), Seconds::new(0.05));
            plain(EnvelopeFollower::<f32>::new(stereo(), attack, release).0)
        }),
        case("automation", &[], || {
            // 0.5 at beat 0 and 0 from beat 2 on, so the song stopped on 2.25 reads 0.
            let point = |at, value| Breakpoint {
                at: Beat::new(at),
                value,
                to_next: Law::Linear,
            };
            let fall = BreakpointCurve::try_from(vec![point(0.0, 0.5), point(2.0, 0.0)])
                .expect("points in order");
            let song = Publisher::new(Song::Lines.transport());
            let (node, _) = Automation::<f32>::new(&song, fall);
            stopped(node, move || song.publish(song::stopped_on(2.25)))
        }),
    ]);
}

#[test]
fn oscillators() {
    let half = Amplitude::new(0.5).expect("an amplitude");
    let off = Amplitude::new(0.0).expect("an amplitude");
    let pitch = Hz::new(440.0);
    assert_honest(vec![
        case("chaos", &[], move || {
            let system = ChaosSystem::logistic(LogisticRate::new(3.9).expect("a rate"));
            let (node, controls, _) = Chaos::<f32>::new(system, half).expect("a system");
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("minblep", &[], move || {
            let table =
                Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).expect("a table"));
            let (node, controls) =
                MinBlepOscillator::<f32>::new(MinBlepWave::Saw, table, pitch, half);
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("noise", &[], move || {
            let (node, controls) = Noise::<f32>::new(NoiseColour::White, 1, half);
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("oscillator", &[], move || {
            let (node, controls) = Oscillator::<f32>::new(OscillatorWave::Sine, pitch, half);
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("pulse", &[], move || {
            let (node, controls) = PulseOscillator::<f32>::new(pitch, half, Normalized::MIN);
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("synced", &[], move || {
            let (node, controls) =
                SyncedOscillator::<f32>::new(OscillatorWave::Saw, pitch, Hz::new(990.0), half);
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("minblep synced", &[], move || {
            let table =
                Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN).expect("a table"));
            let (node, controls) =
                MinBlepSynced::<f32>::new(MinBlepWave::Saw, table, pitch, Hz::new(990.0), half);
            stopped(node, move || controls.amplitude.store(off))
        }),
        case("wavetable", &[], move || {
            let cycle: Vec<f32> = (0..64)
                .map(|i| (core::f32::consts::TAU * i as f32 / 64.0).sin())
                .collect();
            let table = Arc::new(Wavetable::new(&[&cycle]).expect("a table"));
            let (node, controls) = WavetableOscillator::new(table, pitch, half, Normalized::MIN);
            stopped(node, move || controls.amplitude.store(off))
        }),
    ]);
}

#[test]
fn resonators() {
    let decay = Seconds::new(0.5);
    let pitch = Hz::new(220.0);
    assert_honest(vec![
        case("piano note", &[Signal::Level(2.0)], move || {
            let lowest = LowestPitch::DEFAULT;
            let highest = HighestPitch::new(Hz::new(1_000.0)).expect("a pitch");
            plain(PianoNote::<f32>::new(pitch, lowest, highest, StringCount::Three).0)
        }),
        case("bowed string", &[Signal::Level(0.2)], move || {
            let lowest = LowestPitch::DEFAULT;
            let highest = HighestPitch::new(Hz::new(6_000.0)).expect("a pitch");
            plain(BowedString::<f32>::new(pitch, lowest, highest).0)
        }),
        case("brass instrument", &[Signal::Level(0.6)], move || {
            let highest = HighestPitch::new(Hz::new(1_200.0)).expect("a pitch");
            plain(Brass::<f32>::new(pitch, LowestPitch::DEFAULT, highest).0)
        }),
        case("double reed", &[Signal::Level(0.6)], move || {
            let highest = HighestPitch::new(Hz::new(2_000.0)).expect("a pitch");
            plain(DoubleReed::<f32>::new(pitch, LowestPitch::DEFAULT, highest).0)
        }),
        case("clarinet", &[Signal::Level(0.6)], move || {
            plain(Clarinet::<f32>::new(pitch).0)
        }),
        case("flute", &[Signal::Level(0.6)], move || {
            plain(Flute::<f32>::new(pitch).0)
        }),
        one("formant filter", || {
            plain(FormantFilter::<f32>::new(stereo(), Voice::Alto, Vowel::A).0)
        }),
        one("modal resonator", move || {
            let mode = Mode::new(Hz::new(440.0), decay, Gain::UNITY);
            let modes = Modes::try_from([mode].as_slice()).expect("a mode");
            plain(ModalResonator::<f32>::new(stereo(), modes).0)
        }),
        one("pick comb", move || {
            let position = Normalized::new(0.2).expect("a position");
            plain(PickComb::<f32>::new(position, pitch).0)
        }),
        one("plucked string", move || {
            plain(PluckedString::<f32>::new(pitch, decay).0)
        }),
        one("waveguide string", move || {
            plain(WaveguideString::<f32>::new(pitch, decay).0)
        }),
    ]);
}

#[test]
fn reverbs() {
    assert_honest(vec![
        one("decorrelator", || {
            let (density, length) = (VelvetDensity::DEFAULT, VelvetLength::DEFAULT);
            plain(Decorrelator::<f32>::new(stereo(), density, length, 1))
        }),
        one("early reflections", || {
            let tap = Tap {
                delay: SampleSpan::new(480.0).expect("a delay"),
                gain: Gain::new(0.5),
                channel: ChannelIndex::new(0).expect("a channel"),
            };
            plain(EarlyReflections::<f32>::new(stereo(), &[tap]).expect("a tap"))
        }),
        one("fdn", || {
            plain(Fdn::<f32>::new(stereo(), 8, MaxDecay::DEFAULT).0)
        }),
        one("freeverb", || plain(Freeverb::<f32>::new(stereo()).0)),
        one("plate", || {
            plain(Plate::<f32>::new(stereo(), MaxDecay::DEFAULT).0)
        }),
        one("spring", || {
            plain(Spring::<f32>::new(stereo(), Default::default()).0)
        }),
    ]);
}

#[cfg(feature = "fft")]
#[test]
fn convolution_reverb() {
    assert_honest(vec![one("convolution reverb", || {
        let room = response(&[0.0, 0.6, 0.0, 0.3]);
        let (node, controls, _) =
            ConvolutionReverb::<f32, _>::new(stereo(), room, Swap::default()).expect("a reverb");
        controls.pre_delay.store(Seconds::new(0.02));
        controls.dry.store(Db::new(0.0));
        plain(node)
    })]);
}

#[cfg(feature = "fft")]
#[test]
fn spectral() {
    // A window of 256 keeps the latency under the frames the signals sound for.
    assert_honest(vec![one("pitch shifter", || {
        let window = WindowLength::new(Samples::new(256)).expect("a window");
        let hop = HopSize::new(Samples::new(64)).expect("a hop");
        let shift = Semitones::new(7.0);
        let (node, _) = PitchShifter::<f32>::new(
            stereo(),
            window,
            hop,
            shift,
            tutti_units::Mix::new(0.5).expect("a mix"),
        )
        .expect("a geometry");
        plain(node)
    })]);
    assert_honest(vec![one("denoiser", || {
        let window = WindowLength::new(Samples::new(256)).expect("a window");
        let hop = HopSize::new(Samples::new(64)).expect("a hop");
        let (node, _, _) = Denoiser::new(
            stereo(),
            window,
            hop,
            SpectralSubtraction::default(),
            NoiseProfile::<f32>::silent(ColumnCount::<Bin>::new(129)),
        )
        .expect("a denoiser");
        plain(node)
    })]);
    assert_honest(vec![one("separation", || {
        // A latency of 768: the window and 8 hops of the median's lookahead.
        let window = WindowLength::new(Samples::new(256)).expect("a window");
        let hop = HopSize::new(Samples::new(64)).expect("a hop");
        let (node, _) =
            Hpss::<f32>::new(stereo(), window, hop, HpssConfig::default()).expect("a separation");
        plain(node)
    })]);
    assert_honest(vec![case(
        "vocoder",
        &[Signal::Noise(0.5), Signal::Noise(0.5)],
        || {
            let window = WindowLength::new(Samples::new(256)).expect("a window");
            let hop = HopSize::new(Samples::new(64)).expect("a hop");
            let lifter = Lifter::new(30).expect("a lifter");
            let (node, _) =
                CrossSynthesizer::<f32>::new(stereo(), window, hop, lifter).expect("a vocoder");
            plain(node)
        },
    )]);
}

/// The direction at `azimuth` degrees on the horizon.
fn at(azimuth: f32) -> Direction {
    Direction::new(Azimuth::new(azimuth.into()), Elevation::default())
}

/// The four speakers of a square.
fn square() -> SpeakerLayout {
    SpeakerLayout::new(&[at(45.0), at(135.0), at(-135.0), at(-45.0)]).expect("a layout")
}

#[test]
fn spatial() {
    let format = AmbisonicFormat::ambix(AmbisonicOrder::new(1).expect("an order"));
    assert_honest(vec![
        one("ambisonic decoder", move || {
            let speakers = ChannelMap::default_for(4.into());
            plain(
                AmbisonicDecoder::<f32>::new(format, &square(), speakers, Decoding::Allrad)
                    .expect("a decoder"),
            )
        }),
        one("ambisonic encoder", move || {
            plain(
                AmbisonicEncoder::<f32>::new(format, at(30.0))
                    .expect("an encoder")
                    .0,
            )
        }),
        one("ambisonic rotator", move || {
            let (node, _) = AmbisonicRotator::<f32>::new(format, at(30.0), ArcDegrees::new(0.0))
                .expect("a rotator");
            plain(node)
        }),
        one("distance", || {
            let design = DistanceDesign::new(Metres::new(50.0).expect("a distance"));
            let here = Metres::new(10.0).expect("a distance");
            plain(Distance::<f32>::new(ChannelMap::MONO, design, here).0)
        }),
        one("fold", || {
            let surround = ChannelMap::from(SoundSystem::Surround51);
            plain(Fold::<f32>::new(&surround, &stereo()).expect("a fold"))
        }),
        one("mid side", || {
            plain(MidSide::<f32>::new(Conversion::Encode))
        }),
        one("panner", || {
            plain(Panner::<f32>::new(PanLaw::Sine, Pan::default()).0)
        }),
        one("polarity", || {
            let right = ChannelIndex::new(1).expect("a channel");
            plain(Polarity::<f32>::new(stereo(), [right]).expect("in range"))
        }),
        one("vbap", || {
            let speakers = ChannelMap::default_for(4.into());
            plain(
                Vbap::<f32>::new(square(), speakers, at(10.0))
                    .expect("four speakers")
                    .0,
            )
        }),
        one("width", || plain(Width::<f32>::new(StereoWidth::MONO).0)),
    ]);
}

#[cfg(feature = "fft")]
#[test]
fn binaural() {
    assert_honest(vec![one("hrtf", || {
        let loud = [1.0f32, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.25];
        let measurements = [30.0, -30.0].map(|azimuth| HrtfMeasurement {
            direction: at(azimuth),
            left: &loud,
            right: &loud,
        });
        let rate = SampleRate::HZ_48000;
        let set = HrtfSet::<f32>::new(&measurements, rate, rate, Samples::new(8)).expect("a set");
        plain(Hrtf::new(Arc::new(set), at(10.0)).0)
    })]);
}

#[test]
fn midi_to_cv() {
    let message = |frame, message| timed(frame, midi2_ump(first_address(), message));
    let pressure = |value| {
        tutti_ump::midi2::ChannelVoice::ChannelPressure(tutti_ump::midi2::ControlValue::new(value))
    };
    assert_honest(vec![
        Case {
            // Idle only until its first note: the velocity of the last note stays at the output.
            name: "note to cv",
            make: Box::new(|| plain(NoteToCv::legato(note_number(69)))),
            signals: Vec::new(),
            events: vec![
                message(20_000, note_on(81, u16::MAX)),
                message(22_000, note_off(81)),
            ],
        },
        Case {
            // Idle only until its first note, as a note to cv is.
            name: "poly to cv",
            make: Box::new(|| {
                let two = NonZeroUsize::new(2).expect("2");
                plain(PolyToCv::new(two, note_number(69)).expect("at most 16"))
            }),
            signals: Vec::new(),
            events: vec![
                message(20_000, note_on(81, u16::MAX)),
                message(22_000, note_off(81)),
            ],
        },
        Case {
            name: "controllers to cv",
            make: Box::new(|| {
                let brightness =
                    tutti_ump::midi1::control_change::ControllerNumber::new(74).expect("74");
                plain(
                    ControllersToCv::new([
                        CvSignal::Controller(brightness),
                        CvSignal::PitchBend,
                        CvSignal::ChannelPressure,
                    ])
                    .expect("signals"),
                )
            }),
            signals: Vec::new(),
            events: vec![
                message(10, control_change(74, u32::MAX)),
                message(20, pitch_bend(u32::MAX)),
                message(30, pressure(u32::MAX)),
                message(1_000, control_change(74, 0)),
                message(2_000, pitch_bend(0x8000_0000)),
                message(3_000, pressure(0)),
            ],
        },
    ]);
}

#[test]
fn instruments() {
    let message = |frame, message| timed(frame, midi2_ump(first_address(), message));
    assert_honest(vec![
        Case {
            // Idle until its first note and again once the release has ended.
            name: "instrument",
            make: Box::new(|| {
                let rules = VoiceConfig::poly(NonZeroUsize::new(8).expect("8"));
                plain(Instrument::new(rules, MelodicPatch, SynthVoice::new().0).0)
            }),
            signals: Vec::new(),
            events: vec![
                message(10, note_on(69, u16::MAX)),
                message(2_000, note_off(69)),
                message(40_000, note_on(81, u16::MAX)),
                message(41_000, note_off(81)),
            ],
        },
        Case {
            // Idle until its first note and again once the release has ended.
            name: "SoundFont instrument",
            make: Box::new(|| {
                let rules = VoiceConfig::poly(NonZeroUsize::new(8).expect("8"));
                plain(soundfont_instrument(rules, soundfont()).0)
            }),
            signals: Vec::new(),
            events: vec![
                message(10, note_on(69, u16::MAX)),
                message(2_000, note_off(69)),
                message(40_000, note_on(81, u16::MAX)),
                message(41_000, note_off(81)),
            ],
        },
        Case {
            // Idle until its first note and again once the release has ended.
            name: "SFZ instrument",
            make: Box::new(|| plain(SfzNode::new(sine_sfz(), SfzConfig::default()).0)),
            signals: Vec::new(),
            events: vec![
                message(10, note_on(69, u16::MAX)),
                message(2_000, note_off(69)),
                message(40_000, note_on(81, u16::MAX)),
                message(41_000, note_off(81)),
            ],
        },
    ]);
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
