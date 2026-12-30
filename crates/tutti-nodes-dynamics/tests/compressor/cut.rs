//! The same stream gives the same bits however the blocks are cut: the cells are read at frames of
//! the stream and the control inputs at every frame.

use crate::support::{OWN, SIDE_CHAIN, bits, compressor, samples};
use tutti_graph_contract::{InputBlock, Source};
use tutti_nodes_dynamics::Key;

/// 8704 frames of noise on the signal (and on the key) and on every control input, in blocks of
/// `block` frames, which divides 8704.
fn play(key: Key, block: usize) -> Vec<u64> {
    let shape = if key == Key::Own { OWN } else { SIDE_CHAIN };
    let step = InputBlock::new(block, Source::Noise(0.5), Source::Noise(0.3));
    bits(&samples(
        compressor::<f64>(key).0,
        shape,
        &vec![step; 8_704 / block],
    ))
}

#[test]
fn a_modulated_compressor_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    for key in [Key::Own, Key::SideChain] {
        let whole = play(key, 512);
        for block in [1, 17, 64] {
            assert_eq!(whole, play(key, block), "{key:?}, blocks of {block} frames");
        }
    }
}

#[test]
fn the_compressor_does_work_in_the_stream_the_proof_cuts() {
    // The proof above is empty if nothing is compressed: a stream of noise through a threshold of
    // -18 dB comes out smaller than it went in.
    let step = InputBlock::new(128, Source::Noise(0.5), Source::Noise(0.3));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &vec![step; 50]);
    let input: Vec<f64> = (0..out.len() as u64)
        .map(|n| Source::Noise(0.5).sample_at(0, 0, n))
        .collect();
    let peak = |x: &[f64]| x.iter().fold(0.0f64, |peak, v| peak.max(v.abs()));
    assert!(
        peak(&out) < 0.95 * peak(&input),
        "{} {}",
        peak(&out),
        peak(&input)
    );
}
