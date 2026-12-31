# 2. MIDI node conventions

Some nodes read MIDI from their event inputs: control voltage (CV) nodes that turn notes into signals,
effects that rewrite a note stream, and instruments that play it. They are the nodes of `tutti-nodes-cv`,
`tutti-nodes-midi`, `tutti-nodes-instrument`, `tutti-nodes-soundfont` and `tutti-nodes-sfz`.

The [node conventions](node-conventions.md) apply to them too (the audio thread, idle, blocks, widths).
This chapter states what reading MIDI adds. For the SFZ instrument (`SfzNode`), only M101 names it.

Words used here: a *note* is a key played, from its Note On to its Note Off; its *velocity* is how hard it
was struck; a *channel* is one of the 16 streams of a MIDI *Group* (MIDI 2.0 has 16 Groups); a *voice* is
what sounds one note.

<a id="m1"></a>**M1.** A node shall read MIDI as Universal MIDI Packets (the MIDI 2.0 wire format, which also
carries MIDI 1.0) from an event input, decoded by `tutti-ump`. It shall have no parser and no note logic of
its own.

*Test* (`tutti-nodes-contract`): `a_packet_carries_its_address_and_message_at_its_frame`.

<a id="m2"></a>**M2.** An event shall act from its own frame.

*Test* (`tutti-nodes-cv`): `a_note_raises_the_gate_at_its_frame_and_its_note_off_drops_it`;
`a_note_wakes_a_sleeping_note_to_cv_at_its_frame`.

<a id="m3"></a>**M3.** A node shall read the messages of one Group, the first unless it is told another, and,
when it is given a channel, of that channel alone.

*Test* (`tutti-nodes-cv`): `a_node_hears_its_group_alone`; `a_node_of_one_channel_hears_no_other`;
`a_controller_node_hears_its_group_and_channel_alone`.

## 2.1 NoteToCv

`NoteToCv` turns the notes of one line of music into four signals: a gate (is a key down), a trigger (a new
note starts), a pitch and a velocity.

<a id="m4"></a>**M4.** Which note plays shall be `tutti-voice-allocation`'s `VoiceAllocator` with a polyphony
of 1, mono or legato as the node is made. The gate shall be 1 while that voice is not released.

*Test*: `every_new_note_of_a_mono_node_attacks_and_a_legato_move_does_not`;
`the_damper_keeps_the_gate_until_it_comes_up_and_all_sound_off_drops_it`.

<a id="m5"></a>**M5.** The trigger shall be 1 for the one frame at which the allocator answers `Start`, and 0
everywhere else: a `Retarget` (the voice moving to another note without a new attack) gives none. A Note Off
and a Note On at one frame keep the gate at 1, and the trigger is then the only mark of the new note.

*Test*: `every_new_note_of_a_mono_node_attacks_and_a_legato_move_does_not`;
`a_note_off_and_a_note_on_at_one_frame_keep_the_gate_and_give_a_trigger`.

<a id="m6"></a>**M6.** The pitch shall be octaves above the reference note the node is made with: the note with
its tuning and per-note pitch, offset by its channel's bend. It shall stay after the gate falls, and follow the
bend there.

*Test*: `the_pitch_is_octaves_above_the_reference_note`; `a_bend_moves_the_pitch_by_the_channels_range_from_its_frame`;
`a_per_note_pitch_bend_moves_the_playing_note`; `a_midi1_registered_parameter_and_data_increment_set_the_bend_range`.

<a id="m7"></a>**M7.** The velocity shall be the last note's as a fraction of full scale, kept until the next
note.

*Test*: `the_velocity_is_the_fraction_of_full_scale_kept_until_the_next_note`.

<a id="m8"></a>**M8.** A glide (the pitch sliding from the note before) shall be set by MIDI alone, as the
allocator reads it. The pitch shall leave the glide's source key at the note's frame and reach the note's own
after the glide's time, linearly in octaves. A note with no glide ends the one before it.

*Test*: `portamento_glides_from_the_key_before_in_the_time_the_channel_was_told`;
`a_portamento_control_glides_one_note_from_its_key_with_the_bend_on_top`;
`a_note_without_a_glide_ends_the_glide_before_it`.

<a id="m9"></a>**M9.** A node shall report idle only while nothing in it moves, and shall name with
`Io::rest_audio` the value of each output that is not zero (N113), since a skipped node's other outputs read as
zeros. With an output that is not zero it shall not report while a time of Active Sensing runs (M16), which a
skipped node would not reach. It shall mark an output silent in a block in which it wrote only zeros. This
holds for each CV node.

*Test*: `a_note_to_cv_sleeps_until_its_first_note_and_never_after`; `a_note_to_cv_with_a_note_down_sleeps_with_its_gate_up`;
`a_note_to_cv_with_a_note_down_is_called_while_active_sensing_waits`; `a_controllers_to_cv_sleeps_while_every_signal_is_zero`.

## 2.2 ControllersToCv

`ControllersToCv` turns the controllers of a channel (wheels, pedals, faders, pressure) into signals.

<a id="m10"></a>**M10.** A node shall give one mono output for each signal it is made with, stepped at the frame
of the message that moves it and unsmoothed. A signal no message could move shall be refused when the node is
made.

*Test*: `a_controller_steps_at_its_frame_to_its_fraction_of_full_scale`; `a_signal_no_message_moves_is_refused`;
`a_message_wakes_a_sleeping_controllers_to_cv_at_its_frame`.

<a id="m11"></a>**M11.** Modulation, Channel Volume, Expression, Pan, the pitch bend and Channel Pressure shall
be read from the channel's `ChannelSettings`. The bend shall be in octaves over the channel's range, Pan in
`-1..=1` by RP-036, and the rest in `0..=1` of full scale.

*Test*: `the_channels_kept_controllers_start_at_their_defaults_and_take_their_lsb`;
`the_bend_is_in_octaves_over_the_channels_range_and_pressure_over_full_scale`;
`a_controllers_to_cv_sleeps_while_every_signal_is_zero`; `a_full_scale_midi2_controller_reads_exactly_one`.

<a id="m12"></a>**M12.** Reset All Controllers shall return what RP-015 names, and leave the rest.

*Test*: `reset_all_controllers_returns_what_rp_015_names`.

<a id="m13"></a>**M13.** A per-note signal shall be of the note the allocator plays. It shall be 0 at a new note
and then take what the note's number was told.

*Test*: `per_note_signals_are_of_the_note_that_plays`.

## 2.2a PolyToCv

`PolyToCv` is `NoteToCv` with several voices, for chords.

<a id="m63"></a>**M63.** A `PolyToCv` shall give each of its voices a gate, a pitch, a velocity and a pressure,
at most `MAX_VOICES` voices, as M6 to M8 say of a `NoteToCv`'s, and the pressure the Polyphonic Pressure of the
voice's note, 0 at a new note.

*Test* (`tutti-nodes-cv`): `a_node_has_at_most_sixteen_voices`; `each_note_takes_a_voice_and_its_signals_follow_it_alone`;
`pressure_is_the_notes_own`; `a_bend_moves_every_voice_of_its_channel`;
`a_portamento_control_glides_one_voice_with_no_new_attack`; `the_damper_and_all_sound_off_reach_every_voice`;
`system_messages_reach_every_voice`.

<a id="m64"></a>**M64.** Which voice plays a note shall be the allocator's. A voice that never played shall be
taken before a released one, and released voices in the order they were released. A new note on a voice whose
gate is 1 shall give the gate 0 for its first frame.

*Test*: `a_new_note_takes_the_voice_that_has_been_free_longest`; `free_voices_are_taken_in_the_order_they_became_free`;
`a_stolen_voice_drops_its_gate_for_the_frame_of_the_new_note`; `a_node_that_never_steals_drops_the_note`;
`a_poly_to_cv_sleeps_until_its_first_note_and_never_after`.

## 2.3 System messages

The CV nodes read these from their Group, whatever channel they are given.

<a id="m14"></a>**M14.** A node shall read the Universal System Exclusive messages to its device ID or to all
devices, and apply them as the allocator does. Master Fine and Coarse Tuning (CA-025) shall move the pitch, and
so shall the MIDI Tuning Standard: a real-time change moves a sounding note.

*Test* (`tutti-nodes-cv`): `master_coarse_and_fine_tuning_shift_the_pitch`;
`a_single_note_tuning_change_moves_that_note`; `a_universal_message_to_another_device_is_not_read`.

<a id="m15"></a>**M15.** A General MIDI System message (General MIDI 2 section 4.9) shall drop the gate and put
the controllers and the tuning in their initial state. After a System On every channel is polyphonic (section
2.5), so until a System Off the voice goes to the latest note and none is returned to.

*Test*: `general_midi_system_messages_return_the_tuning_to_its_initial_state`;
`a_system_message_or_system_reset_returns_the_controllers_to_their_initial_values`;
`a_legato_node_is_polyphonic_from_general_midi_system_on_to_system_off`.

<a id="m16"></a>**M16.** After an Active Sensing (a message a sender repeats to show it is connected), more than
330 ms with no message of the Group shall release the note and lift the pedals (MIDI 1.0 p.32), at the first
output frame past that time. The time is the output frame over the graph's sample rate, never a clock's.

*Test*: `an_active_sensing_timeout_drops_the_gate_at_its_frame`;
`the_active_sensing_time_is_counted_in_frames_at_the_graphs_rate`;
`any_message_of_the_group_restarts_the_active_sensing_time`; `without_active_sensing_silence_turns_nothing_off`;
`an_active_sensing_timeout_lifts_the_damper`;
`an_active_sensing_timeout_leaves_a_controller_node_no_key_to_return_to`.

<a id="m17"></a>**M17.** System Reset shall return a node to what a new one is (MIDI 1.0 p.33).

*Test*: `system_reset_returns_a_note_node_to_its_power_up_condition`;
`a_system_message_or_system_reset_returns_the_controllers_to_their_initial_values`.

## 2.4 MIDI effects

The effects are `tutti-midi-effects`, which has no node; an effect node passes its events to them (section 2.5),
so these rules hold for it. They keep a note's messages together when notes are moved, split or dropped.

<a id="m18"></a>**M18.** A Note Off shall end what its Note On started, whatever the settings are by then. A Note
Off with no Note On shall not be sent.

*Test* (`tutti-midi-effects`): `a_note_off_ends_what_its_note_on_started_after_the_shift_changed`;
`two_strikes_of_one_key_end_oldest_first_each_on_its_own_note`; `a_refused_note_on_has_no_note_off`.

<a id="m19"></a>**M19.** When input notes share an output note, its Note Offs shall be sent when the last of them
ends, one for each Note On sent.

*Test*: `inputs_on_one_output_note_end_it_only_with_the_last_one`.

<a id="m20"></a>**M20.** A refused Note Off shall be kept, sent later and counted, and shall go before a new Note
On of its note.

*Test*: `a_refused_note_off_is_kept_counted_once_and_sent_later`;
`a_pending_note_off_goes_before_a_new_note_on_of_its_note`.

<a id="m21"></a>**M21.** Polyphonic Pressure, Per-Note Pitch Bend, the per-note controllers, Per-Note Management
and Portamento Control shall follow their note.

*Test*: `every_per_note_message_follows_its_note`; `a_message_after_the_note_off_goes_to_the_note_that_was_released`;
`portamento_control_names_the_note_its_key_became`.

<a id="m22"></a>**M22.** A note that leaves the range shall be dropped with its per-note messages, and counted. A
pitch a note is told (Attribute Pitch 7.9, Registered Per-Note Controller #3) shall move with the note.

*Test*: `a_note_out_of_range_is_dropped_with_its_messages`; `the_pitches_a_note_is_told_move_with_it`;
`a_told_pitch_out_of_range_drops_what_tells_it`.

<a id="m23"></a>**M23.** A packet shall keep its protocol.

*Test*: `each_packet_keeps_its_protocol_group_and_channel`.

<a id="m24"></a>**M24.** All Notes Off, All Sound Off and System Reset shall end what an effect sounds for their
channel or Group.

*Test*: `all_notes_off_ends_what_is_sounding_on_its_channel`;
`a_system_reset_and_release_all_end_every_note_in_its_own_protocol`.

<a id="m25"></a>**M25.** Events to come shall be kept in a fixed capacity, come out by frame and, at one frame, in
the order they were pushed. A push past the capacity shall give the event back and be counted.

*Test*: `events_come_out_by_frame_and_one_frame_in_the_order_pushed`;
`a_span_takes_what_is_due_before_its_end_and_what_is_late`;
`a_push_past_the_capacity_gives_the_event_back_and_is_counted`.

<a id="m26"></a>**M26.** A channel map shall move a note's messages with the note, and a channel-wide message by
the route in force.

*Test*: `a_note_stays_on_the_channel_it_started_on_after_the_route_changed`;
`two_channels_routed_to_one_share_its_notes`.

<a id="m27"></a>**M27.** A filter shall keep a note or drop it with its per-note messages, and shall pass the Note
Off of a note it kept, whatever its settings are by then.

*Test*: `a_split_keeps_its_keys_with_their_messages`; `a_filter_keeps_the_groups_channels_and_kinds_it_names`.

<a id="m28"></a>**M28.** A velocity law shall move the velocity of a Note On in the width of its protocol and
leave every other message.

- A MIDI 1.0 Note On shall never become velocity 0 (MIDI 1.0 p.10), and one at velocity 0, which is a Note Off,
  shall pass as it is.
- A MIDI 2.0 Note On at velocity 0 is a Note On (M2-104 section 7.4.2) and the law shall apply to it.

*Test* (`tutti-midi-effects`): `a_midi1_note_on_never_becomes_velocity_0`;
`a_midi1_note_on_at_velocity_0_passes_as_the_note_off_it_is`; `a_midi2_note_on_at_velocity_0_is_a_note_on_the_law_applies_to`;
`each_law_gives_its_figure_in_the_width_of_the_note_on`; (`tutti-nodes-midi`):
`a_velocity_curve_keeps_each_protocol_to_its_meaning_of_zero`.

## 2.5 Effect nodes

The nodes of `tutti-nodes-midi` have one event input and one event output.

<a id="m29"></a>**M29.** An effect node shall declare one event out for each event in, and more where one event in
can cause several out:

- A node that moves or makes notes, and ends them itself on an All Notes Off, shall add one for each note it can
  keep, since one All Notes Off ends them all.
- `ToMidi2` shall add one for each of the 256 channels, each of which can keep a Data Entry back.
- `ToMidi1` shall declare four for one (M2-104 Appendix D.2.3).

*Test*: `every_event_node_cuts_starts_allocates_and_keeps_its_rate_at_f32`;
`all_notes_off_ends_every_note_within_the_declared_rate`; `a_timeout_stays_within_the_declared_rate_beside_a_full_window`;
`a_registered_controller_stays_within_four_times_the_inputs_rate`; `a_velocity_curve_gives_one_event_for_each`.

<a id="m30"></a>**M30.** An effect node shall read its settings at the start of each call, not on a grid: it has no
runner to aim, and a sounding note keeps what it started with (M18). A write shall wake a skipped node (N8).

*Test*: `a_note_off_ends_what_its_note_on_started_after_the_shift_changed_in_a_graph`;
`a_setting_written_while_a_node_sleeps_is_heard`; `a_fractional_shift_is_rounded_to_the_nearest_semitone`.

<a id="m31"></a>**M31.** A node that keeps notes shall send what was refused of its Note Offs at the start of the
next call, and shall report idle unless one is still to be sent.

*Test*: `a_refused_note_off_keeps_the_node_awake_until_it_is_sent`;
`every_event_node_sleeps_between_its_events_and_gives_the_same`.

<a id="m32"></a>**M32.** `ToMidi1` shall give the Default Translation of M2-104 Appendix D.2 for each MIDI 2.0
channel voice message, pass every other packet, and count a message that has no MIDI 1.0 form (D.2.8).

*Test*: `a_midi2_velocity_of_0_is_velocity_1_in_midi1`;
`what_has_no_midi1_form_is_counted_and_what_has_no_protocol_passes`.

<a id="m33"></a>**M33.** `ToMidi2` shall give the Default Translation of M2-104 Appendix D.3 over its stream. A
Data Entry MSB with no LSB shall be sent with an LSB of 0 at the output frame its timeout ends, as D.3.3
suggests, and the node shall not report idle while a timeout runs.

*Test*: `a_data_entry_with_no_lsb_is_sent_at_the_end_of_its_timeout`; `a_data_entry_completed_in_time_is_sent_once`;
`a_data_entry_a_reset_all_controllers_discards_is_counted_and_never_sent`; `a_midi2_packet_passes_to_midi2_as_it_is`;
`a_midi2_control_change_the_protocol_ignores_is_not_passed_on`.

<a id="m34"></a>**M34.** A MIDI 1.0 stream translated to MIDI 2.0 and back, and a MIDI 2.0 value scaled from 7
bits translated to MIDI 1.0 and back, shall come out as they went in, but for what D.2 and D.3 change: a Note On
at velocity 0 is a Note Off of velocity 64.

*Test*: `a_midi1_stream_comes_back_from_midi2_as_it_was`; `a_scaled_midi2_value_comes_back_from_midi1_as_it_was`;
`a_note_on_at_velocity_0_comes_back_as_a_note_off_of_velocity_64`.

<a id="m74"></a>**M74.** A node that sends notes shall end them on a wire that is taken away, so no note is left
sounding. These are `Transpose`, `MidiFilter`, `ChannelMap`, `Arpeggiator`, `NoteRepeat`, `MidiDelay`,
`MidiClip`, `VelocityCurve`, `ToMidi1`, `ToMidi2` and the `EventInlet` of `tutti-nodes-inlet`.

**The final call.** Such a node shall ask the graph for a final call with room for the most it can have to send:
a Note Off for each note its senders (`tutti_ump::sender`, which keep the notes sent) keep, and the pedals and
switches of M92 for each Channel of each Group and sender: six for a node whose record is of a source that is
gone, and three for one that passes on a stream that goes on.

**A removed wire.** When a wire out of the node is removed, it shall send over that wire, and over no other, one
Note Off for each note sounding, in the protocol of its Note On, and go on as it was. On that wire they come
after the block's own events, at the frame of the last of them or, with none, at the block's first frame.

**A removed node.** It shall send one for each such note at the first frame of its last block.

**A wire into a node** that is removed: the node that sends over it releases over it, and a node that passes notes
on passes those Note Offs on. It shall start no note in either case, and what had yet to go out (an echo to come)
has no Note Off.

A `ClockOut` shall ask for a final call too. While its receivers are told to play, a removed wire out of it shall
get a Stop, and no other wire one, and a removed node shall give one, at the frames a Note Off has above.

A node that passes its packets on (`VelocityCurve`, `ToMidi1`, `ToMidi2`, `EventInlet`) changes none of them to
keep this rule: it records what goes out (`tutti_ump::sender::Record`), and does not send a Note On past its capacity, which it
counts. No node here processes an event port in place, so every wire out of one can be released.

*Test* (`tutti-nodes-midi`): `a_transpose_releases_the_notes_it_shifted`; `a_filter_releases_the_notes_it_kept`;
`a_channel_map_releases_the_notes_where_it_sent_them`; `an_arpeggiator_releases_its_step_and_what_it_passed_on`;
`a_note_repeat_releases_the_step_of_every_key`; `a_midi_delay_releases_the_notes_passed_through_and_their_echoes`;
`a_midi_clip_releases_its_notes_and_lifts_the_pedals_its_clip_pressed`; `a_velocity_curve_releases_the_notes_it_passed_on`;
`a_translation_to_midi1_releases_in_midi1_what_came_in_midi2`; `a_translation_to_midi2_releases_in_midi2_what_came_in_midi1`;
`a_removed_wire_into_a_velocity_curve_is_released_by_its_source`; `a_note_past_the_capacity_of_a_velocity_curve_is_not_sent_and_is_counted`;
(`tutti-nodes-inlet`): `an_event_inlet_releases_the_notes_it_played`; `a_note_past_the_note_capacity_is_not_played_and_counts_as_refused`;
(`tutti-midi-effects`): `every_packet_is_offered_as_it_is_and_a_note_off_ends_one_note_on`; `a_note_is_ended_in_the_protocol_of_its_note_on`;
`what_the_output_did_not_take_is_not_kept`; `a_note_on_past_the_capacity_is_not_offered`;
`all_notes_off_keeps_the_note_offs_and_gives_up_places_to_new_notes`; `a_system_reset_ends_the_notes_of_its_group`;
`a_clock_has_a_final_stop_only_while_its_receivers_are_told_to_play`; (`tutti-nodes-midi`):
`a_removed_clock_out_stops_its_receivers`; (`tutti-nodes-contract`): `midi_effects`; `inlets_and_the_feedback_return`.

An `EventInlet` keeps a record for each of its writers. A writer's `end_notes`, and dropping it, send what ends
the notes and pedals of its record alone. They go out within the port's rate, twice the capacity of every
queue, which has no room set aside for them. What the output refuses of that stays in the record, is offered
again at the start of each following block, and nothing more of that writer's queue is played until all of it
has gone.

*Test* (`tutti-nodes-inlet`): `ending_one_writers_notes_ends_its_notes_and_pedals_and_no_others`;
`a_dropped_writer_ends_its_notes_once_its_queue_is_played`; `a_full_queue_still_takes_the_end_of_its_notes`;
`an_end_the_output_refuses_is_sent_later_and_before_its_writers_next_note`;
`ends_that_take_several_blocks_all_come_once_while_another_writer_goes_on`;
`an_event_inlet_releases_the_notes_and_pedals_of_every_writer`;
`the_final_call_has_the_ends_of_every_writer_beyond_the_rate`.

<a id="m92"></a>**M92.** With the Note Offs of M74, a node that keeps or records notes shall lift each pedal it
sent that is still down and keeps a note sounding past its Note Off:

- the damper (CC 64) and Sostenuto (CC 66) (MIDI 1.0 Detailed Specification 4.2.1, p. A-5),
- and Hold 2 (CC 69), whose effect is the receiver's.

Legato Footswitch (CC 68, p. 14) has a Channel play one note at a time and keeps none, and the Soft pedal (CC 67)
keeps none. A node whose record is of a source that is gone (`EventInlet`, a plugin's event port, `ToMidi1`,
`ToMidi2`, `VelocityCurve`) shall lift these two and every other switch of CC 64 to 69 as well, since nobody else
will. A node that passes on a stream that goes on need not.

It shall send a Control Change of value 0 on each Group and Channel it sent the pedal on, in the protocol it last
pressed it in, and none for a pedal that never went through it. A System Reset it sends, and Reset All
Controllers for the damper and Sostenuto (RP-015), leave the pedal up.

The Note Offs shall come first: a player lets the keys go before the foot, and the lifts then end at once what
the pedals kept, the notes of earlier Note Offs too. The final call's room shall cover both.

*Test* (`tutti-midi-effects`): `a_pedal_left_down_is_lifted_after_the_note_offs_in_its_protocol`;
`only_a_pedal_that_went_out_down_is_lifted`; `a_record_lifts_the_soft_pedal_and_the_legato_footswitch_too`; `reset_all_controllers_and_system_reset_leave_the_pedals_up`;
`a_ledger_lifts_the_pedals_it_passed_on`; `releases_lift_a_pedal_only_a_chase_pressed`; (`tutti-nodes-midi`): `a_note_keeping_node_lifts_the_pedals_it_passed_on`;
`a_velocity_curve_lifts_the_pedals_it_passed_on`; `a_channel_map_lifts_the_pedals_on_the_channels_it_sent_them`;
`a_midi_clip_releases_its_notes_and_lifts_the_pedals_its_clip_pressed`; (`tutti-nodes-inlet`):
`an_event_inlet_lifts_the_pedals_it_played`.

## 2.6 Instruments

`Instrument` (`tutti-nodes-instrument`) is `tutti-voice-allocation`'s `VoiceTable` with voices that render a span
of frames, so M1, M3 and M17 hold for it too. The rules below say how it plays notes and applies what the
specifications say about volume, pan, pedals, tuning and controllers.

<a id="m35"></a>**M35.** An instrument shall start, release and bend a voice at the output frame of its event.

*Test* (`tutti-nodes-instrument`): `a_note_starts_and_stops_at_the_frames_of_its_events`;
`a_bend_reaches_the_voices_of_its_channel_at_its_frame`; `polyphony_and_stealing_follow_the_allocator`.

<a id="m36"></a>**M36.** A `ChannelStrip` (the channel's volume, pan and sends for one voice) shall scale its
signal by the square of its channel's Volume and of its Expression (General MIDI 2 sections 3.3.4 and 3.3.6) and
place it by Pan at constant power (RP-036). An instrument shall scale every voice by the square of Master Volume
(section 4.1) and place it by Master Balance (MIDI 1.0 p.57): below the centre the right side of each output
shall be `(value / 8192)^2`, and above it the left `((16383 - value) / 8191)^2`, the other side staying as it is
(the curve is `tutti-general-midi`'s: no specification gives one). A change shall move a sounding note's gains in
a straight line over `GAIN_RAMP`; a new note shall be at them at once.

*Test*: `volume_expression_and_pan_give_their_stated_gains`; `master_volume_is_the_square_of_its_value`;
`master_volume_is_over_every_plane_of_a_voice`; `master_balance_below_the_centre_quietens_the_right_of_every_output`;
`master_balance_above_the_centre_quietens_the_left_of_every_output`; `a_sounding_note_reaches_a_new_balance_over_the_gain_ramp`;
`a_note_cut_under_a_balance_fades_at_it`; `a_sounding_channel_reaches_a_new_volume_over_the_gain_ramp`;
`each_channel_has_its_own_level`; `the_synth_voice_takes_its_channels_level_pan_and_send`;
`a_synth_voice_taken_again_starts_at_its_channels_gains`.

<a id="m37"></a>**M37.** An instrument shall act on System Reset, General MIDI System messages and an Active
Sensing timeout as M15 to M17 say: each silences its voices or releases them at its own frame.

*Test*: `system_reset_and_general_midi_system_on_silence_the_voices`; `an_active_sensing_timeout_releases_at_its_frame`.

<a id="m102"></a>**M102.** `ChannelStrip::apply_stereo` shall scale the left side of a voice's signal by
`sqrt(2)` times RP-036's gain for the left at the channel's position, and the right side likewise, with the
channel's level as M36 has it, and each send from its own side. A voice places its parts by RP-036, so a centred
part comes out as that of one signal.

*Test* (`tutti-nodes-instrument`): `a_centred_part_of_a_stereo_voice_comes_out_as_one_signal_does`;
`a_stereo_voice_is_scaled_side_by_side_by_level_pan_and_sends`;
`a_pan_sent_under_a_stereo_note_moves_in_a_straight_line`.

<a id="m96"></a>**M96.** An instrument whose rules let the damper take a releasing note again
(`VoiceConfig::redamper`, General MIDI 2 section 3.3.7) shall have its voices catch such a note at the damper's
frame. One above its sustain level decays from the level it is at to that level and stays there, a `SynthVoice`
by `Envelope::recapture` and a `SoundFontVoice` by `Voice::recapture`, layer by layer. A note at or under its
sustain level, a damped one and one released before it gave a frame shall fall on.

*Test* (`tutti-nodes-instrument`): `a_recaptured_voice_holds_at_its_sustain`; `a_damped_voice_is_not_recaptured`;
(`tutti-nodes-soundfont`): `a_releasing_note_the_damper_catches_holds_at_its_sustain`;
`a_note_released_before_it_sounded_is_not_caught`.

<a id="m89"></a>**M89.** An instrument shall answer a Bulk Tuning Dump Request, with or without a bank, to its
device ID or to all devices, with the dump (MIDI Tuning Updated Specification p.2), on its event output at the
request's frame, whole and in order. The output shall carry nothing else. A request past `REPLIES_PER_BLOCK` in
any span of the graph's largest block shall be counted and not answered at all.

*Test*: `a_dump_request_is_answered_at_its_frame`; `a_dump_request_with_a_bank_is_answered_whole`;
`a_dump_request_to_another_device_is_not_answered`;
`a_reply_goes_out_whole_in_a_block_of_fewer_frames_than_it_has_packets`;
`a_reply_past_the_replies_a_block_takes_is_counted_and_not_sent_in_part`;
`the_replies_of_a_block_are_counted_across_the_calls_it_lies_in`.

<a id="m101"></a>**M101.** An instrument, and an `SfzNode`, shall start in the tuning it was built with
(`InstrumentConfig::tuning`, `SoundFontConfig::tuning`, `SfzConfig::tuning`), stored as tuning program 0 of bank 0 at every `prepare`; a fork
of an `SfzNode` or of a SoundFont instrument, and an instrument set on it later, keep it. A System Reset shall put it
there again, with every channel playing it. A General MIDI System message leaves every channel in equal temperament (General MIDI 2
section 4.9) with the programs kept, until a channel selects a tuning or a message stores into program 0 of bank
0.

*Test* (`tutti-nodes-instrument`): `a_note_sounds_at_the_tuning_the_instrument_was_built_with`;
`the_tuning_built_in_is_there_at_a_second_prepare`; `a_real_time_change_moves_a_sounding_note_off_the_tuning_built_in`;
`a_system_reset_brings_back_the_tuning_built_in`;
`a_general_midi_system_on_is_equal_temperament_until_the_tuning_is_selected`; (`tutti-nodes-soundfont`):
`a_fork_starts_in_the_tuning`; (`tutti-nodes-sfz`):
`a_node_built_with_a_tuning_reads_its_file_at_it`; `a_fork_keeps_the_tuning`; `a_new_instrument_keeps_the_tuning`.

### SubtractiveVoice

`SubtractiveVoice` is a synthesizer voice of the classic kind: two oscillators and noise, through a filter, shaped
by envelopes and an LFO.

<a id="m103"></a>**M103.** `SubtractiveVoice` shall move its filter's cutoff by one sum in cents (hundredths of a
semitone), moved into the filter's range once. The sum is:

- the key tracking times the note's distance from key 60,
- the filter envelope times its amount,
- the velocity less one times its amount,
- 4800 cents times the channel's Sound Controller 5,
- 4800 cents times the note's own,
- the note's pressure times its amount,
- the routed filter cutoff,
- and the LFO times the sum of its cell's depth and the routed LFO filter depth.

*Test* (`tutti-nodes-instrument`): `each_term_moves_the_cutoff_by_its_cents`; `a_routed_lfo_depth_sweeps_the_cutoff`.

<a id="m104"></a>**M104.** A `SubtractiveVoice`'s waves shall have the harmonics of their Fourier series, a pulse
with no mean, and its filter's responses the gains of the two-pole section at the cutoff and quality of its cells,
Sound Controller 2 multiplying the quality by `16^x`.

*Test* (`tutti-nodes-instrument`): `the_waves_have_the_harmonics_of_their_series`;
`a_note_sounds_at_its_keys_frequency_moved_by_the_bend`; `the_responses_of_the_filter_are_those_of_its_section`;
`harmonic_intensity_multiplies_the_quality`.

<a id="m105"></a>**M105.** A write to a `SubtractiveVoice`'s cells shall move a sounding note in a straight line
over `GAIN_RAMP`, a change of response with the filter's state kept and a second one after the first. A wave shall
fade into the next over `GAIN_RAMP` from the same phases, a second one after the first, and a value that is not
finite shall not be taken. Sound Controllers 3, 4 and 6 shall move both envelopes.

*Test* (`tutti-nodes-instrument`): `a_cutoff_written_under_a_note_moves_in_a_straight_line`;
`a_response_written_under_a_note_moves_over_the_ramp`; `a_wave_written_under_a_note_fades_in`;
`a_cutoff_that_is_not_finite_is_not_taken`; `an_attack_time_moves_the_filters_envelope_too`.

<a id="m106"></a>**M106.** What a `SubtractiveVoice` renders shall not depend on how its frames are cut into calls,
a filter state that is no longer finite shall be cleared, and a voice shall be under 4 KiB.

*Test* (`tutti-nodes-instrument`): `an_instrument_writes_cuts_starts_and_allocates_as_the_contract_says_at_f32`; `an_instrument_writes_cuts_starts_and_allocates_as_the_contract_says_at_f64`;
`a_state_that_is_no_longer_finite_is_cleared`; `a_voice_is_under_four_kilobytes`.

<a id="m107"></a>**M107.** A note's own controllers shall move its `SubtractiveVoice` in a straight line over
`GAIN_RAMP`: Sound Controller 5 the cutoff by 4800 cents either side of its centre, the pressure by its amount,
and Volume the level by the square of its value. A Member Channel's (in MPE, one note to a channel) CC 74 shall
move the cutoff once.

*Test* (`tutti-nodes-instrument`): `a_notes_own_controllers_move_its_cutoff_and_level`;
`a_member_channels_brightness_moves_the_cutoff_once`.

<a id="m108"></a>**M108.** A `LadderFilter` shall take the tap and saturators it is made with, its resonance as the
loop's feedback, Sound Controller 2 moving it toward 1 above the centre and toward 0 below, and its drive as the
gain into the loop.

*Test* (`tutti-nodes-instrument`): `the_taps_of_the_ladder_fall_12_and_24_db_an_octave`;
`the_resonance_of_the_ladder_is_its_feedback`; `a_driven_ladder_saturates_where_it_says`;
`a_drive_written_under_a_note_moves_in_a_straight_line`.

<a id="m109"></a>**M109.** A `SubtractiveVoice` shall mix its two oscillators (the second `tune_2` from the
first) and its noise, white or pink, at the levels of its cells, each note with a noise stream of its own. Its LFO
shall sweep the cutoff and the pulse width at the rate, wave and depths of its cells.

*Test* (`tutti-nodes-instrument`): `the_noise_is_white_or_pink`; `a_second_note_has_noise_of_its_own`;
`the_mix_scales_the_oscillator`; `the_second_oscillator_is_tuned_over_the_first`;
`the_lfo_sweeps_the_cutoff_by_its_rate_wave_and_depth`; `the_lfo_sweeps_the_pulse_width`.

<a id="m110"></a>**M110.** A `SubtractiveVoice` with a unison (several detuned copies for one note) of more than
one copy shall give its copies the detune, gain and place of the law at its cells, a left and a right through a
filter each, balanced by the channel's Pan, with the noise in the middle. One copy shall start its cycle where
the note starts, and more at random places that follow from the voice's seed and the note, so that the same
events from `prepare` give the same bits.

*Test* (`tutti-nodes-instrument`): `the_copies_of_a_unison_are_detuned_and_blended`;
`the_copies_of_a_unison_stand_apart`; `the_cells_of_a_unison_reach_a_sounding_note`;
`the_channels_pan_balances_a_unison`; `the_noise_of_a_unison_is_in_the_middle`;
`the_copies_of_a_unison_start_at_random_places`.

<a id="m38"></a>**M38.** An instrument shall report idle only in a block no voice sounded in and that it ends with
no voice. A voice that gives silence keeps the node awake.

*Test*: `an_instrument_sleeps_exactly_while_no_voice_sounds`; `an_instrument_with_a_voice_not_yet_heard_stays_awake`;
`an_event_wakes_a_sleeping_instrument`.

### SynthVoice

`SynthVoice` is the plain voice: a sawtooth, a low-pass filter and an envelope.

<a id="m39"></a>**M39.** `SynthVoice` shall sound its key in equal temperament with A4 at 440 Hz, moved by the
key's tuning, the channel's pitch and a glide of a straight line of semitones; a per-note pitch shall replace the
key and its tuning.

*Test* (`tutti-nodes-instrument`): `a_note_sounds_at_its_keys_frequency_moved_by_tuning_bend_and_per_note_pitch`;
`a_glide_moves_from_its_key_to_the_notes_in_its_time`.

<a id="m40"></a>**M40.** `SynthVoice`'s level shall be its envelope times the square of the velocity, through its
two-pole low-pass. A released voice shall be at rest when the fall ends, a damped one within `DAMP_TIME`, and a
voice started again shall give what a new one gives.

*Test*: `a_release_falls_in_a_straight_line_to_rest_and_velocity_is_squared`;
`a_damped_voice_is_at_rest_within_the_damp_time`; `a_retargeted_voice_leaves_its_release`;
`the_filter_attenuates_as_a_two_pole_low_pass_at_its_cutoff`; `a_started_voice_keeps_nothing_of_the_note_before`;
`an_instrument_starts_the_synth_voice_at_its_events_frame`.

<a id="m62"></a>**M62.** A write to a `SynthVoice`'s cells shall move the notes that are sounding: the cutoff and
the resonance in a straight line over `GAIN_RAMP`, the envelope where its stage stands, a damped note staying
within `DAMP_TIME`. A new note shall take the cells at once.

*Test* (`tutti-nodes-instrument`): `a_cutoff_written_under_a_note_moves_it_over_the_ramp`;
`a_resonance_written_under_a_note_moves_it`; `a_sustain_written_under_a_note_is_reached`;
`a_release_written_under_a_releasing_note_changes_its_fall`; `an_attack_written_under_an_attacking_note_changes_its_rise`;
`a_decay_written_under_a_decaying_note_changes_its_fall`; `a_write_after_damping_does_not_slow_the_note`;
`a_new_note_takes_the_cells_at_once`.

<a id="m72"></a>**M72.** `SynthVoice` shall have a vibrato: a sine of `LFO_RATE` that starts at zero with each
note and moves the pitch either side by the Modulation Depth (CC 1) over the Modulation Depth Range (RPN 5), 50
cents at first, linear in cents (General MIDI 2 sections 3.3.2 and 3.4.4). A depth written under a note shall be
reached in a straight line over `GAIN_RAMP`. The specification names no rate.

*Test* (`tutti-nodes-instrument`): `the_modulation_wheel_swings_the_pitch_by_its_share_of_the_range`;
`the_modulation_depth_range_sets_what_the_full_wheel_reaches`; `the_vibrato_is_a_sine_that_starts_with_the_note`;
`the_wheel_moves_a_sounding_note_over_the_ramp`.

<a id="m73"></a>**M73.** `SynthVoice` shall apply what Controller Destination Setting routes a Channel's Channel
Pressure and one Control Change to (General MIDI 2 section 4.6):

| Destination | Range |
|---|---|
| pitch | -24 to +24 semitones |
| filter cutoff | -9600 to +9450 cents |
| amplitude | 0 to 127/64 |
| LFO pitch depth | up to 600 cents |
| LFO filter depth | up to 2400 cents |
| LFO amplitude depth | up to 100 % |

Each shall be linear in its source and the two sources added, with nothing routed at first. The LFO amplitude
depth is taken away at the bottom of the wave. A routed Modulation Wheel shall move no vibrato of its own. A
value that changes under a note shall be reached in a straight line over `GAIN_RAMP`.

*Test* (`tutti-nodes-instrument`): `pitch_control_moves_the_pitch_by_its_range`;
`filter_cutoff_control_moves_the_cutoff_by_its_range`; `amplitude_control_scales_the_note_by_its_range`;
`lfo_pitch_depth_adds_to_the_vibrato`; `lfo_filter_depth_sweeps_the_cutoff`; `lfo_amplitude_depth_shakes_the_level`;
`a_routed_modulation_wheel_moves_no_vibrato`; `a_destination_moves_a_sounding_note_over_the_ramp`.

<a id="m86"></a>**M86.** `SynthVoice` shall respond to the Sound Controllers, CC 71 to 78 (General MIDI 2 sections
3.3.11 to 3.3.18, each recommended; RP-021), each relative to its preset, with `x` from -1 at the value 0 through
0 at 64 to 1 at 127:

| CC | Moves |
|---|---|
| 71 | the resonance, times `16^x` |
| 72, 73, 75 | the release, attack and decay times, times `16^x` |
| 74 | the cutoff, by `4800 x` cents |
| 76 | the LFO's rate, times `2^x` |
| 77 | the vibrato's depth, by `50 x` cents, the sum with the Modulation Depth no lower than zero |
| 78 | the vibrato's delay, by `2 x` seconds from a preset of none |

The specification says which way each moves the sound and leaves the figures to the instrument. A control under a
note shall move it, but for the delay, which is the one the note began with. A Rhythm Channel shall not respond.

*Test* (`tutti-nodes-instrument`): `harmonic_content_scales_the_resonance_by_sixteen_either_way`;
`the_release_time_control_scales_the_release_by_sixteen_either_way`;
`the_attack_time_control_scales_the_attack_by_sixteen_either_way`;
`brightness_moves_the_cutoff_by_4800_cents_either_way`;
`the_decay_time_control_scales_the_decay_by_sixteen_either_way`;
`the_vibrato_rate_control_doubles_or_halves_the_lfos_rate`; `the_vibrato_depth_control_adds_50_cents_either_way`;
`the_vibrato_delay_control_holds_the_pitch_back_up_to_two_seconds`;
`a_vibrato_delay_sent_under_a_note_leaves_its_vibrato`; `a_sound_controller_moves_a_sounding_note_over_the_ramp`;
`a_rhythm_channel_does_not_respond_to_the_sound_controllers`.

<a id="m87"></a>**M87.** A General MIDI System On shall return every Sound Controller to 64; Reset All Controllers
shall leave them (RP-015: "Do NOT reset Sound Controllers (#70-#79)"). A Sound Controller that Controller
Destination Setting routes shall do only what that message says, whatever it had moved before (General MIDI 2
section 4.6.2).

*Test* (`tutti-nodes-instrument`): `a_general_midi_reset_returns_every_sound_controller_to_its_default`;
`reset_all_controllers_leaves_the_sound_controllers`; `a_routed_sound_controller_does_only_its_destination`.

<a id="m41"></a>**M41.** `MelodicPatch` shall start no voice for a note of a Rhythm Channel (a drum channel).

*Test*: `a_melodic_patch_plays_no_note_of_a_rhythm_channel`.

### Voices, sends and cuts

<a id="m59"></a>**M59.** A note that takes a sounding voice shall start at its event's frame, and the note it takes
shall fall to silence beside it in a straight line over `CUT_FADE` frames, summed with any other fade, until a
System Reset.

*Test* (`tutti-nodes-instrument`): `a_stolen_note_fades_out_beside_the_note_that_took_its_voice`;
`a_voice_taken_again_within_a_fade_keeps_both_fades`; `a_voice_taken_before_it_gave_a_frame_leaves_no_fade`;
`system_reset_silences_a_fading_note`; `a_stolen_synth_note_does_not_step`; (`tutti-voice-allocation`):
`a_stolen_voice_is_told_before_it_starts_again`.

<a id="m60"></a>**M60.** An instrument shall give a reverb send and a chorus send (signals for a shared effect)
beside its output, each the sum of what its voices send. A `ChannelStrip` shall send its signal as the main output
has it at its channel's Reverb Send Level (CC 91, 40 at first) and Chorus Send Level (CC 93, 0 at first), linear
in amplitude (General MIDI 2 sections 3.3.19 and 3.3.20).

*Test* (`tutti-nodes-instrument`): `each_channel_sends_to_the_reverb_and_the_chorus_at_its_levels`;
`a_stolen_note_fades_on_the_sends`.

<a id="m61"></a>**M61.** In a `ChannelStrip`, Key-Based Instrument Control (General MIDI 2 section 4.8) shall act on
the sounding and the coming notes of its key of a Rhythm Channel:

- Volume scales by `value / 64`;
- Pan places the key, its Drum Set's preset until a message gives one, and the channel's Pan moves it from
  there;
- Reverb Send and Chorus Send are the key's part of the channel's level, `value / 127`, the whole of it until a
  message gives one.

A Melody Channel shall not respond.

*Test*: `a_keys_volume_scales_it_by_its_value_over_64`; `a_keys_pan_places_it_and_the_channels_pan_moves_it`;
`a_keys_reverb_send_is_its_part_of_the_channels`; `a_keys_chorus_send_is_its_part_of_the_channels`;
`a_key_based_message_moves_the_sounding_note_of_its_key`; `a_melody_channel_does_not_respond_to_key_based_messages`.

<a id="m70"></a>**M70.** An instrument shall give what Global Parameter Control sets of the reverb's Type and Time
and the chorus's Type, Mod Rate, Mod Depth, Feedback and Send to Reverb (General MIDI 2 sections 4.4 and 4.5) on
five mono control outputs. Each is the change from the initial status by the law of the effect's control input it
is for, so that an effect whose cells are `EffectSettings::initial` has the specification's value, and the send a
linear gain. A value shall change on its message's frame. An instrument that reports idle shall name with
`Io::rest_audio` each setting that is not zero (N113).

*Test* (`tutti-nodes-instrument`): `each_reverb_type_gives_its_tables_reverb_time`; `a_reverb_time_value_gives_its_seconds`;
`each_chorus_type_gives_its_tables_parameters`; `each_chorus_parameter_gives_its_formulas_value`;
`a_setting_changes_at_its_messages_frame`; `the_initial_settings_are_the_large_hall_and_chorus_3`;
`an_instrument_with_an_effect_setting_sleeps_at_it_until_a_reset`; (`tutti-nodes-contract`):
`a_reverb_time_reaches_the_low_decay_of_an_fdn`; `a_mod_rate_reaches_the_chorus`; `a_mod_depth_reaches_the_chorus`;
`a_feedback_reaches_the_chorus`; `the_send_to_reverb_reaches_the_vca_on_the_chorus`.

<a id="m71"></a>**M71.** A note an instrument's allocator cuts shall fall to silence in a straight line over
`CUT_FADE` frames from the message's frame, whatever its release is and whatever keeps it. The cuts are All Sound
Off, a note of its exclusive percussion group on a Rhythm Channel, and GM1 or GM2 System On (General MIDI 2
sections 3.5.1, 2.8.1 and 4.9). A System Reset shall silence at once.

*Test* (`tutti-nodes-instrument`): `all_sound_off_and_system_on_fade_a_note_out_over_the_cut_fade`;
`an_exclusive_group_fades_the_muted_note_out_over_the_cut_fade`; `all_sound_off_does_not_step_a_synth_note`;
(`tutti-voice-allocation`): `a_cut_voice_is_told_before_it_is_freed`.

<a id="m75"></a>**M75.** A voice of an instrument shall write its note in stereo and write its reverb and chorus
sends, each to a plane of its own that is zero when the voice is given it, and every plane shall reach its output
as written. Rendering a voice shall allocate nothing.

*Test* (`tutti-nodes-instrument`): `a_voice_reads_its_channel_and_writes_every_plane_with_no_law_applied`;
`a_voice_that_reads_its_channel_allocates_nothing`.

<a id="m76"></a>**M76.** A voice shall be given with each span its channel's modulation, its whole controller state
(every Control Change, Channel Pressure, the pitch wheel and its sensitivity, and the NRPN values of SoundFont
2.04 section 9.6) and the key's controls, as they are from their messages' frames. The instrument shall apply none
of them to the voice's output: Master Volume, Master Balance and the level cell are all it applies.

*Test*: `a_voice_reads_its_channel_and_writes_every_plane_with_no_law_applied`;
`master_volume_is_over_every_plane_of_a_voice`.

<a id="m77"></a>**M77.** The key controls a voice reads shall have only what Key-Based Instrument Control messages
set. The preset Pan of General MIDI 2's Drum Set (Appendix B) shall be given beside them, in the key's Pan, so
that a voice whose sound has a pan of its own takes none of it.

*Test*: `a_drum_sets_preset_pan_is_not_among_the_key_controls`; `a_keys_pan_places_it_and_the_channels_pan_moves_it`.

<a id="m78"></a>**M78.** A note that fades out (M59, M71) shall be rendered with its channel's state and its key's
controls as they were when the note last sounded, whatever came with the message that silenced it.

*Test*: `a_fading_note_reads_the_channel_as_it_last_sounded`.

### The SoundFont instrument

The SoundFont instrument (`tutti-nodes-soundfont`) is this `Instrument` with a patch and a voice over one
`tutti-soundfont` bank (a file of recorded instruments), so the rules above hold for it too. Section numbers
without a document are SoundFont 2.04's.

<a id="m79"></a>**M79.** A channel's program shall select a bank's preset by General MIDI 2's rule over `wBank` and
`wPreset`: a Melody Channel takes the Bank Select LSB, else bank 0; a Rhythm Channel takes bank 128 and the Drum
Set number, else program 0 of bank 128; anything else is silent.

*Test* (`tutti-nodes-soundfont`): `a_melody_channel_takes_wbank_as_the_bank_lsb_then_bank_0`;
`a_rhythm_channel_takes_bank_128_and_the_drum_set_then_the_standard_set`.

<a id="m80"></a>**M80.** A note shall start one voice for each region of its preset that sounds for its key and
velocity, each writing stereo and the reverb and chorus sends the bank's generators and modulators give.

*Test*: `a_note_sounds_the_region_of_its_key`; `a_note_sounds_the_region_of_its_velocity`;
`a_voice_is_stereo_and_writes_the_banks_sends`; `a_note_starts_at_the_frame_of_its_event`;
`a_released_note_ends_and_frees_its_voice`.

<a id="m81"></a>**M81.** The bank's modulators and SoundFont's NRPN offsets (sections 9.5 and 9.6) shall be the
channel's laws: a controller no modulator names moves nothing, the Sound Controllers aside (M90), and the voice
applies no General MIDI 2 law for any other. The pitch is the channel's pitch and the note's tuning, so the pitch
wheel bends once.

*Test*: `a_controller_the_banks_modulators_name_moves_the_sound_and_no_other_does`;
`an_nrpn_of_soundfont_moves_the_generator_it_names`; `the_wheel_bends_a_note_once`.

<a id="m90"></a>**M90.** The Sound Controllers, CC 71 to 78 (General MIDI 2 sections 3.3.11 to 3.3.18, each
recommended), shall each be an offset of a generator of the note's region, `x` being -1 at the value 0, 0 at 64
and 1 at 127:

| CC | Offset |
|---|---|
| 71 | `initialFilterQ` by `240.8 x` centibels |
| 72, 73, 75 | `releaseVolEnv`, `attackVolEnv`, `decayVolEnv` by `4800 x` timecents |
| 74 | `initialFilterFc` by `4800 x` cents |
| 76 | `freqVibLFO` by `1200 x` cents |
| 77 | `vibLfoToPitch` by `50 x` cents, with a depth taken down stopping at none |
| 78 | `delayVibLFO` by `4250 x` timecents below the middle |

Above the middle CC 78 shall add `2 x` seconds to the delay, as `SynthVoice` does (M86), since an offset in
timecents only scales it; the vibrato of a note that has started shall be left as it is. A controller that a
modulator of the region reads shall be left to the bank, and no offset given for it. A routed controller and a
Rhythm Channel shall give none. The specification says which way each moves the sound and leaves the figures to
the instrument.

*Test* (`tutti-nodes-soundfont`): `brightness_is_an_offset_of_the_initial_cutoff`;
`harmonic_content_is_an_offset_of_the_resonance`; `the_vibrato_rate_control_is_an_offset_of_the_lfos_rate`;
`the_vibrato_delay_control_below_the_middle_scales_the_lfos_delay`;
`the_vibrato_delay_control_above_the_middle_adds_a_time`; `a_bank_that_reads_the_vibrato_delay_control_gets_no_added_time`; `the_vibrato_depth_control_adds_50_cents_and_takes_down_to_none`;
`the_attack_time_control_scales_the_attack_by_sixteen`; `the_release_time_control_scales_the_release_by_sixteen`;
`the_decay_time_control_scales_the_decay_by_sixteen`; `a_controller_the_banks_modulators_read_is_left_to_them`;
`a_routed_sound_controller_moves_no_generator`.

<a id="m82"></a>**M82.** What Key-Based Instrument Control messages set of a key shall act on its note over the
bank: Volume as a gain of `value / 64`, Pan as a move from the bank's position, Reverb and Chorus Send as
`value / 127` in place of the bank's. The preset Pan of General MIDI 2's Drum Set shall not be read.

*Test*: `a_keys_messages_move_its_note_and_the_drum_sets_pan_does_not`.

<a id="m83"></a>**M83.** A note of an exclusive class (section 8.1.2, generator 57) shall damp the other notes of
that class in its preset, on any channel, which fall their whole range in 6 ms at most; a class is its preset's
own.

*Test*: `a_note_of_an_exclusive_class_ends_the_other_note_of_it`; `an_exclusive_class_is_its_presets_own`.

<a id="m84"></a>**M84.** A note moved to another key without a new attack shall sound that key. A releasing voice
leaves its release from the level it is at.

*Test*: `a_legato_note_moves_to_its_new_key`; `a_releasing_note_moved_to_another_key_sounds_on`.

<a id="m85"></a>**M85.** A bank shall be made by a value the app runs off the audio thread. Without the `sf3`
feature it refuses a bank with a compressed sample by name; with it, the Ogg Vorbis samples of a version 3 bank
are decoded there.

*Test*: `a_bank_with_a_compressed_sample_is_refused_by_name` (without `sf3`);
`a_compressed_bank_sounds_its_decoded_sample` (with it).

<a id="m88"></a>**M88.** What Controller Destination Setting routes (General MIDI 2 section 4.6) shall be added to
the bank's sound after its modulators, within each generator's range. The two specifications do not speak of each
other, so these pairings are readings:

| Destination | What it offsets |
|---|---|
| Filter Cutoff Control | `initialFilterFc` |
| Amplitude Control | a gain |
| LFO Pitch Depth | `vibLfoToPitch`, General MIDI 2's LFO being the vibrato's |
| LFO Filter Depth | `modLfoToFilterFc` |
| LFO Amplitude Depth | `modLfoToVolume`, with the level lowered by the same, so the note swings between its level and `1 - depth` of it, evenly in decibels and no deeper than 96 dB |

The LFOs keep the bank's rates, delays and triangle. Pitch Control is part of the channel's pitch (M81). A routed
Modulation Wheel or Sound Controller shall be read by the bank's modulators at its default, 0 and 64, whatever it
had moved before. The bank's modulators of Channel Pressure shall stay when the pressure is routed: General MIDI
2 section 3.7, which is required, makes the change the sum of the Controller Destination Setting's value and the
timbre's default. Section 4.6.1's "it will now only control what the most recent Controller Destination Setting
message specifies" is read as replacing what an earlier setting routed it to.

*Test*: `pitch_control_moves_the_pitch`; `filter_cutoff_control_is_an_offset_of_the_initial_cutoff`;
`amplitude_control_scales_the_note`; `lfo_pitch_depth_is_an_offset_of_the_vibratos`;
`lfo_filter_depth_is_an_offset_of_the_modulation_lfos`; `lfo_amplitude_depth_swings_the_level_below_the_note`;
`a_routed_modulation_wheel_moves_no_vibrato`; `a_routed_sound_controller_leaves_what_it_had_moved`;
`a_routed_channel_pressure_adds_to_the_banks_own`.

<a id="m93"></a>**M93.** A SoundFont instrument shall take another bank while it renders. The new bank is the one
new notes sound, from the start of a block; a note that sounds keeps its bank until it ends, released and
pedalled notes included; the channels keep their program, controllers, pedals and tuning. A program the new bank
lacks falls back as M79 says, and where that gives nothing the note is silent and the channel keeps the number. A
sleeping node shall take the bank.

*Test* (`tutti-nodes-soundfont`): `a_note_keeps_its_bank_and_the_next_note_sounds_the_new_one`;
`a_pedalled_note_keeps_its_own_bank_and_no_later_one`; `a_program_the_new_bank_lacks_is_silent_until_a_bank_has_it`;
`a_sleeping_node_takes_a_bank_set_meanwhile`.

<a id="m94"></a>**M94.** The audio thread shall clone, free and allocate no bank. A bank set before the node has
taken the last one shall wait, the latest taking the place of one that waits, until a later set or collect of the
app's installs it. At most polyphony + 2 banks shall be kept for the node and one waiting, and a bank shall be let
go only once no note sounds it. No block shall find a note's bank gone or replaced, whatever the control side does
meanwhile.

*Test* (`tutti-nodes-soundfont`): `a_bank_is_let_go_after_its_last_note_and_not_before`;
`a_bank_set_before_the_node_has_run_waits_and_the_latest_wins`.

*Test* (`tutti-graph-controls`, whose places hold the banks): `a_value_is_kept_while_a_voice_sounds_it`;
`no_voice_finds_its_value_gone_or_replaced` (a loom model).

<a id="m95"></a>**M95.** The banks of a SoundFont patch shall hear one processor: a second one, while the first
lives, shall be refused by name.

*Test* (`tutti-nodes-soundfont`): `a_second_processor_is_refused_by_name`.

## 2.7 Effects that play in time

`Arpeggiator`, `NoteRepeat` and `MidiDelay` are `tutti-midi-effects`, with a node each in `tutti-nodes-midi`. M1,
M18 to M25 and M29 to M31 hold for them; their nodes declare a rate as their documentation states. They play on
the song's beats or at their own period.

<a id="m42"></a>**M42.** A synced step shall be on the frame `Transport::next_grid_frame` gives, and a free one a
period after the step before, without drift. Two steps shall be at least `MIN_STEP` frames apart.

*Test* (`tutti-midi-effects`): `step_frames_are_the_grid_frames_under_a_tempo_change`;
`step_frames_are_the_grid_frames_under_a_meter_change`; `a_free_clock_keeps_fractions_of_a_frame`;
`two_steps_are_at_least_the_smallest_distance_apart`; (`tutti-nodes-midi`):
`a_synced_arpeggiator_in_a_graph_steps_on_the_transports_grid`.

<a id="m43"></a>**M43.** A synced node shall read the transport at its output frame, and follow a change queued on
it on its frame ([N129](node-conventions.md#n129)).

*Test* (`tutti-nodes-midi`): `a_synced_node_reads_the_transport_at_its_output_frame`;
`a_queued_change_of_the_song_is_sent_on_its_frame`.

<a id="m44"></a>**M44.** An arpeggiator shall play the keys that are down, those a pedal keeps among them, in its
pattern's order over its octaves, each note for the gate's fraction of its step. A latched chord shall stay until
another starts. All Notes Off, All Sound Off and System Reset shall empty the set.

*Test* (`tutti-midi-effects`): `each_pattern_orders_a_chord_over_two_octaves`;
`random_is_fixed_by_the_seed_and_the_step_and_plays_only_the_set`; `a_note_lasts_the_gates_fraction_of_its_step`;
`a_latched_chord_stays_until_the_next_one`; `the_damper_keeps_a_released_key_in_the_set_and_is_not_sent_on`;
`all_notes_off_and_a_system_reset_empty_the_set`.

<a id="m45"></a>**M45.** A note repeat shall strike every key that is down at each step.

*Test*: `a_repeat_strikes_every_key_that_is_down_at_each_step`.

<a id="m46"></a>**M46.** Step `k` of a synced pattern shall be on grid line `k`. A seek or a loop wrap shall end the
sounding note at its frame, and a stop shall end all notes. Each note made shall have exactly one Note Off.

*Test*: `a_synced_arpeggiator_plays_step_k_on_grid_line_k`; `a_loop_wrap_goes_on_from_the_new_position_and_leaves_no_note`;
`a_seek_ends_the_note_at_its_frame`; `a_wrap_inside_a_block_ends_the_note_at_the_wrap`;
`a_stop_ends_all_notes_of_the_arpeggiator_and_the_repeat`; (`tutti-nodes-midi`):
`a_published_transport_wakes_and_stops_a_synced_node`.

<a id="m47"></a>**M47.** A MIDI delay shall pass its input, and send each note again the stated number of times at
the interval, the velocity multiplied by the decay at each, with the note's own gate. A musical delay is no
latency.

*Test* (`tutti-midi-effects`): `echoes_come_at_the_interval_weaker_each_time_with_the_notes_gate`;
`a_midi1_echo_never_becomes_velocity_0`; `a_note_off_keeps_the_interval_its_note_on_had`;
`a_synced_echo_is_the_beats_later_by_the_tempo_map`.

<a id="m91"></a>**M91.** A synced MIDI delay shall keep each echo, its Note Off included, as the beats still to
pass until it sounds, and the tempo map shall give the frame: a tempo changed on the map or published shall move
every echo to come. The beats passed shall not be the song position: a seek or a loop wrap shall move no echo.
While the position does not move (the transport stopped, or before the frame playback counts from), beats shall
pass at the tempo of that position. A gate shall be at least one frame. A delay set in seconds shall keep its
echoes at their frames.

*Test* (`tutti-midi-effects`): `a_tempo_published_while_an_echo_waits_moves_it`;
`a_note_off_after_the_tempo_changed_keeps_the_beats_of_the_gate`;
`a_tempo_changed_on_the_frame_of_an_echo_keeps_it_and_moves_the_next`; `a_synced_echo_follows_a_tempo_ramp`;
`a_loop_wrap_while_echoes_wait_neither_loses_nor_bunches_them`; `a_synced_delay_sees_every_wrap_inside_a_block`; `a_seek_while_echoes_wait_leaves_them_their_beats`;
`a_synced_delay_gives_the_same_frames_at_every_block_length`;
`a_note_played_while_stopped_is_echoed_at_the_tempo_of_the_position`.

<a id="m48"></a>**M48.** An echo past the queue's capacity shall be refused and counted, and one taken shall have
room for its Note Off. A stop shall end the echoes, and All Notes Off those of its channel.

*Test*: `a_full_queue_refuses_and_counts`; `a_stop_ends_the_echoes_and_a_seek_leaves_no_stuck_note`;
`all_notes_off_drops_the_echoes_to_come`.

<a id="m49"></a>**M49.** A node that plays in time shall report idle only while nothing sounds and nothing is to
come, and a published transport or a written cell shall wake it.

*Test* (`tutti-nodes-midi`): `every_event_node_sleeps_between_its_events_and_gives_the_same`;
`a_setting_written_while_a_node_sleeps_is_heard`; (`tutti-midi-effects`): `a_note_still_down_is_not_idle_and_its_echoes_end_after_it`.

## 2.8 Nodes that send the transport

These tell other devices where the song is: `ClockOut` sends MIDI Beat Clock, `MtcOut` sends MIDI Time Code. Both
are `tutti-midi-effects`' effects of the same names, each with a node in `tutti-nodes-midi`. Neither has an event
input.

<a id="m50"></a>**M50.** While the transport plays, a Timing Clock shall go out on the frame
`Transport::next_frame_at` gives for each 24th of a beat (MIDI 1.0, System Real Time Messages), but for the first
after a Start or Continue, which shall be at least 1 ms after it. None is sent while the transport is stopped.

*Test* (`tutti-midi-effects`): `clocks_fall_on_the_frames_of_each_24th_under_a_tempo_ramp`;
`a_meter_change_between_two_clocks_leaves_them_on_the_24ths_of_the_song`.

<a id="m51"></a>**M51.** Playback from a position shall send a Song Position Pointer and a Continue, or a Start
alone at beat 0 or before it. The pointer shall name the first sixteenth at or after the position, and the Clocks
shall start when playback reaches it. A position past the last pointer shall send nothing and be counted.

*Test*: `a_play_from_a_sixteenth_sends_its_pointer_and_continue`; `a_play_from_beat_0_is_a_start`;
`a_play_between_sixteenths_points_at_the_next_and_clocks_from_there`;
`a_play_before_beat_0_starts_at_once_and_clocks_from_beat_0`; `a_position_past_the_last_pointer_is_counted_and_sends_nothing`.

<a id="m52"></a>**M52.** A stop shall send Stop. A seek or a loop wrap shall send Stop and then locate, on its
frame. A refused Stop shall be sent before anything else.

*Test*: `a_stop_sends_stop_and_no_clock_and_a_play_goes_on`; `a_seek_sends_stop_the_pointer_and_continue_on_its_frame`;
`a_loop_wrap_sends_stop_and_locates_inside_the_block`; `a_loop_back_to_beat_0_sends_stop_and_start`;
`a_refused_stop_is_sent_again_before_anything_else`.

<a id="m53"></a>**M53.** The node shall read the transport at its output frame, report idle only while the
transport is stopped and no message is to come, and wake on a publish.

*Test* (`tutti-nodes-midi`): `a_clock_out_reads_the_transport_at_its_output_frame`;
`a_clock_out_sleeps_while_stopped_and_a_published_play_wakes_it`;
`a_published_transport_starts_and_stops_the_clocks_in_a_graph`; `a_clock_out_cuts_allocates_and_keeps_its_rate`.

<a id="m97"></a>**M97.** The time code of a position shall be the time code at beat 0 plus the seconds of the tempo
map from beat 0 to it (RP-004 and RP-008). While the transport plays, each Quarter Frame shall go out on the first
frame at or after its quarter of a time code frame. A cycle shall start an even number of frames after
`00:00:00:00`, so that F1 0X is on the boundary of the frame the cycle states (RP-004 p.3) and states an even
frame at 24 and 30 frames (p.4). At 29.97 drop, frames 0 and 1 are skipped in the labels of each minute but every
tenth. The time code wraps at 24 hours; before `00:00:00:00` nothing is sent.

*Test* (`tutti-midi-effects`): `the_worked_example_of_the_specification_goes_out_as_it_gives_it`;
`a_quarter_frame_goes_on_the_first_frame_at_or_after_its_time`; `a_cycle_starts_an_even_number_of_frames_from_zero`;
`drop_frame_labels_skip_two_at_a_minute_and_none_at_a_tenth`; `time_wraps_at_24_hours_without_a_locate`;
`nothing_goes_before_zero_and_quarter_frames_begin_there`.

<a id="m98"></a>**M98.** A Full Message shall state the position at a play the receivers were not left at, at a
seek while stopped, and on the frame of a seek or a loop wrap while playing, after which the Quarter Frames start
a cycle anew (RP-004 pp.3 and 5). A new tempo map that moves the time of the position by more than one time code
frame is as a seek; a smaller move shifts the Quarter Frames, and none goes twice.

*Test*: `play_after_a_pause_goes_on_without_a_full_message`; `a_seek_while_stopped_sends_one_full_message_and_nothing_else_goes`;
`a_seek_and_a_play_together_send_one_full_message`; `a_seek_while_playing_sends_a_full_message_and_starts_a_cycle_anew`;
`a_loop_wrap_sends_a_full_message_and_starts_a_cycle_anew`; `a_new_map_that_moves_the_time_past_a_frame_is_a_locate`;
`a_new_map_within_a_frame_shifts_the_quarter_frames`.

<a id="m99"></a>**M99.** A stop shall end the Quarter Frames at once and send a NAK, the Universal Non-Real Time
handshake `F0 7E 7F 7E 00 F7` (MIDI 1.0 p.36), then a Full Message if it moved the position. RP-004 p.4 asks for
a NAK where synchronisation is dropped and gives no bytes: these are our reading, and a device in the middle of a
Sample Dump could take them as a request for packet 0 again. A removed wire and a removed node shall get the NAK
while the receivers were told that time runs, after the rest of a Full Message part way sent.

*Test*: `a_stop_cuts_the_cycle_and_sends_a_nak`; `a_stop_that_moves_the_position_sends_a_full_message_after_the_nak`;
`a_halt_stops_and_the_next_play_says_where_it_is_anew`; `a_final_call_sends_a_nak_only_while_time_runs`;
`a_final_call_finishes_a_full_message_part_way_sent`; (`tutti-nodes-midi`): `a_removed_mtc_out_sends_its_receivers_a_nak`;
`a_transport_of_another_rate_stops_the_time_code_with_a_nak`.

<a id="m100"></a>**M100.** A refused NAK or Full Message shall be sent again, before anything else: the second
packet of a Full Message whose first went comes first, and of Full Messages none of which went only the newest
goes. No Quarter Frame goes while one of these is to be sent; a refused Quarter Frame is dropped. The effect and
the node are idle only while the transport is stopped and nothing is to be sent.

*Test*: `a_refused_full_message_goes_later_and_the_quarter_frames_wait_behind_it`; `a_refused_quarter_frame_is_dropped`;
`of_full_messages_not_begun_only_the_newest_goes`; `a_full_message_half_sent_is_finished_first`;
`a_refused_nak_goes_later_and_the_sender_is_not_idle`; (`tutti-nodes-midi`):
`an_mtc_out_sleeps_while_stopped_and_a_published_play_wakes_it`;
`a_published_transport_starts_and_stops_the_time_code_in_a_graph`; `an_mtc_out_cuts_allocates_and_keeps_its_rate`.

## 2.9 MidiClip

A clip is a piece of recorded MIDI at a place in the song. `MidiClip` is the node of `tutti-nodes-midi` over
`tutti-midi-effects`' `ClipPlayer`; what it plays is its notes, a `ClipTimeline`, and one `MidiClipConfig`: the
song beat the clip starts on, the beat of the notes heard there, a length, and the beats of the notes that repeat. It has no event input. Jumping into the
middle of a clip needs a *chase*: sending the receiver the settings it would have had by then.

<a id="m54"></a>**M54.** A clip's event shall go out on the frame `Transport::next_frame_at` gives for its song
beat, those of one beat in the order the timeline had them, and again on each lap of a loop. The packets of a System
Exclusive message shall go on the beat of its first, so that none is sent in part at an edge of the clip. A clip's
notes shall be made from a `tutti-midi-file` timeline of a Clip File or of a Standard MIDI File, and shall refuse a beat that is not finite.
They shall take any number of events, and what a call reads of them on the audio thread shall not grow with it.

*Test* (`tutti-midi-effects`): `events_go_out_on_the_frames_of_their_beats_under_a_tempo_change`;
`an_event_on_the_loop_start_plays_on_the_frame_of_each_wrap`; `a_clip_is_in_the_order_of_its_beats_and_refuses_what_is_no_beat`;
`a_clip_file_and_a_standard_midi_file_give_the_same_clip`; `a_system_exclusive_across_the_end_of_a_clip_goes_out_whole`;
`a_system_exclusive_begun_before_the_content_start_is_not_continued`; `a_chase_reads_none_of_another_groups_events`;
`a_jump_in_a_clip_of_200_000_events_is_done_in_its_call`.

<a id="m54a"></a>**M54a.** A player shall send from a clip only between its start and its end. It shall end the
clip's notes and lift its pedals one frame before an end it knows of (the end of the clip, or a loop that wraps out
of it). It shall come into a clip on the frame of its start where it knows of the entry ahead (the song reaches the
start, or a loop wraps into the clip), and where playback starts from a stop inside it, as no clip sounds then. It
shall come in one frame after a seek or an edit that puts the position inside while the song plays, and after a stop
and a play on one frame.
So of two clips on one port, the ending of one comes before the notes of the other in any merge order. What the
notes have on frames before that of its start shall be chased, and no note of it struck; what is on that frame shall
be played, so that a clip split in two plays each of its notes once. A config that cannot be played shall be
refused, and a player given one shall send nothing of it.

*Test* (`tutti-midi-effects`): `a_clip_plays_its_content_from_the_beat_it_starts_on`;
`a_trimmed_clip_chases_what_is_before_its_content_start_and_strikes_no_note_again`;
`a_clip_split_beside_a_note_plays_it_once_and_on_its_frame`;
`a_clip_ends_its_notes_and_lifts_its_pedals_one_frame_before_its_end`;
`a_loop_that_wraps_out_of_a_clip_ends_its_notes_one_frame_before`;
`a_loop_that_wraps_into_a_clip_comes_in_on_the_frame_of_the_wrap`;
`a_seek_into_a_clip_comes_in_one_frame_later_and_a_seek_out_chases_nothing`; `a_clip_entered_again_sends_all_that_it_states`;
`an_edge_moved_past_the_position_leaves_or_comes_into_the_clip`; `edges_moved_around_the_position_leave_a_note_sounding`;
`a_frame_a_rounding_short_of_a_beat_is_on_it`; `a_clip_that_cannot_be_played_is_refused_and_plays_nothing`;
`a_play_from_a_stop_comes_into_a_clip_on_its_frame`;
`a_player_new_while_the_song_plays_comes_into_its_clip_one_frame_later`;
`a_note_off_refused_at_a_stop_goes_on_the_first_frame_of_the_play_after_it`;
(`tutti-nodes-midi`): `a_clip_that_ends_where_another_starts_leaves_its_note_of_the_same_key`;
`a_seek_from_one_clip_into_another_leaves_the_note_of_the_one_it_comes_into`;
`a_play_after_a_stop_strikes_the_first_note_of_a_clip_on_its_frame`;
`a_stop_and_a_play_on_one_frame_leave_the_note_of_the_clip_they_come_into`;
`a_play_queued_for_a_frame_inside_a_block_strikes_a_note_there`;
`an_export_from_the_middle_of_a_clip_is_as_the_same_bar_played_through`.

<a id="m54b"></a>**M54b.** Where a clip has a loop in its notes, a player shall play them from the content's start to
the loop's end, and then the loop again and again until the clip ends. On the frame a repeat starts on it shall send
what is left of the loop, end the sounding notes, lift the pedals, chase the loop's start and play on. Every event of
the loop shall go once each time round, unless the repeats of one call need more than `ClipPlayer::CHASE_STEPS` steps
of chase. A new config that has the same notes at the position shall send nothing, on the frame of a repeat too, and
any other is a jump. Saved and loaded, a clip shall have its loop as it was, moved by whole beats alone.

*Test* (`tutti-midi-effects`): `the_loop_repeats_on_its_beats_until_the_clip_ends`; `what_is_before_the_loop_plays_once`;
`content_that_starts_inside_the_loop_plays_the_rest_of_it_and_then_all`;
`each_time_round_starts_with_the_settings_of_the_loops_start`;
`a_packet_less_than_a_frame_before_the_end_goes_ahead_of_the_repeat`; `no_packet_is_lost_or_doubled_over_many_repeats`;
`a_loop_of_notes_has_them_all_whatever_is_before_it`; `a_change_that_leaves_the_notes_where_they_are_cuts_none`;
`a_change_on_the_frame_of_a_repeat_loses_no_packet`; `a_change_that_moves_the_notes_under_the_position_is_a_jump`;
`a_loop_is_saved_to_the_last_bit_and_packets_stay_on_their_side_of_it`; (`tutti-nodes-midi`):
`a_loop_set_on_a_playing_clip_repeats_its_notes_and_cuts_none`.

<a id="m55"></a>**M55.** A seek, a loop wrap, other notes or another place of the clip shall end every sounding note
on its frame, and a stop shall end all notes. A Note Off of a note ended so shall not be sent again.

*Test*: `a_seek_ends_every_sounding_note_and_goes_on_from_the_new_position`;
`a_loop_wrap_ends_the_note_it_cuts_and_plays_the_loop_again`; `a_stop_ends_all_notes_and_returns_the_controllers`;
`another_clip_ends_the_notes_of_the_one_before_and_is_chased`.

<a id="m56"></a>**M56.** At a new position the player shall send, for every Group, the General MIDI 2 chase of the
clip's events before it and the last Program Change of every Channel, in the clip's protocol, so that a receiver
there is as one that was played to from the start. What the output may have been given by an earlier position or
clip shall be returned first, and a pedal that is down lifted before that.

*Test* (`tutti-midi-effects`): `a_seek_in_midi1_is_as_playing_from_the_start`;
`a_seek_in_midi2_is_as_playing_from_the_start`; `a_soundfont_generator_reaches_a_midi1_receiver_as_the_clip_set_it`;
`a_program_of_a_bank_general_midi_2_has_not_is_chased_on_its_group`;
`a_seek_chases_the_controllers_of_the_new_position`; `a_play_from_the_middle_chases_and_plays_from_there`;
`a_loop_wrap_lifts_the_pedal_and_presses_it_again_where_the_loop_starts_with_it`; `a_midi2_clip_is_chased_in_midi2`;
`the_chase_carries_a_system_exclusive`.

<a id="m56a"></a>**M56a.** A chase shall read at most `ClipPlayer::CHASE_STEPS` steps in a call and allocate
nothing. One whose status takes at most 2 000 messages, to an output that takes them, shall be done in the call of
the jump. No event of the clip shall go out before the settings of its Channel and of the tunings its Channels
have selected; an event that may depend on another tuning program shall wait for it.

*Test*: `a_clip_without_tunings_is_chased_within_the_block_of_the_jump`;
`a_long_chase_is_read_over_calls_and_sent_with_what_it_had_to_wait_for`;
`notes_wait_for_the_tunings_their_channels_selected_and_not_for_the_others`;
`a_loop_that_wraps_before_its_chase_is_over_goes_on_with_it`; `a_stop_during_a_chase_ends_it`.

<a id="m57"></a>**M57.** A stop shall return the pedals, the bend, the pressure and every controller the clip moved
(MIDI 1.0, Stop Message). A refused return shall be sent again while the transport is stopped.

*Test*: `a_stop_ends_all_notes_and_returns_the_controllers`; `a_return_refused_on_a_stop_is_sent_again`.

<a id="m58"></a>**M58.** The node shall declare a fixed number of events for each largest block, count what is past
it and send a refused Note Off later. It shall read the transport at its output frame, swap a published config
whole, report idle only while the transport is stopped and nothing is to be returned, and wake on a publish.

*Test* (`tutti-nodes-midi`): `a_midi_clip_counts_what_is_past_its_rate_and_sends_the_note_offs_later`;
`a_midi_clip_reads_the_transport_at_its_output_frame`; `a_published_clip_is_swapped_in_a_graph_and_a_stop_ends_its_notes`;
`a_midi_clip_sleeps_while_stopped_and_a_published_play_wakes_it`; `a_midi_clip_cuts_allocates_and_keeps_its_rate`.

<a id="m58a"></a>**M58a.** A `MidiClip` shall be changed by its config alone, or by its notes and config in one step. A
config that cannot be played shall be given back and change nothing; a change of the fields that differ shall leave
the others as they are, and a check of it shall answer as the change would and change nothing; the controls shall
tell from which frame a change plays. Notes made for other modes than the node's shall be made once, and again only
for other notes. A fork shall play the notes and the config of its node under its own transport.

*Test* (`tutti-nodes-midi`): `a_refused_config_is_given_back_and_changes_nothing`;
`a_change_of_the_length_from_elsewhere_keeps_the_place_set_through_the_controls`;
`a_config_that_only_moves_the_edges_leaves_the_note_and_a_move_ends_it`; `a_clip_is_pending_until_a_block`;
`a_config_set_alone_keeps_the_notes_set_before_it`;
`a_change_is_checked_as_it_would_be_set_and_the_check_changes_nothing`;
`notes_are_made_for_the_nodes_modes_once`; `a_fork_plays_the_clip_at_its_place_under_its_own_transport`.
