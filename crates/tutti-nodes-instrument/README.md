# tutti-nodes-instrument

Instruments for the tutti graph: an event input's notes on voices, in stereo.

| Node | Inputs | Outputs |
|---|---|---|
| `Instrument` | events: MIDI packets of one Group; audio: the level control input | stereo, reverb send, chorus send, five effect settings (mono), events: the replies |

`Instrument<V, P>` is `tutti-voice-allocation`'s `VoiceTable` with voices of type `V` (an `InstrumentVoice`, which renders a span of frames in stereo, with its sends, from what its channel has been told), started as the patch `P` says (an `InstrumentPatch`: any `Patch`, or one that also gives its voices something to read each block). A note starts at its event's frame, and a note whose voice it takes, or one that is cut (All Sound Off, an exclusive percussion group, a GM System On), fades out over `CUT_FADE` frames. `SynthVoice`, the first voice, is a sawtooth through a low-pass filter shaped by an ADSR envelope, and `MelodicPatch` plays it on the Melody Channels. `SubtractiveVoice` is an instrument's voice: two band-limited oscillators, each with up to eight copies in unison, and noise through a state variable or ladder filter whose cutoff its own envelope, the keyboard, the velocity, the channel and the note's own controllers move. What a channel's controllers do to the sound is the voice's: `SynthVoice` takes General MIDI 2's Volume, Expression, Pan, reverb and chorus sends and Key-Based Instrument Controls through a `ChannelStrip`, which another voice of one signal can use. It responds to General MIDI 2's Sound Controllers, CC 71 to 78, which move its resonance, envelope times, cutoff and vibrato. Master Volume follows General MIDI 2, Global Parameter Control of the reverb and the chorus comes out as control signals for the effect nodes, Active Sensing and System Reset follow MIDI 1.0, an instrument can be built with a tuning (`with_tuning`), a Bulk Tuning Dump Request is answered on an event output, and the node is idle while no voice sounds.

Part of [tutti-nodes](https://github.com/tutti-audio/tutti-nodes).

The `serde` feature adds `Serialize` and `Deserialize` to what a preset of a subtractive synth names: `Wave`,
`LfoShape`, `SvfResponse`, `LadderFilter` with its `LadderType` and `LadderSaturation`, `NoiseColour`, `Unison`, and
the rules of `tutti-voice-allocation`.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
