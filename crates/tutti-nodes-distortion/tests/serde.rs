//! What the `serde` feature saves of the settings of the crates below: that they can be saved.

#![cfg(feature = "serde")]

/// The settings types of the crates below that this one's API names: a feature that is not
/// forwarded to one fails to build here.
#[test]
fn the_settings_of_the_crates_below_save() {
    fn saves<T: serde::Serialize + serde::de::DeserializeOwned>() {}
    saves::<tutti_nodes_distortion::DitherShape>();
    saves::<tutti_nodes_distortion::OversamplingFactor>();
    saves::<tutti_nodes_distortion::TubeDrive>();
    saves::<tutti_nodes_distortion::ClipperDrive>();
    saves::<tutti_nodes_distortion::SigmaDeltaOrder>();
}
