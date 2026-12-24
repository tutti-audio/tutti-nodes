//! Each node that reads a published cell names it (N110).

use tutti_buffers::ChannelMap;
use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_nodes_spectral::{
    Bin, ColumnCount, Denoiser, HopSize, NoiseProfile, SpectralSubtraction, WindowLength,
};
use tutti_units::Samples;

#[test]
fn a_denoiser_names_the_cell_of_its_profile() {
    names_the_cells_it_reads(
        || {
            Denoiser::new(
                ChannelMap::MONO,
                WindowLength::new(Samples::new(1_024)).unwrap(),
                HopSize::new(Samples::new(256)).unwrap(),
                SpectralSubtraction::default(),
                NoiseProfile::<f32>::silent(ColumnCount::<Bin>::new(513)),
            )
            .unwrap()
            .0
        },
        1,
    );
}
