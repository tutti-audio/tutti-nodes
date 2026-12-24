//! Each node that reads a published cell names it (N110).

use tutti_nodes_contract::names_the_cells_it_reads;

use tutti_buffers::{ChannelMap, Planes};
use tutti_nodes_convolution::{ImpulseResponse, Partitioning, Swap};
use tutti_nodes_reverb::ConvolutionReverb;
use tutti_units::SampleRate;

#[test]
fn a_convolution_reverb_names_the_cell_of_its_response() {
    names_the_cells_it_reads(
        || {
            let response = ImpulseResponse::<f64>::new(
                &Planes::mono(&[1.0]),
                SampleRate::HZ_48000,
                Partitioning::default(),
            )
            .unwrap();
            ConvolutionReverb::new(ChannelMap::STEREO, response, Swap::default())
                .unwrap()
                .0
        },
        1,
    );
}
