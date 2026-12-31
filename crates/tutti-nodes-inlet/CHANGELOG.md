# Changelog

## Unreleased

- Ending a writer's notes, or removing the node, lifts every pedal and switch it left down (CC 64 to 69), the soft pedal and the legato footswitch too. Before, it lifted the damper, Sostenuto and Hold 2. The final call has room for 1536 lifts for each writer instead of 768.
- `EventInlet::with_writers`: a writer for each source of MIDI, each with its own queue, its own record of sounding notes and its own losses. The node merges the queues by frame, and of equal frames the writer with the lower index goes first.
- `EventInletWriter::end_notes(frame)` ends the notes and pedals that writer started, after what it has queued, with the queue full too.
- **Breaking:** dropping an `EventInletWriter` ends its notes and pedals once its queue is played. Before, they sounded on until the node was removed. Keep the writer for as long as its notes are to sound.
- `EventInletWriter::give_up(frame, refused)`: for an event `push` refused and you will not send again. If it can end a note or lift a pedal, the writer's notes and pedals are ended at `frame`.
- `EventInlet::with_note_capacity` is a number for each writer. The final call has room for what ends every writer's notes and pedals. The output's rate stays twice the capacity of every queue: ends a writer asks for that are past it go out over the following blocks, before anything else of that writer.
- What a writer queues during a block is played from the next block.
