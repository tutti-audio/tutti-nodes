//! What the `serde` feature saves of an SFZ instrument's config: the JSON that pins its names,
//! what reads back from it, and what is refused.

#![cfg(feature = "serde")]

use tutti_nodes_sfz::{Outputs, SfzConfig};
use tutti_ump::Group;
use tutti_universal_sysex::DeviceId;

#[test]
fn a_config_saves_by_name_and_reads_back() {
    let config = SfzConfig {
        control_inputs: vec![tutti_sfz_file::SourceNumber::new(200)],
        voices: 8.try_into().unwrap(),
        outputs: Outputs::new(3).unwrap(),
        group: Group::new(2).unwrap(),
        device: DeviceId::new(5).unwrap(),
        zones: None,
        seed: 9,
        tuning: None,
    };
    let json = concat!(
        r#"{"voices":8,"outputs":3,"group":2,"device":5,"#,
        r#""zones":null,"seed":9,"tuning":null,"control_inputs":[200]}"#,
    );
    assert_eq!(serde_json::to_string(&config).unwrap(), json);
    assert_eq!(serde_json::from_str::<SfzConfig>(json).unwrap(), config);
    assert_eq!(
        serde_json::from_str::<SfzConfig>("{}").unwrap(),
        SfzConfig::default()
    );
}

#[test]
fn a_count_out_of_range_is_refused() {
    for bad in [r#"{"outputs":0}"#, r#"{"outputs":17}"#, r#"{"voices":0}"#] {
        let read = serde_json::from_str::<SfzConfig>(bad);
        assert!(read.is_err(), "{bad} reads as {read:?}");
    }
}
