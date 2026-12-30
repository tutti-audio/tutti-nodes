//! The main ports of nodes, which `Graph::connect_audio` wires with no index: a control of a node
//! is a control input, which is never the node's signal.

use tutti_buffers::ChannelMap;
use tutti_graph::{EditError, Graph, NodeKey};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{AudioSink, Declaration, Node, PortKind, RenderConfig};
use tutti_nodes_filter::{Response, Svf};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Hz, Q};

fn oscillator() -> Oscillator<f32> {
    Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY).0
}

fn filter() -> Svf<f32> {
    Svf::new(
        ChannelMap::MONO,
        Response::LowPass,
        Hz::new(1_000.0),
        Q::BUTTERWORTH,
    )
    .0
}

/// The ports `node` declares.
fn declared_by(mut node: impl Node<f32>) -> Declaration {
    NodeRig::<f32>::prepare(&mut node, RenderConfig::default())
        .expect("the node prepares")
        .declaration()
        .clone()
}

#[test]
fn a_control_of_a_node_is_a_control_input() {
    let declared = declared_by(oscillator());
    // The frequency and the amplitude.
    assert_eq!(declared.audio_inputs().len(), 2);
    assert!(
        declared
            .audio_inputs()
            .iter()
            .all(|(port, _)| declared.is_control_input(port))
    );
    assert_eq!(declared.main_audio_input(), None);

    // A filter's signal is its first input, ahead of the cutoff and the resonance.
    let declared = declared_by(filter());
    let [signal, cutoff, resonance] = declared.audio_inputs().indices().expect("three inputs");
    assert_eq!(declared.main_audio_input(), Some(AudioSink::Input(signal)));
    assert!(declared.is_control_input(cutoff) && declared.is_control_input(resonance));
}

#[test]
fn a_signal_cannot_be_connected_into_an_oscillator() -> Result<(), Box<dyn std::error::Error>> {
    let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    let [source, sink, filtered] = [1, 2, 3].map(NodeKey::new);
    graph.add(source, oscillator())?;
    graph.add(sink, oscillator())?;
    graph.add(filtered, filter())?;
    let refused = graph.connect_audio(source, sink);
    assert_eq!(
        refused,
        Err(EditError::NoMainPort {
            node: sink,
            port_kind: PortKind::AudioInput,
        })
    );
    let wire = graph.connect_audio(source, filtered)?;
    assert_eq!(wire.endpoints(), (source, filtered));
    Ok(())
}
