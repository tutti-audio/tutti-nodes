# Appendix: Decisions

This appendix answers "why is it like this?" for choices that could reasonably have gone another way. Each entry
states the design and the reason for it. Rule numbers (N5, M74) are those of the
[Reference](../../reference/src/README.md). Entries marked *owner* were decided by the owner. When a design changes,
rewrite its entry.

## Scope and layout

### The nodes work on the graph alone

A node's constructor returns the node and a typed handle of its cells (`SvfControls`, `OscillatorControls`). The
crates depend on the node interface and the dsp crates, never on a session, so a session can be built above them
without a change here. Keys, saving and addressing controls are the session's.

### The controls can be listed by name

The struct of cells derives `tutti_param::Controls`, which lists the cells by the names of their fields. Code that
does not know the node needs that: a session that carries values over when it builds a node again, a generic editor,
a saved project. The derive has to be here, because it is written on the structs of these crates. The names are those
of the fields, so renaming a field changes what a saved project calls it.

- A field that is not a cell is marked `#[controls(skip)]`: the readings, the reset of a meter, data published to the
  node (the pattern of an arpeggiator). Without the mark the struct does not compile, so no control is forgotten.
- `PluginControls` does not derive it: a plugin lists its own parameters.
- `Control::declare` labels each control input with `control_label` of the cell it moves, the address of the cell. A
  session finds the input of a control by it, and no node has to add anything. The label is only a number, so the
  declaration that the graph keeps has no cell in it.

### A node returns itself and one other value (*owner*)

What the app reads (counts, meters) is in that value's public field `readings`; what the app writes is on it directly,
or in the controls of a part of the node, such as the rule of the `Denoiser`. A node with nothing to write returns its readings alone. The one value derives `Controls`, whatever is in it: a
session keeps the controls of every node, and asks that of them (*owner*).

- The exceptions return a handle with one owner, such as one end of a queue: the inlets, the taps, the streams, the
  clips. `FollowingInlet` returns its writer and its readings, because the writer goes to another thread.
- What goes to another thread and can be cloned is no exception, such as the profile of the `Denoiser` and the
  response of a convolver.
- `PluginControls` is one value too, but does not derive `Controls`, as said above.
- A bare count of everything a node lost is `losses`, a count of one kind of thing is `<things>_lost`, and a name
  that says which loss it is stays (`transport_losses`, `unplaced`, `unsent_replies`, `out_of_range`, `unmapped`).
- A node whose one count is `transport_losses` shares `TransportReadings` (`tutti-graph-transport`).
- An instrument's losses are one value, `losses()` on its controls, with a field for each count and never a total:
  frames in `Samples`, events in `Losses`. `readings` keeps what is no loss.
- Content is replaced by `set`, and the newest wins. `set` answers a `Generation`, and `running` says when the node
  has taken it: a clip, a convolution response, a SoundFont bank and an SFZ file alike. Where voices keep what they
  sound, `collect` stays: it installs a value that waits and gives back those let go.

### One flat directory of crates (*owner*)

Every crate is a directory of `crates/` named after it, and every node family is `tutti-nodes-<what>`. A crate with no
node and nothing of the graph is named for what it does (`tutti-voice-allocation`). The MIDI
nodes are in this repository, not in one of their own (*owner*).

`Envelope` is a modulation source, in `tutti-nodes-modulation` beside the LFO, the follower, the automation and the
recorder, and there is no envelope crate (*owner*). Its stage cells are read on the crate's one `GRID`.

## Controls

### Modulation is a control input added to a cell (option A, *owner*)

A control is a cell the node owns and an app writes (`tutti_param::Param<U>`), and a mono audio control input that the
node always declares. The value on the input is an offset, added to the cell in the control's own unit (`Linear`,
`Octaves` or `Decibels`, `tutti_dsp_interpolation::Offset`); an unwired input reads silence, which is the offset 0.

The alternatives were:

- **Events on one event input**, in the style of CLAP's parameter modulation (a MIDI 2.0 assignable controller names
  the control, its 32-bit value mapped to the control's range). This is the strongest where plugins matter, since its
  offset-as-event model is CLAP's own, but it routes non-MIDI control through MIDI controller numbers and gives up
  audio-rate modulation.
- **The session writing the cell** from the control thread. It stays available for slow, UI-driven movement, since the
  session writes the same cell.

The control input was chosen because it needs nothing the graph does not have, it is the only one that modulates at
audio rate (a cutoff or a pitch), and several modulators into one input sum as audio does.

The input never *replaces* the cell. The graph gives no "wired" flag, so a node cannot tell a wire to silence from no
wire, and a modulator that output 0 would read as 0 Hz.

### A control declares itself

`Control::declare(&mut ports, cell, offset, range)` adds the control input to the graph's `Declaration` and keeps the
port it returns, so a port is named once and there is no second pass to bind a table of ports.

`Control::declare` and `Ports::choice` are the only ways to a cell that a processor reads, and both take a `Ports`.
So `Ports::finish` covers every cell for waking without a node listing them.

### A choice or a switch is a `Choice`, with no input (*owner*)

`tutti_param::Param` takes a `Stepped` value (a `bool`, an enum) stored as its step, but an offset to a choice means
nothing. `Choice` is the cell without the port. It is used where the dsp can change the choice while running without
a different state: the multiband's bypass and solo, the reverbs' freeze, the state-variable filter's response (every
response is the same section, so the coefficients ramp from one to the other with the state kept) and the choices of
the spectral nodes.

The other kinds are construction-time choices. A cut filter's order and family are a number of sections of a series of
fixed length, and the crossover's and graphic equalizer's layouts are a count of bands. The ladder, the Sallen-Key,
the equalizer band's shape and the comb's form have no `Choice` of their own yet.

### The grid is anchored to the output frame

`Grid::cells(first, frames)` puts the points at multiples of the step counted from frame 0, and the partial first
stretch of a block keeps the previous target. Of three prototypes it was the only one whose output was shown
bit-identical across block cuts.

A node whose runner can take a signal per frame gives it the control input (`Control::modulation`) and aims only the
cells on the grid, so a written value still ramps and an input acts at audio rate and is added once. What an input
adds is bounded by the dsp's domain (the line, the stable feedback, half a cycle a frame), not by the cell's range. A
ratio, the upward nodes' range and the splits stay on the grid where the runner takes no signal for them. The filter
crate's state-variable filter runs the dsp's `ModulatedSvf`, which reads every 8 frames.

The engine of the shared filter runner takes the block's inputs, so the state-variable engine can read its two. One
method that filters was kept, rather than a signals type on the trait that nine of the designs would answer with
nothing, or a second processor beside the shared runner.

### A steady path

`DesignedValues` records the values a design was made for, so a node whose control inputs are silent and whose cells
stay put makes no design at all, with no change of output.

### Ranges are typed, and clamping is the dsp's

A control's range is typed in the control's own unit (a `RangeInclusive<U>`). A node designs with the dsp's clamped
forms (`Svf::*_clamped`, `CompressorCurve::clamped`, `Ballistics::clamped`, `Dynamics::retarget_clamped` and so on),
so it has no error branch and no earlier design to keep. `run_range` stays, because `Block::new` and the runners
return a `Result`, and it gives them one silent fallback.

### Converting a time to frames goes through the units (*owner*)

A time becomes frames through `Seconds::to_samples` or `to_samples_ceil`, not a float cast. The one other cast of a
float is the step of a `Choice`, a whole number below the count of steps, which `Stepped::from_step` reads exactly.

## Idle and waking

### `Idle` takes the clearing as an argument

`Idle::rest(quiet, frames, clear)` clears the node's state in the call that reports, so a node cannot report and keep
a state. `take_resumed` says when a call is the first after a report. `tutti-graph-idle` has only the count and the
rule, and the node reports on its `Io` itself, so the crate stays `no_std` and does not depend on the node interface.

### Once reported, a node stays idle through silence

`set_tail` does nothing while the last call reported. Otherwise a cell that lengthened the tail while the node was
skipped would make the call that is not skipped ring where the skipped one does not.

### A write wakes a skipped node

The renderer asks a node it is about to skip whether it wakes (`Processor::wakes`), and the node compares its cells
with what it last read, so a write needs no handle back to the renderer. A stamp on the graph that every writer bumps
was prototyped and rejected, because it puts a graph type in the app's write path.

- **Old values first, then the cells.** A woken call moves the state on by the skipped frames on the values the node
  had, and only then reads, which is what a node called all along did.
- **A report stands through a woken call** unless the node says `end_report`. Most values are covered by the dsp's
  `advance`; a runner that must come to rest again, or whose ramp has no closed form, is asked again. A clear waits
  for a ramp it would cut short (`set_ramping`).
- **The sources report idle at an amplitude of 0**, since a write can now end their skip (N45).

### A first call is a skip from frame 0

`Idle::start_block` counts the frames before the first call, so a node added mid-stream moves its oscillator, sweep or
count on as if it had been there from frame 0. A first call past frame 0 takes the cells' values at once, as a call
after a report does, and aims from the cells alone: a control input is read from the next grid point, as a node called
all along reads it. A spatial node, a circuit and a crusher do the same.

The generators are not anchored. An oscillator's phase counts the frames it has sounded and a noise or chaos stream
starts at `prepare`, so they are exempt from the contract's `first_call_equals_silence_before`, and their tests pin
that they fail it.

### A reset keeps every count

A dsp `reset` clears signal state only: design intervals, chunk counts, partition positions, hold counts, phases and
dither streams stay, and the call that goes back to a start is `restart` (`reseed` for `GrainScheduler`). So a node's
idle clear is `reset`, and no node calls `restart`. Skipped frames are given to the runner's `advance`, in frames of
the rate it runs at (a runner behind an oversampler counts exactly the factor for each frame of the graph's).

### A runner that rests somewhere else says so

`Idle::rest_runner` reports when the tail has run (clearing the runner) or when the runner says it is at rest
(`is_at_rest`), without clearing, whichever comes first. A clear would move a gain that rests away from 0 dB (the
upward nodes, a gate that opens on silence, a leveller that cut a programme), and a feedback line can reach exact rest
before its proven tail, or have no proven tail at all. Whether a runner rests at its clear is its own answer
(`Dynamics::rest`, `Gate::rest`, `DynamicEq::rest`), not a figure the node computes.

The state is cleared once, and the silent calls after clear nothing, so a node called through the silence and a
skipped one that is moved on by `advance` are the same runner. The envelope filter takes this path for that reason:
clearing on every silent call left a called filter and a skipped one at different places in the design interval.

- A runner at rest is at rest exactly, so the node's own check compares to the bit.
- The reverbs gate only on `Tail::Unbounded`: a frozen reverb neither counts silence towards a later tail nor is at
  rest while it keeps sound. The pre-delay's line is part of the rest.
- The shimmer reports only at its exact rest, because a shimmer under a floor still rings.
- The multiband reports by its tail: its bands rest at 0 dB, and `is_at_rest` comes later.
- A filter section has `is_at_rest` `false` in the shared runner; only the comb answers it.

### Silence counts only against a figure that covers it

`RingOut` starts the count again when a finite tail follows an unknown or unbounded one and when a figure is shorter,
and keeps it when a figure grows. Keeping the count across a shorter figure was rejected: nothing proves that the state
a longer design left is under the floor after the shorter design's ring-out. The price is that a cell written more
often than the ring-out keeps a node from reporting until its runner is at rest (see the open points). A node whose
state moves with its signal (the envelope filter, the dynamic equalizer) states an unknown tail in a call with sound.

### A report is checked against the loudest output

`idle_is_honest` reads the call that reports and the silent calls after it against 1e-5 of the loudest output (the
-120 dB floor with 20 dB of margin). A tail follows the design the controls aim at, so a control that moves during the
ring-out leaves it an estimate a few dB over the floor, while a report before the ring-out is tens of dB over.

The check of waking renders a node until it reports, writes a cell while it is skipped, and compares with the same
node called through the silence, or with a stated figure where a skip does not run. It fails when the node was not
skipped or the write changes nothing, since a test that never skips proves nothing about a skip.

## Filters, dynamics and effects

### The filter nodes share a runner

`Runner` has the grid, the aim of the design, the idle report and the restart after a skip. A node gives it an `Aim`
(its controls, their ranges and the design they make) and an `Engine` (the dsp processor). The analog-circuit nodes
share one set of cells (`AnalogControls`) and the equalizer bands another (`EqControls`), because their controls are
the same three values of the same units. The crossover, with an output for each band, has its own processor. A filter keeps separate input and output ports
and does not process in place.

### One type, or two

A node of several kinds of one runner is one type: `Ladder` takes its tap and saturation when built, `Cut` its family,
order and type, `EqBand` its shape, `Comb` its form, `GraphicEq` its bank. A node with another set of ports or another
state is its own type: the diode ladder and the Sallen-Key filter have other dsp types and resonance scales.

The same holds in dynamics. A gate and an expander are two types over one private core, since only the expander has a
ratio control. The two upward nodes differ only in the dsp curve, so they share their cells and processor. The minBLEP
oscillator is a type of its own, its runner keeping a ring of pending corrections, while its wave is a
construction-time choice. A noise colour and a chaos system are values of one type each.

### The filter crate's cutoff floor is 20 Hz (*owner*)

`MIN_CUTOFF` narrows the dsp's 1 Hz: a gain at the floor is measurable in a test of a few cycles, and every cutoff
control of the crate shares the one constant. The drive limits are the dsp's `MIN_DRIVE` to `MAX_DRIVE`: the
saturators are a hard clip past a few, and no product reason stands for a second limit.

### The crossover keeps a spacing of 1 percent

Each split reads at least 1 percent above the one before it, wider than the dsp's 0.1 percent: a narrower band holds
nothing a listener could pick out. The multiband has no spacing of its own and takes the dsp's.

### A comb's damping is the Freeverb coefficient

`s[n] = (1 - d) y[n] + d s[n - 1]` with `d` from 0 to 1, 0 passing everything. A cutoff in hertz would have no value
for "none".

### Dynamics nodes

- **A key is a kind chosen at construction**: `Key::Own` or `Key::SideChain`, with the second port declared only for a
  side-chain. A silent key is silence: falling back to the signal was rejected.
- **A key filter is a construction-time choice** (`with_key_filter`), so a node without one has no extra ports. A
  de-esser is a compressor on its own signal with a band-pass. The limiter, leveller, transient shaper and envelope
  filter take no side-chain key (*owner*). The multiband node offers no key filter on a band.
- **The knee is hard** (0 dB), so each node has the controls an app moves most.
- **A construction-time setting is an enum or a value of the runner's type** (`Lookahead`, `Detection`,
  `TransientTimes`, `DynamicMode`, `FilterResponse`, the splits of the multiband). The dsp types are re-exported
  because the public API exposes them.
- **The threshold is read at every frame** and its lowest value is `Db::FLOOR`, so a silent key is never under it and
  the tail stays the figure `Dynamics::tail` gives.

### Modulators, delays and reverbs

- A node with an oscillator reports idle and moves it on by the frames skipped. The ring modulator writes exact zeros
  for a silent signal, because its product with a negative carrier is `-0.0` and a skipped call writes `+0.0`.
- The vibrato node owns the dsp's `Vibrato`, which takes its swing in cents, so a per-frame rate keeps the stated
  swing; a delay given a depth in seconds could not. A swing or rate of 0 is a plain delay.
- The crossfade reads the law at the position (`FadeLaw::gains_at`), so the node has no rounding and no case for the
  two ends.
- A symmetric (linear-phase) response is checked by its energy centroid to within half a frame, because a declared
  latency is whole frames and the mean of two inputs is centred half a frame late. A causal response is checked by its
  first frame. A curve applied point by point keeps a symmetric response symmetric, so this covers every waveshaper;
  the circuits keep a state and keep the causal check.
- The dsp reverbs have no pre-delay or wet level, so the reverb nodes compose them in one shared stage. `Fdn` and
  `Shimmer` declare the network's controls through one type.
- The convolution reverb has a dry level, unlike the others, which output the wet signal alone (N64). It starts silent,
  and the dry signal is not delayed, so the node takes no response with a latency.

### Convolution

- A response is taps and a rate, and the node is made with one. The convolver's capacity and the latency the graph is
  told are fixed by it, so a later one must fit.
- The handle publishes both responses of a fade as one value, and the one to come, so a block that borrows it has all
  it may read. A gauge has the generation whose fade has ended.
- The newest response wins. The one to come waits for the fade to end, and either the processor takes it or the handle
  withdraws it for a newer one, by one atomic exchange, so the handle knows which responses can still be read. A queue
  of every response was rejected: the convolver fades between two, and only the newest is wanted.
- A response that has rung out is replaced at once with the state cleared, since a skipped node has cleared its
  convolver and a node called through the silence has not, and a fade run by one would tell them apart.
- A channel of `Convolver` is a mono convolver: the dsp's shares one response among its channels.

### Spatial

- Every direction has gains: the VBAP and HRTF nodes pan a direction no base contains to the nearest speaker or
  measurement, so a map of the wrong width is the one refusal when the node is built. An HRTF set for another rate is
  refused by `prepare`, where the set and the rate meet.
- The distance node asks `Distance::is_arrived` whether the glide it was asked for has had its frames, rather than
  waiting the longest move the design allows.
- Every spatial dsp has an exact `advance`, so a woken node does not wait for its glide.

## Sources, meters and taps

- **The seed and the start are the node's, not controls.** A noise node starts its stream at its seed, and a chaos
  node its orbit at the system's start, at every `prepare`. Neither is a function of a cell.
- **The chaos coefficients are cells of the dsp's types**, read back from `ChaosSystem`, so the node states no range of
  its own.
- **A meter is a sink** (N38). The graph runs a node with no outputs every block and gives one source to any number of
  sinks, so passing the signal through would only cost a copy. The contract has checks of a sink's readings.
- **A reading is the exact `(value, frame)` pair in a seqlock cell** (*owner*). Two gauges could be paired wrongly,
  and packing both into one word rounded the level and cut the frame. A `Readout` never gets a mix of two writes. A
  seqlock cannot be reopened, so a node keeps its writers and lends them to each processor.
- **A meter's stamp is the frame at the end of the block**, and the stereo meter's that of its last complete stretch of
  16 frames.
- **No meter reports idle** (N40). The peak meter reads the highest level within the block, so a peak shorter than the
  block shows; the RMS meter reads the level at its end.
- **A meter's `Reset` is a request flag, not a cell**: a cell written and written back between two blocks would not be
  seen. The loudness and true-peak meters have no control input, having no value an app moves.
- **`tutti-dsp-analysis` is used for `stereo_reading` only.** Its other analyses run offline over a buffer, with an
  allocation, an FFT or a long window.
- **Every loss count is `Losses`** (*owner*). The feedback pair counts frames through a `SharedCounterWriter<Losses>`, because both
  halves add; a half that finds the other out of step adds the frames of its own block.
- **`Handoff`, which lends a value to each processor in turn, is in `tutti-graph-controls`**, since the taps and the
  streamed clip both need it. It refuses with `ProcessorAlive`.

## Transport

- **The transport is `tutti-timeline`'s `Transport`**, which `tutti-midi-effects` reads as a value and a node holds an
  `arc_lend::Reader` of. A synced node reads it at its output frame.
- **A synced node is made by its own constructor** (`FeedbackDelay::synced`, `Lfo::synced`) and has no control input
  for what the transport gives: a synced delay has no time input, a synced LFO no rate.
- **A synced delay reads the tempo on the control grid and moves by the dsp's ramp**, so a tempo change sounds as a
  written time does.
- **A synced LFO's phase is the song position's at every frame**, so it keeps no state across a seek, a loop wrap or a
  skip. The synced tremolo, auto-pan, swept delay, vibrato and phaser follow the same scheme with the dsp's `follow`
  and `locate`.
- **The place on the grid is one function** (`transport_grid_position`, and `transport_grid_cycles` for cycles and
  rate) in `tutti-graph-transport`, since the families share it and none depends on another.
- **Changes are queued on the transport.** Latency compensation has nodes render frames ahead of the graph's output,
  each by its own distance, so a transport published for the next block replaced the one in force too early for one
  node and too late for another. A `Transport` carries the changes queued after it, and a node takes the one in force
  on each frame, so all change on one frame. An app gives a command with the first frame no node has rendered; a later
  publication is followed late and counted in `transport_losses`. The plugin node cuts its call at each change, since a
  plugin takes one transport a call.
- **The metronome is audio out, with its click voice in the dsp** (*owner*). The beats are the meter's lines, so 7/8
  clicks in eighths.
- **`Automation` reads the transport at every frame** and lets the curve's hint find the segment; the curve checks the
  hint, so a seek or a loop wrap needs no jump count. Its values are offsets over the target's cell. It is idle only
  while stopped at 0, since a skipped node reads as zeros and nothing wakes a playing node at the next point.
- **Recording is the audio tap read on the control side.** `AutomationRecorder` turns frames into points with the
  transport it is drained with, so the app drains before it publishes another. There are no record modes: how a take
  replaces a curve is the app's.

## MIDI

### Voices and effects without the graph (*owner*)

Voice allocation (stealing, layers, a patch's exclusive sets, the return to a key that is down) is
`tutti-voice-allocation`, and the MIDI effect algorithms are `tutti-midi-effects`, a repository of its own: it
needs only tutti-units, tutti-timeline and tutti-midi-spec. Both depend on nothing of the graph, and the nodes
over them are thin wrappers, as the audio nodes are over tutti-dsp. The note and channel rules themselves are the
receivers' of tutti-midi-spec.

### NoteToCv

`NoteToCv` is the `VoiceAllocator` with one voice, mono or legato. It has no retrigger setting, since with one voice
the mode decides, and no glide setting: glide is what MIDI tells the channel. Its trigger is one frame at a `Start`,
and its pitch is in octaves from a reference note. The reading of system messages (`InputReader`, `FrameClock`) is the
allocator crate's, and serves the CV nodes and the instrument.

### Effect nodes

- **A node's rate is its input's, plus what it keeps back.** One All Notes Off ends every note a node keeps, so one
  event in for one out would refuse Note Offs the first time it ended a chord. Two streams can still ask for more;
  what is refused is counted, and a Note Off among it is sent later.
- **The settings are read at the start of a call**: the grid is for an aimed runner, and an event effect has none. A
  shift is a `Param`; the routes, the pass and the velocity law are each a `Setting`, as each must not be read half
  written.
- **The velocity law has no note map**: it records what goes out and relays nothing, since it moves no note.
- **`ToMidi1` translates channel voice messages alone.** Every other packet belongs to neither protocol and passes.
- **The note sender sends one Note Off for each Note On** (two inputs on one output note are both sent), because MIDI
  1.0 asks a transmitter for one for every Note On.

### Effects in time

- A synced step's place is its grid line: step `k` is on line `k` from beat 0, so a seek or a loop wrap needs no state
  to restart from, and a random pattern is a function of the seed and `k`.
- Two steps are at least `MIN_STEP` (64) frames apart, which bounds the steps of a block and so the declared rate. A
  bound on distance, not a count a block, keeps the cut from changing what is played.
- A synced delay keeps each echo as beats still to pass, so a tempo change moves the echoes to come and a seek moves
  none (M91). Echoes of one key that overlap end together.
- The arpeggiator and note repeat read the pedals and do not send them on, since a pedal downstream would keep every
  note a step makes.

### The clock sender

- A Song Position Pointer counts whole sixteenths, so a Continue between two would leave a receiver behind for as long
  as it plays. The Clocks wait for the sixteenth the pointer names.
- A jump is a Stop and a locate on its frame, since a pointer is sent only while receivers are stopped.
- The first Clock is 1 ms after Start or Continue, as the specification recommends, so it can be late.
- No Clock is sent while stopped: MIDI 1.0 does not ask for it, and the node sleeps.
- The Clocks are 24ths of the song from beat 0, not a transport grid, which counts from the meter change in force; a
  MIDI Beat Clock knows no meter.

### The clip player

- A clip is one config: content that is shared, a start, a content start and a length. Trimming and splitting make
  configs over one content.
- An end that is foreseen goes one frame early, and an entry that nobody could foresee while the song plays one frame
  late, so that of two clips on one port the ending comes first in any order of the nodes. Where playback starts from a
  stop no clip sounds, so the entry is on its frame: an export that starts on a note is as the same bar played through.
- A System Exclusive message is put whole on the beat of its first packet, as a player cannot finish a message once
  its content is replaced.
- A clip is a `tutti-midi-file` timeline, checked and in order, published as a `ClipTimeline`. `deny.toml` allows
  BSD-3-Clause for `encoding_rs`, which comes with `tutti-midi-file`.
- The chase is the paced walk of the receiver that reads the clip (a General MIDI 2 MPE one, in the modes of the
  instrument), fed the clip's events before the position. Every Group the clip uses is
  chased (*owner*), so the player takes no Group. A clip keeps checkpoints of its status, so a jump reads from the one
  before the position.
- A receiver downstream is not fresh, so the player keeps, for each Group, a record of what it sent. A chase sends
  what the record lacks and takes back what the position does not have.
- Tuning programs no Channel has selected go last, and events that may depend on them wait.
- A stop returns every controller the clip moved, as MIDI 1.0 asks of a sequencer; the next play chases them back.

### Instruments

- **The instrument is the note logic with a render.** `Instrument<V, P>` is a `VoiceTable` with voices of an
  `InstrumentVoice`, and the block is split at each event.
- **A voice places itself.** It writes stereo and its sends, because a SoundFont bank applies Volume, Expression and
  Pan by modulators it can replace, has its own send amounts and plays linked stereo samples. The instrument sums the
  planes and applies Master Volume and Balance and the level cell, which are the device's.
- **A voice reads one view of its channel** (`VoiceChannel`): a new fact is a new field, not a new argument. General
  MIDI 2's channel laws are a `ChannelStrip`, so another voice of one signal takes the same laws.
- **The Drum Set's preset Pan stays apart from the key controls**: it is the sound set's, so a voice with a pan of its
  own reads only what messages set.
- **A note that fades out reads its channel as it last sounded**, so what comes with the message that cuts it does not
  move it.
- **`SynthVoice` is plain**: a band-limited sawtooth, one low-pass, one envelope, velocity squared as its level
  (General MIDI 2 leaves the curve to the instrument).
- **`SynthVoice` responds to CC 71 to 78** (RP-021), with figures of its own where the specification gives none. A
  voice reads them as positions about the centre, so a controller routed by Controller Destination Setting reads as
  the centre in the one place that knows the routing. Vibrato Depth is an offset on the Modulation Depth, nothing at
  64, so a full wheel still reaches the Modulation Depth Range.
- **`MelodicPatch` plays nothing on a Rhythm Channel**, whose keys are percussion sounds it does not have.

### The subtractive voice

- It stands beside `SynthVoice`, which stays the small example, and shares its pitch, envelope, LFO and level.
- A filter is a sealed type: the ladder and the state variable filter have other state and controls (`Resonance`
  against `Q`), so the wrong cell cannot be written.
- One cutoff sum in cents, so each source adds by its own figure and the range is applied once.
- A grid of 16 frames from the note's start carries the cutoff, pitch and LFO, so rendering does not depend on the cut.
- Filters compute in `f64`, being recursive.
- Per-Note Volume takes the square law of the channel's Volume, since the specification gives none.
- The ladder's per-stage saturation is offered; one saturator at the input is the default.
- The unison is built into the voice, not a count of voices: the copies share the filter's sum, the envelopes and the
  note, and each side has a filter of its own. The count is fixed; detune, spread and blend are cells.
- A wave fades into the next on the same phases, since a jump of wave is a step in the output.

### The tuning an instrument is built with

- It is part of construction (`InstrumentConfig::tuning`, `SfzConfig::tuning`), stored as program 0 of bank 0 at every
  `prepare`. A tuning dump alone would be lost at each new rate or device, and a render without it would play equal
  temperament without a word; `SfzControls::fork` and `SoundFontControls::fork` carry the whole config for the same reason, so a bounce plays it.
- A System Reset returns to it, as MIDI 1.0 returns a device to its power-up status. A General MIDI System message
  gives equal temperament, General MIDI 2's initial status, with the table kept in program 0.
- A message that returns program 0 to equal temperament replaces the table: a receiver cannot tell it from a dump.

## Recorded audio

`tutti-nodes-stream` adapts the decoders of tutti-audio-formats, pinned at one revision for the whole workspace.

### Sources and conversion

- A source at another rate is converted before it plays, as a value the app runs. The sink states the rate (a
  `ClipSink` has a `SignalSpec`; an `AudioBuf` is the sink in memory), and its channels are the source's or the
  conversion is refused.
- A `step` reads at most a chunk; the app reads progress between steps and drops the conversion to stop. There is no
  callback and no flag.
- A source that fails is converted up to the failure, so the sink does not depend on the chunk.
- The FFT block is at least 4096 frames at the lower rate: the conversion is offline, so the delay costs nothing. A
  ratio needing more than 2^22 frames, or a rate with a part of a hertz, is refused.
- A WAV or AIFF source takes its float as a type parameter, so a float file of the other width is refused at open.
  FLAC reads as either float, MP3 and Vorbis as `f32` only. The converted copy on disk is a float WAV (RF64 past
  4 GiB).
- Opening has one refusal type, `OpenError<E>`: the decoder's error, no stated length, or samples the source does not
  read. A read gives the decoder's own error.

### Clips

- **One clip node.** Loaded or streamed, following its speed or keeping its pitch: each is the same thing with another
  setting, so it is `ClipConfig` (`ClipSound`, `ClipPitch`) and not a type. The kind is chosen once, in `prepare`, and
  a `set` that needs another kind gives the config back for a new node.
- `ClipConfig` is what a clip plays, since `Clip` is the node. With no map it plays at its own speed from the region's
  start.
- A start and an end are the first frame at or after their beats, counted in each lap of a loop, so a clip at speed 1
  reads its samples exactly on every lap and two clips that split a take leave no gap.
- A sinc is built to the next power of two at or above the fastest speed when the clip is set (2 to 512, half-width
  8), so a tempo change within the bound stays band-limited.
- A side that starts at or before source time 0 enters at full.
- A fade's curve is the level from silence, run forward for a fade-in and backward for a fade-out, so a linear pair
  over the same frames sums to one. A fade-out needs a clip with a length.
- A change of gain or fade starts no new side: it crossfades even on the sample's first frame.
- A clip reads the queued changes of the transport. A loaded clip reads nothing ahead, since its audio is there.
  `ClipControls::is_ready` compares the seeks given (waiting ones too) with those prepared for, so it is false from the
  moment a seek is given until the new place is read.
- A clip that keeps its pitch follows a queued tempo change its frames can reach (a window forward, a hop back), and primes its
  other vocoder for a longer move.

### The preview player

- Its ports are a trigger, a release and the speed's control input, high at or above 0.5, acting on a rise, as the
  envelope's. Its speed is moved in octaves and the cell read once a block.
- A `set` stops what sounds, and the next trigger plays the new value.
- The end of a region fades by reading on through the file under silence. A start on the sample's first frame,
  forwards, enters at full; any other fades in. A removal fades over the final block, at most 64 frames.
- `PlayerHandle::is_playing` is whether a sound plays at the end of the node's last block, so it is false during the
  fade after an end.

### Paged sources and streamed clips

- The feeder knows no transport: `Feeder::fill` is given spans of stored frames in order of need. Two `rtrb` rings of
  one place a slot carry the slots, and a slot has one swap unanswered, so neither ring is full and no buffer is freed
  on the audio side. There is no loom model of them, because the only shared state is the rings and `rtrb` is not built
  on loom's atomics.
- One processor plays memory and pages, generic over where its frames come from, so the two cannot drift.
- The order "drain, then borrow" is one function, modelled in loom over a ring with release and acquire.
- The feeder plans from what the node reads (the transport, the value, one gauge of the output frame), so a seek, a
  `set` or a loop needs no message of its own. It plans the clip's own place function, plus 64 frames past each cut for
  the old side of the splice; stopped, as though the transport played. A plan is bounded at 8 192 pieces, a lookahead
  that is not finite or is below 0 is refused (a long one keeps at most the source's pages), and `VoiceFillProgress`'s `within` says
  how far a plan got. The plan is kept while nothing changes, since under a transport loop of a few hundred frames a
  plan costs more than the read of a page.
- A frame is there only with the 64 after it, so a gap is seen while the old side can still be read, and it is a jump
  to silence for the splice. `missing` counts silent frames as they are emitted. A frame composed ahead without its
  pages is composed again when they arrive.
- **The reading is the node's background work**, which the graph runs. Nothing the app calls fills or collects
  anything. A source that fails is one report of the graph, `ClipControls::fault` says so until a `retry`, and the
  source is opened again by the closure it came from.
- **A failed clip with nothing loaded sleeps**: its blocks do not wake its work, so a hundred of them cost what idle
  ones do. `retry`, `set` and a new transport wake it.
- **Offline a clip reads for itself**, in `process`, since nothing waits for the block.

### SoundFont banks

A bank is set while the node renders: see M93 and M94. The audio thread clones, frees and allocates no bank.

## The plugin node

- **One node for both hostings.** A plugin in the app's process and one in a server differ in how a block is made and
  in nothing the graph sees, so only the constructor differs (`HostedPlugin::load_in_process` or `load`, which the
  limit of a block goes to).
- **The node of a server waits, up to a limit the app sets** (N122). Playing each block one block late was rejected: it
  would add a block of latency to every plugin in a server and none in the app's process.
- **The plugin is one value, and its nodes borrow it** (N124). A node that owned the plugin's processor could be
  replaced only by giving the processor back first, which costs a gap and the sounding notes.
- **Only the parameters the app names get a control input**: a plugin may have thousands and a node at most 64 ports of
  a kind. The others are set through their cells.
- **An app sets a plugin up before the node takes it over** (`from_plugin`), as for ARA. A method for each thing a
  format lets a host do between loading and activating was rejected: the app has all of them on the `Plugin`.
- **A plugin handed over is not loaded again.** `reload` and `try_clone_offline` are errors: the node has no source
  to load from, and a new instance would lack what the app did to this one.
- **One offset input for each**, not one for automation and one for modulation.
- **What the formats leave to the host stays with the app.** The node pauses nothing while a user holds a knob, and does
  not reset a plugin when the song jumps.
- **The app says whether the host records** (`with_recording`, a `Param<bool>`), one for all plugin nodes as the
  transport's `Publisher` is one for all, so one write reaches every plugin. The plugin is told while stopped too,
  since VST 3 and CLAP give playing and recording flags of their own.
