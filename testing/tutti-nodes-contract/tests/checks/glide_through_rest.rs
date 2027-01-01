//! A knob written just before a node rests, while its glide is under way: sound that comes back
//! soon hears the glide where a node that never rested has it.

use std::num::NonZeroUsize;
use std::ops::RangeInclusive;
use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{Curve, Waveshape};
use tutti_dsp_recursive_design::{CutAlignment, CutDesign, FilterType, Order};
use tutti_dsp_spatial::DistanceDesign;
use tutti_dsp_time_varying_delay::SweepRange;
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{render_honouring_idle, rendered_every_block};
use tutti_nodes_delay::{FeedbackDelay, Phaser, SweptDelay, Vibrato};
use tutti_nodes_distortion::{DiodeClipper, TubeDrive, TubeStage, Waveshaper};
use tutti_nodes_filter::Response;
use tutti_nodes_filter::{Comb, CombForm, Cut, Svf};
use tutti_nodes_modulator::FrequencyShifter;
use tutti_nodes_resonator::{FormantFilter, ModalResonator, Mode, Modes, Voice, Vowel};
use tutti_nodes_reverb::{Fdn, MaxDecay, Plate};
use tutti_nodes_spatial::Distance;
use tutti_units::{Bipolar, Cents, Drive, Feedback, Gain, Hz, Metres, Mix, Normalized, Q, Seconds};

/// The blocks of sound before the silence.
const LOUD: usize = 4;

/// The blocks of sound after it.
const AFTER: usize = 24;

/// How far the two may be apart: what is left under the floor of a tail, with room to spare.
const APART: f64 = 1e-4;

/// Stands for silence in the node that never rests: it is not marked silent, and is 600 dB down.
const AWAKE: Source = Source::Constant(1e-30);

/// Blocks of `block` frames: sound, `silent` blocks of `quiet`, then sound.
fn script(block: usize, silent: usize, after: usize, quiet: Source) -> Vec<InputBlock> {
    script_of(LOUD, block, silent, after, quiet)
}

/// [`script`], with `loud` blocks of sound before the silence.
fn script_of(
    loud: usize,
    block: usize,
    silent: usize,
    after: usize,
    quiet: Source,
) -> Vec<InputBlock> {
    let sound = InputBlock::new(block, Source::Noise(0.5), Source::Silence);
    let mut blocks = vec![sound; loud];
    blocks.extend(vec![InputBlock::new(block, quiet, Source::Silence); silent]);
    blocks.extend(vec![sound; after]);
    blocks
}

/// One input of signal, the ones after it of control.
fn signal_and_controls(node: impl Node<f64> + 'static) -> Shape {
    let mut probe: Box<dyn Node<f64>> = Box::new(node);
    let inputs = NodeRig::<f64>::prepare(&mut probe, RenderConfig::default())
        .expect("the node prepares")
        .declaration()
        .audio_inputs()
        .len();
    Shape::new(1, inputs - 1)
}

/// Writes the knob before each of the last silent blocks before the node rests, brings the sound
/// back one and two blocks later, and compares with the node that never rests.
fn glides_on<N, W>(block: usize, longest: usize, make: impl FnMut() -> (N, W))
where
    N: Node<f64> + 'static,
    W: FnOnce() + 'static,
{
    glides_on_written(LOUD, block, longest, 1..=6, SoundBack::AfterTheWrite, make);
}

/// What the one or two blocks before the sound comes back are counted from.
#[derive(Clone, Copy)]
enum SoundBack {
    /// The write: the sound is back while a node that has not rested yet is still gliding.
    AfterTheWrite,
    /// The block a node with no write is first skipped at.
    AfterTheRest,
}

/// [`glides_on`], after `loud` blocks of sound and with the knob written each of `blocks_before`
/// blocks before the node rests.
fn glides_on_written<N, W>(
    loud: usize,
    block: usize,
    longest: usize,
    blocks_before: RangeInclusive<usize>,
    back: SoundBack,
    mut make: impl FnMut() -> (N, W),
) where
    N: Node<f64> + 'static,
    W: FnOnce() + 'static,
{
    let shape = signal_and_controls(make().0);
    let config = RenderConfig::default();
    let blocks = script_of(loud, block, longest, 0, Source::Silence);
    let skipped =
        render_honouring_idle::<f64>(Instance::new(make().0), shape, config, &blocks).skipped;
    assert!(skipped > 0, "the node does not rest in {longest} blocks");
    // The node is skipped from this silent block on.
    let rest = longest - skipped;
    assert!(
        *blocks_before.start() <= rest,
        "the node rests after {rest} blocks, before any write"
    );
    for before in blocks_before.take_while(|&before| before <= rest) {
        for gap in [1, 2] {
            let write = rest - before;
            let silent = gap
                + match back {
                    SoundBack::AfterTheWrite => write,
                    SoundBack::AfterTheRest => rest,
                };
            let mut play = |quiet| {
                let (node, store) = make();
                let instance =
                    Instance::new(node).with_tweak_at(((loud + write) * block) as u64, store);
                let blocks = script_of(loud, block, silent, AFTER, quiet);
                render_honouring_idle::<f64>(instance, shape, config, &blocks).blocks
            };
            let (rested, awake) = (play(Source::Silence), play(AWAKE));
            for (n, (rested, awake)) in rested.iter().zip(&awake).enumerate().skip(loud + silent) {
                for (frame, (x, y)) in rested.iter().zip(awake).enumerate() {
                    assert!(
                        (x - y).abs() <= APART,
                        "written {before} blocks before the rest, sound back {gap} later: block \
                         {n}, sample {frame}: {x} against {y} in the node that never rested"
                    );
                }
            }
        }
    }
}

/// Writes the knob `offset` blocks from the block a node with no write is first skipped at, brings
/// the sound back one block after the written node is skipped too, and compares with the same node
/// called on every block. A write can put the rest off, so the sound of [`glides_on`] can be back
/// before the written node has rested.
fn glides_after_its_own_rest<N, W>(
    block: usize,
    longest: usize,
    offset: isize,
    mut make: impl FnMut() -> (N, W),
) where
    N: Node<f64> + 'static,
    W: FnOnce() + 'static,
{
    let config = RenderConfig::default();
    let shape = signal_and_controls(make().0);
    let silence = script(block, longest, 0, Source::Silence);
    let skipped =
        render_honouring_idle::<f64>(Instance::new(make().0), shape, config, &silence).skipped;
    assert!(skipped > 0, "the node does not rest in {longest} blocks");
    let rest = longest - skipped;
    let write = rest
        .checked_add_signed(offset)
        .expect("a write in the silence");
    let mut tweaked = || {
        let (node, store) = make();
        Instance::new(node).with_tweak_at(((LOUD + write) * block) as u64, store)
    };
    let skipped = render_honouring_idle::<f64>(tweaked(), shape, config, &silence).skipped;
    let again = longest - (skipped - write.saturating_sub(rest));
    let silent = again.max(write) + 1;
    let blocks = script(block, silent, AFTER, Source::Silence);
    let awake = rendered_every_block::<f64>(tweaked(), shape, config, &blocks);
    let rested = render_honouring_idle::<f64>(tweaked(), shape, config, &blocks).blocks;
    for (n, (rested, awake)) in rested.iter().zip(&awake).enumerate().skip(LOUD + silent) {
        for (frame, (x, y)) in rested.iter().zip(awake).enumerate() {
            assert!(
                (x - y).abs() <= APART,
                "written {offset} blocks from the rest: block {n}, sample {frame}: {x} against \
                 {y} in the node that was called on every block"
            );
        }
    }
}

#[test]
fn a_flanger_centre_written_well_before_a_rest_it_puts_off_goes_on_gliding() {
    glides_after_its_own_rest(4, 6_000, -16, || {
        let (node, controls) = SweptDelay::flanger(ChannelMap::MONO);
        let half = Seconds::new(controls.centre.load().get() / 2.0);
        (node, move || controls.centre.store(half))
    });
}

#[test]
fn a_distance_written_just_after_the_rest_it_would_have_had_goes_on_gliding() {
    glides_after_its_own_rest(64, 3_000, 1, || {
        let design = DistanceDesign::new(Metres::new(50.0).unwrap());
        let (node, controls) = Distance::new(ChannelMap::MONO, design, Metres::new(10.0).unwrap());
        (node, move || {
            controls.distance.store(Metres::new(5.0).unwrap())
        })
    });
}

#[test]
fn a_delay_time_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 1_000, || {
        let (node, controls) = FeedbackDelay::new(
            ChannelMap::MONO,
            DelayTime::new(Seconds::new(0.1)).unwrap(),
            Seconds::new(0.01),
            Feedback::new(0.2).unwrap(),
        )
        .unwrap();
        (node, move || controls.time.store(Seconds::new(0.002)))
    });
}

#[test]
fn a_chorus_centre_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 1_000, || {
        let (node, controls) = SweptDelay::chorus(ChannelMap::MONO);
        (node, move || controls.centre.store(Seconds::new(0.002)))
    });
}

#[test]
fn a_vibrato_centre_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 1_000, || {
        let (node, controls) = Vibrato::new(
            ChannelMap::MONO,
            Seconds::new(0.02),
            Cents::new(50.0),
            Hz::new(5.0),
        );
        (node, move || controls.centre.store(Seconds::new(0.004)))
    });
}

#[test]
fn a_cut_cutoff_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 4_000, || {
        let design = CutDesign::new(
            FilterType::LowPass,
            CutAlignment::Butterworth(Order::new(4).unwrap()),
        )
        .unwrap();
        let (node, controls) = Cut::new(ChannelMap::MONO, design, Hz::new(8_000.0));
        (node, move || controls.cutoff.store(Hz::new(200.0)))
    });
}

#[test]
fn a_svf_cutoff_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 4_000, || {
        let (node, controls) = Svf::new(
            ChannelMap::MONO,
            Response::LowPass,
            Hz::new(8_000.0),
            Q::BUTTERWORTH,
        );
        (node, move || controls.cutoff.store(Hz::new(200.0)))
    });
}

#[test]
fn a_comb_gain_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 4_000, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedforward,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.9).unwrap(),
        );
        (node, move || {
            controls.gain.store(Bipolar::new(-0.9).unwrap())
        })
    });
}

#[test]
fn a_resonator_frequency_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 8_000, || {
        let mode = Mode::new(Hz::new(2_000.0), Seconds::new(0.01), Gain::new(1.0));
        let (node, controls) = ModalResonator::new(
            ChannelMap::MONO,
            Modes::try_from([mode].as_slice()).unwrap(),
        );
        (node, move || controls.frequency.store(Hz::new(300.0)))
    });
}

#[test]
fn a_waveshaper_drive_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 1_000, || {
        let (node, controls) = Waveshaper::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
        (node, move || controls.drive.store(Drive::new(10.0)))
    });
}

#[test]
fn a_feedback_comb_gain_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 4_000, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedback,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        (node, move || {
            controls.gain.store(Bipolar::new(-0.5).unwrap())
        })
    });
}

/// A write some frames before the rest, in calls of one frame: the gain is still on its way when
/// the tail is over. The eight frames of sound put the rest between two points of the grid.
#[test]
fn a_feedback_comb_gain_written_some_frames_before_a_rest_goes_on_gliding() {
    glides_on_written(8, 1, 1_000, 4..=19, SoundBack::AfterTheRest, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedback,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        (node, move || {
            controls.gain.store(Bipolar::new(-0.5).unwrap())
        })
    });
}

#[test]
fn a_formant_vowel_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 8_000, || {
        let (node, controls) = FormantFilter::new(ChannelMap::MONO, Voice::Alto, Vowel::A);
        (node, move || controls.vowel.store(Vowel::I))
    });
}

#[test]
fn a_plate_pre_delay_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 4_000, || {
        let (node, controls) = Plate::new(ChannelMap::STEREO, MaxDecay::DEFAULT);
        controls.decay.store(Seconds::new(0.1));
        controls.pre_delay.store(Seconds::new(0.02));
        (node, move || controls.pre_delay.store(Seconds::new(0.002)))
    });
}

#[test]
fn a_frequency_shift_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 8_000, || {
        let (node, controls) = FrequencyShifter::new(ChannelMap::MONO, Hz::new(1_000.0));
        (node, move || controls.shift.store(Hz::new(-1_000.0)))
    });
}

/// A plate that rests soon.
fn short_plate() -> (Plate<f64>, tutti_nodes_reverb::PlateControls) {
    let (node, controls) = Plate::new(ChannelMap::STEREO, MaxDecay::DEFAULT);
    controls.decay.store(Seconds::new(0.1));
    (node, controls)
}

#[test]
fn a_plate_bandwidth_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 4_000, || {
        let (node, controls) = short_plate();
        (node, move || controls.bandwidth.store(Hz::new(300.0)))
    });
}

#[test]
fn a_plate_diffusion_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 4_000, || {
        let (node, controls) = short_plate();
        (node, move || controls.diffusion.store(Mix::DRY))
    });
}

#[test]
fn a_network_size_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 4_000, || {
        let (node, controls) = Fdn::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT);
        for time in [&controls.low, &controls.mid, &controls.high] {
            time.store(Seconds::new(0.25));
        }
        (node, move || controls.size.store(Mix::DRY))
    });
}

fn phaser() -> (Phaser<f64>, tutti_nodes_delay::PhaserControls) {
    let stages = NonZeroUsize::new(4).unwrap();
    Phaser::new(ChannelMap::STEREO, stages, SweepRange::DEFAULT)
}

#[test]
fn a_phaser_depth_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 6_000, || {
        let (node, controls) = phaser();
        (node, move || controls.depth.store(Normalized::MIN))
    });
}

#[test]
fn a_phaser_feedback_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 6_000, || {
        let (node, controls) = phaser();
        (node, move || {
            controls.feedback.store(Feedback::new(0.0).unwrap())
        })
    });
}

#[test]
fn a_flanger_centre_written_before_a_rest_goes_on_gliding() {
    glides_on(64, 3_000, || {
        let (node, controls) = SweptDelay::flanger(ChannelMap::MONO);
        (node, move || controls.centre.store(Seconds::new(0.004)))
    });
}

#[test]
fn a_distance_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 8_000, || {
        let design = DistanceDesign::new(Metres::new(50.0).unwrap());
        let (node, controls) = Distance::new(ChannelMap::MONO, design, Metres::new(10.0).unwrap());
        (node, move || {
            controls.distance.store(Metres::new(40.0).unwrap())
        })
    });
}

#[cfg(feature = "fft")]
#[test]
fn an_hrtf_direction_written_before_a_rest_goes_on_gliding() {
    use std::sync::Arc;
    use tutti_nodes_spatial::{Hrtf, HrtfMeasurement, HrtfSet};
    use tutti_units::{Azimuth, Direction, Elevation, SampleRate, Samples};

    let at = |azimuth| Direction {
        azimuth: Azimuth::new(azimuth),
        elevation: Elevation::new(0.0).unwrap(),
    };
    glides_on(4, 4_000, || {
        let ear = [1.0f32, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.25];
        let other = [0.2f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let measurements = [
            HrtfMeasurement {
                direction: at(30.0),
                left: &ear,
                right: &other,
            },
            HrtfMeasurement {
                direction: at(-30.0),
                left: &other,
                right: &ear,
            },
        ];
        let rate = SampleRate::HZ_48000;
        let set = HrtfSet::new(&measurements, rate, rate, Samples::new(8)).unwrap();
        let (node, controls) = Hrtf::new(Arc::new(set), at(30.0));
        (node, move || controls.azimuth.store(Azimuth::new(-30.0)))
    });
}

#[test]
fn a_diode_clipper_cutoff_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 8_000, || {
        let (node, controls) = DiodeClipper::new(ChannelMap::MONO, None);
        (node, move || controls.cutoff.store(Hz::new(200.0)))
    });
}

#[test]
fn a_tube_drive_written_before_a_rest_goes_on_gliding() {
    glides_on(4, 8_000, || {
        let (node, controls) = TubeStage::new(ChannelMap::MONO, Some(OversamplingFactor::X4));
        (node, move || controls.drive.store(TubeDrive::MAX))
    });
}
