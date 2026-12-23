# 2. MIDI node conventions

The nodes under `crates/midi/` read MIDI from their event inputs. The [node conventions](node-conventions.md) apply to
them too (the audio thread, idle, blocks, widths); this chapter states what reading MIDI adds.

<a id="m1"></a>**M1.** A node shall read MIDI as Universal MIDI Packets from an event input, decoded by `tutti-ump`. It
shall hold no parser and no note logic of its own.

*Test* (`tutti-nodes-contract`): `a_packet_carries_its_address_and_message_at_its_frame`.

<a id="m2"></a>**M2.** An event shall act from its own frame.

*Test* (`tutti-midi-nodes-cv`): `a_note_raises_the_gate_at_its_frame_and_its_note_off_drops_it`;
`a_note_wakes_a_sleeping_note_to_cv_at_its_frame`.

<a id="m3"></a>**M3.** A node shall read the messages of one Group, the first unless it is told another, and, when it is
given a channel, of that channel alone.

*Test* (`tutti-midi-nodes-cv`): `a_node_hears_its_group_alone`; `a_node_of_one_channel_hears_no_other`;
`a_controller_node_hears_its_group_and_channel_alone`.

## 2.1 NoteToCv

<a id="m4"></a>**M4.** Which note plays shall be `tutti-voice-allocation`'s `VoiceAllocator` with a polyphony of 1, mono or legato
as the node is made. The gate shall be 1 while that voice is not released.

*Test*: `every_new_note_of_a_mono_node_attacks_and_a_legato_move_does_not`;
`the_damper_keeps_the_gate_until_it_comes_up_and_all_sound_off_drops_it`.

<a id="m5"></a>**M5.** The trigger shall be 1 for the one frame at which the allocator answers `Start`, and 0 everywhere else: a
`Retarget` gives none. A Note Off and a Note On at one frame keep the gate at 1, and the trigger is then the only mark of
the new note.

*Test*: `every_new_note_of_a_mono_node_attacks_and_a_legato_move_does_not`;
`a_note_off_and_a_note_on_at_one_frame_keep_the_gate_and_give_a_trigger`.

<a id="m6"></a>**M6.** The pitch shall be octaves above the reference note the node is made with: the note with its tuning
and per-note pitch, offset by its channel's bend. It shall stay after the gate falls, and follow the bend there.

*Test*: `the_pitch_is_octaves_above_the_reference_note`; `a_bend_moves_the_pitch_by_the_channels_range_from_its_frame`;
`a_per_note_pitch_bend_moves_the_playing_note`; `a_midi1_registered_parameter_and_data_increment_set_the_bend_range`.

<a id="m7"></a>**M7.** The velocity shall be the last note's as a fraction of full scale, kept until the next note.

*Test*: `the_velocity_is_the_fraction_of_full_scale_kept_until_the_next_note`.

<a id="m8"></a>**M8.** A glide shall be set by MIDI alone, as the allocator reads it. The pitch shall leave the glide's source
key at the note's frame and reach the note's own after the glide's time, linearly in octaves. A note with no glide ends
the one before it.

*Test*: `portamento_glides_from_the_key_before_in_the_time_the_channel_was_told`;
`a_portamento_control_glides_one_note_from_its_key_with_the_bend_on_top`;
`a_note_without_a_glide_ends_the_glide_before_it`.

<a id="m9"></a>**M9.** A node shall report idle only while every output is zero and nothing in it moves, because a skipped
node's outputs read as zeros. It shall mark an output silent in a block in which it wrote only zeros.

*Test*: `a_note_to_cv_sleeps_until_its_first_note_and_never_after`.

## 2.2 ControllersToCv

<a id="m10"></a>**M10.** A node shall give one mono output for each signal it is made with, stepped at the frame of the
message that moves it and unsmoothed. A signal no message could move shall be refused when the node is made.

*Test*: `a_controller_steps_at_its_frame_to_its_fraction_of_full_scale`; `a_signal_no_message_moves_is_refused`;
`a_message_wakes_a_sleeping_controllers_to_cv_at_its_frame`.

<a id="m11"></a>**M11.** Modulation, Channel Volume, Expression, Pan, the pitch bend and Channel Pressure shall be read
from the channel's `ControllerState`. The bend shall be in octaves over the channel's range, Pan in `-1..=1` by RP-036, and
the rest in `0..=1` of full scale.

*Test*: `the_channels_kept_controllers_start_at_their_defaults_and_take_their_lsb`;
`the_bend_is_in_octaves_over_the_channels_range_and_pressure_over_full_scale`;
`a_controllers_to_cv_sleeps_while_every_signal_is_zero`; `a_full_scale_midi2_controller_reads_exactly_one`.

<a id="m12"></a>**M12.** Reset All Controllers shall return what RP-015 names, and leave the rest.

*Test*: `reset_all_controllers_returns_what_rp_015_names`.

<a id="m13"></a>**M13.** A per-note signal shall be of the note the allocator plays. It shall be 0 at a new note and then take
what the note's number was told.

*Test*: `per_note_signals_are_of_the_note_that_plays`.
