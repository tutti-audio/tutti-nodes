//! The declared rate of each node, at the events that ask the most of it.

use tutti_events::Timed;
use tutti_graph_contract::{Instance, events_stay_within_the_declared_rate};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::{EVENTS_ONLY, timed};
use tutti_nodes_midi::{ToMidi1, ToMidi2, Translation, Transpose, VelocityCurve, VelocityLaw};
use tutti_ump::Ump;
use tutti_ump::midi1::parameter_number::Rpn;
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_units::{Seconds, Semitones, Velocity};

use crate::support::{cc, on, two};

/// Notes down over more than a window, all ended by one All Notes Off: one event in, a Note Off
/// for each note out.
#[test]
fn all_notes_off_ends_every_note_within_the_declared_rate() {
    let mut events: Vec<Timed<Ump>> = (0..100u8)
        .map(|k| timed(u64::from(k) * 100, on(k, 100)))
        .collect();
    events.push(timed(12_000, cc(123, 0)));
    let make = || {
        let (node, _) = Transpose::new(Semitones::new(0.0));
        Instance::<f64>::new(node.with_capacity(100)).with_events(0, events.clone())
    };
    events_stay_within_the_declared_rate(make, EVENTS_ONLY, RenderConfig::default()).unwrap();
}

#[test]
fn a_velocity_curve_gives_one_event_for_each() {
    let make = || {
        let law = VelocityLaw::Fixed(Velocity::new(0.5).unwrap());
        let (node, _) = VelocityCurve::new(law);
        Instance::<f64>::new(node).with_events(0, (0..2_000).map(|k| timed(k * 7, on(60, 3))))
    };
    events_stay_within_the_declared_rate(make, EVENTS_ONLY, RenderConfig::default()).unwrap();
}

/// Registered Controllers alone: four Control Changes for each.
#[test]
fn a_registered_controller_stays_within_four_times_the_inputs_rate() {
    let bend = two(
        0,
        ChannelVoice::RegisteredController {
            controller: Rpn::PITCH_BEND_SENSITIVITY,
            value: ControlValue::new(12 << 25),
        },
    );
    let make = || {
        let (node, _) = ToMidi1::new(Translation::Default);
        Instance::<f64>::new(node).with_events(0, (0..2_000).map(|k| timed(k * 9, bend)))
    };
    events_stay_within_the_declared_rate(make, EVENTS_ONLY, RenderConfig::default()).unwrap();
}

/// A Data Entry sent by its timeout into a window as full as any of the input: one more event than
/// the input's rate.
#[test]
fn a_timeout_stays_within_the_declared_rate_beside_a_full_window() {
    const TIMEOUT: u64 = 4_800;
    let mut events = vec![
        timed(0, cc(101, 0)),
        timed(0, cc(100, 0)),
        timed(3, cc(6, 12)),
    ];
    let burst = 3 + TIMEOUT;
    events.extend((0..40u8).map(|k| timed(burst, on(k, 100))));
    let make = || {
        let (node, _) = ToMidi2::new(Seconds::new(0.1));
        Instance::<f64>::new(node).with_events(0, events.clone())
    };
    events_stay_within_the_declared_rate(make, EVENTS_ONLY, RenderConfig::default()).unwrap();
}
