//! A response set while a convolver is skipped wakes it, and the node plays as the same node
//! called through the silence does, bit for bit.

use crate::support::{cut, matrix, response, swap};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, write_while_skipped_is_heard,
};
use tutti_nodes_convolution::{
    Convolver, ConvolverControls, Head, ImpulseResponse, MatrixImpulseResponse, ResponseHandle,
};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

/// A response of 40 frames, past two partitions of 16: a gain at its first frame and at its last.
fn impulse_response(gain: f64) -> Vec<f64> {
    crate::support::taps(40, &[(0, gain), (39, 0.5 * gain)])
}

fn mono(head: Head, gain: f64) -> ImpulseResponse<f64> {
    response(&[&impulse_response(gain)], cut(16, head))
}

fn convolver(head: Head) -> (Convolver<f64>, ResponseHandle<ImpulseResponse<f64>>) {
    let (node, controls) = Convolver::new(ChannelMap::MONO, mono(head, 1.0), swap(0, 200)).unwrap();
    (node, controls.response)
}

fn two_two(gain: f64) -> MatrixImpulseResponse<f64> {
    let (a, b) = (impulse_response(gain), impulse_response(-gain));
    matrix(2, 2, &[&a, &b, &b, &a], cut(16, Head::Latent))
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(make: impl FnMut() -> (N, W)) {
    let mut make = make;
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        SHAPE,
        RenderConfig::default(),
        SkipWrite::new(200),
        0.0,
    );
}

/// The one thing written to a convolver from outside its ports is its response.
fn wakes<N: Node<f64> + 'static, W: FnOnce() + 'static>(mut make: impl FnMut() -> (N, W)) {
    every_cell_wakes(
        || {
            let (node, write) = make();
            (Instance::new(node), vec![CellWrite::new("response", write)])
        },
        SHAPE,
        1,
        RenderConfig::default(),
        SkipWrite::new(300),
        0.0,
    );
}

fn set(head: Head) -> (Convolver<f64>, impl FnOnce()) {
    let (node, handle) = convolver(head);
    (node, move || {
        handle.set(mono(head, 0.25)).unwrap();
    })
}

fn matrix_published() -> (Convolver<f64, MatrixImpulseResponse<f64>>, impl FnOnce()) {
    let (node, ConvolverControls { response: handle }) = Convolver::from_matrix(
        ChannelMap::STEREO,
        ChannelMap::STEREO,
        two_two(1.0),
        swap(0, 200),
    )
    .unwrap();
    (node, move || {
        handle.set(two_two(0.25)).unwrap();
    })
}

#[test]
fn a_response_set_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(|| set(Head::Direct));
    heard(|| set(Head::Latent));
    heard(matrix_published);
}

#[test]
fn every_write_to_a_convolver_wakes_it() {
    wakes(|| set(Head::Latent));
    wakes(matrix_published);
}
