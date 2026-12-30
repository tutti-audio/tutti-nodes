# Changelog

## Unreleased

- **Breaking:** `tutti-voice-allocation` is taken from tutti-midi-effects, where it now lives; a crate that names it beside this one takes it from there too, at the same revision.

- A node prepared offline reports a sample file that fails to read, once, as an error of the node with its name. Before, an offline render went on with the voices silent past memory and reported nothing.
- `LoadSfz::progress`, from 0 to 1, and `PartialEq`, `Eq` and `Hash` of `LoadedSfz` by the identity of its bank.
- **Breaking:** `SfzConfig::control_inputs` gives the instrument's own controllers audio-rate control inputs, found by `SfzNode::control_input`: the controller is its knob plus the signal, read every 64 frames. `SfzConfig` is no longer `Copy`.
- **Breaking:** an instrument's own controllers are parameters: `SfzControls::controllers` is an `SfzControllers`, which finds each by its number or its `label_ccN` and lists them for a save as `controllers.cc200`. It replaces `SfzControls::set_controller` and `SfzControls::controller`, and `ControllerError` is no longer re-exported. A controller you have not moved now takes a new file's start value.
- `LoadSfz::open` loads an instrument by the path of its `.sfz` file. **Breaking:** `tutti_sfz::Folder` is `tutti_sfz::SampleDir`.
- **Breaking:** `SfzHandle` is `SfzControls`.
- **Breaking:** what the node has lost is read by `SfzControls::losses`, an `SfzLosses`; `SfzReadings` keeps `sounding` alone. `missing` is in `Samples`, and `transport_losses` is `transport`.
- `SfzControls` is `Clone`, and every method takes `&self`: a clone controls the same node. **Breaking:** `loaded()` returns the `Arc` by value.
- **Breaking:** the node hands the graph one background work, from `Node::take_work`, which lets a newly set instrument in, lets go of one no note sounds and reads the pages of streamed recordings. `SfzHandle::collect`, `SfzHandle::feeder` and `SfzFeeder` are gone, with the re-exports of `FeedError`, `SourcePanicked` and `VoiceFilled`. Run the graph's work. A recording that fails to read is reported once, as a `WorkError` with its path; `SfzControls::retry` opens it again, and `SfzControls::page_bytes` says what the pages take.
- **Breaking:** `running()` replaces `applied()` on the controls. It returns a `Running`: the number of the instrument new notes sound, and the first frame a block ran with it. Nothing is running before a block has.
- **Breaking:** Controller Destination Setting (CA-022) is ignored, since the file says what each controller does. A controller or a pressure routed to Pitch Control no longer moves the pitch, and a controller routed elsewhere no longer reads 0.
- A Control Change 74 of a Manager Channel at the centre takes the place of the file's own value, as one of a Member Channel does.
- A channel that joins or leaves an MPE zone is read as it now stands, for every controller and not only CC 64, 66 and 69: a repeat of what it reads starts no `on_loccN` region and presses no pedal, and a press after it is one.
- **Breaking:** General MIDI System On and Off are ignored: an SFZ instrument has no General MIDI mode to enter. They cut no voice and change no controller, tuning or Master setting. Send a System Reset where a clean instrument is wanted.
- **Breaking:** a System Reset returns the Master Volume and Balance of every device ID, the node's own too (MIDI 1.0 p.33 item 7, p.57).
- The node reads its messages with `tutti-general-midi`'s MPE receiver. So Controller Destination Setting, DLS On and MIDI Implementation messages now reach it.
- After Reset All Controllers a 14-bit controller and its LSB read as the pair's value, not each as 7 bits.
- A key struck a fifth time while still down leaves the first strike's voices at their key's pitch.
- `SfzConfig::MODES` says the modes of the instrument, and `Modes` is re-exported.
