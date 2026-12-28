//! What an app saves of the nodes' settings, through the types this crate takes: with the `serde`
//! feature each is written and read back equal.

#![cfg(feature = "serde")]
use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_midi::tutti_midi_effects::{
    DelaySettings, RepeatSettings, Transposition, VelocityLaw,
};
use tutti_nodes_midi::tutti_timeline::LoopRegion;
use tutti_nodes_midi::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
use tutti_nodes_midi::{
    ArpSettings, Capacity, Count, Exponent, Kind, MidiClipConfig, Pass, Pattern, Routes,
    Translation,
};
use tutti_tempo::TempoMap;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::{Address, Group};
use tutti_units::{Beat, BeatDuration, Bpm, Hz, Normalized, Semitones};

fn reads_back<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: T) {
    let json = serde_json::to_string(&value).unwrap();
    assert_eq!(serde_json::from_str::<T>(&json).unwrap(), value, "{json}");
}

#[test]
fn the_arpeggiators_settings_and_step_read_back() {
    reads_back(ArpSettings {
        pattern: Pattern::Random,
        octaves: 3,
        gate: Normalized::clamped(0.25),
        latch: true,
    });
    reads_back(BeatDuration::new(0.25));
    reads_back(Hz::new(8.0));
}

#[test]
fn the_other_effects_settings_read_back() {
    let from = Address {
        group: Group::MIN,
        channel: MidiChannel::MIN,
    };
    let to = Address {
        group: Group::new(2).unwrap(),
        channel: MidiChannel::new(9).unwrap(),
    };
    reads_back(Routes::identity().with(from, to));
    reads_back(Pass {
        kinds: [Kind::Note, Kind::Control].into_iter().collect(),
        ..Pass::default()
    });
    reads_back(VelocityLaw::Power(Exponent::new(2.0).unwrap()));
    reads_back(DelaySettings {
        repeats: 5,
        decay: Normalized::clamped(0.5),
    });
    reads_back(RepeatSettings {
        gate: Normalized::clamped(0.75),
    });
    reads_back(Transposition(-7));
    reads_back(Semitones::new(12.0));
    reads_back(Translation::SpecialConsiderations);
}

#[test]
fn a_midi_clips_config_and_room_read_back() {
    reads_back(
        MidiClipConfig::new(Beat::new(16.0))
            .with_content_start(Beat::new(4.0))
            .with_length(BeatDuration::new(8.0)),
    );
    let count = |count| Count::new(count).unwrap();
    reads_back(Capacity::new(count(2), count(64)));
}

#[test]
fn the_time_codes_start_and_the_songs_tempo_and_loop_read_back() {
    let labels = Labels {
        hours: 1,
        minutes: 2,
        seconds: 3,
        frames: 4,
    };
    reads_back(TimeCode::new(Rate::Fps25, labels).unwrap());
    reads_back(TempoMap::constant(Bpm::new(96.0).unwrap()));
    reads_back(LoopRegion::new(Beat::new(4.0), Beat::new(8.0)).unwrap());
}
