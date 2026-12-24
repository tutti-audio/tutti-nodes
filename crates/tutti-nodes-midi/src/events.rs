//! The events of an event input, each given to a node's effect with the writer of its output.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::{EventInput, EventOutput, EventWriter, Io};
use tutti_ump::Ump;
use tutti_units::Samples;

/// The events copied out of the input at once, as the input and the output cannot be borrowed
/// together.
const CHUNK: usize = 32;

/// Calls `each` with every event of `input`, in order, its offset in the block, and the writer of
/// `output`. It takes a number of steps of the order of the square of the events over [`CHUNK`].
pub(crate) fn each_event<F: Float>(
    io: &mut Io<'_, '_, F>,
    input: EventInput,
    output: EventOutput,
    mut each: impl FnMut(Samples, Ump, &mut EventWriter<'_>),
) {
    let mut chunk = [Timed::new(Samples::ZERO, Ump::masked([0; 4])); CHUNK];
    let mut taken = 0;
    loop {
        let mut len = 0;
        for (slot, event) in chunk
            .iter_mut()
            .zip(io.event_input(input).iter().skip(taken))
        {
            *slot = Timed::new(event.offset, *event.value);
            len += 1;
        }
        if len == 0 {
            return;
        }
        let mut out = io.event_output(output);
        for event in &chunk[..len] {
            each(event.offset, event.value, &mut out);
        }
        taken += len;
    }
}
