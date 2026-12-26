//! Sets `cfg(streams)` where a `decode-*` feature is on: with no format there is no file to read,
//! and `tutti-sfz` has no streaming.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(streams)");
    let formats = ["WAV", "AIFF", "FLAC", "VORBIS", "MP3"];
    if formats
        .iter()
        .any(|format| std::env::var_os(format!("CARGO_FEATURE_DECODE_{format}")).is_some())
    {
        println!("cargo::rustc-cfg=streams");
    }
}
