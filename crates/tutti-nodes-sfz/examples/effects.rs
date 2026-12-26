//! Plays an SFZ instrument through the effects its file asks for: a delay and a reverb.
//!
//! The node makes no effects. This program builds them from [`LoadedSfz::effects`] with nodes of
//! other crates, after the specification's routing graph.
//!
//! The file asks for a delay on `fx1`, whose feedback controller 20 moves, and a reverb on `fx2`.
//! The recording is one frame at full scale, so what comes out shows the volume of each path.
//!
//! Which node stands for each effect, which settings are read, and the reverb being Freeverb
//! whatever `reverb_type` says, are this program's choices. Another may choose otherwise.
//!
//! Run it with `cargo run -p tutti-nodes-sfz --features decode-wav --example effects`.

use std::error::Error;
use std::io::Cursor;

use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_dsp_delay_line::DelayTime;
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_node::{AudioOutput, EventOutput};
use tutti_nodes_cv::{ControllersToCv, Signal};
use tutti_nodes_delay::FeedbackDelay;
use tutti_nodes_gain::Mix;
use tutti_nodes_inlet::EventInlet;
use tutti_nodes_reverb::Freeverb;
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzConfig, SfzNode};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{
    Amount, Effect, EffectKind, EffectParameter, Limits, NoIncludes, Source, Text,
};
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Bipolar, Feedback, Frame, Gain, Mix as Amount01, SampleRate, Samples, Seconds};

const BLOCK: usize = 512;

const TEXT: &str = "
<region> sample=impulse.wav key=60 pan_law=mma amp_veltrack=0 effect1=80 effect2=60
<effect> bus=fx1 type=delay delay_timel=0.01 delay_feedback=0 delay_feedback_oncc20=50
         directtomain=50 fx1tomain=50 fx1tomix=25 fx2tomain=100
<effect> bus=fx2 type=fverb reverb_size=50
";

/// One sample file: a frame at full scale and silence after it, as 32-bit float WAV.
struct Impulse;

impl SampleSource for Impulse {
    type Reader<'a> = Cursor<Vec<u8>>;
    type Error = std::io::Error;

    fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
        let data: Vec<u8> = (0..64)
            .flat_map(|i| if i == 0 { 1.0_f32 } else { 0.0 }.to_le_bytes())
            .collect();
        let rate = 44_100_u32;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16_u32.to_le_bytes());
        file.extend([3, 0, 1, 0]);
        file.extend(rate.to_le_bytes());
        file.extend((rate * 4).to_le_bytes());
        file.extend([4, 0, 32, 0]);
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        Ok(Cursor::new(file))
    }
}

/// The graph being built, and the key of the next node.
struct Builder {
    graph: Graph<f32>,
    next: u64,
}

impl Builder {
    fn key(&mut self) -> NodeKey {
        self.next += 1;
        NodeKey::new(self.next)
    }
}

/// Renders `frames` frames of the instrument with its effects: what the two channels of the
/// output are, with controller 20 at `controller` and key 60 struck at frame 0.
fn render(controller: u8, frames: usize) -> Result<[Vec<f32>; 2], Box<dyn Error>> {
    let sfz = tutti_sfz_file::parse(TEXT.as_bytes(), &mut NoIncludes, &Limits::default())?;
    let loaded = LoadSfz::<f32, _>::new(sfz, Impulse).run()?;

    let parts = Graph::<f32>::builder()
        .sample_rate(SampleRate::HZ_44100)
        .max_block(MaxBlock::new(Samples::new(BLOCK)).ok_or("a block")?)
        .workers(0)
        .build()?;
    let (graph, mut renderer) = (parts.graph, parts.renderer);
    let mut build = Builder { graph, next: 0 };

    let (inlet, mut events) = EventInlet::new(16);
    let inlet_key = build.key();
    let [events_out] = build
        .graph
        .add(inlet_key, inlet)?
        .event_outputs()
        .indices()?;

    let (node, _handle) = SfzNode::new(loaded.clone(), SfzConfig::default());
    let instrument = build.key();
    let declaration = build.graph.add(instrument, node)?;
    let [events_in] = declaration.event_inputs().indices()?;
    let [first, send1, send2, send3, send4] = declaration.audio_outputs().indices()?;
    build.graph.connect(Wire::event(
        Port::new(inlet_key, events_out),
        Port::new(instrument, events_in),
    ))?;

    // The output is the graph's Mix of the buses, each at its gain.
    let plan = loaded.effects();
    let gain = |x: f64| Gain::new(x);
    let mut weights = vec![gain(plan.direct_to_main.get())];
    weights.extend(
        plan.fx
            .iter()
            .map(|bus| gain(bus.to_main.get() + bus.to_mix.get())),
    );
    let (mix, _weights) = Mix::<f32>::new(ChannelMap::STEREO, &weights);
    let mix_key = build.key();
    let declaration = build.graph.add(mix_key, mix)?;
    // The five signals, and after them the control inputs of the five weights.
    let [i0, i1, i2, i3, i4, ..] = declaration.audio_inputs().indices::<10>()?;
    let output = declaration.audio_outputs().indices()?;

    let chains = [
        (first, &plan.main),
        (send1, &plan.fx[0].effects),
        (send2, &plan.fx[1].effects),
        (send3, &plan.fx[2].effects),
        (send4, &plan.fx[3].effects),
    ];
    for ((from, effects), to) in chains.into_iter().zip([i0, i1, i2, i3, i4]) {
        let mut from = Port::new(instrument, from);
        for effect in effects.iter() {
            from = add_effect(
                &mut build,
                &loaded,
                effect,
                from,
                Port::new(inlet_key, events_out),
            )?;
        }
        build
            .graph
            .connect(Wire::audio(from, Port::new(mix_key, to)))?;
    }

    let speaker_key = build.key();
    let speaker = build.graph.add_output(speaker_key, ChannelMap::STEREO)?;
    let [mixed] = output;
    build
        .graph
        .connect(Wire::audio(Port::new(mix_key, mixed), speaker))?;
    build.graph.commit()?;

    let address = Address {
        group: Group::MIN,
        channel: MidiChannel::new(0).ok_or("a channel")?,
    };
    let seven = |x| U7::new(x).ok_or("seven bits");
    for message in [
        channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(20).ok_or("a controller")?,
            value: seven(controller)?,
        },
        channel_voice::Message::note_on(NoteNumber::new(60).ok_or("a key")?, seven(100)?),
    ] {
        let message: Ump = Message::midi1(address, message).into();
        events.push(Frame::new(0), message)?;
    }
    let mut out = [Vec::new(), Vec::new()];
    while out[0].len() < frames {
        renderer.render(Samples::new(BLOCK), |_, _, planes| {
            for (channel, out) in out.iter_mut().enumerate() {
                out.extend_from_slice(planes.plane(channel));
            }
        });
    }
    out.iter_mut().for_each(|channel| channel.truncate(frames));
    Ok(out)
}

/// The nodes that stand for `effect` after `from`, and the port what they make comes from: `from`
/// itself for an effect this app has no node for.
fn add_effect(
    build: &mut Builder,
    loaded: &LoadedSfz<f32>,
    effect: &Effect,
    from: Port<AudioOutput>,
    events: Port<EventOutput>,
) -> Result<Port<AudioOutput>, Box<dyn Error>> {
    let key = build.key();
    Ok(match &effect.kind {
        EffectKind::Delay(settings) => {
            let time = settings.left.time.unwrap_or(Seconds::new(0.0));
            // The feedback at rest, and what the controller that moves it adds at full scale: a
            // modulation with no curve and no step is linear between the two.
            let moved = |number, at| {
                let value =
                    loaded
                        .bank()
                        .effect_value(effect, EffectParameter::DelayFeedback, 0.0, |of| {
                            if Some(of) == number {
                                at
                            } else {
                                Bipolar::new(0.0).unwrap()
                            }
                        });
                value.clamp(0.0, Feedback::MAX.get())
            };
            let number = effect
                .modulations
                .iter()
                .find_map(|m| match (m.source, m.amount) {
                    (
                        Source::Controller(number),
                        Amount::Effect(EffectParameter::DelayFeedback, _),
                    ) => Some(number),
                    _ => None,
                });
            let rest = moved(number, Bipolar::new(0.0).unwrap());
            let (delay, _controls) = FeedbackDelay::<f32>::new(
                ChannelMap::STEREO,
                DelayTime::new(Seconds::new(1.0)).ok_or("a delay time")?,
                time,
                Feedback::new(rest).ok_or("a feedback")?,
            )
            .expect("a delay");
            let declaration = build.graph.add(key, delay)?;
            let [signal, _, feedback] = declaration.audio_inputs().indices()?;
            let [out] = declaration.audio_outputs().indices()?;
            build
                .graph
                .connect(Wire::audio(from, Port::new(key, signal)))?;
            let controller = number
                .and_then(|n| u8::try_from(n.get()).ok())
                .and_then(ControllerNumber::new);
            if let Some(controller) = controller {
                let depth = moved(number, Bipolar::new(1.0).unwrap()) - rest;
                let source = ControllersToCv::new([Signal::Controller(controller)])?;
                let source_key = build.key();
                let declaration = build.graph.add(source_key, source)?;
                let [events_in] = declaration.event_inputs().indices()?;
                let [value] = declaration.audio_outputs().indices()?;
                build
                    .graph
                    .connect(Wire::event(events, Port::new(source_key, events_in)))?;
                let (scale, _weight) = Mix::<f32>::new(ChannelMap::MONO, &[Gain::new(depth)]);
                let scale_key = build.key();
                let declaration = build.graph.add(scale_key, scale)?;
                let [scaled_in, _] = declaration.audio_inputs().indices()?;
                let [scaled] = declaration.audio_outputs().indices()?;
                build.graph.connect(Wire::audio(
                    Port::new(source_key, value),
                    Port::new(scale_key, scaled_in),
                ))?;
                build.graph.connect(Wire::audio(
                    Port::new(scale_key, scaled),
                    Port::new(key, feedback),
                ))?;
            }
            Port::new(key, out)
        }
        EffectKind::Reverb(settings) => {
            let (reverb, controls) = Freeverb::<f32>::new(ChannelMap::STEREO);
            if let Some(size) = settings.size {
                controls.room.store(Amount01::clamped(size.get()));
            }
            let declaration = build.graph.add(key, reverb)?;
            let [signal, ..] = declaration.audio_inputs().indices::<6>()?;
            let [out] = declaration.audio_outputs().indices()?;
            build
                .graph
                .connect(Wire::audio(from, Port::new(key, signal)))?;
            Port::new(key, out)
        }
        _ => from,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let [left, _] = render(127, 2_048)?;
    for (frame, sample) in left.iter().enumerate().filter(|(_, x)| x.abs() > 1e-6) {
        println!("frame {frame}: {sample:.6}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame at full scale through a voice of CC 7 at 100 (its square), at the centre under
    /// `pan_law=mma` (the cosine of an eighth of a turn).
    fn dry() -> f64 {
        (100.0_f64 / 127.0).powi(2) * core::f64::consts::FRAC_PI_4.cos()
    }

    /// Up to the reverb's second arrival the output is these frames and silence: the main bus at
    /// `directtomain`; the delay's echoes, 10 ms apart, at `fx1tomain + fx1tomix` of the send,
    /// the second at the feedback the controller gives; and Freeverb's first arrivals, the send
    /// times its input gain of 0.015 after its shortest comb (1116 frames at 44.1 kHz, 1139 in
    /// the right channel), at `fx2tomain`.
    #[test]
    fn each_path_has_the_gain_the_file_states() {
        for (controller, feedback) in [(0, 0.0), (127, 0.5)] {
            let out = render(controller, 1_140).unwrap();
            for (channel, reverb) in out.iter().zip([1116, 1139]) {
                for (frame, &sample) in channel.iter().enumerate() {
                    let wanted = match frame {
                        0 => 0.5 * dry(),
                        441 => 0.75 * 0.8 * dry(),
                        882 => 0.75 * 0.8 * dry() * feedback,
                        _ if frame == reverb => 0.6 * dry() * 0.015,
                        _ => 0.0,
                    };
                    assert!(
                        (f64::from(sample) - wanted).abs() < 1e-5,
                        "{sample} and not {wanted} at frame {frame}, controller {controller}"
                    );
                }
            }
        }
    }
}
