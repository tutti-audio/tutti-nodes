//! The same stream gives the same bits however the blocks are cut: the controls are aimed at
//! frames of the stream and the threshold is read at every frame.

use crate::support::{OWN, SIDE_CHAIN, bits, compressor, samples};
use tutti_nodes_contract::{Source, Step};
use tutti_nodes_dynamics::Key;

/// 6400 frames of noise on the signal (and on the key) and on every control input, in blocks of
/// `block` frames, which divides 6400.
fn play(key: Key, block: usize) -> Vec<u64> {
    let shape = if key == Key::Own { OWN } else { SIDE_CHAIN };
    let step = Step::new(block, Source::Noise(0.5), Source::Noise(0.3));
    bits(&samples(
        compressor::<f64>(key).0,
        shape,
        &vec![step; 6_400 / block],
    ))
}

#[test]
fn a_modulated_compressor_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    for key in [Key::Own, Key::SideChain] {
        let whole = play(key, 128);
        for block in [64, 100, 160, 320] {
            assert_eq!(whole, play(key, block), "{key:?}, blocks of {block} frames");
        }
    }
}

#[test]
fn the_compressor_does_work_in_the_stream_the_proof_cuts() {
    // The proof above is empty if nothing is compressed: a stream of noise through a threshold of
    // -18 dB comes out smaller than it went in.
    let step = Step::new(128, Source::Noise(0.5), Source::Noise(0.3));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &vec![step; 50]);
    let input: Vec<f64> = (0..out.len() as u64)
        .map(|n| Source::Noise(0.5).at(0, 0, n))
        .collect();
    let peak = |x: &[f64]| x.iter().fold(0.0f64, |peak, v| peak.max(v.abs()));
    assert!(
        peak(&out) < 0.95 * peak(&input),
        "{} {}",
        peak(&out),
        peak(&input)
    );
}
