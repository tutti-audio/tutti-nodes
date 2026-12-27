//! One block through each node beside the bare DSP call for the same block: stereo `f32` at 48 kHz,
//! in blocks of 512 and 64 frames. The crate page says what each row is.

use std::hint::black_box;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Planes, PlanesMut};
use tutti_dsp_delay_line::{Delay, DelayControls, DelayLayout, DelaySignals, DelayTime};
use tutti_dsp_dynamics::{
    CompressorCurve, Dynamics, DynamicsControls, DynamicsSignals, Limiter as DspLimiter,
    LimiterControls, LimiterSignals, Lookahead, LoudnessMeter as DspLoudness,
    Multiband as DspMultiband, MultibandControls, MultibandSignals, Peak, TruePeakMeter,
};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, Declaration, Io, Node, OutputFrame, PrepareContext,
    PrepareError, Processor, RenderConfig,
};
use tutti_units::{
    Amplitude, Ballistics, Bipolar, CompressionRatio, Db, Feedback, Frame, Hz, Phase, Q,
    SampleRate, Samples, Seconds, StereoWidth,
};

const RATE: SampleRate = SampleRate::HZ_48000;
const STEREO: ChannelCount = ChannelCount::STEREO;
const SIZES: [usize; 2] = [512, 64];
const LONGEST: usize = 512;

/// `channels` planes of `LONGEST` frames of a signal that moves at every frame.
fn signal(channels: usize) -> Vec<f32> {
    (0..channels * LONGEST)
        .map(|i| 0.5 * (i as f32 * 0.037).sin())
        .collect()
}

/// An offset that moves at every frame, small enough to stay in every control's range.
fn moving() -> Vec<f32> {
    (0..LONGEST)
        .map(|i| 0.05 * (i as f32 * 0.11).sin())
        .collect()
}

/// A prepared node over the rig: its first `signals` audio inputs carry a signal, the others are
/// control inputs, silent or moving.
struct Rigged {
    rig: NodeRig<f32>,
    controls: Vec<AudioInput>,
    frame: u64,
}

impl Rigged {
    fn new(node: &mut impl Node<f32>, signals: usize, driven: bool) -> Self {
        let mut rig = NodeRig::prepare(node, RenderConfig::default()).expect("a node prepares");
        let ports: Vec<_> = rig
            .declaration()
            .audio_inputs()
            .iter()
            .map(|(port, map)| (port, map.channels().count()))
            .collect();
        let mut controls = Vec::new();
        for (at, (port, width)) in ports.into_iter().enumerate() {
            let source = if at < signals {
                signal(width)
            } else {
                moving().repeat(width)
            };
            let mut buffer = rig.audio_input_mut(port);
            for c in 0..width {
                buffer
                    .plane_mut(c)
                    .copy_from_slice(&source[c * LONGEST..][..LONGEST]);
            }
            if at >= signals && !driven {
                controls.push(port);
            }
        }
        Self {
            rig,
            controls,
            frame: 0,
        }
    }

    /// Silences every input, the signal too, and runs until the node reports idle.
    fn warm_up(&mut self) {
        self.controls = self
            .rig
            .declaration()
            .audio_inputs()
            .iter()
            .map(|(port, _)| port)
            .collect();
        for _ in 0..20_000 {
            self.run(LONGEST);
            if self.rig.has_reported_idle() {
                return;
            }
        }
        panic!("the node does not report idle");
    }

    fn run(&mut self, frames: usize) {
        for &port in &self.controls {
            self.rig.silence_audio_input(port);
        }
        let output = OutputFrame::new(Frame::new(self.frame), Alignment::ZERO, Arrival::ZERO);
        // As the renderer runs a node.
        flush_denormals::with_no_denormals(|| self.rig.run(Samples::new(frames), output))
            .expect("the node runs");
        self.frame += frames as u64;
    }
}

/// A node whose processor does nothing, over the ports given: what the rig costs.
struct Null {
    inputs: Vec<ChannelMap>,
    outputs: Vec<ChannelMap>,
}

struct Nothing;

impl Processor<f32> for Nothing {
    fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
}

impl Node<f32> for Null {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        for &map in &self.inputs {
            let _ = ports.audio_input(map);
        }
        for &map in &self.outputs {
            let _ = ports.audio_output(map);
        }
        Ok((ports, Box::new(Nothing)))
    }
}

/// The `dsp` call over a block of `frames` frames of `width` in and out.
struct Bare {
    input: Vec<f32>,
    output: Vec<f32>,
    width: ChannelCount,
}

impl Bare {
    fn new(width: ChannelCount, frames: usize) -> Self {
        let channels = width.count();
        let all = signal(channels);
        let input = (0..channels)
            .flat_map(|c| all[c * LONGEST..][..frames].to_vec())
            .collect();
        Self {
            input,
            output: vec![0.0; channels * frames],
            width,
        }
    }

    fn run(&mut self, process: impl FnOnce(&mut Block<'_, f32>)) {
        let mut block = Block::new(
            Planes::new(black_box(&self.input), self.width).expect("planes"),
            PlanesMut::new(&mut self.output, self.width).expect("planes"),
        )
        .expect("a block");
        process(&mut block);
        black_box(&self.output);
    }
}

/// The rows of `node` for one block length: `rest` and, where `node` has control inputs, `driven`.
fn rows<N: Node<f32>>(
    c: &mut Criterion,
    name: &str,
    frames: usize,
    signals: usize,
    mut node: impl FnMut() -> N,
) {
    let mut group = c.benchmark_group(format!("{name}/{frames}"));
    let mut rest = Rigged::new(&mut node(), signals, false);
    let ports = rest.rig.declaration().audio_inputs().len();
    group.bench_function("rest", |b| b.iter(|| rest.run(frames)));
    if ports > signals {
        let mut driven = Rigged::new(&mut node(), signals, true);
        group.bench_function("driven", |b| b.iter(|| driven.run(frames)));
    }
}

/// A node at rest on silent inputs: `idle_called` where the renderer calls it all the same,
/// `idle_skipped` where it honours the report.
fn idle<N: Node<f32>>(c: &mut Criterion, name: &str, mut node: impl FnMut() -> N) {
    let mut group = c.benchmark_group(format!("{name}/{LONGEST}"));
    for (row, honour) in [("idle_called", false), ("idle_skipped", true)] {
        let mut rigged = Rigged::new(&mut node(), 1, false);
        rigged.warm_up();
        rigged.rig.honour_idle(honour);
        group.bench_function(row, |b| b.iter(|| rigged.run(LONGEST)));
    }
}

fn idle_nodes(c: &mut Criterion) {
    use tutti_nodes_delay::FeedbackDelay;
    use tutti_nodes_dynamics::{Compressor, Key};
    use tutti_nodes_filter::{Response, Svf};
    use tutti_nodes_gain::Gain;
    use tutti_nodes_reverb::Freeverb;
    idle(c, "gain", || Gain::new(ChannelMap::STEREO, Db::new(-6.0)).0);
    idle(c, "svf", || {
        let cutoff = Hz::new(1_000.0);
        Svf::new(
            ChannelMap::STEREO,
            Response::LowPass,
            cutoff,
            Q::BUTTERWORTH,
        )
        .0
    });
    idle(c, "compressor", || {
        Compressor::new(ChannelMap::STEREO, Key::Own).0
    });
    idle(c, "delay", || {
        let longest = DelayTime::new(Seconds::new(1.0)).expect("a time");
        let time = Seconds::new(0.25);
        FeedbackDelay::new(ChannelMap::STEREO, longest, time, Feedback::NEUTRAL)
            .expect("a delay")
            .0
    });
    idle(c, "freeverb", || Freeverb::new(ChannelMap::STEREO).0);
}

/// The bare call's row.
fn bare(
    c: &mut Criterion,
    name: &str,
    frames: usize,
    row: &str,
    mut process: impl FnMut(&mut Block<'_, f32>),
) {
    let mut bare = Bare::new(STEREO, frames);
    c.benchmark_group(format!("{name}/{frames}"))
        .bench_function(row, |b| b.iter(|| bare.run(&mut process)));
}

fn rig(c: &mut Criterion) {
    for frames in SIZES {
        let stereo = ChannelMap::STEREO;
        rows(c, "rig", frames, 1, || Null {
            inputs: vec![stereo],
            outputs: vec![stereo],
        });
        rows(c, "rig_3_controls", frames, 1, || Null {
            inputs: vec![stereo, ChannelMap::MONO, ChannelMap::MONO, ChannelMap::MONO],
            outputs: vec![stereo],
        });
    }
}

fn gains(c: &mut Criterion) {
    use tutti_nodes_gain::{Gain, Mix, Vca};
    for frames in SIZES {
        rows(c, "gain", frames, 1, || {
            Gain::new(ChannelMap::STEREO, Db::new(-6.0)).0
        });
        rows(c, "mix_2", frames, 2, || {
            let half = tutti_units::Gain::new(0.5);
            Mix::new(ChannelMap::STEREO, &[half, half]).0
        });
        rows(c, "vca", frames, 2, || Vca::new(ChannelMap::STEREO));
        let gain = black_box(0.501_187_f32);
        bare(c, "gain", frames, "dsp", |block| {
            let (input, mut output) = block.split();
            for channel in 0..2 {
                for (y, &x) in output
                    .plane_mut(channel)
                    .iter_mut()
                    .zip(input.plane(channel))
                {
                    *y = x * gain;
                }
            }
        });
    }
}

fn filters(c: &mut Criterion) {
    use tutti_dsp_recursive_design::{CutAlignment, CutDesign, FilterType, Order};
    use tutti_dsp_section::{
        ModulatedSvf, ModulatedSvfSignals, Series, SeriesFilter, SvfCoefficients, SvfControls,
    };
    use tutti_nodes_filter::{Cut, Response, Svf};
    let cutoff = Hz::new(1_000.0);
    let design = CutDesign::new(
        FilterType::LowPass,
        CutAlignment::Butterworth(Order::new(4).expect("an order")),
    )
    .expect("a design");
    let (zeros, offsets) = (vec![0.0f32; LONGEST], moving());
    for frames in SIZES {
        rows(c, "svf", frames, 1, || {
            Svf::new(
                ChannelMap::STEREO,
                Response::LowPass,
                cutoff,
                Q::BUTTERWORTH,
            )
            .0
        });
        for (row, at) in [("dsp", &zeros), ("dsp_driven", &offsets)] {
            let controls = SvfControls {
                cutoff,
                q: Q::BUTTERWORTH,
                shape: tutti_dsp_section::SvfShape::LowPass,
            };
            let mut svf = ModulatedSvf::<f32>::new(STEREO, controls, RATE, Samples::new(16));
            bare(c, "svf", frames, row, |block| {
                let signals = ModulatedSvfSignals {
                    cutoff: Modulation {
                        law: Offset::Octaves,
                        frames: &at[..frames],
                    },
                    q: Modulation {
                        law: Offset::Linear,
                        frames: &at[..frames],
                    },
                };
                svf.process(signals, block).expect("a block");
            });
        }
        rows(c, "cut_4", frames, 1, || {
            Cut::new(ChannelMap::STEREO, design, cutoff).0
        });
        let mut series: Series<SvfCoefficients<f32>> = Series::with_capacity(16);
        design
            .design_clamped(cutoff, RATE)
            .to_svf_into(&mut series)
            .expect("room");
        let mut filter = SeriesFilter::new(STEREO, &series, Samples::new(16));
        bare(c, "cut_4", frames, "dsp", |block| {
            filter.process(block).expect("a block");
        });
    }
}

fn dynamics(c: &mut Criterion) {
    use tutti_nodes_dynamics::{Compressor, Detection, Key, Limiter, Multiband};
    let (zeros, offsets) = (vec![0.0f32; LONGEST], moving());
    let lookahead = Lookahead::new(Seconds::new(0.002)).expect("a lookahead");
    let splits = [Hz::new(200.0), Hz::new(2_000.0)];
    for frames in SIZES {
        rows(c, "compressor", frames, 1, || {
            Compressor::new(ChannelMap::STEREO, Key::Own).0
        });
        rows(c, "limiter", frames, 1, || {
            Limiter::new(ChannelMap::STEREO, lookahead, Detection::SamplePeak).0
        });
        rows(c, "multiband_3", frames, 1, || {
            Multiband::new(ChannelMap::STEREO, &splits).0
        });
        for (row, at) in [("dsp", &zeros), ("dsp_driven", &offsets)] {
            let still = Modulation {
                law: Offset::Linear,
                frames: &at[..frames],
            };
            let octaves = Modulation {
                law: Offset::Octaves,
                ..still
            };
            let compressing = DynamicsSignals {
                threshold: still,
                makeup: still,
                attack: octaves,
                release: octaves,
            };
            let curve = CompressorCurve::new(
                Db::new(-18.0),
                Some(CompressionRatio::new(4.0).expect("a ratio")),
                Db::new(0.0),
            )
            .expect("a curve");
            let mut aim = DynamicsControls::new(curve);
            aim.times = Ballistics::clamped(Seconds::new(0.01), Seconds::new(0.1));
            let mut compressor = Dynamics::<f32, _>::new(STEREO, RATE, Samples::new(240), curve);
            compressor.retarget(&aim).expect("controls");
            compressor.jump_to_target();
            bare(c, "compressor", frames, row, |block| {
                let key = block.input();
                compressor
                    .process(compressing, key, block)
                    .expect("a block");
            });
            let mut limiter = DspLimiter::<f32>::new(STEREO, RATE, lookahead);
            limiter
                .retarget(&LimiterControls::DEFAULT)
                .expect("controls");
            let limiting = LimiterSignals {
                threshold: still,
                ceiling: still,
                release: octaves,
            };
            bare(c, "limiter", frames, row, |block| {
                limiter.process(limiting, block).expect("a block");
            });
            let crossover =
                tutti_dsp_recursive_design::CrossoverDesign::new(&splits, RATE).expect("splits");
            let mut multiband =
                DspMultiband::<f32>::new(STEREO, crossover, Samples::new(240), Samples::new(16))
                    .expect("a multiband");
            let mut bands = MultibandControls::new(crossover);
            for band in &mut bands.bands {
                band.compressor = aim;
            }
            multiband.retarget(&bands).expect("controls");
            multiband.jump_to_target();
            let signals = MultibandSignals {
                splits: [octaves; tutti_dsp_recursive_design::MAX_SPLITS],
                bands: [compressing; tutti_dsp_recursive_design::CrossoverDesign::MAX_BANDS],
            };
            bare(c, "multiband_3", frames, row, |block| {
                multiband.process(signals, block).expect("a block");
            });
        }
    }
}

fn delays(c: &mut Criterion) {
    use tutti_dsp_time_varying_delay::{
        ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep,
    };
    use tutti_nodes_delay::{FeedbackDelay, SweptDelay};
    let longest = DelayTime::new(Seconds::new(1.0)).expect("a time");
    let (time, feedback) = (Seconds::new(0.25), Feedback::new(0.4).expect("feedback"));
    let (zeros, offsets) = (vec![0.0f32; LONGEST], moving());
    for frames in SIZES {
        rows(c, "delay", frames, 1, || {
            FeedbackDelay::new(ChannelMap::STEREO, longest, time, feedback)
                .expect("a delay")
                .0
        });
        rows(c, "chorus", frames, 1, || {
            SweptDelay::chorus(ChannelMap::STEREO).0
        });
        for (row, at) in [("dsp", &zeros), ("dsp_driven", &offsets)] {
            let still = Modulation {
                law: Offset::Linear,
                frames: &at[..frames],
            };
            let layout = DelayLayout::new(STEREO, longest).unwrap();
            let mut delay = Delay::<f32>::new(&layout, RATE, Samples::new(16));
            delay.retarget(
                &DelayControls {
                    time,
                    feedback,
                    ..DelayControls::default()
                },
                None,
            );
            delay.jump_to_target();
            let signals = DelaySignals {
                time: still,
                feedback: still,
            };
            bare(c, "delay", frames, row, |block| {
                delay.process(signals, block).expect("a block");
            });
            let layout = ModulatedDelayLayout::new(
                STEREO,
                RATE,
                DelayTime::new(Seconds::new(0.05)).expect("a time"),
                Samples::new(16),
            )
            .with_spread(Phase::new(0.25).expect("a phase"))
            .with_interpolation(tutti_dsp_delay_line::InterpolationMode::CubicHermite);
            let mut chorus = ModulatedDelay::<f32>::new(&layout, &Sweep::CHORUS);
            let signals = ModulatedDelaySignals {
                centre: still,
                depth: still,
                rate: Modulation {
                    law: Offset::Octaves,
                    ..still
                },
                feedback: still,
            };
            bare(c, "chorus", frames, row, |block| {
                chorus.process(signals, block).expect("a block");
            });
        }
    }
}

fn reverbs(c: &mut Criterion) {
    use tutti_nodes_reverb::Freeverb;
    for frames in SIZES {
        rows(c, "freeverb", frames, 1, || {
            Freeverb::new(ChannelMap::STEREO).0
        });
        let mut reverb = tutti_dsp_reverb::Freeverb::<f32>::new(RATE);
        bare(c, "freeverb", frames, "dsp", |block| {
            reverb.process(block).expect("a block");
        });
    }
}

fn distortion(c: &mut Criterion) {
    use tutti_dsp_nonlinear::{Curve, Waveshape, Waveshaper as Dsp};
    use tutti_nodes_distortion::Waveshaper;
    let drives = vec![1.0f32; LONGEST];
    for frames in SIZES {
        for (name, shape) in [
            ("waveshaper_tanh", Waveshape::new(Curve::Tanh)),
            ("waveshaper_hard", Waveshape::new(Curve::HardClip)),
        ] {
            rows(c, name, frames, 1, || {
                Waveshaper::new(ChannelMap::STEREO, shape, None).0
            });
            let mut shaper = Dsp::<f32>::new(STEREO, shape, Samples::new(240));
            bare(c, name, frames, "dsp", |block| {
                shaper
                    .process(Some(&drives[..frames]), block)
                    .expect("a block");
            });
        }
    }
}

fn modulators(c: &mut Criterion) {
    use tutti_dsp_modulator::{Tremolo as Dsp, TremoloControls, TremoloSignals};
    use tutti_dsp_oscillator::LfoWave;
    use tutti_nodes_modulator::Tremolo;
    let (zeros, offsets) = (vec![0.0f32; LONGEST], moving());
    for frames in SIZES {
        rows(c, "tremolo", frames, 1, || {
            let depth = Bipolar::new(0.5).expect("a depth");
            Tremolo::new(ChannelMap::STEREO, LfoWave::Sine, Hz::new(5.0), depth).0
        });
        for (row, at) in [("dsp", &zeros), ("dsp_driven", &offsets)] {
            let mut tremolo = Dsp::new(
                STEREO,
                RATE,
                LfoWave::Sine,
                &TremoloControls::DEFAULT,
                Samples::new(16),
            );
            let signals = TremoloSignals {
                rate: Modulation {
                    law: Offset::Octaves,
                    frames: &at[..frames],
                },
                depth: Modulation {
                    law: Offset::Linear,
                    frames: &at[..frames],
                },
            };
            bare(c, "tremolo", frames, row, |block| {
                tremolo.process(signals, block).expect("a block");
            });
        }
    }
}

fn spatial(c: &mut Criterion) {
    use tutti_nodes_spatial::Width;
    for frames in SIZES {
        let width = StereoWidth::new(1.5).expect("a width");
        rows(c, "width", frames, 1, || Width::new(width).0);
        let mut widening = tutti_dsp_spatial::StereoWidening::<f32>::new(Samples::new(16));
        widening.retarget(width);
        widening.jump_to_target();
        bare(c, "width", frames, "dsp", |block| {
            widening.process(block).expect("a block");
        });
    }
}

fn oscillators(c: &mut Criterion) {
    use tutti_dsp_oscillator::{Oscillator as Dsp, OscillatorStep, OscillatorWave};
    use tutti_nodes_oscillator::Oscillator;
    for frames in SIZES {
        rows(c, "oscillator_saw", frames, 0, || {
            Oscillator::new(OscillatorWave::Saw, Hz::new(440.0), Amplitude::UNITY).0
        });
        let mut oscillator = Dsp::new(OscillatorWave::Saw);
        let step = OscillatorStep::<f32>::new(Hz::new(440.0), RATE);
        let mut out = vec![0.0f32; frames];
        c.benchmark_group(format!("oscillator_saw/{frames}"))
            .bench_function("dsp", |b| {
                b.iter(|| {
                    for sample in &mut out {
                        *sample = oscillator.tick(black_box(step));
                    }
                    black_box(&out);
                });
            });
    }
}

fn synth(c: &mut Criterion) {
    use tutti_dsp_oscillator::{Oscillator, OscillatorStep, OscillatorWave};
    use tutti_dsp_section::{Svf, SvfCoefficients, SvfState};
    use tutti_dsp_synthesis::{Envelope, EnvelopeDesign, EnvelopeStages};
    use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
    use tutti_ump::midi1::channel_voice::NoteNumber;
    use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
    use tutti_ump::{Address, Message, Ump};
    use tutti_voice_allocation::VoiceConfig;

    const VOICES: u8 = 16;
    for frames in SIZES {
        for notes in [0, VOICES] {
            let voices = NonZeroUsize::new(usize::from(VOICES)).expect("voices");
            let (mut node, _controls) =
                Instrument::new(VoiceConfig::poly(voices), MelodicPatch, SynthVoice::new().0);
            let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())
                .expect("the instrument prepares");
            let [input] = rig
                .declaration()
                .event_inputs()
                .indices()
                .expect("one event input");
            let level: Vec<_> = rig
                .declaration()
                .audio_inputs()
                .iter()
                .map(|(port, _)| port)
                .collect();
            let mut frame = 0u64;
            let mut run = |rig: &mut NodeRig<f32>| {
                for &port in &level {
                    rig.silence_audio_input(port);
                }
                let output = OutputFrame::new(Frame::new(frame), Alignment::ZERO, Arrival::ZERO);
                flush_denormals::with_no_denormals(|| rig.run(Samples::new(frames), output))
                    .expect("it runs");
                frame += frames as u64;
            };
            {
                let slots = rig.event_input_mut(input);
                let mut events = slots.events_mut(Samples::new(frames));
                for key in 0..notes {
                    let on = ChannelVoice::NoteOn {
                        note: NoteNumber::new(48 + key).expect("a key"),
                        velocity: Velocity::new(u16::MAX / 2),
                        attribute: Attribute::NoAttributeData,
                    };
                    let address = Address::from(tutti_ump::midi1::MidiChannel::MIN);
                    let ump: Ump = Message::Midi2ChannelVoice(address, on).into();
                    events
                        .push(Timed::new(Samples::ZERO, ump))
                        .expect("room for the notes");
                }
            }
            run(&mut rig);
            rig.event_input_mut(input).clear();
            // Past the attack and the decay.
            for _ in 0..(RATE.get() as usize / frames) {
                run(&mut rig);
            }
            c.benchmark_group(format!("synth_{notes}_notes/{frames}"))
                .bench_function("rest", |b| b.iter(|| run(&mut rig)));
        }
        let stages = EnvelopeStages::new(
            Seconds::new(0.005),
            Seconds::new(0.1),
            tutti_units::Normalized::new(0.8).expect("a level"),
            Seconds::new(0.2),
        );
        let design = EnvelopeDesign::new(&stages, RATE);
        let filter = SvfCoefficients::from(Svf::<f64>::lowpass_clamped(
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            RATE,
        ));
        let mut voices: Vec<_> = (0..VOICES)
            .map(|key| {
                let hz = 440.0 * ((f64::from(48 + key) - 69.0) / 12.0).exp2();
                let mut envelope = Envelope::new(design);
                envelope.start(design);
                (
                    Oscillator::new(OscillatorWave::Saw),
                    OscillatorStep::<f64>::new(Hz::new(hz), RATE),
                    SvfState::<f64>::default(),
                    envelope,
                )
            })
            .collect();
        let (mut mono, mut sum) = (vec![0.0f32; frames], vec![0.0f32; 2 * frames]);
        c.benchmark_group(format!("synth_{VOICES}_notes/{frames}"))
            .bench_function("dsp", |b| {
                b.iter(|| {
                    sum.fill(0.0);
                    for (oscillator, step, state, envelope) in &mut voices {
                        for sample in &mut mono {
                            let raw = oscillator.tick(black_box(*step));
                            let filtered = filter.tick(state, raw);
                            let level = envelope.level().get();
                            envelope.advance(Samples::new(1));
                            *sample = (filtered * level) as f32;
                        }
                        for channel in sum.chunks_mut(frames) {
                            for (y, &x) in channel.iter_mut().zip(&mono) {
                                *y += x * 0.7;
                            }
                        }
                    }
                    black_box(&sum);
                });
            });
    }
}

fn convolution(c: &mut Criterion) {
    use tutti_dsp_fir::{Convolver as Dsp, PartitionedResponse};
    use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, SwapSettings};
    let taps: Vec<f32> = (0..48_000)
        .map(|n| (-(n as f32) / 8_000.0).exp() * if n % 2 == 0 { 0.01 } else { -0.01 })
        .collect();
    let taps = Planes::mono(&taps);
    for frames in SIZES {
        rows(c, "convolver", frames, 1, || {
            let response =
                ImpulseResponse::new(&taps, RATE, Partitioning::default()).expect("a response");
            Convolver::new(ChannelMap::STEREO, response, SwapSettings::default())
                .expect("a convolver")
                .0
        });
        let spectra = Arc::new(
            PartitionedResponse::zero_latency(&taps, RATE, Samples::new(512)).expect("spectra"),
        );
        let mut convolver = Dsp::<f32>::new(STEREO, RATE, &spectra).expect("a convolver");
        bare(c, "convolver", frames, "dsp", |block| {
            convolver.process(&spectra, block).expect("a block");
        });
    }
}

fn meters(c: &mut Criterion) {
    use tutti_dsp_dynamics::{ChannelWeight, ChannelWeights, Detector};
    use tutti_nodes_meter::{Level, LevelMeter, LoudnessMeter, TruePeakMeter as TruePeak};
    let input = signal(2);
    for frames in SIZES {
        rows(c, "level_meter", frames, 1, || {
            LevelMeter::new(ChannelMap::STEREO, Level::Peak).0
        });
        rows(c, "true_peak_meter", frames, 1, || {
            TruePeak::new(ChannelMap::STEREO).0
        });
        rows(c, "loudness_meter", frames, 1, || {
            LoudnessMeter::new(ChannelMap::STEREO).expect("weights").0
        });
        let times = Ballistics::clamped(Seconds::ZERO, tutti_nodes_meter::PEAK_FALL_TIME);
        let mut detectors = [
            Detector::<f32, Peak>::new(times, RATE),
            Detector::<f32, Peak>::new(times, RATE),
        ];
        c.benchmark_group(format!("level_meter/{frames}"))
            .bench_function("dsp", |b| {
                b.iter(|| {
                    for (c, detector) in detectors.iter_mut().enumerate() {
                        let mut highest = 0.0f32;
                        for &x in &black_box(&input)[c * LONGEST..][..frames] {
                            highest = highest.max(detector.step(x));
                        }
                        black_box(highest);
                    }
                });
            });
        let mut peak = TruePeakMeter::<f32>::new(STEREO);
        bare(c, "true_peak_meter", frames, "dsp", |block| {
            peak.process(&block.input()).expect("a block");
        });
        let weights = ChannelWeights::new([ChannelWeight::Unity; 2]).expect("weights");
        let mut loudness = DspLoudness::<f32>::new(RATE, &weights).expect("a meter");
        bare(c, "loudness_meter", frames, "dsp", |block| {
            loudness.process(&block.input()).expect("a block");
        });
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_millis(200))
        .measurement_time(Duration::from_millis(400));
    targets = rig, gains, filters, dynamics, delays, reverbs, distortion, modulators, spatial,
        oscillators, synth, convolution, meters, idle_nodes
}
criterion_main!(benches);
