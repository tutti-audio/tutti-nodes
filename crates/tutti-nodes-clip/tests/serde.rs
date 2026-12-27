//! What the `serde` feature saves of a clip: the JSON that pins each type's names, what reads
//! back from it, and what is refused.

#![cfg(feature = "serde")]

use tutti_nodes_clip::tutti_dsp_interpolation::Law;
use tutti_nodes_clip::tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_nodes_clip::{ClipFade, ClipInterpolation, ClipMap, ClipPitch, StreamCapacity};
use tutti_timeline::TimeMap;
use tutti_units::{Beat, BeatDuration, Samples, Seconds};

fn layout() -> SampleLayout {
    SampleLayout::new(Samples::new(8)).unwrap()
}

/// The parts of a clip's config that a project saves, beside what it says of its own sound.
#[test]
fn the_parts_of_a_clips_placement_save_by_name_and_read_back() {
    let map = TimeMap::<Seconds>::from_markers(
        [(Seconds::new(0.0), Seconds::new(0.5))],
        2.0.try_into().unwrap(),
    )
    .unwrap();
    let parts = (
        layout(),
        ClipMap::from(map.clone()),
        ClipPitch::FollowsSpeed(ClipInterpolation::Sinc),
        ClipFade::new(Seconds::new(0.25), Law::Linear),
        ClipFade::new(Seconds::new(0.5), Law::Hold),
    );
    let json = concat!(
        r#"[{"frames":8,"start":0,"end":8,"loop_mode":"NoLoop","direction":"Forward"},"#,
        r#"{"Seconds":[{"start":0.0,"source":0.5,"slope":2.0}]},"#,
        r#"{"FollowsSpeed":"Sinc"},"#,
        r#"{"length":0.25,"law":"Linear"},{"length":0.5,"law":"Hold"}]"#,
    );
    assert_eq!(serde_json::to_string(&parts).unwrap(), json);
    type Parts = (SampleLayout, ClipMap, ClipPitch, ClipFade, ClipFade);
    let read: Parts = serde_json::from_str(json).unwrap();
    assert_eq!(
        (read.0, read.2, read.3, read.4),
        (parts.0, parts.2, parts.3, parts.4)
    );
    match read.1 {
        ClipMap::Seconds(read) => assert_eq!(*read, map),
        ClipMap::Beats(read) => panic!("read a map on beats: {read:?}"),
    }
    // A region past the end of the audio, and a map whose source time does not rise.
    for (from, to) in [
        (r#""end":8"#, r#""end":9"#),
        (r#""slope":2.0"#, r#""slope":0.0"#),
    ] {
        let bad = json.replacen(from, to, 1);
        assert_ne!(bad, json);
        assert!(serde_json::from_str::<Parts>(&bad).is_err(), "{bad}");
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
fn a_vocoders_settings_save_and_are_checked_when_read() {
    use tutti_dsp_window::CosineWindow;
    use tutti_nodes_clip::tutti_dsp_stft::{ColaGeometry, HopSize, StftGeometry, WindowLength};
    use tutti_nodes_clip::{Transients, VocoderSettings};
    use tutti_units::SampleRate;

    let pitch = ClipPitch::Kept(VocoderSettings::new().with_transients(Transients::Off));
    let json = r#"{"Kept":{"geometry":null,"transients":"Off"}}"#;
    assert_eq!(serde_json::to_string(&pitch).unwrap(), json);
    assert_eq!(serde_json::from_str::<ClipPitch>(json).unwrap(), pitch);
    assert_eq!(
        serde_json::from_str::<VocoderSettings>("{}").unwrap(),
        VocoderSettings::new()
    );

    // A hop of half a window overlap-adds, but a vocoder of a clip takes a quarter at most.
    let shape = StftGeometry::new(
        SampleRate::HZ_48000,
        WindowLength::new(Samples::new(1_024)).unwrap(),
        HopSize::new(Samples::new(512)).unwrap(),
    )
    .with_window(CosineWindow::RECTANGULAR);
    let geometry = serde_json::to_string(&ColaGeometry::try_from(shape).unwrap()).unwrap();
    let bad = format!(r#"{{"geometry":{geometry}}}"#);
    let refused = serde_json::from_str::<VocoderSettings>(&bad).unwrap_err();
    assert!(refused.to_string().contains("hop"), "{refused}");
}
