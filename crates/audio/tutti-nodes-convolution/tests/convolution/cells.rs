//! Each node that reads a published cell names it (N110).

use crate::support::{cut, matrix, mono, swap};
use tutti_buffers::ChannelMap;
use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_nodes_convolution::{Head, MatrixConvolver};

#[test]
fn a_convolver_names_the_cell_of_its_response() {
    names_the_cells_it_reads::<f64, _>(|| mono(&[1.0], cut(16, Head::Direct), 0, 0).0, 1);
}

#[test]
fn a_matrix_convolver_names_the_cell_of_its_response() {
    names_the_cells_it_reads(
        || {
            let response = matrix(1, 1, &[&[1.0]], cut(16, Head::Direct));
            MatrixConvolver::new(ChannelMap::MONO, ChannelMap::MONO, response, swap(0, 0))
                .unwrap()
                .0
        },
        1,
    );
}
