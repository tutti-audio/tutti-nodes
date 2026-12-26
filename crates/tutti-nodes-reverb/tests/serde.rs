//! What the `serde` feature saves of the settings of the crates below: that they can be saved.

#![cfg(feature = "serde")]
#![cfg(feature = "fft")]

/// The settings types of the crates below that this one's API names: a feature that is not
/// forwarded to one fails to build here.
#[test]
fn the_settings_of_the_crates_below_save() {
    fn saves<T: serde::Serialize + serde::de::DeserializeOwned>() {}
    saves::<tutti_nodes_reverb::HopSize>();
    saves::<tutti_nodes_reverb::WindowLength>();
    saves::<tutti_nodes_reverb::PitchShift>();
}
