//! A write while a node is skipped, held to a figure: for a change that a node called all along
//! would take differently, such as an LFO's new rate, which the contract's waking checks cannot
//! compare with such a node.

use tutti_buffers::Float;
use tutti_graph_contract::{Calls, Gap, InputBlock, Instance, Rendered, Shape, Source, render};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Node, RenderConfig};

/// The blocks of sound before the silence of a [`Gap`].
const BLOCKS_BEFORE_THE_SILENCE: usize = 4;

/// How many blocks before the sound comes back the write lands, in turn.
const WAKING_LEADS: [usize; 4] = [1, 2, 3, 100];

/// A write made while the node is skipped changes what it plays as `figure` states.
///
/// `make` gives a fresh node, with no event output, and its write. `figure` is the sample at frame
/// `frame` of the sound that comes back, of output plane `plane`, for a write made at frame
/// `write`.
///
/// # Panics
///
/// When the node is not skipped before the write or is not called at it, when the write changes too
/// little to be told from none, or when a sample is further than `bound` from the figure.
pub fn write_while_skipped_gives<F: Float, N: Node<F> + 'static, W: FnOnce() + 'static>(
    mut make: impl FnMut() -> (N, W),
    shape: Shape,
    config: RenderConfig,
    gap: Gap,
    mut figure: impl FnMut(u64, usize, u64) -> f64,
    bound: f64,
) {
    let mut node: Box<dyn Node<F>> = Box::new(make().0);
    let ports = NodeRig::<F>::prepare(&mut node, config)
        .expect("the node prepares")
        .declaration()
        .clone();
    assert!(
        ports.event_outputs().is_empty() && ports.event_in_places().is_empty(),
        "the figure states audio only: a node with event outputs is checked by change_while_skipped_is_heard",
    );
    let resume = BLOCKS_BEFORE_THE_SILENCE + gap.silent;
    let step = |signal| InputBlock::new(gap.block, signal, Source::Silence);
    let mut blocks = vec![step(gap.signal); BLOCKS_BEFORE_THE_SILENCE];
    blocks.extend(vec![step(Source::Silence); gap.silent]);
    blocks.extend(vec![step(gap.signal); gap.after]);
    let play = |instance, upto: usize, calls| -> Rendered {
        render(instance, shape, config, &blocks[..upto], calls)
            .unwrap_or_else(|failure| panic!("{failure}"))
    };
    for lead in WAKING_LEADS {
        assert!(
            gap.silent > lead + 1,
            "the silence is too short for a write {lead} blocks before its end"
        );
        let write = resume - lead;
        let at = (write * gap.block) as u64;
        let mut written = || {
            let (node, store) = make();
            Instance::new(node).with_tweak_at(at, store)
        };
        let skipped = |upto, instance| play(instance, upto, Calls::AsAGraph).skipped;
        let before = skipped(write - 1, written());
        let to_the_write = skipped(write, written());
        assert_eq!(
            to_the_write,
            before + 1,
            "a write {lead} blocks before the sound: the node is not skipped in the block before the write, so the check would compare nothing"
        );
        assert_eq!(
            skipped(write + 1, written()),
            to_the_write,
            "a write {lead} blocks before the sound: the write does not wake the node"
        );
        let heard = play(written(), blocks.len(), Calls::AsAGraph).blocks;
        let unwritten = play(Instance::new(make().0), blocks.len(), Calls::EveryBlock).blocks;
        let mut apart_from_unwritten: f64 = 0.0;
        for (block, (heard, unwritten)) in
            heard[resume..].iter().zip(&unwritten[resume..]).enumerate()
        {
            let first = ((resume + block) * gap.block) as u64;
            for (i, (&heard, &unwritten)) in heard.iter().zip(unwritten).enumerate() {
                let want = figure(at, i / gap.block, first + (i % gap.block) as u64);
                apart_from_unwritten = apart_from_unwritten.max((want - unwritten).abs());
                assert!(
                    (heard - want).abs() <= bound,
                    "block {block} after the silence, output sample {i}: the node gives {heard:e}, the figure is {want:e}"
                );
            }
        }
        assert!(
            apart_from_unwritten > (10.0 * bound).max(1e-6),
            "the write changes the sound that follows it by {apart_from_unwritten:e} at most: the check would compare nothing"
        );
    }
}
