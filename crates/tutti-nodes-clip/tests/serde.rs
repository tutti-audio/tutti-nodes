//! What the `serde` feature saves of a clip: the JSON that pins each type's names, what reads
//! back from it, and what is refused.

#![cfg(feature = "serde")]

use std::sync::Arc;

use tutti_nodes_clip::tutti_buffers::AudioBuf;
use tutti_nodes_clip::tutti_dsp_interpolation::Law;
use tutti_nodes_clip::tutti_dsp_sample::{Loop, LoopMode, ReadRate, SampleLayout};
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    Clip, ClipConfig, ClipError, ClipFade, ClipInterpolation, ClipMap, ClipPitch, ClipSound,
    StreamCapacity, TransportPublisher,
};
use tutti_timeline::tutti_tempo::TempoMap;
use tutti_timeline::{TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Gain, SampleRate, Samples, Seconds};

fn layout() -> SampleLayout {
    SampleLayout::new(Samples::new(8)).unwrap()
}

fn seconds_map(slope: f64) -> TimeMap<Seconds> {
    TimeMap::<Seconds>::from_markers(
        [(Seconds::new(0.0), Seconds::new(0.5))],
        slope.try_into().unwrap(),
    )
    .unwrap()
}

/// A config with no field left as [`ClipConfig::new`] makes it.
fn every_field() -> ClipConfig {
    let looped = layout()
        .with_loop(LoopMode::Continuous(
            Loop::new(Samples::new(2)..Samples::new(6)).unwrap(),
        ))
        .unwrap();
    ClipConfig::new(Beat::new(4.0))
        .with_length(BeatDuration::new(2.0))
        .with_layout(looped)
        .with_gain(Gain::new(0.5))
        .with_fade_in(ClipFade::new(Seconds::new(0.25), Law::Linear))
        .with_fade_out(ClipFade::new(Seconds::new(0.5), Law::Hold))
        .with_map(seconds_map(2.0))
        .with_pitch(ClipPitch::FollowsSpeed(ClipInterpolation::Sinc))
        .with_cues([Beat::new(5.0), Beat::new(8.0)])
}

fn saved_and_read(config: &ClipConfig) -> ClipConfig {
    let json = serde_json::to_string(config).unwrap();
    serde_json::from_str(&json).unwrap_or_else(|error| panic!("{error}: {json}"))
}

#[test]
fn a_config_saves_by_name_and_reads_back_equal() {
    let config = every_field();
    let json = serde_json::to_value(&config).unwrap();
    let plain = serde_json::to_value(ClipConfig::new(Beat::ZERO)).unwrap();
    let names: Vec<_> = plain.as_object().unwrap().keys().collect();
    assert_eq!(
        names,
        [
            "cues", "fade_in", "fade_out", "gain", "layout", "length", "map", "pitch", "start"
        ]
    );
    for name in names {
        assert_ne!(json[name], plain[name], "{name} is not set by the test");
    }
    assert_eq!(saved_and_read(&config), config);
    let plain = ClipConfig::new(Beat::ZERO);
    assert_eq!(saved_and_read(&plain), plain);

    // A map on beats, and, where there is one, a kept pitch.
    let map = TimeMap::<Beat>::from_markers(
        [(BeatDuration::new(1.0), Seconds::new(0.0))],
        0.5.try_into().unwrap(),
    )
    .unwrap();
    let config = every_field().with_map(map);
    assert_eq!(saved_and_read(&config), config);
    #[cfg(feature = "fft")]
    {
        use tutti_nodes_clip::{Transients, VocoderSettings};
        let kept = VocoderSettings::new().with_transients(Transients::Off);
        let config = every_field().with_pitch(ClipPitch::Kept(kept));
        assert_eq!(saved_and_read(&config), config);
    }
}

/// What [`Clip::new`] refuses of a config, it refuses of the one read back, for the same reason.
#[test]
fn a_config_that_is_refused_is_refused_after_reading() {
    let transport = TransportPublisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(512),
    ));
    let audio = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 48]));
    let shared = Arc::clone(&audio);
    let streamed = ClipSound::streamed(move || {
        Ok::<_, std::convert::Infallible>(MemorySource::new(Arc::clone(&shared)))
    })
    .unwrap()
    .with_capacity(StreamCapacity {
        cues: 2,
        ..StreamCapacity::default()
    });
    let loaded = ClipSound::from(audio);
    let new = || ClipConfig::new(Beat::ZERO);
    let fade = |seconds| ClipFade::new(Seconds::new(seconds), Law::Linear);

    type IsExpectedReason = fn(&ClipError) -> bool;
    let refused: [(&ClipSound, ClipConfig, IsExpectedReason); 7] = [
        (&loaded, new().with_length(BeatDuration::new(0.0)), |e| {
            matches!(e, ClipError::Length { .. })
        }),
        (&loaded, new().with_layout(layout()), |e| {
            matches!(e, ClipError::Layout { .. })
        }),
        (&loaded, new().with_fade_in(fade(-1.0)), |e| {
            matches!(e, ClipError::FadeLength { .. })
        }),
        (&loaded, new().with_fade_out(fade(0.5)), |e| {
            matches!(e, ClipError::FadeOutWithoutEnd)
        }),
        (&loaded, new().with_map(seconds_map(100_000.0)), |e| {
            matches!(e, ClipError::Speed { .. })
        }),
        (&streamed, new().with_cues([Beat::ZERO; 3]), |e| {
            matches!(e, ClipError::Cues { .. })
        }),
        (&streamed, new().with_map(seconds_map(3.0)), |e| {
            matches!(e, ClipError::Capacity { .. })
        }),
    ];
    for (sound, config, is_the_reason) in refused {
        let (_clip, controls): (Clip, _) = Clip::new(&transport, sound.clone(), new()).unwrap();
        let Err(reason) = controls.check(&config) else {
            panic!("taken: {config:?}");
        };
        assert!(is_the_reason(&reason), "{config:?}: {reason}");
        let read = saved_and_read(&config);
        assert_eq!(controls.check(&read), Err(reason), "{config:?}");
        let made: Result<(Clip, _), _> = Clip::new(&transport, sound.clone(), read);
        assert_eq!(made.map(|_| ()), Err(reason), "{config:?}");
    }
}

/// The parts of a clip's config, saved by themselves.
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
