//! The cost of a block of 64 frames of an instrument with 16 voices sounding: a `SynthVoice`, and
//! a `SubtractiveVoice` with one copy and with a supersaw, through each filter.

use core::num::{NonZeroU8, NonZeroUsize};

use criterion::{Criterion, criterion_group, criterion_main};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, EventInput, Node, OutputFrame, RenderConfig};
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_number};
use tutti_nodes_instrument::{
    Instrument, LadderFilter, MelodicPatch, SubtractiveVoice, SvfFilter, SynthVoice, Unison,
    VoiceFilter,
};
use tutti_ump::Ump;
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_units::{Frame, Normalized, Samples};
use tutti_voice_allocation::VoiceConfig;

const BLOCK: usize = 64;
const VOICES: NonZeroU8 = NonZeroU8::new(16).unwrap();

/// A node, its event input and the frame it is at.
struct Played {
    rig: NodeRig<f32>,
    events: EventInput,
    frame: u64,
}

impl Played {
    /// `node` with [`VOICES`] notes sounding.
    fn new(mut node: impl Node<f32>) -> Self {
        let rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("prepares");
        let [events] = rig
            .declaration()
            .event_inputs()
            .indices()
            .expect("one input");
        let mut played = Self {
            rig,
            events,
            frame: 0,
        };
        let notes: Vec<_> = (0..VOICES.get()).map(|note| on(48 + 2 * note)).collect();
        played.block(&notes);
        played
    }

    /// A block with `messages` at its start.
    fn block(&mut self, messages: &[Ump]) {
        let slots = self.rig.event_input_mut(self.events);
        slots.clear();
        let mut slots = slots.events_mut(Samples::new(BLOCK));
        for &value in messages {
            let at = Timed {
                offset: Samples::ZERO,
                value,
            };
            slots.push(at).expect("room");
        }
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        self.rig.run(Samples::new(BLOCK), output).expect("a block");
        self.frame += BLOCK as u64;
    }
}

fn on(key: u8) -> Ump {
    let message = ChannelVoice::NoteOn {
        note: note_number(key),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    };
    midi2_ump(first_address(), message)
}

fn rules() -> VoiceConfig {
    VoiceConfig::poly(NonZeroUsize::from(VOICES))
}

/// An instrument of subtractive voices with both oscillators and the noise sounding.
fn subtractive<F: VoiceFilter>(filter: F, unison: Option<Unison>) -> Played {
    let (voice, controls) = SubtractiveVoice::new(filter);
    controls.level_2.store(Normalized::MAX);
    controls.noise.store(Normalized::clamped(0.25));
    let voice = match unison {
        Some(unison) => voice.with_unison(unison),
        None => voice,
    };
    Played::new(Instrument::new(rules(), MelodicPatch, voice).0)
}

fn voices(c: &mut Criterion) {
    let mut group = c.benchmark_group("block of 16 voices");
    let synth = Played::new(Instrument::new(rules(), MelodicPatch, SynthVoice::new().0).0);
    let supersaw = Some(Unison::supersaw());
    for (name, mut played) in [
        ("synth", synth),
        ("state variable, one copy", subtractive(SvfFilter, None)),
        ("state variable, supersaw", subtractive(SvfFilter, supersaw)),
        (
            "ladder, one copy",
            subtractive(LadderFilter::default(), None),
        ),
        (
            "ladder, supersaw",
            subtractive(LadderFilter::default(), supersaw),
        ),
    ] {
        group.bench_function(name, |b| b.iter(|| played.block(&[])));
    }
    group.finish();
}

criterion_group!(benches, voices);
criterion_main!(benches);
