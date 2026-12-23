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

## 2.3 System messages

Both nodes read these from their Group, whatever channel they are given.

<a id="m14"></a>**M14.** A node shall read the Universal System Exclusive messages to its device ID or to all devices, and
apply them as the allocator does. Master Fine and Coarse Tuning (CA-025) shall move the pitch, and so shall the MIDI
Tuning Standard: a real-time change moves a sounding note.

*Test* (`tutti-midi-nodes-cv`): `master_coarse_and_fine_tuning_shift_the_pitch`;
`a_single_note_tuning_change_moves_that_note`; `a_universal_message_to_another_device_is_not_read`.

<a id="m15"></a>**M15.** A General MIDI System message (General MIDI 2 section 4.9) shall drop the gate and put the
controllers and the tuning in their initial state. After a System On every channel is polyphonic (section 2.5), so until a
System Off the voice goes to the latest note and none is returned to.

*Test*: `general_midi_system_messages_return_the_tuning_to_its_initial_state`;
`a_system_message_or_system_reset_returns_the_controllers_to_their_initial_values`;
`a_legato_node_is_polyphonic_from_general_midi_system_on_to_system_off`.

<a id="m16"></a>**M16.** After an Active Sensing, more than 330 ms with no message of the Group shall release the note and
lift the pedals (MIDI 1.0 p.32), at the first output frame past that time. The time is the output frame over the graph's
sample rate, never a clock's.

*Test*: `an_active_sensing_timeout_drops_the_gate_at_its_frame`;
`the_active_sensing_time_is_counted_in_frames_at_the_graphs_rate`;
`any_message_of_the_group_restarts_the_active_sensing_time`; `without_active_sensing_silence_turns_nothing_off`;
`an_active_sensing_timeout_lifts_the_damper`;
`an_active_sensing_timeout_leaves_a_controller_node_no_key_to_return_to`.

<a id="m17"></a>**M17.** System Reset shall return a node to what a new one is (MIDI 1.0 p.33).

*Test*: `system_reset_returns_a_note_node_to_its_power_up_condition`;
`a_system_message_or_system_reset_returns_the_controllers_to_their_initial_values`.

## 2.4 MIDI effects

The effects are `tutti-midi-effects`, which has no node; an effect node passes its events to them, so these hold for it.

<a id="m18"></a>**M18.** A Note Off shall end what its Note On started, whatever the settings are by then. A Note Off with
no Note On shall not be sent.

*Test* (`tutti-midi-effects`): `a_note_off_ends_what_its_note_on_started_after_the_shift_changed`;
`two_strikes_of_one_key_end_oldest_first_each_on_its_own_note`; `a_refused_note_on_has_no_note_off`.

<a id="m19"></a>**M19.** When input notes share an output note, its Note Offs shall be sent when the last of them ends, one
for each Note On sent.

*Test*: `inputs_on_one_output_note_end_it_only_with_the_last_one`.

<a id="m20"></a>**M20.** A refused Note Off shall be kept, sent later and counted, and shall go before a new Note On of its
note.

*Test*: `a_refused_note_off_is_kept_counted_once_and_sent_later`;
`a_pending_note_off_goes_before_a_new_note_on_of_its_note`.

<a id="m21"></a>**M21.** Polyphonic Pressure, Per-Note Pitch Bend, the per-note controllers, Per-Note Management and
Portamento Control shall follow their note.

*Test*: `every_per_note_message_follows_its_note`; `a_message_after_the_note_off_goes_to_the_note_that_was_released`;
`portamento_control_names_the_note_its_key_became`.

<a id="m22"></a>**M22.** A note that leaves the range shall be dropped with its per-note messages, and counted. A pitch a
note is told (Attribute Pitch 7.9, Registered Per-Note Controller #3) shall move with the note.

*Test*: `a_note_out_of_range_is_dropped_with_its_messages`; `the_pitches_a_note_is_told_move_with_it`;
`a_told_pitch_out_of_range_drops_what_tells_it`.

<a id="m23"></a>**M23.** A packet shall keep its protocol.

*Test*: `each_packet_keeps_its_protocol_group_and_channel`.

<a id="m24"></a>**M24.** All Notes Off, All Sound Off and System Reset shall end what an effect sounds for their channel or
Group.

*Test*: `all_notes_off_ends_what_is_sounding_on_its_channel`;
`a_system_reset_and_release_all_end_every_note_in_its_own_protocol`.


<a id="m25"></a>**M25.** Events to come shall be kept in a fixed capacity, come out by frame and, at one frame, in the order
they were pushed. A push past the capacity shall give the event back and be counted.

*Test*: `events_come_out_by_frame_and_one_frame_in_the_order_pushed`;
`a_span_takes_what_is_due_before_its_end_and_what_is_late`;
`a_push_past_the_capacity_gives_the_event_back_and_is_counted`.

<a id="m26"></a>**M26.** A channel map shall move a note's messages with the note, and a channel-wide message by the route in
force.

*Test*: `a_note_stays_on_the_channel_it_started_on_after_the_route_changed`;
`two_channels_routed_to_one_share_its_notes`.

<a id="m27"></a>**M27.** A filter shall keep a note or drop it with its per-note messages, and shall pass the Note Off of a
note it kept, whatever its settings are by then.

*Test*: `a_split_keeps_its_keys_with_their_messages`; `a_filter_keeps_the_groups_channels_and_kinds_it_names`.
