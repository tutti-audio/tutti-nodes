//! What the `serde` feature saves of a clip: the JSON that pins each type's names, what reads
//! back from it, and what is refused.

#![cfg(feature = "serde")]

use tutti_nodes_clip::tutti_dsp_interpolation::Law;
use tutti_nodes_clip::tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_nodes_clip::{ClipFade, ClipInterpolation, ClipMap, ClipValue, StreamCapacity, Streamed};
use tutti_timeline::TimeMap;
use tutti_units::{Beat, BeatDuration, Gain, Samples, Seconds};

type Value = ClipValue<f32, Streamed>;

fn layout() -> SampleLayout {
    SampleLayout::new(Samples::new(8)).unwrap()
}

/// A value with nothing left at what its constructor gives.
fn value() -> Value {
    let map = TimeMap::<Seconds>::from_markers(
        [(Seconds::new(0.0), Seconds::new(0.5))],
        2.0.try_into().unwrap(),
    )
    .unwrap();
    Value::streamed(layout(), Beat::new(1.0))
        .with_length(BeatDuration::new(2.0))
        .with_map(map)
        .with_interpolation(ClipInterpolation::Sinc)
        .with_gain(Gain::new(0.5))
        .with_fade_in(ClipFade::new(Seconds::new(0.25), Law::Linear))
        .with_fade_out(ClipFade::new(Seconds::new(0.5), Law::Hold))
}

const VALUE: &str = concat!(
    r#"{"layout":{"frames":8,"start":0,"end":8,"loop_mode":"NoLoop","direction":"Forward"},"#,
    r#""start":1.0,"length":2.0,"map":{"Seconds":[{"start":0.0,"source":0.5,"slope":2.0}]},"#,
    r#""interpolation":"Sinc","gain":0.5,"#,
    r#""fade_in":{"length":0.25,"law":"Linear"},"fade_out":{"length":0.5,"law":"Hold"}}"#,
);

#[test]
fn a_clip_value_saves_by_name_and_reads_back() {
    let built = value();
    assert_eq!(serde_json::to_string(&built).unwrap(), VALUE);

    let read: Value = serde_json::from_str(VALUE).unwrap();
    assert_eq!(read.layout(), built.layout());
    assert_eq!(read.start(), built.start());
    assert_eq!(read.length(), built.length());
    assert_eq!(read.interpolation(), built.interpolation());
    assert_eq!(read.gain(), built.gain());
    assert_eq!(read.fade_in(), built.fade_in());
    assert_eq!(read.fade_out(), built.fade_out());
    match (read.map(), built.map()) {
        (Some(ClipMap::Seconds(read)), Some(ClipMap::Seconds(built))) => assert_eq!(read, built),
        maps => panic!("the maps differ: {maps:?}"),
    }
}

#[test]
fn a_map_on_beats_saves_under_its_own_name() {
    let map = TimeMap::<Beat>::from_markers(
        [(BeatDuration::new(1.0), Seconds::new(0.0))],
        0.5.try_into().unwrap(),
    )
    .unwrap();
    let json = serde_json::to_string(&ClipMap::from(map.clone())).unwrap();
    assert_eq!(
        json,
        r#"{"Beats":[{"start":1.0,"source":0.0,"slope":0.5}]}"#
    );
    match serde_json::from_str(&json).unwrap() {
        ClipMap::Beats(read) => assert_eq!(*read, map),
        ClipMap::Seconds(read) => panic!("read a map on seconds: {read:?}"),
    }
}

#[test]
fn a_clip_value_refuses_what_its_parts_refuse() {
    for (from, to) in [
        // A region past the end of the audio.
        (r#""end":8"#, r#""end":9"#),
        // A map whose source time does not rise.
        (r#""slope":2.0"#, r#""slope":0.0"#),
        // A field with no default left out.
        (r#""start":1.0,"#, ""),
    ] {
        let json = VALUE.replacen(from, to, 1);
        assert_ne!(json, VALUE);
        assert!(serde_json::from_str::<Value>(&json).is_err(), "{json}");
    }
}

#[test]
fn a_streamed_clips_room_saves_by_name() {
    let room = StreamCapacity {
        page: 4096.try_into().unwrap(),
        lookahead: Seconds::new(2.0),
        margin: Seconds::new(0.25),
        cues: 3,
        max_speed: ReadRate::new(4.0).unwrap(),
    };
    let json = r#"{"page":4096,"lookahead":2.0,"margin":0.25,"cues":3,"max_speed":4.0}"#;
    assert_eq!(serde_json::to_string(&room).unwrap(), json);
    assert_eq!(serde_json::from_str::<StreamCapacity>(json).unwrap(), room);
    assert_eq!(
        serde_json::from_str::<StreamCapacity>("{}").unwrap(),
        StreamCapacity::default()
    );
    for bad in [r#"{"page":0}"#, r#"{"max_speed":-1.0}"#] {
        assert!(
            serde_json::from_str::<StreamCapacity>(bad).is_err(),
            "{bad}"
        );
    }
}

#[cfg(feature = "fft")]
#[test]
fn a_stretched_clip_value_saves_its_placement_and_its_transients() {
    use tutti_nodes_clip::StretchedClipValue;
    use tutti_nodes_clip::tutti_dsp_stft::Transients;

    let built = StretchedClipValue::<f32, Streamed>::streamed(layout(), Beat::new(1.0))
        .with_gain(Gain::new(0.5))
        .with_transients(Transients::Off);
    let json = concat!(
        r#"{"clip":{"layout":{"frames":8,"start":0,"end":8,"loop_mode":"NoLoop","#,
        r#""direction":"Forward"},"start":1.0,"length":null,"map":null,"#,
        r#""interpolation":"Cubic","gain":0.5,"fade_in":null,"fade_out":null},"#,
        r#""transients":"Off"}"#,
    );
    assert_eq!(serde_json::to_string(&built).unwrap(), json);
    let read: StretchedClipValue<f32, Streamed> = serde_json::from_str(json).unwrap();
    assert_eq!(read.transients(), Transients::Off);
    assert_eq!(read.clip().gain(), Gain::new(0.5));
    assert_eq!(read.clip().start(), Beat::new(1.0));
}
