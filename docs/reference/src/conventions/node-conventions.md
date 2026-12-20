# 1. Node conventions

<a id="s1"></a>

A *control* is a value of a node that an app moves while the node renders: a cutoff, a frequency, an amplitude. The
graph carries no value and no ramp, so a node owns its controls ([R13 and R17 of the graph reference]). A node's
*cell* is a `tutti_param::Param<U>`, a lock-free cell in the control's own unit that an app writes from any thread. A
node's *control input* is a mono audio input port that the node adds to its declaration for a control, and the value it
carries is the control's *offset*. A node's *grid* is the set of frames, counted from frame 0 of the graph's outputs,
at which it reads the controls whose runner is aimed rather than driven per frame.

## 1.1 Controls

<a id="n1"></a>**N1.** A control shall be a cell the node owns and the app writes, and a mono audio control input that the
node always adds to its declaration, whether or not anything is wired to it. A node shall add the control input with
`tutti_nodes_control::Control::declare` on its `Declaration`, which keeps the port the declaration returns, so that the
port is named once and the processor reads the control through the same value. The node shall return the cell's handle to the
app together with the node, so that a write to a clone of the handle is a write to the cell the node reads. A node shall
add its signal ports first, then its control inputs, in the order its documentation gives; a node with no signal input adds
the control inputs first.

*Test* (`tutti-nodes-filter`): `the_ports_are_the_signal_then_the_cutoff_input_then_the_resonance_input`; `a_write_to_the_cutoff_cell_after_prepare_moves_the_response_from_the_next_block`;
(`tutti-nodes-oscillator`): `the_ports_are_the_frequency_input_then_the_amplitude_input_then_the_output`; `a_write_to_the_frequency_cell_after_prepare_moves_the_pitch_from_the_next_block`;
(`tutti-nodes-gain`): `the_ports_are_the_signal_then_the_gain_input_then_the_output`; `the_ports_are_the_two_signals_then_the_position_input_then_the_output`; `the_ports_are_the_signals_then_a_weight_input_for_each_then_the_output`; `the_ports_are_the_signal_then_the_level_input_then_the_output`; (`tutti-nodes-delay`): `the_ports_are_the_signal_then_the_time_input_then_the_feedback_input_then_the_output`; `a_time_written_to_the_cell_glides_at_an_eighth_of_a_frame_per_frame`; `the_ports_are_the_signal_then_the_four_control_inputs_then_the_output`; `a_centre_written_to_the_cell_moves_the_delay_from_the_next_block`; `the_ports_are_the_signal_then_the_three_control_inputs_then_the_output`; `the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_feedback_input`; `a_depth_written_to_the_cell_moves_the_sweep_from_the_next_block`; (`tutti-nodes-modulator`): `the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_output`; `a_depth_written_to_the_cell_reaches_its_value_in_one_grid_step`; `the_ports_are_the_stereo_signal_then_the_rate_input_then_the_depth_input_then_the_output`; `the_ports_are_the_signal_then_the_frequency_input_then_the_output`; `a_frequency_written_to_the_cell_moves_the_carrier_from_the_next_block`; `the_ports_are_the_signal_then_the_shift_input_then_the_output`; `a_shift_written_to_the_cell_moves_the_output_from_the_next_block`.

<a id="n2"></a>**N2.** The value a control input carries shall be an offset added to the cell in the control's own unit,
by `tutti_nodes_control::Offset`, in one of three forms: `Linear` gives `value + offset` (a mix, a pan, a time, a
resonance), `Octaves` gives `value * 2^offset` (a frequency) and `Decibels` gives `value * 10^(offset / 20)` (a gain).
A cell whose unit is itself logarithmic or a weight (a gain in decibels, a mix weight) takes `Linear`, which adds decibels or adds to the weight, and `Decibels` is for a value stored as an amplitude. Each form shall map the offset 0 to the value itself. The input shall never replace the cell, because a node cannot tell a
wire to silence from no wire: a control that took the input as its value would read 0 Hz when the modulator happens to
output 0.

*Test* (`tutti-nodes-control`): `linear_adds_the_offset_to_the_value`; `octaves_scales_the_value_by_two_to_the_offset`;
`decibels_scales_the_value_by_ten_to_the_offset_over_twenty`; `an_offset_of_zero_moves_nothing_in_any_unit`;
(`tutti-nodes-filter`): `a_control_input_of_plus_one_octave_gives_the_response_of_the_cell_at_twice_the_cutoff`; `a_resonance_input_adds_to_the_resonance_in_q_itself`;
(`tutti-nodes-oscillator`): `a_frequency_input_of_plus_one_octave_doubles_the_frequency`; `an_amplitude_input_of_plus_20_db_multiplies_the_amplitude_by_ten`;
(`tutti-nodes-gain`): `a_control_input_of_plus_20_db_multiplies_the_gain_by_ten`; `a_control_input_adds_to_its_own_weight_only`; (`tutti-nodes-delay`): `a_time_input_adds_seconds_to_the_cell`; `a_feedback_input_adds_to_the_cell_and_stops_at_the_largest`; `each_control_input_gives_the_output_of_the_cell_at_the_moved_value`; `each_control_input_gives_the_output_of_the_cell_at_the_moved_value`; (`tutti-nodes-modulator`): `each_control_input_gives_the_output_of_the_cell_at_the_moved_value`; `a_frequency_input_of_plus_one_octave_gives_the_output_of_the_cell_at_twice_the_frequency`; `a_shift_input_of_plus_500_hz_adds_500_hz_to_the_cell`.

<a id="n3"></a>**N3.** An unwired control input reads silence, which is the offset 0, so a node shall give the same output
whether the input is flagged silent (`AudioInputs::is_silent`, read through the view `Io::audio` returns) or reads
explicit zeros. A node may skip the per-frame read while its control inputs are flagged silent; `Control::at` does.

*Test* (`tutti-nodes-contract`): `silent_control_equals_cell`; `a_node_that_reads_the_silence_flag_as_a_value_is_caught`;
(`tutti-nodes-control`): `a_silent_input_reads_the_cell`; `an_input_of_zeros_flagged_silent_reads_what_the_unflagged_zeros_read_bit_for_bit`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f64_mono`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f64`;
(`tutti-nodes-dynamics`): `the_compressor_passes_the_checks_on_its_own_signal`; (`tutti-nodes-gain`): `the_gain_passes_the_checks_at_f64_mono`; `the_mix_passes_the_checks_at_f64_mono`; (`tutti-nodes-delay`): `the_delay_passes_the_checks_at_f64_mono`; `the_swept_delay_passes_the_checks_at_f64_mono`; `the_vibrato_passes_the_checks_at_f64_mono`; `the_phaser_passes_the_checks_at_f64_mono`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f64_mono`; `the_auto_pan_passes_the_checks_at_f64`; `the_ring_modulator_passes_the_checks_at_f64_mono`; `the_frequency_shifter_passes_the_checks_at_f64_mono`.

<a id="n4"></a>**N4.** An offset that is NaN or infinite shall move nothing, and so shall one whose result is not finite (an
offset of 5000 octaves): the control reads as the cell. A cell is a range-checked unit, so it cannot hold a NaN.

*Test* (`tutti-nodes-control`): `a_nan_or_infinite_offset_returns_the_value_unchanged`; `an_offset_whose_result_overflows_returns_the_value_unchanged`;
`a_zero_value_stays_zero_where_the_scale_overflows`; (`tutti-nodes-filter`): `a_nan_or_infinite_control_input_moves_nothing`;
(`tutti-nodes-oscillator`): `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-dynamics`): `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-gain`): `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-delay`): `a_nan_or_infinite_control_input_moves_nothing`; `a_nan_or_infinite_control_input_moves_nothing`; `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-modulator`): `a_nan_or_infinite_control_input_moves_nothing`.

<a id="n5"></a>**N5.** A node whose runner is aimed shall read its control inputs on a grid (N15) and aim the runner at the
value each control has at the first frame of the stretch, and the runner ramps between designs. `GRID` is 16 frames for the
filter, the compressor and the gain nodes. A node whose runner takes its control per frame shall read the control input at every frame: the
oscillator's frequency and amplitude, and the compressor's threshold (`DynamicsSignals`).

*Test* (`tutti-nodes-filter`): `the_filter_is_retargeted_every_16_frames_at_the_control_value_of_the_first_frame_of_the_stretch`;
(`tutti-nodes-oscillator`): `the_frequency_input_is_read_at_every_frame_and_the_phase_integrates_it`; `an_amplitude_input_is_read_at_every_frame`;
(`tutti-nodes-dynamics`): `a_threshold_input_is_read_at_every_frame`;
(`tutti-nodes-gain`): `a_control_input_is_read_at_the_frames_that_are_multiples_of_16`; (`tutti-nodes-delay`): `the_sweep_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame`; `the_phaser_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame`; (`tutti-nodes-modulator`): `the_tremolo_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame`; `the_auto_pan_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame`; `the_carrier_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame`.

<a id="n6"></a>**N6.** The node, not the offset, shall give each control the range it can play, in the control's own unit,
as the argument of `Control::declare`, and the range shall be the dsp crate's where the dsp crate states one: the filter's
cutoff is `MIN_CUTOFF` (20 Hz, the floor of every cutoff control of the filter crate) up to the upper edge of `Svf::cutoff_range`
at the sample rate it is prepared for (0.499 of the rate) and its resonance
`Svf::MIN_Q` up to `Svf::MAX_Q`, the compressor's makeup is `MAX_MAKEUP` either way and its threshold runs from `Db::FLOOR`
up to `MAX_THRESHOLD`; the oscillator's amplitude is at most 1 000 000. The clamp is applied after the offset, and a cell
keeps what was written. A value above the top shall play at the top, not at the last value that worked. A dsp design the
node makes from values in range shall be a clamped constructor (`Svf::lowpass_clamped`, `CompressorCurve::clamped`,
`Dynamics::retarget_clamped`), so that the node has no error branch to carry. A control whose range depends on another control
(the crossover's splits, each above the one before it) shall be moved into its range as well: the filter crossover reads a split at
or below the one before it as 1 percent above it, and splits that would pass the top of the range just under it, and the dsp's
clamped design (`CrossoverDesign::clamped`) does the rest. A cutoff, centre or corner control of the filter crate shares the one
floor, 20 Hz, which narrows the dsp's 1 Hz on purpose; its drive controls take the dsp's range, `MIN_DRIVE` up to `MAX_DRIVE`.

*Test* (`tutti-nodes-filter`): `a_cutoff_below_the_lowest_reads_as_the_lowest`; `a_cutoff_above_the_highest_reads_as_the_highest_not_as_the_last_design_that_worked`;
`a_resonance_below_the_lowest_reads_as_the_lowest`; `a_resonance_above_the_highest_reads_as_the_highest`; `a_cell_outside_the_range_is_clamped_where_the_filter_reads_it`;
`a_split_at_or_below_the_one_before_it_reads_as_one_percent_above_it`; `splits_past_the_top_read_just_under_it`; `a_drive_above_the_highest_reads_as_the_highest`; `a_gain_above_the_highest_reads_as_the_highest`;
(`tutti-nodes-control`): `the_result_is_kept_inside_the_range`; `a_cell_outside_the_range_reads_as_the_nearest_end`;
(`tutti-nodes-oscillator`): `an_amplitude_past_the_largest_reads_as_the_largest_and_stays_finite_at_f32`; `an_amplitude_input_cannot_take_the_gain_past_the_largest`;
(`tutti-nodes-dynamics`): `a_makeup_past_the_largest_reads_as_the_largest`; `a_ratio_below_one_reads_as_one_and_cuts_nothing`; `a_cell_outside_the_range_is_clamped_where_the_compressor_reads_it`;
(`tutti-nodes-gain`): `a_cell_below_the_lowest_gain_reads_as_silence_and_one_above_the_highest_reads_as_60_db`; `a_weight_outside_the_range_reads_as_the_nearest_end`; (`tutti-nodes-delay`): `a_time_above_the_longest_reads_as_the_longest`; `a_feedback_input_adds_to_the_cell_and_stops_at_the_largest`; `the_line_is_the_longest_the_node_was_built_with`; `a_rate_above_the_highest_reads_as_the_highest`; `a_rate_outside_its_range_reads_as_the_nearest_end`; `a_swing_above_the_largest_reads_as_the_largest`; `a_swing_of_zero_reads_as_the_smallest_and_leaves_the_delay_at_the_centre`; `a_centre_above_the_largest_reads_as_30_ms`; `a_depth_and_a_feedback_past_their_largest_read_as_the_largest`; `a_range_above_the_ceiling_of_the_rate_is_kept_at_90_percent_of_nyquist`; (`tutti-nodes-modulator`): `a_negative_rate_runs_the_wave_backwards`; `a_depth_moved_beyond_one_reads_as_one`; `a_negative_rate_sweeps_the_opposite_way`; `a_sine_shifted_down_by_1_khz_comes_out_at_exactly_2_khz`.

## 1.2 Idle

<a id="n7"></a>**N7.** A node whose output rings after its input stops shall report idle (`Io::report_idle`) once its
signal input, its key if it has one and every control input have been silent for its tail: `tutti_nodes_idle::RingOut` counts
the silent frames against a `Tail` and says when. With `Tail::None` the first silent block is enough, and with `Tail::Unbounded`
or `Tail::Unknown` the node never reports. The tail shall be the dsp type's own answer to the floor `Idle::FLOOR` (120 dB
down, below what an `f32` sample resolves): `Filter::tail` for the filter and `Dynamics::tail` for the compressor, asked
again each silent block (`Idle::set_tail` ignores it once the node has reported), because the tail follows the design the controls aim at (N8 says what follows
a report). A node shall not estimate the tail from a time constant of its own, and shall not run a filter over a ring-out to find it on the
audio thread: the tail it asks is the dsp type's answer at the floor `Idle::FLOOR`, which is read from the poles (the crossover design's
`Lti::tail`, for the crossover and the multiband compressor) or is cheap by construction. A dsp type that states its tail to 60 dB only
(`TAIL_FLOOR`: `ModulatedDelay::tail`, `Phaser::tail`, `FrequencyShifter::tail`, `DiodeClipper::tail`) has the count doubled by
`Idle::from_60_db`, which a geometric decay makes exact. The exception is N35.

*Test* (`tutti-nodes-idle`): `a_tail_of_100_frames_is_rung_out_on_the_second_silent_block_of_64`; `a_tail_is_rung_out_at_exactly_its_length`;
`a_block_with_sound_starts_the_count_again`; `no_tail_is_rung_out_on_the_first_silent_block_and_not_on_a_block_with_sound`;
`an_unbounded_or_unknown_tail_is_never_rung_out`; (`tutti-nodes-filter`): `the_output_is_the_dsp_filters_until_the_ring_out_is_over_and_exact_zero_after_it`;
`a_ring_out_longer_than_the_silence_is_never_reported_as_idle`; `a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count`; `a_filter_never_reports_idle_while_a_control_input_has_sound`; `a_filter_never_reports_idle_while_its_input_has_sound`;
(`tutti-nodes-dynamics`): `the_compressor_is_skipped_once_its_gain_has_eased_back`; `a_gain_that_has_not_eased_back_is_never_reported_idle`;
`a_compressor_never_reports_idle_while_its_key_has_sound`; `a_compressor_never_reports_idle_while_a_control_input_has_sound`; `a_compressor_never_reports_idle_while_its_signal_has_sound`;
(`tutti-nodes-gain`): `a_gain_reports_idle_after_the_first_silent_block_and_is_skipped_from_the_next`; `a_gain_never_reports_idle_while_its_input_has_sound`; `a_gain_never_reports_idle_while_its_control_input_has_sound`;
`a_mix_reports_idle_once_every_input_is_silent_and_never_while_one_has_sound`; `a_crossfade_reports_idle_once_both_signals_are_silent_and_never_while_either_has_sound`; (`tutti-nodes-delay`): `the_output_is_the_echo_train_until_the_ring_out_is_over_and_exact_zero_after_it`; `a_ring_out_longer_than_the_silence_is_never_reported_as_idle`; `a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count`; `a_delay_never_reports_idle_while_a_control_input_has_sound`; `a_delay_never_reports_idle_while_its_input_has_sound`.

<a id="n8"></a>**N8.** Honouring a node's idle reports and dropping them shall give the same bits. A node that reports idle
shall therefore clear its recursive state in the call that reports, so that a skipped call and a call on silence both give
exact `+0.0`, and shall take the first call after a report as a restart, jumping the runner to the cells' values
(`tutti_nodes_idle::Idle`: `rest` takes the clearing as an argument, so a report never leaves a state behind, and `resumed`
is true for the call that follows a report). A node that has no input to wake it shall not report idle: a write to a cell
wakes nothing, so a skipped oscillator would stay silent after its amplitude is raised. The contract checks the honesty
with the rig's `honour_idle` on and off.

A node that has reported idle shall stay idle through the silent calls that follow, whatever its cells do meanwhile, and shall
take the first call after the report to the design of the cells' values before it aims at what the control inputs read at
that call's first frame. A tail asked again after a cell moved could be longer than the silence counted so far, and a node
that then rang again in the call that is not skipped would differ from the skipped one; the calls a report skips would have
run on silent control inputs, at the cells' values. `Idle` holds the rule for every node: `set_tail` does nothing while the
last call reported, and a call with sound ends that.

A report shall come after the ring-out: the last frame of the call that reports idle, and every frame of the calls after it
while every input is silent, shall be within the idle floor of the loudest output so far (20 dB over `Idle::FLOOR`, for a tail that
follows a control moving during the ring-out). Honouring and dropping a report give the same bits for a node that reports too early
as well, because the node clears its state in the call that reports; the floor is what catches it.

*Test* (`tutti-nodes-contract`): `idle_is_honest`; `an_idle_report_over_a_kept_state_is_caught`;
`a_report_before_the_ring_out_is_caught_though_both_runs_clear_at_the_same_call`;
`a_node_that_reports_idle_once_its_ring_is_under_the_floor_is_honest_and_is_skipped`;
(`tutti-nodes-idle`): `the_state_is_cleared_in_the_call_that_reports_and_in_no_other`; `the_call_after_a_report_is_the_only_one_that_resumes`; `a_tail_that_grows_after_a_report_does_not_take_it_back`; `a_block_with_sound_ends_the_latch_and_the_next_tail_applies`; `a_tail_set_before_any_report_applies_at_once`; `a_tail_to_60_db_counts_to_120_db_as_twice_and_the_others_are_kept`;
`a_report_that_goes_on_resumes_after_each_call`; (`tutti-nodes-dynamics`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them`; `a_makeup_written_while_the_compressor_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
(`tutti-nodes-filter`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_response`; `the_idle_reports_are_honest_for_every_family`;
`the_idle_reports_are_honest_for_every_layout`; `the_idle_reports_are_honest_for_every_bank`; `the_idle_reports_are_honest_for_every_tap`;
(`tutti-nodes-oscillator`): `a_write_to_the_amplitude_cell_is_heard_after_the_oscillator_has_been_silent`;
`a_source_with_no_signal_input_is_honest_about_idle_and_is_never_skipped`;
(`tutti-nodes-gain`): `a_gain_written_while_the_node_is_skipped_is_heard_in_full_from_the_first_call_after_it`; `a_weight_written_while_the_node_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_position_written_while_the_node_is_skipped_is_heard_in_full_from_the_first_call_after_it`; `a_level_written_while_the_node_is_skipped_is_reached_at_once_by_the_first_call_after_it`; (`tutti-nodes-delay`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them`; `a_time_written_while_the_delay_is_skipped_is_heard_in_full_from_the_first_call_after_it`.

## 1.3 The audio thread

<a id="n9"></a>**N9.** A node shall write every sample of every audio output on every call. A node that marks an output
silent (`Io::silence_audio_output`) shall have written `+0.0` to it.

*Test* (`tutti-nodes-contract`): `writes_every_output_sample`; `an_unwritten_sample_is_caught`; `an_output_marked_silent_and_not_written_reads_as_zeros_and_counts_as_written`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`; `every_response_passes_the_checks_at_f32_stereo`;
`the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f32`;
`an_amplitude_of_zero_writes_positive_zero_and_marks_the_output_silent`;
(`tutti-nodes-gain`): `the_gain_passes_the_checks_at_f32_mono`; `the_mix_passes_the_checks_at_f32_stereo`; `the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block`; (`tutti-nodes-delay`): `the_delay_passes_the_checks_at_f32_mono`; `the_delay_passes_the_checks_at_f32_stereo`; `the_delay_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; `the_swept_delay_passes_the_checks_at_f32_mono`; `the_swept_delay_passes_the_checks_at_f32_stereo`; `the_swept_delay_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; `the_vibrato_passes_the_checks_at_f32_mono`; `the_vibrato_passes_the_checks_at_f32_stereo`; `the_vibrato_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; `the_phaser_passes_the_checks_at_f32_mono`; `the_phaser_passes_the_checks_at_f32_stereo`; `the_phaser_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f32_mono`; `the_tremolo_passes_the_checks_at_f32_stereo`; `the_tremolo_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; `the_auto_pan_passes_the_checks_at_f32`; `the_auto_pan_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; `the_ring_modulator_passes_the_checks_at_f32_mono`; `the_ring_modulator_passes_the_checks_at_f32_stereo`; `the_ring_modulator_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`; `the_frequency_shifter_passes_the_checks_at_f32_mono`; `the_frequency_shifter_passes_the_checks_at_f32_stereo`; `the_frequency_shifter_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block`.

<a id="n10"></a>**N10.** A node shall never latch a NaN or an infinity from its input: a block that wrote one is passed on and
the node's recursive state is cleared after it, so that the block after it is finite. A NaN or infinity on a control input is
no offset (N4).

*Test* (`tutti-nodes-contract`): `non_finite_input_does_not_latch`; `a_latched_nan_is_caught`; `an_infinity_is_delivered_to_the_node_as_an_infinity_at_f32`;
`an_infinity_is_delivered_to_the_node_as_an_infinity_at_f64`; (`tutti-nodes-filter`): `every_response_passes_the_checks_at_f64_stereo`;
(`tutti-nodes-gain`): `a_nan_in_the_signal_is_passed_on_and_not_kept`; `the_gain_passes_the_checks_at_f64_stereo`; (`tutti-nodes-delay`): `the_delay_passes_the_checks_at_f64_stereo`; `the_swept_delay_passes_the_checks_at_f64_stereo`; `the_vibrato_passes_the_checks_at_f64_stereo`; `the_phaser_passes_the_checks_at_f64_stereo`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f64_stereo`; `the_ring_modulator_passes_the_checks_at_f64_stereo`; `the_frequency_shifter_passes_the_checks_at_f64_stereo`.

<a id="n11"></a>**N11.** `process` shall not allocate or free: a node builds every buffer in `prepare`.

*Test* (`tutti-nodes-contract`): `process_does_not_allocate`; `a_node_that_allocates_nothing_in_process_passes_at_f32_and_f64`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f64`; (`tutti-nodes-gain`): `the_crossfade_passes_the_checks_at_f32_mono`; (`tutti-nodes-delay`): `the_delay_passes_the_checks_at_f32_mono`; `the_swept_delay_passes_the_checks_at_f32_mono`; `the_vibrato_passes_the_checks_at_f32_mono`; `the_phaser_passes_the_checks_at_f32_mono`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f32_mono`; `the_auto_pan_passes_the_checks_at_f32`; `the_ring_modulator_passes_the_checks_at_f32_mono`; `the_frequency_shifter_passes_the_checks_at_f32_mono`.

## 1.4 Latency and width

<a id="n12"></a>**N12.** A node shall declare the runner's latency, and the first response to an impulse shall be at the
impulse's frame plus the latency. The filter's runner has none. A node whose effect is a delay declares no latency and
is exempt from the contract's impulse check (N21). A node whose response is symmetric (a linear-phase filter such as the
half-band oversampler, or the mean of two inputs) answers before its centre, and its latency is the centre: the response shall
be centred on the impulse's frame plus the latency, the centroid of its energy to within half a frame
(`impulse_is_centred_on_latency`; a declared latency is a whole number of frames).

*Test* (`tutti-nodes-contract`): `impulse_arrives_at_latency`; `a_delay_that_is_not_declared_is_caught`; `a_latency_that_is_not_delivered_is_caught`;
`impulse_is_centred_on_latency`; `a_source_that_differs_per_channel_reads_each_channel_its_own_value`;
`a_stereo_pass_through_returns_each_channel_its_own_level`; `a_symmetric_response_is_centred_on_its_declared_latency`;
`a_response_half_a_frame_late_declared_as_one_frame_is_centred_to_within_half_a_frame`;
`a_symmetric_response_that_declares_no_latency_is_caught`; `a_response_half_a_frame_late_that_declares_two_frames_is_caught`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`; (`tutti-nodes-gain`): `the_fade_passes_the_checks_at_f32_mono`;
(`tutti-nodes-dynamics`): `the_declared_latency_is_the_lookahead_and_the_signal_arrives_that_late`; `a_true_peak_limiter_declares_at_least_the_lookahead`.

<a id="n13"></a>**N13.** A node shall be a `Node<F>` for every graph float `F`, and its `f32` and `f64` outputs shall agree
to a few units in the last place of an `f32`: 1e-6 for the filter and the oscillator at the amplitudes the tests use, and the
bound each node states for the contract's `f32_agrees_with_f64` over a stream whose cells move.

*Test* (`tutti-nodes-contract`): `an_honest_pass_through_differs_across_the_widths_by_the_rounding_of_its_input`; `a_node_whose_f32_output_strays_from_its_f64_output_is_caught`;
(`tutti-nodes-filter`): `f32_and_f64_agree_to_the_bound_for_every_response`; `the_two_widths_play_the_same_stream_for_every_response`;
(`tutti-nodes-oscillator`): `f32_and_f64_agree_to_a_few_units_in_the_last_place`; `the_two_widths_play_the_same_sine_and_triangle`;
(`tutti-nodes-dynamics`): `the_two_widths_play_the_same_stream`;
(`tutti-nodes-gain`): `the_two_widths_play_the_same_mix`; `the_two_widths_play_the_same_crossfade`; `the_two_widths_play_the_same_fade`; (`tutti-nodes-delay`): `the_two_widths_play_the_same_stream`; `the_two_widths_play_the_same_swept_stream`; `the_two_widths_play_the_same_vibrato_stream`; `the_two_widths_play_the_same_phaser_stream`; (`tutti-nodes-modulator`): `the_two_widths_play_the_same_tremolo_stream`; `the_two_widths_play_the_same_auto_pan_stream`; `the_two_widths_play_the_same_ring_modulator_stream`; `the_two_widths_play_the_same_frequency_shifter_stream`.

## 1.5 The responses

<a id="n14"></a>**N14.** The filter's responses shall have the gains of their analog prototypes at the cutoff, because the
design pre-warps the cutoff: a low-pass and a high-pass have gain `Q`, the band-pass 1, the constant-skirt band-pass `Q`, the
notch 0 and the all-pass 1; a low-pass has gain 1 and a high-pass 0 at DC. A sine at 1 kHz at 48 kHz shall have a period of 48
frames and its peak at the amplitude.

The other filters of the crate shall have the gain their design states at its stated point, measured against the analytic
value: a Butterworth cut filter 3.01 dB down at the cutoff and a Linkwitz-Riley one 6.02 dB down, with a low-pass and a
high-pass that sum to a flat magnitude; a Chebyshev I or an elliptic cut filter its ripple down at the passband edge and a
Chebyshev II one its attenuation down at the stopband edge; the ladders and the Sallen-Key filter the gain of the analog
circuit at DC and at the cutoff (`1 / |4 - k|`, `1 / |(k - 31) - 16 j|`, `1 / (2 - k)` at the cutoff for resonance `k`); a
bell, a peak or a shelf its gain in decibels at its centre and at DC; a tilt 0 dB at its centre and minus half its gain at DC;
a crossover 6.02 dB down in both bands at a split, with the bands summing to a flat magnitude; a DC blocker no gain at DC and
a constant input decaying as the pole to the frame; a comb its delay in frames in the response of an impulse. A figure that
cannot be measured by a sine (a gain at Nyquist) is pinned at a point the prewarped map keeps.

*Test* (`tutti-nodes-filter`): `a_butterworth_filter_of_every_order_is_3_db_down_at_the_cutoff`; `a_linkwitz_riley_filter_is_6_db_down_at_the_cutoff`;
`a_linkwitz_riley_low_pass_and_high_pass_sum_to_a_flat_magnitude`; `a_chebyshev_one_filter_is_its_ripple_down_at_the_cutoff`;
`a_chebyshev_two_filter_is_its_attenuation_down_at_the_cutoff`; `an_elliptic_filter_is_its_ripple_down_at_the_passband_edge`;
`a_low_pass_at_resonance_zero_has_the_gain_one_half_or_one_quarter_at_the_cutoff`; `the_resonance_moves_the_gain_at_the_cutoff_to_one_over_four_minus_k`;
`the_gain_at_the_cutoff_is_one_over_the_modulus_of_k_minus_31_minus_16_j`; `every_mode_has_the_gain_one_over_two_minus_k_at_the_cutoff`;
`a_peak_has_its_gain_at_the_frequency_and_gain_one_at_dc`; `a_bell_has_its_gain_at_the_centre_and_gain_one_at_dc`;
`a_low_shelf_has_its_gain_at_dc_and_half_the_decibels_at_the_frequency`; `a_tilt_has_gain_one_at_the_centre_and_minus_half_its_decibels_at_dc`;
`a_band_boosted_with_the_others_flat_has_its_gain_at_its_centre`; `both_bands_of_a_split_are_6_db_down_at_the_split`; `the_bands_sum_to_a_flat_magnitude`;
`the_gain_at_dc_is_zero`; `a_constant_input_decays_as_the_pole_to_the_frame`;
`a_feedforward_comb_answers_an_impulse_at_frame_zero_and_again_at_the_delay_with_its_gain`;
`a_feedback_comb_answers_an_impulse_at_each_multiple_of_the_delay_with_a_power_of_its_gain`;
`a_low_pass_has_gain_one_at_dc_and_q_at_the_cutoff`; `a_butterworth_low_pass_is_3_db_down_at_the_cutoff`;
`a_low_pass_two_octaves_above_the_cutoff_has_the_warped_prototype_gain`; `a_high_pass_has_gain_zero_at_dc_and_q_at_the_cutoff`;
`a_band_pass_has_gain_one_at_its_centre_and_zero_at_dc`; `a_constant_skirt_band_pass_has_gain_q_at_its_centre`;
`a_notch_has_gain_one_at_dc_and_zero_at_its_centre`; `an_all_pass_has_gain_one_everywhere`;
(`tutti-nodes-oscillator`): `a_sine_at_1_khz_at_48_khz_repeats_every_48_frames`;
`a_sine_has_its_zero_at_frame_0_and_its_peak_at_the_amplitude_a_quarter_period_on`; `a_sine_follows_sin_two_pi_f_n_over_the_rate_at_every_frame`.

## 1.6 The grid, the steady path and the key

<a id="n15"></a>**N15.** The grid of a node shall be anchored to the graph's output frame: a node reads a control input to aim
its runner at every frame that is a multiple of the step (`Grid::new(step).cells(first, frames)`), counted from frame 0 of the
outputs and never from the first frame of a block. A block that starts between two points begins with a partial stretch that
reads nothing and keeps the target the previous block's last stretch aimed at, so the stretches of a stream are the same
whatever the renderer's cut, and a node's output is the same bits at every block length. The first call after a skip
(N8) is the one exception: it takes the runner to the cells' values and aims at its first frame from there. A control whose runner takes it per frame (N5) has no grid and
is cut-independent by construction. A cell written at a stated frame (`Instance::with_tweak_at`) lands at that frame at every
block length, and the output is still the same bits.

*Test* (`tutti-nodes-contract`): `a_tweak_at_a_frame_lands_at_that_frame_whatever_the_blocks_are`;
`a_node_whose_cell_is_written_at_a_frame_passes_the_check_of_the_cut`;
(`tutti-nodes-control`): `the_points_are_the_multiples_of_the_step_however_the_stream_is_cut`; `the_cells_tile_the_block`;
(`tutti-nodes-contract`): `an_output_that_depends_on_where_the_stream_is_cut_is_caught`;
(`tutti-nodes-filter`): `a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at`;
(`tutti-nodes-dynamics`): `a_modulated_compressor_is_the_same_bits_whatever_the_blocks_are_cut_at`; (`tutti-nodes-gain`): `the_crossfade_passes_the_checks_at_f64_mono`; `the_other_controls_are_aimed_at_the_frames_that_are_multiples_of_16`;
and the contract's `output_does_not_depend_on_the_cut` over every node: `every_response_passes_the_checks_at_f64_mono`, `every_wave_passes_the_checks_at_f64`, `the_compressor_passes_the_checks_with_a_side_chain`; (`tutti-nodes-delay`): `a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at`; `the_swept_delay_passes_the_checks_at_f64_mono`; `the_vibrato_passes_the_checks_at_f64_mono`; `the_phaser_passes_the_checks_at_f64_mono`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f64_mono`; `the_auto_pan_passes_the_checks_at_f64`; `the_ring_modulator_passes_the_checks_at_f64_mono`; `the_frequency_shifter_passes_the_checks_at_f64_mono`.

<a id="n16"></a>**N16.** A node shall make its design again only when a value it is made from moved: `tutti_nodes_control::Aimed`
holds the values the design was last made for and answers `moved` for a stretch's values, bit for bit. A control input that is
silent in the block reads as its cell without being read (N3), so a node whose control inputs are silent and whose cells stay
put makes no design at all on a stream. Skipping a design the runner already has changes no output bit, because the runner
leaves a target it already has as it is; the steady path is therefore a saving and never a different output.

*Test* (`tutti-nodes-control`): `the_values_a_record_was_made_with_have_not_moved`; `a_changed_value_has_moved_once_and_then_has_not`;
`values_are_compared_bit_for_bit`; (`tutti-nodes-contract`): `silent_control_equals_cell`;
(`tutti-nodes-filter`): `a_write_to_the_cutoff_cell_after_prepare_moves_the_response_from_the_next_block`;
(`tutti-nodes-dynamics`): `a_write_to_the_ratio_cell_after_prepare_moves_the_cut_from_the_next_block`.

<a id="n17"></a>**N17.** A node whose processing reads a key signal shall choose the key's kind when it is built, as a value
of an enum (`tutti_nodes_dynamics::Key`): `Key::Own` measures the signal and declares no second port, `Key::SideChain` declares
a second audio input of the signal's map and measures that. A key with nothing on it is silence, which a compressor leaves
alone, a gate closes on and an upward compressor lifts; it does not fall back to the signal. The node is idle only while its key is silent too (N7).

*Test* (`tutti-nodes-dynamics`): `an_own_key_has_no_second_port_and_a_side_chain_has_one`; `a_loud_key_cuts_a_quiet_signal_by_the_level_of_the_key`;
`a_quiet_key_leaves_a_loud_signal_alone`; `a_silent_key_cuts_nothing_whatever_the_signal`; `a_stereo_compressor_declares_a_stereo_key_and_mono_control_inputs`;
`a_compressor_never_reports_idle_while_its_key_has_sound`; `a_loud_key_opens_a_quiet_signal_and_a_silent_key_closes_a_loud_one`;
`a_silent_key_is_lifted_by_the_range_in_an_upward_compressor_and_by_nothing_in_an_expander`; `the_key_decides_the_cut_and_the_signal_is_cut`.

<a id="n18"></a>**N18.** A node that calls a runner on a stretch shall leave the stretch silent if the runner or the views refuse it
(`tutti_nodes_control::run_range`), so that a refusal never leaves an unwritten sample. The declaration rules a refusal out, so
the silence is a floor and not a path a render takes.

*Test* (`tutti-nodes-control`): `a_processor_that_refuses_leaves_silence_in_the_range_and_nothing_outside_it`; `a_processor_that_accepts_writes_its_range`.

## 1.7 Gains and fades

<a id="n19"></a>**N19.** A node that multiplies signals by gains shall write, for each output sample, the sum over its inputs of
the input sample times that input's gain at the frame, starting from `+0.0`, and shall give each gain as a
`tutti_dsp_interpolation::Ramp` aimed on the grid (N15). Frame `k` of a ramp of `n` steps, counted from 1 at the first frame
after the aim, is the fraction `k / n` of the way from the old gain to the new one, and the gain is the new one at `k = n`
and after. A gain that is aimed again during a ramp starts from where it is. The node shall report idle (N7) only once every
ramp has arrived and its inputs are silent: the output of a silent input is silence whatever the gain, but a report in the
middle of a ramp would jump the gain (N8) where the calls it skipped would have let it finish. A gain of exactly 0 is the
node's own value, not a limit: `Gain` at its lowest setting writes `+0.0`.

*Test* (`tutti-nodes-gain`): `a_new_gain_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point`;
`a_new_weight_is_reached_in_16_frames_in_a_straight_line_and_the_other_weights_stay`;
`the_gains_move_in_a_straight_line_to_the_new_position_in_16_frames_from_a_grid_point`;
`a_gain_does_not_report_idle_before_its_ramp_has_arrived`; `a_mix_does_not_report_idle_before_its_weights_have_arrived`;
`a_crossfade_does_not_report_idle_before_its_gains_have_arrived`; `a_fade_does_not_report_idle_before_it_has_arrived`;
`the_lowest_gain_is_exact_silence_and_the_one_above_it_is_not`.

<a id="n20"></a>**N20.** The figures of the gain nodes shall be the analytic ones. A gain of `g` decibels is the amplitude
`10^(g/20)` (20 dB is 10, -20 dB is 0.1, 0 dB leaves the signal bit for bit). Each input of a mix adds itself times its weight
exactly. A crossfade at position 0 is the first signal alone and at 1 the second alone, under both laws; at the middle the
equal-amplitude gains are 0.5 and 0.5 and the equal-power gains are `1/sqrt(2)` (3.01 dB down); the equal-amplitude gains sum to
1 and the equal-power gains have squares that sum to 1 at every position, and the equal-amplitude gains are the smootherstep
`6x^5 - 15x^4 + 10x^3` of the position, read at the position as it is (`FadeLaw::gains_at`, with no rounding) and exact at the two ends and at the middle of the equal-amplitude law. A fade reaches its level at exactly its
length in frames: the sample `k` frames after the aim, counting from 1, is `k / length` of the way, and the level is exact from
`k = length` on, with a length of 0 reaching it at the aim.

*Test* (`tutti-nodes-gain`): `a_gain_of_zero_db_passes_the_signal_bit_for_bit`; `a_gain_of_20_db_is_ten_and_one_of_minus_20_db_is_a_tenth`;
`a_gain_of_minus_6_db_is_the_amplitude_0_501_and_plus_6_db_is_1_995`; `each_input_adds_itself_times_its_weight`;
`position_0_is_the_first_signal_and_position_1_the_second_for_each_law`; `the_equal_power_law_is_3_db_down_on_each_signal_at_the_middle`;
`the_equal_amplitude_law_is_half_of_each_signal_at_the_middle`; `the_gains_sum_to_one_under_equal_amplitude_and_their_squares_under_equal_power`;
`the_equal_amplitude_gains_follow_the_smootherstep_of_the_position`; `a_position_between_two_1024ths_is_read_as_it_is`; `the_ends_and_the_middle_of_each_law_are_exact`;
`a_fade_in_reaches_its_level_at_exactly_its_length_in_frames`; `a_fade_out_reaches_exact_silence_at_exactly_its_length_in_frames`;
`a_fade_of_no_frames_reaches_its_level_at_the_first_frame_after_the_write`;
`a_level_written_during_a_fade_starts_a_new_fade_from_where_the_level_is`.

## 1.8 Delay

<a id="n21"></a>**N21.** A node that delays a signal shall allocate its line in `prepare`, for the largest time its time control
allows, and that largest time shall be an argument of its constructor and the upper end of the control's range. A delay is the
effect and not processing delay, so the node shall declare no latency: its first response to an impulse is at the impulse's
frame plus the delay. The contract's `impulse_arrives_at_latency` needs a response at the first frame and is therefore not run
on a delay node; the node's own figure (N22) is.

*Test* (`tutti-nodes-delay`): `a_time_above_the_longest_reads_as_the_longest`; `the_delay_is_not_latency`.

<a id="n22"></a>**N22.** The feedback delay shall return an impulse at exactly the delay in frames, and the echo `k` (counting the
first as 0) at `k + 1` delays with the amplitude `feedback^k`. A time written to the cell shall move the delay at no more than the
dsp's `DELAY_SLEW`, an eighth of a frame of delay per frame, because a delay that moves bends the pitch it reads.

*Test* (`tutti-nodes-delay`): `an_impulse_appears_at_exactly_the_delay_in_frames`; `echo_k_has_amplitude_feedback_to_the_k`; `each_channel_is_its_own_line`;
`a_time_written_to_the_cell_glides_at_an_eighth_of_a_frame_per_frame`.

<a id="n23"></a>**N23.** The feedback delay's tail shall be the dsp delay's to `Idle::FLOOR` (`Delay::tail`), which follows the time and the
feedback the delay is aimed at and is never shorter than the ring-out to that floor, so the node reports idle only once the echoes
are 120 dB down and a ring-out longer than the silence counted so far is never reported as idle.

*Test* (`tutti-nodes-delay`): `the_output_is_the_echo_train_until_the_ring_out_is_over_and_exact_zero_after_it`;
`a_ring_out_longer_than_the_silence_is_never_reported_as_idle`.

<a id="n24"></a>**N24.** A swept delay shall read at the delay `centre + depth * sin(2 pi (rate n / fs + c * spread))` frames on
channel `c` at frame `n` of the graph's outputs, with the oscillator at phase 0 at frame 0, so that an impulse that enters at
`m - d(m)` leaves at frame `m`. The vibrato's depth shall be the one that gives its swing, `(2^(swing / 1200) - 1) / (2 pi rate)`
seconds. A swept delay reads between frames with a cubic Hermite spline.

*Test* (`tutti-nodes-delay`): `a_swept_delay_reads_at_the_centre_plus_the_depth_times_the_sine_of_the_frame`;
`the_second_channel_of_a_quarter_cycle_spread_is_a_quarter_cycle_ahead`; `echo_k_of_a_swept_delay_has_amplitude_feedback_to_the_k`;
`a_delay_between_two_frames_is_read_with_a_cubic_hermite_spline`;
`a_vibrato_reads_at_the_centre_plus_the_depth_of_its_swing_times_the_sine_of_the_frame`.

<a id="n25"></a>**N25.** A node whose dsp runner has an oscillator that runs with the frames shall report idle by the same rule as any
other node (N7) and shall move the oscillator on, in the first call after a skip, by the frames that were skipped: the distance
from the end of the call that reported to the `output_frame` of the call (`Idle::skipped`), through the dsp's `advance`, after the
call has taken the runner to its cells' values and before it plays. The first call after a skip then gives the bits of the calls
the renderer skipped (N8). A rate (or a shift, or a frequency) written to a cell while the node is skipped runs the whole skip, so
the skipped calls and the resumed one agree only for a rate that is not written during the skip. A node whose product with
silence is a negative zero (the ring modulator's carrier is negative half the time) writes exact zeros for a silent signal, because
a skipped call writes `+0.0`.

*Test* (`tutti-nodes-idle`): `the_frames_skipped_are_the_distance_from_the_end_of_the_call_that_reported`;
`a_call_that_follows_a_call_that_did_not_report_skipped_nothing`; `a_report_that_goes_on_skips_nothing_between_calls_that_follow_each_other`;
(`tutti-nodes-delay`): `a_swept_delay_is_skipped_once_it_has_rung_out_and_honouring_it_gives_the_same_bits`;
`a_vibrato_is_skipped_once_its_line_is_clear_and_honouring_it_gives_the_same_bits`;
`a_phaser_is_skipped_once_its_chains_have_rung_out_and_honouring_it_gives_the_same_bits`; (`tutti-nodes-modulator`):
`a_tremolo_is_skipped_after_the_first_silent_block_and_honouring_it_gives_the_same_bits`;
`an_auto_pan_is_skipped_after_the_first_silent_block_and_honouring_it_gives_the_same_bits`;
`a_ring_modulator_is_skipped_after_the_first_silent_block_and_honouring_it_gives_the_same_bits`;
`a_frequency_shifter_is_skipped_once_its_networks_have_rung_out_and_honouring_it_gives_the_same_bits`.

<a id="n26"></a>**N26.** A phaser's chain of `N` all-pass sections `(c + z^-1) / (1 + c z^-1)`, `c = (g - 1) / (g + 1)` and `g = tan(pi f /
fs)` for the break frequency `f`, shall sweep `f = min + (max - min) * depth * (1 + sin(2 pi (rate n / fs + c * spread))) / 2` and
have, with the sweep parked, a notch in its sum with the direct signal at `tan(pi f / fs) = g tan((2 m + 1) pi / (2 N))`. The top
of the range shall be kept at 0.9 of the Nyquist frequency of the sample rate the node is prepared for. With feedback `f` one
stage shall have the impulse response of `(c + z^-1) / (1 + c (1 - f) z^-1 - f z^-2)`.

*Test* (`tutti-nodes-delay`): `the_break_frequency_is_the_range_at_the_crest_and_the_trough_of_the_sweep`;
`a_depth_of_zero_parks_the_break_frequency_at_the_bottom_of_the_range`;
`a_chain_of_four_stages_parked_at_1_khz_has_notches_at_the_frequencies_of_its_phase`;
`a_chain_of_two_stages_has_its_one_notch_at_the_break_frequency`;
`the_feedback_makes_the_impulse_response_of_the_chain_over_its_loop`;
`the_second_channel_of_a_quarter_cycle_spread_is_a_quarter_cycle_ahead`.

## 1.9 Modulators

<a id="n27"></a>**N27.** A tremolo shall multiply every channel by one gain `g = 1 - d (1 - u) / 2` for a positive depth `d` and the wave `u`
in `-1..=1` at that frame, and `g = 1 - |d| (1 + u) / 2` for a negative one: the gain is 1 at the crest of the wave and `1 - d` at
its trough for a positive depth, and the other way for a negative one, and a depth of 0 passes the signal unchanged. A sine and a
triangle start at 0, so the first frame has the gain `1 - |d| / 2`. A depth the app moves shall reach its new value in a line
over `GRID` frames, and a negative rate shall run the wave backwards.

*Test* (`tutti-nodes-modulator`): `a_tremolo_at_a_stated_depth_has_gain_one_at_the_crest_and_one_minus_the_depth_at_the_trough`;
`a_negative_depth_swings_the_gain_the_other_way`; `a_depth_of_zero_passes_the_signal_unchanged`;
`every_channel_has_the_same_gain`; `a_depth_written_to_the_cell_reaches_its_value_in_one_grid_step`.

<a id="n28"></a>**N28.** An auto-pan shall scale the left channel by `cos(pi/4 (1 + p))` and the right by `sin(pi/4 (1 + p))` at the position
`p = d u` for the depth `d` and the wave `u` in `-1..=1` at that frame (the MIDI Default Pan Formula). The squares of the two gains shall
sum to 1 at every frame, so that a source in both channels keeps its power across the sweep; each side shall be `sqrt(1/2)`
(-3 dB) at the centre, and a depth of 1 shall be hard right at the crest of the wave and hard left at its trough.

*Test* (`tutti-nodes-modulator`): `a_pan_at_the_centre_scales_each_side_by_the_square_root_of_a_half`;
`a_full_depth_pan_is_hard_right_at_the_crest_and_hard_left_at_the_trough`;
`a_half_depth_pan_reaches_three_eighths_of_a_quarter_turn_either_side`; `a_negative_depth_sweeps_the_opposite_way`;
`the_power_of_a_source_in_both_channels_is_one_at_every_frame`.

<a id="n29"></a>**N29.** A ring modulator shall multiply every channel by one sine carrier that starts at phase 0 at frame 0 of the node. A sine of
amplitude `a` at `f` through a carrier at `fc` shall give two sines, at `|f - fc|` and at `f + fc`, each of amplitude `a / 2`, and none at `f`
or at `fc`. A change of the carrier's frequency shall bend the phase's slope and not jump it.

*Test* (`tutti-nodes-modulator`): `two_sines_give_the_sum_and_the_difference_frequencies_at_half_the_amplitude`;
`a_carrier_of_a_quarter_cycle_a_frame_multiplies_by_the_sine_of_a_quarter_turn_per_frame`;
`every_channel_is_multiplied_by_the_same_carrier`.

<a id="n30"></a>**N30.** A frequency shifter shall move a sine at `f` to `f + s` for the shift `s`, exactly in frequency and at the amplitude of the
input, or to `|f + s|` when that is below zero. The frequency shall be exact to a millihertz, measured by the drift of the phase of
the output's correlation with a sine of the wanted frequency, over two windows of a whole number of cycles that start 100 frames
apart. Within the quadrature band of the dsp (0.002 to 0.998 of the Nyquist frequency) the sideband at `|f - s|` shall be under
`tan(QUADRATURE_ERROR / 2)`, 0.0062, of the wanted one (-44 dB). The channels shall share one carrier.

*Test* (`tutti-nodes-modulator`): `a_sine_shifted_up_by_1_khz_comes_out_at_exactly_4_khz_at_the_amplitude_of_the_input`;
`a_sine_shifted_down_by_1_khz_comes_out_at_exactly_2_khz`; `the_image_of_a_shift_is_under_0_0062_of_the_wanted_sine`;
`a_shift_of_zero_leaves_a_sine_at_its_frequency_and_amplitude`; `every_channel_is_shifted_by_the_same_carrier`.

## 1.10 Distortion

<a id="n31"></a>**N31.** A node over a nonlinear runner takes an optional oversampling factor when it is built (`None` runs at
the graph's rate), and with one the runner shall work between the up- and down-sampling halves of the half-band oversampler
of `tutti-dsp-fir` at the factor times the rate, in cells of the grid so that the output does not depend on the cut. The node
shall declare the oversampler's round trip (`OversamplingPlan::latency`, a whole number of frames) plus the delay of the
antialiasing order at that rate (`Antialiasing::latency` with the factor). The round trip is a linear-phase filter, so an
impulse through a nearly linear curve shall be centred on the declared latency and the taps shall sum to 1; the first order of
antialiasing is the mean of two inputs, centred half a frame late and declared as one, and the second the mean of three. The
contract's `impulse_arrives_at_latency` needs a first response at the declared latency, which a filter that starts before its
centre does not give, so it runs on the nodes with no oversampler and no order of antialiasing, and these figures are the
others'.

*Test* (`tutti-nodes-distortion`): `the_latency_is_the_round_trip_of_the_oversampler_in_frames`;
`an_impulse_through_a_nearly_linear_curve_is_centred_on_the_latency_and_has_unit_dc_gain`; `the_first_order_delays_by_half_a_frame`;
`the_second_order_is_the_mean_of_three_inputs`; `the_antialiasing_order_and_the_oversampler_add_their_latencies`;
`an_impulse_arrives_at_the_declared_latency_of_a_node_with_no_delay_of_its_own`;
`an_impulse_is_centred_on_the_declared_latency_of_a_waveshaper_that_delays_it`.

<a id="n32"></a>**N32.** Oversampling shall remove the aliasing of a driven signal: a sine of 0.113 cycles a frame through `tanh`
at drive 8 shall have no alias above 0.03 of its fundamental at twice the rate and above 1e-5 at four and eight times, where
the same node at the graph's rate has an alias at 0.17.

*Test* (`tutti-nodes-distortion`): `oversampling_keeps_the_aliasing_of_a_driven_sine_below_a_stated_level`.

<a id="n33"></a>**N33.** The half-bands keep their input for as many frames as they are long, so a block that had a NaN or an
infinity shall leave them at rest, and the next block shall start from silence: the node reads its input for the check before
it up-samples (N10).

*Test* (`tutti-nodes-distortion`): `the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block`;
`every_node_passes_the_checks_at_f32_mono`; `every_node_passes_the_checks_at_f64_stereo`.

<a id="n34"></a>**N34.** A node that reports idle with an oversampler shall add the round trip's ring-out to the runner's tail
(rounded up to frames of the graph's rate), and a runner whose tail the dsp states to `TAIL_FLOOR` (60 dB) shall have the count
doubled to reach `Idle::FLOOR`, which a geometric decay makes exact. A memoryless curve with no oversampler and no order of
antialiasing has `Tail::None`. A stage whose dsp state does not rest at exactly zero (the tube stage's bias point solves to
-1.3e-12) or never forgets (the hysteresis stage's remanence, `Tail::Unbounded`) shall never report idle, because a skipped
call would write a zero where the call it replaces writes that rest level (N8).

*Test* (`tutti-nodes-distortion`): `a_memoryless_waveshaper_reports_idle_in_the_first_silent_block`;
`an_oversampled_waveshaper_reports_idle_after_the_ring_of_its_half_bands`;
`a_clipper_reports_idle_when_its_ring_is_120_db_down_and_not_before`; `the_tube_stage_never_reports_idle`;
`the_hysteresis_stage_never_reports_idle`; `a_crusher_reports_idle_once_its_hold_has_passed`;
`honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_node`.

## 1.11 Dynamics

<a id="n35"></a>**N35.** A node shall report idle only where clearing its runner is what the silence would have done. The dsp
runners clear to a gain of 0 dB, so a node whose gain rests elsewhere while its key is silent shall not report: an upward
compressor or an upward band whose curve lifts the level of silence (a threshold over `Db::FLOOR`, a ratio over 1 and a range
over 0 dB) rests at the lift; a gate whose threshold is at `Db::FLOOR` opens on silence; a leveller keeps the cut a programme
asked for through the silence that follows, because silence is under every gate, and so reports only at 0 dB. A node of this
kind reports once its curve leaves silence alone, and says in its documentation when it does not.

*Test* (`tutti-nodes-dynamics`): `an_upward_compressor_that_lifts_silence_never_reports_idle`;
`an_upward_compressor_that_leaves_silence_alone_is_skipped`; `an_upward_band_that_lifts_silence_never_reports_idle`;
`an_upward_band_that_leaves_silence_alone_is_skipped`; `a_gate_at_the_level_of_silence_never_reports_idle`;
`a_leveller_that_cut_the_programme_never_reports_idle`;
`a_leveller_whose_range_is_zero_is_skipped_once_its_window_has_emptied`.

<a id="n36"></a>**N36.** The crossover and the multiband compressor shall report idle by N7 with the tail of their crossover design to
`Idle::FLOOR` (`CrossoverDesign`'s `Lti::tail`, read from the poles of each band's sections and never short), which the
multiband takes together with its compressors' gains coming to rest (`Multiband::tail`). Both clear their states in the call that
reports, and the first call after a skip takes every control to its cell's value at once. A split the cells hold out of order or
out of range is moved into the crossover's range by the dsp's clamped design (`CrossoverDesign::clamped`, each split at least
0.1 percent above the one before it and under 0.499 of the rate); the crossover node keeps its own spacing of 1 percent first.

*Test* (`tutti-nodes-dynamics`): `the_multiband_is_skipped_once_its_crossover_and_gains_have_rung_out`;
`a_multiband_never_reports_idle_while_a_signal_or_control_input_has_sound`; `a_split_below_the_one_before_it_is_read_just_above_it`;
`a_split_past_the_top_is_read_just_under_it`; `a_count_of_splits_the_crossover_cannot_make_is_refused_when_the_node_is_prepared`;
(`tutti-nodes-filter`): `the_output_is_the_dsp_crossovers_until_the_ring_out_is_over_and_exact_zero_after_it`;
`the_idle_reports_are_honest_for_every_layout`.

<a id="n37"></a>**N37.** The figures of the dynamics nodes shall be the static curves of their runners at a stated level, in the
analytic form: the gain of a closed gate is its range; the gain of an expander `ratio - 1` dB for each dB under the threshold,
down to the range; the lift of an upward compressor `1 - 1/ratio` dB for each dB under the threshold and that of an upward
expander `ratio - 1` dB for each dB over it, each up to the range; a limiter's output is never over its ceiling, and a level under
its threshold is moved by `ceiling - threshold`; a brickwall's output is the ceiling exactly where the input is over it and
the input bit for bit where it is under; a transient shaper's gain is `attack * (1 - s / f)` dB while the fast envelope `f` is over
the slow one `s` and `sustain * (1 - f / s)` dB while it is under; a leveller moves a sine of amplitude 1 at 1 kHz, whose
loudness is `-3.0103` LKFS, to `10^((target + 3.0103) / 20)` within its boost and cut, and its gain follows the time of its
attack or release from the first reading; a dynamic equalizer band cuts or lifts its centre by `1 - 1/ratio` dB for each dB of
the band's level over or under the threshold, within the range; a multiband compressor's band is the compressor curve on the signal of
its band alone; an envelope filter's gain at the cutoff its level sets is that of its response there. The limiter's lookahead is
processing latency and is declared (N12).

*Test* (`tutti-nodes-dynamics`): `a_key_under_the_threshold_closes_the_gate_to_its_range`;
`a_key_over_the_threshold_opens_the_gate_to_unity`; `the_gate_stays_open_for_the_hold_after_the_key_falls`;
`the_expander_turns_a_level_under_the_threshold_down_by_ratio_less_one_per_db`; `the_expander_stops_at_its_range`;
`a_level_under_the_threshold_is_lifted_by_the_depth_under_it_times_one_less_the_inverse_ratio`;
`the_upward_compressor_lifts_by_no_more_than_the_range`;
`a_level_over_the_threshold_is_lifted_by_the_height_over_it_times_ratio_less_one`; `the_upward_expander_lifts_by_no_more_than_the_range`;
`no_output_sample_is_over_the_ceiling_for_noise_twelve_db_over_full_scale`; `a_level_over_the_threshold_comes_out_at_the_ceiling`;
`a_level_under_the_threshold_is_moved_by_the_drive`; `the_gain_recovers_over_the_release_time_constant_after_the_peak`;
`a_true_peak_limiter_limits_the_reconstructed_peak_a_sample_peak_limiter_leaves_over`;
`a_sample_over_the_ceiling_comes_out_at_it_and_one_under_it_is_untouched`;
`the_onset_of_a_constant_is_lifted_by_the_attack_times_one_less_the_ratio_of_the_envelopes`;
`the_decay_of_a_fall_is_moved_by_the_sustain_times_one_less_the_ratio_of_the_envelopes`;
`a_programme_is_levelled_to_the_target_loudness`; `a_programme_under_the_target_is_boosted_to_it`; `the_cut_is_limited_to_max_cut`;
`the_boost_is_limited_to_max_boost`; `a_programme_under_the_gate_is_not_boosted`;
`the_gain_falls_with_the_attack_time_constant_from_the_first_reading`; `the_gain_rises_with_the_release_time_constant`;
`a_band_level_over_the_threshold_cuts_the_centre_by_the_height_over_it_times_one_less_the_inverse_ratio`;
`an_upward_band_under_the_threshold_is_lifted_by_the_depth_under_it_times_one_less_the_inverse_ratio`;
`the_cut_stops_at_the_range`; `the_low_band_compresses_a_constant_by_the_static_curve`; `a_makeup_moves_only_its_own_band`;
`bands_with_no_reduction_and_no_makeup_sum_to_an_all_pass`; `a_fixed_cutoff_has_the_gain_of_its_response_at_the_cutoff`;
`a_full_scale_level_moves_the_cutoff_by_the_depth`.

## 1.12 Reverb

<a id="n38"></a>**N38.** The reverb nodes that take a signal through a dsp reverb (Freeverb, the feedback delay network, the plate and the
spring) shall compose what the dsp leaves to the caller around it: a pre-delay before it, a width behind it and a wet level behind that,
each a control by N1, and shall output the wet signal alone, because the blend with the dry input is the graph's mix. The pre-delay is
`tutti-dsp-delay-line`'s `Delay` with no feedback, from 0 to `MAX_PRE_DELAY` (0.5 s) in seconds: an impulse that enters at frame `n`
leaves it at `n + d` for a delay of `d` frames, and a delay that moves does so at no more than `DELAY_SLEW`. The width scales the
difference of the two output channels against their sum, `l' = m + w s` and `r' = m - w s` for `m = (l + r) / 2` and `s = (l - r) / 2`:
at 0 the two channels are one signal, and at 1 they are the reverb's own. The wet level is in decibels, from `Db::FLOOR` (silence) to 24 dB,
and a level of `x` dB scales every sample by `10^(x / 20)`. The level and the width reach a new value in 16 frames. The spring has no width,
because each of its channels is a spring of its own, not one image. The ports are the signal, the reverb's controls in the order its
documentation gives, then the pre-delay, the width where there is one and the wet level, and the output.

*Test* (`tutti-nodes-reverb`): `the_pre_delay_moves_the_first_sound_by_exactly_its_frames`; `the_wet_level_scales_the_impulse_by_its_decibels`;
`the_wet_level_scales_the_first_sound_by_its_decibels`; `the_wet_level_scales_the_first_echo_by_its_decibels`;
`the_wet_level_at_the_floor_is_silence`; `a_width_of_zero_makes_the_two_channels_the_same_signal`;
`a_width_of_one_leaves_the_channels_nearly_uncorrelated`; `each_channel_is_its_own_spring`;
`the_ports_are_the_signal_then_the_five_control_inputs_then_the_output`; `the_ports_are_the_signal_then_the_ten_control_inputs_then_the_output`;
`the_ports_are_the_signal_then_the_nine_control_inputs_then_the_output`; `a_pre_delay_input_adds_seconds_to_the_cell`;
`a_wet_input_adds_decibels_to_the_cell`; `a_width_input_adds_to_the_cell`; `a_room_input_adds_to_the_cell_and_stops_at_the_largest`;
`a_decay_input_adds_seconds_to_the_three_bands`; `a_decay_input_adds_seconds_to_the_cell`; `a_pre_delay_above_the_longest_reads_as_the_longest`;
`a_wet_level_above_the_greatest_reads_as_the_greatest`.

<a id="n39"></a>**N39.** A reverb node shall start its response where its runner does, and the figure of each node is stated in frames at the
sample rate: Freeverb's first sound is its shortest comb of each channel (1116 and 1139 frames at 44.1 kHz, scaled and rounded) at the
input gain 0.015; the network's is its shortest line at the size, the length scaled by `0.5 + size`, at `sqrt(2) / N` for `N` lines, which the input
scales by `1 / sqrt(N)` and the channel pair by `sqrt(2 / N)`; the plate's is its earliest output tap of each channel, 266 and 353 frames at 29761 Hz, scaled and rounded; the
spring's is its loop of 40 ms and the 160 frames of its 40 stages at a dispersion of 0, and the loop alone at 1, and its echo `k` has the
amplitude of the loop gain to the `k`. The reverbs have no latency (N12): the pre-delay and the first sound are the effect.

*Test* (`tutti-nodes-reverb`): `the_first_sound_is_the_shortest_comb_of_each_channel_at_the_rate`;
`the_first_sound_is_the_shortest_line_at_the_size_with_the_input_and_output_gains`; `a_size_scales_every_line_from_half_to_one_and_a_half_times`;
`the_first_sound_is_the_earliest_output_tap_of_each_channel_at_the_rate`;
`the_first_echo_is_the_loop_and_the_stages_at_no_dispersion_and_the_loop_alone_at_full`; `echo_k_has_the_loop_gain_of_a_trip_to_the_k`;
`the_reverb_is_not_latency`; `the_network_is_not_latency`; `the_plate_is_not_latency`; `the_spring_is_not_latency`.

<a id="n40"></a>**N40.** The decay time of a reverb node shall be measured by Schroeder's backward integration of the squared impulse response,
`edc[n] = sum over m >= n of h[m]^2`, from the first sound of the response to the first frame where the curve is 60 dB under its start, and
shall be the dsp's own figure within the stated tolerance: the network falls 60 dB in the decay it was given within 5 percent, whatever the
decay between 0.5 s and 4 s, and a mid or a high above the band before it is read as that band; the plate falls 60 dB in no less than the decay
and no more than 1.75 times it (the dsp's stretch of its lattices) and in the decay within 5 percent with no diffusion; the spring falls 60 dB in
the decay to within one trip at a dispersion of 0, in no more than the decay with dispersion, and in less as the dispersion rises; Freeverb
falls 60 dB between the 60 dB times of its shortest and its longest comb, `L / fs * 60 / (-20 log10 g)` for a comb of `L` frames and loop gain
`g = 0.28 room + 0.7`, within 5 and 10 percent. A decay above the longest the node was built with is read as that longest.

*Test* (`tutti-nodes-reverb`): `the_energy_falls_60_db_in_the_decay_time`; `a_mid_or_a_high_longer_than_the_band_before_it_is_read_as_that_band`;
`a_decay_above_the_longest_reads_as_the_longest`;
`the_energy_falls_60_db_in_no_less_than_the_decay_and_no_more_than_one_and_three_quarters_of_it`;
`with_no_diffusion_the_tank_is_a_plain_loop_that_falls_60_db_in_the_decay`; `a_damped_tank_rings_shorter`;
`with_no_dispersion_the_energy_falls_60_db_in_the_decay_to_within_a_trip`;
`with_dispersion_the_energy_falls_60_db_in_no_more_than_the_decay_and_a_larger_dispersion_in_less`;
`the_energy_falls_60_db_between_the_decay_times_of_the_shortest_and_the_longest_comb`; `a_larger_room_rings_longer`.

<a id="n41"></a>**N41.** A reverb node shall report idle by N7 with the dsp reverb's tail, which the dsp states to 60 dB (`TAIL_FLOOR`) and the node
doubles to `Idle::FLOOR` by `Idle::from_60_db`, and with the longest the pre-delay can be at present added to it: the aim of the pre-delay, or
the last longest less an eighth of a frame for each frame since (the slew), whichever is more, and two frames for the read between two. A pre-delay
written down glides, so the impulse that entered at the longer delay is still in the line while the cell reads 0, and the tail covers it. The
node clears the reverb and the pre-delay in every call that reports, and takes the first call after a report as a restart by N8.

The feedback delay network and the plate modulate their lines and keep the phase of the modulation in chunks of 32 frames since they were last
cleared; the dsp has no `advance` for it and could not make one bit-exact. They report idle all the same: the clear of every call that reports
starts the phase again at 0 (the dsp's `reset`), so the call after a skip and the call after the same silence rendered start at the same phase
with every line empty, and honouring a report gives the same bits as dropping it for any depth of modulation. The phase therefore restarts after an
idle report, which no listener can hear because the network is empty then. Freeverb and the spring have no modulation.

*Test* (`tutti-nodes-reverb`): `the_output_is_the_reverbs_until_the_ring_out_is_over_and_exact_zero_after_it`;
`the_output_is_the_networks_until_the_ring_out_is_over_and_exact_zero_after_it`;
`the_output_is_the_plates_until_the_ring_out_is_over_and_exact_zero_after_it`;
`the_output_is_the_springs_until_the_ring_out_is_over_and_exact_zero_after_it`; `a_ring_out_longer_than_the_silence_is_never_reported_as_idle`;
`a_freeverb_never_reports_idle_while_a_control_input_has_sound`; `a_freeverb_never_reports_idle_while_its_input_has_sound`;
`a_network_never_reports_idle_while_a_control_input_has_sound`; `a_network_never_reports_idle_while_its_input_has_sound`;
`a_plate_never_reports_idle_while_a_control_input_has_sound`; `a_plate_never_reports_idle_while_its_input_has_sound`;
`a_spring_never_reports_idle_while_a_control_input_has_sound`; `a_spring_never_reports_idle_while_its_input_has_sound`;
`honouring_the_idle_reports_gives_the_same_bits_as_dropping_them`;
`honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_while_the_lines_are_modulated`;
`honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_while_the_lattices_are_modulated`;
`a_room_written_while_the_reverb_is_skipped_is_heard_from_the_first_call_after_it`;
`a_pre_delay_written_while_the_reverb_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_size_written_while_the_network_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_decay_written_while_the_network_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_decay_written_while_the_plate_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_decay_written_while_the_spring_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_pre_delay_longer_than_the_springs_tail_is_not_cut_off_by_the_report`;
`a_pre_delay_written_down_keeps_the_longer_delay_in_the_tail_while_it_glides`.

<a id="n42"></a>**N42.** The early reflections node shall put each tap's signal at its frame with its gain on its channel: an impulse puts `g` at
the frame of a whole delay and `g (1 - f)` and `g f` at it and the next for a delay with the fraction `f`, and nothing anywhere else; the input is
the mean of its channels; the output has one channel more than the highest a tap feeds. The list of taps is the node's: a tap the dsp refuses is
refused when the node is built, and the delays are in frames, so a list is for one sample rate. The node has no control and reports idle after
the dsp's exact tail, the last tap's delay rounded up and one frame more.

*Test* (`tutti-nodes-reverb`): `an_impulse_comes_out_at_each_tap_with_its_gain_and_nowhere_else`; `the_input_is_the_mean_of_its_channels`;
`a_tap_at_a_delay_of_zero_is_the_direct_sound`; `a_tap_that_the_dsp_refuses_is_refused_when_the_node_is_built`;
`the_ports_are_the_signal_then_the_output_of_the_width_the_taps_feed`;
`the_reflections_report_idle_once_the_last_tap_has_passed_and_not_before`; `a_reflection_never_reports_idle_while_its_input_has_sound`;
`the_reflections_are_not_latency`.

<a id="n43"></a>**N43.** The decorrelator node shall give each channel a sparse filter of its own whose energy gain is 1, so that equal energy leaves
every channel, and whose zero-lag correlation with the filter of another channel is under 0.2 for the default density (2000 a second) and length
(50 ms) at each of the seeds 0 to 7: a filter of 100 pulses all inside its length. A density above the sample rate is refused when the node is prepared. A feedforward
node whose line keeps its input for longer than a block (the decorrelator and the early reflections) shall clear the line after a block that had a NaN
or an infinity in its input, which is passed on (N10); the dsp delay of the reverbs' pre-delay and the reverbs themselves clear
themselves after such a block.

*Test* (`tutti-nodes-reverb`): `each_channels_filter_has_an_energy_of_exactly_one`; `the_filter_is_no_longer_than_its_length`;
`the_channels_of_a_stereo_decorrelator_are_nearly_uncorrelated`; `a_density_above_the_rate_is_refused_when_the_node_is_prepared`;
`the_ports_are_the_signal_then_the_output_of_the_same_map`; `the_output_is_the_filters_until_the_ring_out_is_over_and_exact_zero_after_it`;
`a_decorrelator_never_reports_idle_while_its_input_has_sound`; `a_nan_in_the_signal_is_cleared_from_the_pre_delay_and_never_comes_out`;
`the_decorrelator_passes_the_checks_at_f64_stereo`;
`the_reflections_pass_the_checks_at_f64_stereo`; `the_plate_passes_the_checks_at_f64_stereo`.

[R13 and R17 of the graph reference]: https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/nodes-wires.md
