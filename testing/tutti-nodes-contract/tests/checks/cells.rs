//! The check of the cells a node names fails on a node that leaves one out or names another.

use arc_lend::{Publisher, Reader};
use tutti_graph_node::{Cells, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_contract::names_the_cells_it_reads;

/// Which cell a [`Reading`] names.
#[derive(Clone, Copy)]
enum Names {
    Read,
    Nothing,
    Another,
}

/// A node whose processor reads one cell, and that has a second it reads nothing of.
struct Reading {
    read: Publisher<u32>,
    another: Publisher<u32>,
    names: Names,
}

struct Lending {
    _reader: Reader<u32>,
}

impl Processor<f32> for Lending {
    fn process(&mut self, _io: &mut Io<'_, '_, f32>) {}
}

impl Node<f32> for Reading {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let reader = self.read.reader();
        Ok((Declaration::new(), Box::new(Lending { _reader: reader })))
    }

    fn collect(&self, cells: &mut Cells<'_>) {
        match self.names {
            Names::Read => cells.add(&self.read),
            Names::Nothing => {}
            Names::Another => cells.add(&self.another),
        }
    }
}

fn reading(names: Names) -> Reading {
    Reading {
        read: Publisher::new(0),
        another: Publisher::new(0),
        names,
    }
}

#[test]
fn a_node_that_names_the_cell_it_reads_passes() {
    names_the_cells_it_reads(|| reading(Names::Read), 1);
}

#[test]
#[should_panic(expected = "another number of cells")]
fn a_cell_left_out_is_caught() {
    names_the_cells_it_reads(|| reading(Names::Nothing), 1);
}

#[test]
#[should_panic(expected = "not one its processor reads")]
fn a_cell_named_in_place_of_the_one_read_is_caught() {
    names_the_cells_it_reads(|| reading(Names::Another), 1);
}
