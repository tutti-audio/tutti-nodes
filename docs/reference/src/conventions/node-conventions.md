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
`tutti_nodes_control::Control::declare` on its `tutti_nodes_control::Ports` (a `Declaration` that records the cells), which
keeps the port the declaration returns, so that the port is named once and the processor reads the control through the same
value. The node shall return the cell's handle to the
app together with the node, so that a write to a clone of the handle is a write to the cell the node reads. A node shall
add its signal ports first, then its control inputs, in the order its documentation gives; a node with no signal input adds
the control inputs first.

A choice or a switch of a node (a `bool`, an enum with `#[derive(Stepped)]`) shall be a `tutti_nodes_control::Setting` over a
`Param` of that type, made by `Ports::setting`, and has no control input: an offset to a choice means nothing. The node reads it where it reads its
controls, at the points of its grid, records `Setting::step` in the `DesignedValues` of its design, and so takes a write at the next grid
point; a write to one wakes a skipped node as a write to a control's cell does (N8). The multiband's bypass and solo of each band, the three
reverbs' freeze and the state-variable filter's response are settings; a kind that cannot be a setting is a construction-time
choice, because the dsp's runner has a different state for each (a cut filter's order is a number of sections).

*Test* (`tutti-nodes-control`): `a_setting_reads_the_value_and_the_step_of_its_cell`; `a_write_to_a_setting_moves_an_aimed_once`;
(`tutti-nodes-dynamics`): `a_bypass_written_inside_a_stretch_changes_the_output_from_the_next_grid_point`;
`a_solo_written_inside_a_stretch_changes_the_output_from_the_next_grid_point`;
(`tutti-nodes-reverb`): `a_freeze_written_inside_a_stretch_is_taken_at_the_next_grid_point_and_holds_the_sound`;
(`tutti-nodes-filter`): `a_response_written_inside_a_stretch_changes_the_output_from_the_next_grid_point`; `every_response_written_to_a_running_filter_has_its_gain_at_the_cutoff`;
`the_ports_are_the_signal_then_the_cutoff_input_then_the_resonance_input`; `a_write_to_the_cutoff_cell_after_prepare_moves_the_response_from_the_next_block`;
(`tutti-nodes-oscillator`): `the_ports_are_the_frequency_input_then_the_amplitude_input_then_the_output`; `a_write_to_the_frequency_cell_after_prepare_moves_the_pitch_from_the_next_block`;
(`tutti-nodes-gain`): `the_ports_are_the_signal_then_the_gain_input_then_the_output`; `the_ports_are_the_two_signals_then_the_position_input_then_the_output`; `the_ports_are_the_signals_then_a_weight_input_for_each_then_the_output`; `the_ports_are_the_signal_then_the_level_input_then_the_output`; (`tutti-nodes-delay`): `the_ports_are_the_signal_then_the_time_input_then_the_feedback_input_then_the_output`; `a_time_written_to_the_cell_glides_at_an_eighth_of_a_frame_per_frame`; `the_ports_are_the_signal_then_the_four_control_inputs_then_the_output`; `a_centre_written_to_the_cell_moves_the_delay_from_the_next_block`; `the_ports_are_the_signal_then_the_three_control_inputs_then_the_output`; `the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_feedback_input`; `a_depth_written_to_the_cell_moves_the_sweep_from_the_next_block`; (`tutti-nodes-modulator`): `the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_output`; `a_depth_written_to_the_cell_reaches_its_value_in_one_grid_step`; `the_ports_are_the_stereo_signal_then_the_rate_input_then_the_depth_input_then_the_output`; `the_ports_are_the_signal_then_the_frequency_input_then_the_output`; `a_frequency_written_to_the_cell_moves_the_carrier_from_the_next_block`; `the_ports_are_the_signal_then_the_shift_input_then_the_output`; `a_shift_written_to_the_cell_moves_the_output_from_the_next_block`.

<a id="n2"></a>**N2.** The value a control input carries shall be an offset added to the cell in the control's own unit,
by `tutti_dsp_interpolation::Offset`, in one of three forms: `Linear` gives `value + offset` (a mix, a pan, a time, a
resonance), `Octaves` gives `value * 2^offset` (a frequency) and `Decibels` gives `value * 10^(offset / 20)` (a gain).
A cell whose unit is itself logarithmic or a weight (a gain in decibels, a mix weight) takes `Linear`, which adds decibels or adds to the weight, and `Decibels` is for a value stored as an amplitude. Each form shall map the offset 0 to the value itself. The input shall never replace the cell, because a node cannot tell a
wire to silence from no wire: a control that took the input as its value would read 0 Hz when the modulator happens to
output 0.

A node whose runner takes a signal per frame shall give it the control input with `Control::modulation`, which borrows the
input's plane under the control's own `Offset`, and retarget the runner to `Control::value`: the node shall not apply the
offset itself there, and shall not copy the plane. The control's range then bounds the cell alone, and the sum is kept in the
runner's own domain (N6). The runner adds the offset to the value the cell was read at, after the cell's own ramp where it
has one, and never ramps it.

*Test* (`tutti-nodes-control`): `an_input_of_plus_one_octave_doubles_the_cell`;
`a_modulation_borrows_the_frames_asked_of_the_control_input_under_the_controls_law`; `an_unwired_input_gives_a_modulation_of_zeros`;
(`tutti-nodes-filter`): `a_control_input_of_plus_one_octave_gives_the_response_of_the_cell_at_twice_the_cutoff`; `a_resonance_input_adds_to_the_resonance_in_q_itself`;
(`tutti-nodes-oscillator`): `a_frequency_input_of_plus_one_octave_doubles_the_frequency`; `an_amplitude_input_of_plus_20_db_multiplies_the_amplitude_by_ten`;
(`tutti-nodes-gain`): `a_control_input_of_plus_20_db_multiplies_the_gain_by_ten`; `a_control_input_adds_to_its_own_weight_only`; (`tutti-nodes-delay`): `a_time_input_adds_seconds_to_the_cell`; `a_feedback_input_adds_to_the_cell_and_stops_at_the_largest`; `each_control_input_gives_the_output_of_the_cell_at_the_moved_value`; `each_control_input_gives_the_output_of_the_cell_at_the_moved_value`; (`tutti-nodes-modulator`): `each_control_input_gives_the_output_of_the_cell_at_the_moved_value`; `a_frequency_input_of_plus_one_octave_gives_the_output_of_the_cell_at_twice_the_frequency`; `a_shift_input_of_plus_500_hz_adds_500_hz_to_the_cell`; (`tutti-nodes-dynamics`): `an_upward_control_input_is_added_to_its_cell_once`;
`a_band_control_input_is_added_to_its_cell_once`; `a_gate_control_input_is_added_to_its_cell_once`;
`a_limiter_control_input_is_added_to_its_cell_once`; `a_ceiling_input_is_added_to_the_cell_once`;
`a_leveller_control_input_is_added_to_its_cell_once`; `an_amount_input_is_added_to_its_cell_once`.

<a id="n3"></a>**N3.** An unwired control input reads silence, which is the offset 0, so a node shall give the same output
whether the input is flagged silent (`AudioInputs::is_silent`, read through the view `Io::audio` returns) or reads
explicit zeros. A node may skip the per-frame read while its control inputs are flagged silent; `Control::value_at` does.

*Test* (`tutti-nodes-contract`): `silent_control_equals_cell`; `a_node_that_reads_the_silence_flag_as_a_value_is_caught`;
(`tutti-nodes-control`): `a_silent_input_reads_the_cell`; `an_input_of_zeros_flagged_silent_reads_what_the_unflagged_zeros_read_bit_for_bit`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f64_mono`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f64`;
(`tutti-nodes-dynamics`): `the_compressor_passes_the_checks_on_its_own_signal`; (`tutti-nodes-gain`): `the_gain_passes_the_checks_at_f64_mono`; `the_mix_passes_the_checks_at_f64_mono`; (`tutti-nodes-delay`): `the_delay_passes_the_checks_at_f64_mono`; `the_swept_delay_passes_the_checks_at_f64_mono`; `the_vibrato_passes_the_checks_at_f64_mono`; `the_phaser_passes_the_checks_at_f64_mono`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f64_mono`; `the_auto_pan_passes_the_checks_at_f64`; `the_ring_modulator_passes_the_checks_at_f64_mono`; `the_frequency_shifter_passes_the_checks_at_f64_mono`.

<a id="n4"></a>**N4.** An offset that is NaN or infinite shall move nothing, and so shall one whose result is not finite (an
offset of 5000 octaves): the control reads as the cell. A cell is a range-checked unit, so it cannot hold a NaN.

*Test* (`tutti-nodes-control`): `an_input_that_is_not_finite_moves_nothing`; (`tutti-nodes-filter`): `a_nan_or_infinite_control_input_moves_nothing`;
(`tutti-nodes-oscillator`): `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-dynamics`): `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-gain`): `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-delay`): `a_nan_or_infinite_control_input_moves_nothing`; `a_nan_or_infinite_control_input_moves_nothing`; `a_nan_or_infinite_control_input_moves_nothing`; (`tutti-nodes-modulator`): `zero_and_non_finite_control_inputs_give_the_bits_of_the_cell_alone`.

<a id="n5"></a>**N5.** A node whose runner is aimed shall read its control inputs on a grid (N15) and aim the runner at the
value each control has at the first frame of the stretch, and the runner ramps between designs. `GRID` is 16 frames for the
filters, the compressor and the gain nodes. A node whose runner takes its control per frame shall read the control input at every frame: the
oscillator's frequency and amplitude, the threshold, makeup, attack and release of the compressor, the upward nodes and each
multiband band (`DynamicsSignals`), the threshold, attack, release, hold and range of the gate and the expander (`GateSignals`),
the three controls of the limiter (`LimiterSignals`), the brickwall's ceiling (`BrickwallSignals`), the six of the leveller
(`LevellerSignals`) and the transient shaper's two amounts (`TransientSignals`), the feedback delay's time and
feedback (`DelaySignals`), the ring modulator's frequency, the frequency shifter's shift and the tremolo's and auto-pan's rate and
depth (`RingModulatorSignals`, `FrequencyShifterSignals`, `TremoloSignals`, `AutoPanSignals`), the swept delay's centre, depth, rate
and feedback (`ModulatedDelaySignals`), the vibrato's centre, swing and rate (`VibratoSignals`) the envelope filter's attack
and release (`EnvelopeFilterSignals`) and the dynamic equalizer's threshold, attack, release and range (`DynamicEqSignals`), these through `Control::modulation` (N2). The cells of such a runner are still aimed on the grid, and so are the control inputs it takes no
signal for (the compressor's, the upward nodes', the expander's, the multiband's and the dynamic equalizer's ratios, the upward nodes' range). The state-variable filter's cutoff and
resonance inputs go to the dsp's `ModulatedSvf` through `Control::modulation` too, which reads them every 8 frames
(`ModulatedSvf::STRIDE`), at the frames of the graph's outputs that are a multiple of 8: a node over it shall move its count on,
by `advance`, over every frame it was not called for, those before its first call among them. The envelope filter's base,
depth and quality, the dynamic equalizer's centre and quality and the crossover's and the multiband's splits are read by their dsp runners at
every 8th frame the same way, and each runner is moved on by `advance` over every frame it was not called for.

*Test* (`tutti-nodes-filter`): `a_cell_written_inside_a_stretch_is_ramped_to_from_the_next_grid_point`;
`audio_rate_inputs_are_read_at_every_eighth_frame_and_apply_up_to_the_next`; `a_step_on_an_input_acts_at_the_next_multiple_of_8`;
`a_cell_written_under_a_wired_input_still_ramps`; `audio_rate_inputs_give_the_same_bits_in_blocks_of_1_17_64_and_512_frames`;
`a_filter_skipped_between_audio_rate_inputs_gives_the_bits_of_one_that_runs_the_silence`;
`a_filter_first_called_inside_the_graphs_stream_reads_its_inputs_at_the_graphs_multiples_of_8`;
`a_split_input_acts_from_the_next_8th_frame`; `a_split_cell_written_on_the_grid_ramps_as_the_dsp_crossover_retargeted_there_does`;
`driven_splits_give_the_same_bits_at_every_cut`; `a_driven_crossover_skipped_over_the_silences_is_honest_in_blocks_of_17_frames`;
`a_crossover_first_called_late_plays_as_one_called_from_the_start`; (`tutti-nodes-dynamics`): `a_split_input_acts_from_the_next_8th_frame`;
`a_split_cell_written_on_the_grid_ramps_as_the_dsp_multiband_retargeted_there_does`;
`honouring_the_reports_of_a_driven_multiband_in_blocks_of_17_frames_gives_the_same_bits`;
`a_multiband_first_called_late_plays_as_one_called_from_the_start`;
(`tutti-nodes-oscillator`): `the_frequency_input_is_read_at_every_frame_and_the_phase_integrates_it`; `an_amplitude_input_is_read_at_every_frame`;
(`tutti-nodes-delay`): `a_time_input_moves_the_read_at_the_frame_it_moves`; `a_sine_on_the_time_input_moves_the_read_frame_by_frame`;
(`tutti-nodes-dynamics`): `a_threshold_input_is_read_at_every_frame`; `a_makeup_input_acts_at_the_frame_it_moves`;
`an_attack_input_acts_at_the_frame_it_moves`; `a_release_input_acts_at_the_frame_it_moves`;
`a_makeup_cell_written_under_a_wired_input_still_ramps`; `an_upward_control_input_acts_at_the_frame_it_moves`;
`a_band_control_input_acts_at_the_frame_it_moves`; `a_gate_control_input_acts_at_the_frame_it_moves`;
`a_hold_input_is_the_hold_of_the_last_open_frame`; `an_expander_threshold_input_acts_at_the_frame_it_moves`;
`a_limiter_control_input_acts_on_the_frame_that_enters_the_detector`; `a_ceiling_input_moves_the_ceiling_in_db_at_every_frame`;
`a_leveller_control_input_acts_at_the_frame_it_moves`; `an_amount_input_scales_the_gain_from_the_frame_it_moves`;
`a_ratio_input_is_read_at_the_frames_that_are_multiples_of_16`;
`the_base_depth_and_quality_inputs_act_from_the_next_8th_frame`; `the_attack_and_release_inputs_are_read_at_every_frame`;
`a_cell_written_on_the_grid_ramps_as_the_dsp_filter_retargeted_there_does`; `a_filter_first_called_late_plays_as_one_called_from_the_start`;
`honouring_the_reports_of_blocks_of_17_frames_gives_the_bits_of_dropping_them`;
`the_centre_and_quality_inputs_act_from_the_next_8th_frame`; `the_threshold_attack_release_and_range_inputs_are_read_at_every_frame`;
`a_cell_written_on_the_grid_ramps_as_the_dsp_equalizer_retargeted_there_does`;
(`tutti-nodes-gain`): `a_control_input_is_read_at_the_frames_that_are_multiples_of_16`; (`tutti-nodes-delay`): `a_cell_written_inside_a_stretch_is_aimed_at_the_next_grid_point`; `a_centre_input_moves_the_read_frame_by_frame`; `a_depth_input_moves_the_read_frame_by_frame`; `a_rate_input_moves_the_phase_frame_by_frame`; `a_feedback_input_is_taken_at_the_frame_it_moves`; `a_swing_input_moves_the_depth_frame_by_frame`; `a_centre_input_moves_the_read_of_a_vibrato_frame_by_frame`; `a_rate_input_keeps_the_swing_and_moves_the_phase_frame_by_frame`; `the_phaser_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame`; (`tutti-nodes-modulator`): `the_carrier_takes_a_cell_written_between_grid_points_at_the_next_one`; `the_tremolo_takes_a_cell_written_between_grid_points_at_the_next_one`; `the_auto_pan_takes_a_cell_written_between_grid_points_at_the_next_one`; `a_sine_on_the_frequency_input_moves_the_carrier_frame_by_frame`; `noise_on_the_shift_input_moves_the_shift_frame_by_frame`; `a_sine_on_the_depth_input_moves_the_gain_frame_by_frame`; `a_sine_on_the_rate_input_moves_the_wave_frame_by_frame`; `a_sine_on_the_rate_input_and_on_the_depth_input_moves_the_position_frame_by_frame`.

<a id="n6"></a>**N6.** The node, not the offset, shall give each control the range it can play, in the control's own unit,
as the argument of `Control::declare`, and the range shall be the dsp crate's where the dsp crate states one: the filter's
cutoff is `MIN_CUTOFF` (20 Hz, the floor of every cutoff control of the filter crate) up to the upper edge of `Svf::cutoff_range`
at the sample rate it is prepared for (0.499 of the rate) and its resonance
`Svf::MIN_Q` up to `Svf::MAX_Q`, the compressor's makeup is `MAX_MAKEUP` either way and its threshold runs from `Db::FLOOR`
up to `MAX_THRESHOLD`; the oscillator's amplitude is at most 1 000 000. The clamp is applied after the offset, except where the
runner takes the input itself (N5): it then bounds the sum by its own domain, which for the state-variable filter's cutoff
reaches down to 1 Hz, under the 20 Hz floor of the cell. A cell
keeps what was written. A cell of a range-checked type (the drives of the circuits, `ClipperDrive`, `TubeDrive` and
`HysteresisDrive`; the settings of the spectral nodes; the flute's jet ratio and jet offset) holds only values in its
range, so nothing outside it can be written, and what a control input adds stops at the ends. A value above the top shall play at the top, not at the last value that worked. A dsp design the
node makes from values in range shall be a clamped constructor (`Svf::lowpass_clamped`, `CompressorCurve::clamped`,
`Dynamics::retarget_clamped`, `EnvelopeFilter::retarget_clamped`, `DiodeClipper::retarget_clamped`, the reverbs' `retarget_clamped`, `Sweep::vibrato_clamped`), so that the node has no error branch to carry and no previous design to keep. Where the dsp's range is the whole of a quantity the control reaches it (the vibrato's swing and rate, from 0, which is a plain delay). A control whose range depends on another control
(the crossover's splits, each above the one before it) shall be moved into its range as well: the filter crossover reads a split at
or below the one before it as 1 percent above it, and splits that would pass the top of the range just under it, and the dsp's
clamped design (`CrossoverDesign::clamped`) does the rest. A cutoff, centre or corner control of the filter crate shares the one
floor, 20 Hz, which narrows the dsp's 1 Hz on purpose; its drive controls take the dsp's range, `MIN_DRIVE` up to `MAX_DRIVE` (the waveshaper's, from 0 to a quarter of the largest `f32`).

*Test* (`tutti-nodes-filter`): `a_cutoff_cell_below_the_lowest_reads_as_20_hz`; `a_cutoff_input_reaches_below_the_cells_floor_down_to_the_dsps_1_hz`; `a_cutoff_above_the_highest_reads_as_the_highest_not_as_the_last_design_that_worked`;
`a_resonance_below_the_lowest_reads_as_the_lowest`; `a_resonance_above_the_highest_reads_as_the_highest`; `a_cell_outside_the_range_is_clamped_where_the_filter_reads_it`;
`a_split_at_or_below_the_one_before_it_reads_as_one_percent_above_it`; `splits_past_the_top_read_just_under_it`; `a_drive_above_the_highest_reads_as_the_highest`; `a_gain_above_the_highest_reads_as_the_highest`;
(`tutti-nodes-control`): `the_result_is_kept_inside_the_range`; `a_cell_outside_the_range_reads_as_the_nearest_end`;
(`tutti-nodes-oscillator`): `an_amplitude_past_the_largest_reads_as_the_largest_and_stays_finite_at_f32`; `an_amplitude_input_cannot_take_the_gain_past_the_largest`;
(`tutti-nodes-dynamics`): `a_makeup_past_the_largest_reads_as_the_largest`; `a_ratio_below_one_reads_as_one_and_cuts_nothing`; `a_cell_outside_the_range_is_clamped_where_the_compressor_reads_it`;
(`tutti-nodes-gain`): `a_cell_below_the_lowest_gain_reads_as_silence_and_one_above_the_highest_reads_as_60_db`; `a_weight_outside_the_range_reads_as_the_nearest_end`; (`tutti-nodes-delay`): `a_time_above_the_longest_reads_as_the_longest`; `a_feedback_input_adds_to_the_cell_and_stops_at_the_largest`; `the_line_is_the_longest_the_node_was_built_with`; `a_rate_above_the_highest_reads_as_the_highest`; `a_rate_outside_its_range_reads_as_the_nearest_end`; `a_swing_above_the_largest_reads_as_the_largest`; `a_swing_of_zero_or_a_rate_of_zero_is_a_plain_delay_at_the_centre`; `a_centre_above_the_largest_reads_as_30_ms`; `a_depth_and_a_feedback_past_their_largest_read_as_the_largest`; `a_range_above_the_ceiling_of_the_rate_is_kept_at_90_percent_of_nyquist`; (`tutti-nodes-distortion`): `a_drive_below_zero_reads_as_zero_and_one_past_the_dsps_largest_reads_as_the_largest`; `a_drive_of_a_thousand_is_not_the_largest`; (`tutti-nodes-modulator`): `a_negative_rate_runs_the_wave_backwards`; `a_depth_moved_beyond_one_reads_as_one`; `a_negative_rate_sweeps_the_opposite_way`; `a_sine_shifted_down_by_1_khz_comes_out_at_exactly_2_khz`.

## 1.2 Idle

<a id="n7"></a>**N7.** A node whose output rings after its input stops shall report idle (`Io::report_idle`) once its
signal input, its key if it has one and every control input have been silent for its tail: `tutti_nodes_idle::RingOut` counts
the silent frames against a `Tail` and says when. With `Tail::None` the first silent block is enough, and with `Tail::Unbounded`
or `Tail::Unknown` the tail never reports: an unknown tail is no evidence of a short one, and a ring that never fades has none. A
node over a runner that answers `is_at_rest` (N35) reports at its exact rest where the tail does not. The tail shall be the dsp type's own answer to the floor `Idle::FLOOR` (120 dB
down, below what an `f32` sample resolves): `Filter::tail` for the filter and `Dynamics::tail` for the compressor, asked
again each silent block (`Idle::set_tail` ignores it once the node has reported), because the tail follows the design the controls aim at (N8 says what follows
a report). A node shall not estimate the tail from a time constant of its own, and shall not run a filter over a ring-out to find it on the
audio thread: the tail it asks is the dsp type's answer at the floor `Idle::FLOOR`, which is read from the poles and residues
(the filter sections; `Crossover::tail` and `Multiband::tail`, which keep the figure of the design they aim at) or is cheap by
construction. Every dsp type that states a tail takes the floor (`Delay::tail`, `ModulatedDelay::tail`, `Phaser::tail`,
`FrequencyShifter::tail`, `Crossover::tail`), and the node asks it for `Idle::FLOOR` and uses the count as it is. A dsp tail is a
bound for every input from the input's peak (an input of one sign included): the frame past which the response sums to under the
floor, so the report never comes before the ring-out of the input that rings longest. It is `Tail::Unknown` where no bound is proven (a string on
a glide; a reverb whose modulation costs more per trip than the decay takes away); `Tail::Unbounded` is a ring that never fades. A `Filter` whose coefficients are moving to a new design states
`Tail::Unknown` until the ramp has arrived, and so do a `Crossover`, a `Multiband`, a `DynamicEq` and an `EnvelopeFilter` whose
coefficients are moving or can still move (N35, N36), so a node over one does not report until they have arrived.

A dynamics runner states `Tail::Unknown` after a call in which an offset moved a control, until a call whose offsets are all
zero or a clear: no figure of the controls bounds what the offsets set. A node asks the tail in a call whose inputs, the
control inputs among them, are silent, after the runner has had that call, so the figure it gets is the controls'.

The silence counted against a figure shall be silence that the figure covers (`RingOut::set_tail`). A silent frame counted while
the tail was `Tail::Unknown`, or unbounded, or under a design with a shorter ring-out than the frames it was counted against
allow, says nothing about the figure that follows: a node that reported on it could clear a state that had not decayed. So the
count starts again when a finite tail follows an unknown or unbounded one, and when a figure is shorter than the one before it
(a design with a shorter ring-out has not been shown to cover what the longer one left). A figure that grows keeps the count: the
frames counted so far are then weighed against a longer tail, which is the safe side. The call at whose end the new figure is
first stated is not counted either, because the state may have moved within it. A node whose state moves with its signal states
`Tail::Unknown`, after `rest`, in a call with sound, so that the count starts from the first figure stated after the sound (the
envelope filter and the dynamic equalizer). A cell that moves more often in the silence than the tail takes to run keeps the
node from reporting; a runner at exact rest (N35) still reports.

*Test* (`tutti-nodes-idle`): `a_tail_of_100_frames_is_rung_out_on_the_second_silent_block_of_64`; `a_tail_is_rung_out_at_exactly_its_length`;
`a_block_with_sound_starts_the_count_again`; `no_tail_is_rung_out_on_the_first_silent_block_and_not_on_a_block_with_sound`;
`an_unbounded_or_unknown_tail_is_never_rung_out`; `a_tail_that_was_unknown_counts_from_the_end_of_the_first_call_that_states_it`;
`a_tail_that_shortens_counts_again_and_one_that_grows_keeps_the_count`; `a_shorter_tail_and_a_tail_after_an_unbounded_one_count_again`;
`a_tail_stated_as_unknown_in_a_call_with_sound_counts_from_the_second_silent_call`; `a_runner_at_rest_reports_in_the_first_call_of_a_tail_that_was_unknown`;
(`tutti-nodes-dynamics`): `a_shorter_design_written_in_a_silence_is_counted_from_the_write`; `the_silence_is_counted_from_the_first_block_that_states_a_tail`;
`a_band_that_comes_to_rest_inside_the_first_silent_block_counts_from_the_block_after_it`; (`tutti-nodes-filter`): `a_feedback_comb_at_a_damping_of_1_reports_idle_after_its_ring_out`; `a_feedback_comb_reports_idle_only_once_its_echoes_are_120_db_down`; (`tutti-nodes-filter`): `the_output_is_the_dsp_filters_until_the_ring_out_is_over_and_exact_zero_after_it`;
`a_cutoff_written_in_the_silence_reports_no_idle_while_the_filter_ramps`;
`a_ring_out_longer_than_the_silence_is_never_reported_as_idle`; `a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count`; `a_filter_never_reports_idle_while_a_control_input_has_sound`; `a_filter_never_reports_idle_while_its_input_has_sound`;
(`tutti-nodes-dynamics`): `the_compressor_is_skipped_once_its_gain_has_eased_back`; `a_gain_that_has_not_eased_back_is_never_reported_idle`;
`a_compressor_never_reports_idle_while_its_key_has_sound`; `a_compressor_never_reports_idle_while_a_control_input_has_sound`; `a_compressor_never_reports_idle_while_its_signal_has_sound`;
`a_driven_compressor_is_skipped_once_its_gain_has_eased_back_and_its_reports_are_honest`;
`a_driven_multiband_is_skipped_once_it_has_rung_out_and_its_reports_are_honest`;
`a_driven_leveller_is_skipped_once_its_window_has_emptied_and_its_reports_are_honest`;
`a_driven_shaper_is_skipped_once_its_envelopes_have_fallen_and_its_reports_are_honest`;
`a_driven_gate_is_skipped_and_gives_the_bits_of_one_that_runs_the_silence`;
`a_driven_limiter_is_skipped_and_gives_the_sound_of_one_that_runs_the_silence`;
`a_driven_brickwall_is_skipped_and_gives_the_bits_of_one_that_runs_the_silence`;
(`tutti-nodes-gain`): `a_gain_reports_idle_after_the_first_silent_block_and_is_skipped_from_the_next`; `a_gain_never_reports_idle_while_its_input_has_sound`; `a_gain_never_reports_idle_while_its_control_input_has_sound`;
`a_mix_reports_idle_once_every_input_is_silent_and_never_while_one_has_sound`; `a_crossfade_reports_idle_once_both_signals_are_silent_and_never_while_either_has_sound`; (`tutti-nodes-delay`): `the_output_is_the_echo_train_until_the_ring_out_is_over_and_exact_zero_after_it`; `a_ring_out_longer_than_the_silence_is_never_reported_as_idle`; `a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count`; `a_delay_never_reports_idle_while_a_control_input_has_sound`; `a_delay_never_reports_idle_while_its_input_has_sound`; `a_swept_delay_reports_idle_when_the_dsps_tail_to_the_floor_has_run`; `a_phaser_reports_idle_when_the_dsps_tail_to_the_floor_has_run`; `a_flanger_at_a_feedback_of_0_95_reports_idle_at_its_lines_rest_before_its_tail`; (`tutti-nodes-modulator`): `a_frequency_shifter_reports_idle_when_the_dsps_tail_to_the_floor_has_run`.

<a id="n8"></a>**N8.** Honouring a node's idle reports and dropping them shall give the same bits. A node that reports idle
shall therefore clear its recursive state in the call that reports, so that a skipped call and a call on silence both give
exact `+0.0` (`tutti_nodes_idle::Idle`: `rest` takes the clearing as an argument, so a report never leaves a state behind).
A node whose output rests at another value names it instead (N113). Where the state a node
clears is within the idle floor of its rest and not at it, as a limiter's recovering gain is, its sound and that of one
called through the silence differ by less than that floor. The contract checks the honesty with the rig's
`honour_idle` on and off. A source reports idle only where N45 says.

<a id="n113"></a>**N113.** A node whose output stands at a value other than 0 while its inputs are silent and no event arrives may
report idle: it shall name that value for each such channel with `Io::rest_audio`, bit for bit what every later call would
write, and shall be woken by whatever can move the value: a control cell wakes its node by itself, and a length or a
publication does through `Processor::wakes`. These
rest so: an `Automation` and a synced `Lfo` under a stopped transport; a free `Lfo` at a rate of 0; a `Slew` and an
`EnvelopeFollower` whose state one frame of silence leaves unchanged; the CV nodes of `tutti-nodes-cv` (M9); and an
instrument's effect settings (M70).

*Test* (`tutti-nodes-modulation`): `a_stopped_node_at_a_level_is_skipped_at_it`;
`a_synced_lfo_under_a_stopped_transport_is_skipped_at_its_place`; `an_lfo_at_a_rate_of_zero_is_skipped_where_its_wave_stands`;
`a_rate_written_while_an_lfo_is_skipped_moves_it_on_from_where_it_stood`;
`a_follower_that_a_step_no_longer_moves_is_skipped_at_its_level`;
`a_release_written_while_the_follower_rests_at_a_level_wakes_it`; (`tutti-nodes-filter`):
`a_slew_that_a_step_no_longer_moves_is_skipped_at_its_level`; `a_fall_written_while_the_slew_rests_at_a_level_wakes_it`;
(`tutti-nodes-contract`): `a_gate_holding_for_a_hundred_blocks_is_that_of_a_node_called_on_every_block`.

**Events.** An event at an event input shall act from its frame on and never before it, the same whether the node was skipped
or called up to its block: the renderer calls a node in any block that holds an event, and gives the events at their offsets
within the block. A node with an event input shall pass the checks with events in the stream, and shall not report idle while
what an event started is still to be heard.

*Test* (`tutti-nodes-contract`): `event_while_skipped_is_heard`; `an_honest_gate_passes_every_check_at_f32`;
`an_honest_gate_passes_every_check_at_f64`; `an_honest_gate_agrees_across_the_widths`;
`an_honest_gate_sleeps_between_its_notes_and_is_woken_by_the_next`; `an_honest_gate_passes_the_skipped_writes`;
`a_gate_that_opens_before_the_frame_of_its_note_is_caught_at_the_wake`;
`a_gate_that_ignores_the_frame_of_its_note_is_caught_by_the_cut`; `a_gate_that_drops_the_note_that_woke_it_is_caught`;
`a_note_that_is_not_heard_is_refused`; `a_gate_that_stays_idle_after_a_note_on_is_caught`;
`a_gate_that_stops_writing_at_an_event_is_caught`; `a_gate_that_counts_the_frames_it_was_called_for_is_caught`;
`a_gate_that_does_not_wake_for_its_level_is_caught`; `a_case_whose_events_miss_the_cut_check_is_refused`;
`a_case_whose_events_miss_the_written_samples_check_is_refused`;
`a_case_whose_events_miss_the_first_call_check_is_refused`; `a_case_whose_events_miss_the_idle_script_is_refused`;
`events_for_a_port_the_node_has_not_are_refused`.

<a id="n86"></a>**N86.** A node with an event output shall give the same events, the same packets at the same frames,
however the renderer cuts the stream, whether it was skipped or called up to the block, at `f32` and at `f64` where the
node is made at both, and from the first call of a node added mid-stream as from one called since frame 0. It shall give no
more events in any window of the largest block than the rate it declares for the output, and `process` shall not allocate
to give one (N11). The renderer's own check of an idle report in a debug build reads audio outputs alone, so an event
given after a report is for the node's tests to find.

*Test* (`tutti-nodes-contract`): `output_does_not_depend_on_the_cut`; `idle_is_honest`; `events_stay_within_the_declared_rate`;
`f32_agrees_with_f64`; `process_does_not_allocate`; `an_honest_echo_passes_every_check_of_its_events`;
`an_event_timed_by_the_block_is_caught_by_the_cut`; `an_event_given_before_its_cause_is_caught_at_the_wake`;
`an_event_dropped_by_a_skip_is_caught`; `an_event_after_an_idle_report_is_caught_though_no_call_is_skipped`;
`an_event_dropped_in_the_call_that_wakes_is_caught`; `a_write_that_reaches_no_event_of_a_woken_node_is_caught`;
`a_cell_whose_value_a_woken_node_keeps_old_is_caught`; `more_events_than_the_declared_factor_are_caught`;
`an_event_refused_past_a_fixed_rate_is_caught`; `events_that_differ_across_the_widths_are_caught`;
`events_that_depend_on_when_the_node_was_added_are_caught`; `an_event_that_depends_on_the_silence_flag_is_caught`;
`an_event_output_that_gives_nothing_is_refused`; `a_figure_of_samples_is_refused_for_a_node_with_an_event_output`;
`a_node_that_gives_events_without_allocating_passes`; `a_node_that_allocates_for_an_event_it_gives_aborts_the_check`;
(`tutti-nodes-inlet`): `the_event_inlet_passes_the_checks_at_f32`; `the_event_inlet_passes_the_checks_at_f64`;
`the_event_inlet_gives_the_same_events_at_both_widths`.

A node that has reported idle shall stay idle through the silent calls that follow, unless a value it applied in one of them
leaves silence something to do. A tail asked again after a cell moved could be longer than the silence counted so far, and a
node that then rang again in the call that is not skipped would differ from the skipped one. `Idle` holds the rule for every
node: `set_tail` does nothing while the last call reported, and a call with sound ends that.

**Waking.** The renderer asks a node it is about to skip whether it wakes (`Processor::wakes`), and calls it in that block if it
does. A node shall be woken by a write to any of its cells, and shall not list them: it builds its declaration on
`tutti_nodes_control::Ports`, which every `Control` and `Setting` is made on, and finishes it with `Ports::finish`, which
compares each of those cells with the value the processor last read of it. A node shall read every cell, in every state it
can report idle in, or a write to the cell it does not read wakes it for ever.

A woken node shall give, from the write's block on, the bits of a node called all along. So in each call it shall, in this
order: move its state on by the frames it was not called for, on the values it had (`Idle::start_block`, the dsp's `advance`);
then read its cells, at the points of its grid. It takes the cells' values at once only in a first call past frame 0
(`Idle::is_first_call`), and there before the move, so an oscillator runs the frames before the node was added on them. Where the new values leave something for silence to do that `advance` does not cover (a gain that now rests
elsewhere, a ramp with no closed form), it shall say `Idle::end_report`, and `rest_runner` asks the runner again whether it is at rest,
with no clear. While a ramp is going that a clear would take to its aim at once, or that nothing moves over skipped frames, it
shall neither clear nor report (`Idle::set_ramping`). A node that aims its runner with what a control input adds on the grid (the
phaser) shall not report either while that aim is not the cells': skipped frames would run at it.

Every node with cells and an idle path is checked in the `skip_write` module of its test binary. A node with no cells (the
decorrelator, the early reflections, the decoder, the fold, the mid/side matrix, the polarity node) has nothing to write, and a node that never reports idle (the hysteresis stage, the meters, the taps and the other ends
of a ring, N49) is never skipped.

*Test* (`tutti-nodes-contract`): `write_while_skipped_is_heard`; `write_while_skipped_gives`;
`a_write_that_is_not_heard_is_refused`;
`a_write_that_does_not_give_the_stated_figure_is_caught`; `every_cell_wakes`;
`a_node_that_wakes_for_its_cell_passes_the_waking_checks`; `a_node_that_does_not_wake_for_a_write_is_caught`;
`a_node_that_takes_the_write_it_woke_for_a_call_late_is_caught`; `a_write_to_a_node_that_was_not_asleep_is_refused`;
`a_cell_that_does_not_wake_is_caught_by_name`; `a_node_that_keeps_waking_for_a_value_it_read_is_caught`;
`a_cell_with_no_write_is_refused`;
(`tutti-nodes-control`): `a_write_to_a_control_or_a_setting_wakes_until_the_cell_is_read`;
`a_processor_that_wakes_of_its_own_still_does_on_ports_with_no_write`;
(`tutti-nodes-idle`): `a_call_is_the_first_until_skipped_has_counted_it`;
`a_report_that_a_value_moved_ends_is_made_again_by_the_runners_word_and_never_clears`;
`a_call_with_sound_after_a_value_moved_counts_the_tail_again`; `moved_says_nothing_where_no_report_stands`;
`a_ramp_awaited_keeps_the_call_from_clearing_and_the_frames_still_count`; `a_ramp_awaited_after_a_value_moved_keeps_the_report_back`;
(`tutti-nodes-dynamics`): `every_cell_of_the_compressor_wakes_it`; `every_cell_of_the_upward_compressor_wakes_it`;
`every_cell_of_the_upward_expander_wakes_it`; `every_cell_of_the_gate_wakes_it`; `every_cell_of_the_expander_wakes_it`;
`every_cell_of_the_limiter_wakes_it`; `every_cell_of_the_brickwall_wakes_it`; `every_cell_of_the_leveller_wakes_it`;
`every_cell_of_the_transient_shaper_wakes_it`; `every_cell_of_the_dynamic_eq_wakes_it`;
`every_cell_of_an_upward_dynamic_eq_wakes_it`; `every_cell_of_the_envelope_filter_wakes_it`;
`every_cell_of_the_multiband_wakes_it`;
`a_band_makeup_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped`;
`a_bypass_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped`;
`a_solo_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped`;
`a_split_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped`; `a_makeup_written_as_the_tail_runs_out_ramps_to_its_aim_before_the_compressor_is_skipped`;
`a_range_written_as_the_tail_runs_out_is_ramped_before_the_gate_is_skipped`;
`an_attack_written_as_the_tail_runs_out_is_ramped_before_the_shaper_is_skipped`;
`an_expander_makeup_written_as_the_tail_runs_out_is_ramped_before_it_is_skipped`;
(`tutti-nodes-distortion`): `a_waveshaper_drive_written_while_skipped_is_heard_from_the_first_call_after_it`;
`a_crusher_hold_written_while_skipped_counts_the_skip_at_the_old_hold`; `every_cell_of_the_crusher_wakes_it`;
`every_cell_of_the_diode_clipper_wakes_it`; `every_cell_of_the_tube_stage_wakes_it`; `every_cell_of_the_waveshaper_wakes_it`;
`a_distortion_node_first_called_late_takes_its_cells_at_once`; (`tutti-nodes-filter`): `every_cell_of_the_svf_wakes_it`;
`every_cell_of_the_feedforward_comb_wakes_it`; `every_cell_of_the_feedback_comb_wakes_it`; `every_cell_of_the_cut_filter_wakes_it`;
`every_cell_of_the_dc_blocker_wakes_it`; `every_cell_of_the_diode_ladder_wakes_it`; `every_cell_of_the_ladder_wakes_it`;
`every_cell_of_the_sallen_key_filter_wakes_it`; `every_cell_of_the_bell_wakes_it`; `every_cell_of_the_eq_band_wakes_it`;
`every_cell_of_the_tilt_wakes_it`; `every_cell_of_the_graphic_bank_wakes_it`; `every_cell_of_the_crossover_wakes_it`;
`a_filter_first_called_late_takes_its_cells_at_once`; `a_filter_node_first_called_late_takes_its_cells_at_once`;
`a_crossover_first_called_late_takes_its_splits_at_once`;
(`tutti-nodes-modulator`): `a_carrier_frequency_written_while_skipped_applies_from_the_writes_block`;
`a_shift_written_while_skipped_applies_from_the_writes_block`; `every_cell_of_the_tremolo_wakes_it`;
`every_cell_of_the_auto_pan_wakes_it`; `every_cell_of_the_ring_modulator_wakes_it`; `every_cell_of_the_frequency_shifter_wakes_it`;
`a_tremolo_added_mid_stream_takes_the_cells_written_before_its_first_call`;
`an_auto_pan_added_mid_stream_takes_the_cells_written_before_its_first_call`;
`a_ring_modulator_added_mid_stream_takes_the_frequency_written_before_its_first_call`;
`a_shifter_added_mid_stream_takes_the_shift_written_before_its_first_call`; (`tutti-nodes-delay`):
`every_cell_of_the_feedback_delay_wakes_it`; `every_cell_of_the_swept_delay_wakes_it`; `every_cell_of_the_vibrato_wakes_it`;
`every_cell_of_the_phaser_wakes_it`; `a_delay_added_mid_stream_takes_the_cells_written_before_its_first_call`;
`a_swept_delay_added_mid_stream_takes_the_cells_written_before_its_first_call`;
`a_vibrato_added_mid_stream_takes_the_cells_written_before_its_first_call`;
`a_phaser_added_mid_stream_takes_the_cells_written_before_its_first_call`;
`a_phaser_whose_rate_input_falls_silent_between_grid_points_is_skipped_at_the_cells_rate`.

A runner that is cleared once and moved on by the frames skipped (`advance`), or that says itself when one more frame of silence changes no
state (`is_at_rest`), takes `Idle::rest_runner`: the call that first reports clears the runner when the tail has run, or leaves it when the runner is at rest,
and the silent calls after it report again and clear nothing, so a node called through the silence and a skipped one that the first call after the skip
moved on by `Idle::start_block` are the same runner, bit for bit. The runner is not asked again while the report stands.

A node whose tail is not finite (a frozen reverb holds its sound for ever) shall not count the silence it is given towards
a tail it may have later, so that a thaw is not reported idle at once over the sound it holds.

A report shall come after the ring-out: every frame of the calls after one that reports idle, while every input is silent,
shall be within the idle floor, of the loudest output so far (20 dB over `Idle::FLOOR`, for a tail that follows a control
moving during the ring-out), of what the node rests at: 0, or the value it names (N113). Honouring and dropping a report give the same bits for a node that reports too early
as well, because the node clears its state in the call that reports; the floor is what catches it.

*Test* (`tutti-nodes-contract`): `idle_is_honest`; `an_idle_report_over_a_kept_state_is_caught`;
`a_report_before_the_ring_out_is_caught_though_both_passes_clear_at_the_same_call`;
`a_node_that_reports_idle_once_its_ring_is_under_the_floor_is_honest_and_is_skipped`;
(`tutti-nodes-idle`): `a_runner_at_rest_reports_without_clearing_and_a_runner_not_at_rest_does_not`; `a_block_with_sound_reports_nothing_even_for_a_runner_at_rest`;
`a_report_at_rest_is_not_taken_back_by_a_runner_that_moved_after_it`; `a_ring_out_clears_the_runner_once_and_the_silent_calls_after_it_clear_nothing`;
`the_frames_skipped_after_a_report_that_cleared_once_are_the_gap_between_calls`; `the_state_is_cleared_in_the_call_that_reports_and_in_no_other`; `the_call_after_a_report_is_the_only_one_that_resumes`; `a_tail_that_grows_after_a_report_does_not_take_it_back`; `a_block_with_sound_ends_the_latch_and_the_next_tail_applies`; `a_tail_set_before_any_report_applies_at_once`;
`a_report_that_goes_on_resumes_after_each_call`; (`tutti-nodes-dynamics`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them`; `a_bypass_and_a_solo_written_while_the_multiband_is_skipped_are_heard_from_the_first_call_after_it`;
(`tutti-nodes-reverb`): `a_freeze_written_while_the_freeverb_is_skipped_is_heard_from_the_first_call_after_it`; `a_freeze_written_while_the_fdn_is_skipped_is_heard_from_the_first_call_after_it`; `a_freeze_written_while_the_plate_is_skipped_is_heard_from_the_first_call_after_it`; `silence_counted_while_frozen_does_not_cut_the_ring_after_a_thaw`;
(`tutti-nodes-filter`): `a_response_written_while_the_filter_is_skipped_is_heard_from_the_first_call_after_it`; `a_makeup_written_while_the_compressor_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
(`tutti-nodes-filter`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_response`; `the_idle_reports_are_honest_for_every_family`;
`the_idle_reports_are_honest_for_every_layout`; `the_idle_reports_are_honest_for_every_bank`; `the_idle_reports_are_honest_for_every_tap`;
(`tutti-nodes-oscillator`): `a_write_to_the_amplitude_cell_is_heard_after_the_oscillator_has_been_silent`;
`a_sounding_oscillator_is_never_skipped_whatever_its_control_inputs_do`;
(`tutti-nodes-gain`): `a_gain_written_while_the_node_is_skipped_wakes_it_and_is_reached_over_silence`; `a_weight_written_while_the_node_is_skipped_wakes_it_and_is_reached_over_silence`;
`a_position_written_while_the_node_is_skipped_wakes_it_and_is_reached_over_silence`; `a_level_written_while_the_node_is_skipped_starts_its_fade_in_the_writes_block`; `every_cell_of_the_gain_wakes_it`; `every_cell_of_the_fade_wakes_it`; `every_cell_of_the_crossfade_wakes_it`; `every_cell_of_the_mix_wakes_it`; `a_gain_node_first_called_late_takes_its_cells_at_once`; (`tutti-nodes-delay`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them`; `a_time_written_while_the_delay_is_skipped_is_heard_in_full_from_the_first_call_after_it`.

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
`a_node_that_reads_its_events_without_allocating_passes`; `a_node_that_allocates_for_an_event_aborts_the_check`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f64`; (`tutti-nodes-gain`): `the_crossfade_passes_the_checks_at_f32_mono`; (`tutti-nodes-delay`): `the_delay_passes_the_checks_at_f32_mono`; `the_swept_delay_passes_the_checks_at_f32_mono`; `the_vibrato_passes_the_checks_at_f32_mono`; `the_phaser_passes_the_checks_at_f32_mono`; (`tutti-nodes-modulator`): `the_tremolo_passes_the_checks_at_f32_mono`; `the_auto_pan_passes_the_checks_at_f32`; `the_ring_modulator_passes_the_checks_at_f32_mono`; `the_frequency_shifter_passes_the_checks_at_f32_mono`.

<a id="n110"></a>**N110.** A node shall build every reader of an `arc_lend` cell (a published transport, a published setting, a
response, a noise profile) in `Node::prepare`, through `Published::new` of `tutti-nodes-control`, or through
`PrepareContext::reader` where it needs a bare reader. Each names the reader's cell to the graph, so that `Graph::reclaim` of
`tutti-graph` frees the old values of each (R17 of the graph's reference). A reader built with `Publisher::reader` names no
cell: `docs/check-readers.sh` refuses the call in the source of every crate.

*Test* (`tutti-nodes-control`): `a_published_value_names_its_cell`; (`tutti-nodes-convolution`):
`reclaim_frees_the_response_a_block_still_borrowed_when_it_was_dropped`.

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
(`tutti-nodes-dynamics`): `the_declared_latency_is_the_lookahead_and_the_signal_arrives_that_late`; `a_true_peak_limiter_declares_the_detector_delay_on_top_of_the_lookahead`.

<a id="n13"></a>**N13.** A node shall be a `Node<F>` for every graph float `F`, and its `f32` and `f64` outputs shall agree
to a few units in the last place of an `f32`: 1e-6 for the filter and the oscillator at the amplitudes the tests use, and the
bound each node states for the contract's `f32_agrees_with_f64` over a stream whose cells move.

*Test* (`tutti-nodes-contract`): `an_honest_pass_through_differs_across_the_widths_by_the_rounding_of_its_input`; `a_node_whose_f32_output_strays_from_its_f64_output_is_caught`;
(`tutti-nodes-filter`): `f32_and_f64_agree_to_the_bound_for_every_response`; `the_two_widths_play_the_same_stream_for_every_response`;
(`tutti-nodes-oscillator`): `f32_and_f64_agree_to_a_few_units_in_the_last_place`; `the_two_widths_play_the_same_sine_and_triangle`;
(`tutti-nodes-dynamics`): `the_two_widths_play_the_same_stream`;
(`tutti-nodes-gain`): `the_two_widths_play_the_same_mix`; `the_two_widths_play_the_same_crossfade`; `the_two_widths_play_the_same_fade`; (`tutti-nodes-delay`): `the_two_widths_play_the_same_stream`; `the_two_widths_play_the_same_swept_stream`; `the_two_widths_play_the_same_vibrato_stream`; `the_two_widths_play_the_same_phaser_stream`; (`tutti-nodes-modulator`): `the_two_widths_play_the_same_tremolo_stream`; `the_two_widths_play_the_same_auto_pan_stream`; `the_two_widths_play_the_same_ring_modulator_stream`; `the_two_widths_play_the_same_frequency_shifter_stream`.

<a id="n111"></a>**N111.** Every node type under `crates/` shall have an entry in the table of nodes of
`tutti-nodes-contract` (`tests/table/table.rs`), or of its own crate where the crate runs the entry itself (the plugin
node's, whose plugins are made on the main thread), which builds it at settings typical of it and states its processing
latency in frames at 48 kHz, 0 included, as a figure with where it comes from. A musical delay (an echo, a reflection,
the travel time of a distance) is not latency. An entry's path says whether an impulse is read through the node: where it
is, the first response, or for a linear-phase or transform response its centre to within half a frame, is that many frames
after the impulse; where it is not, the entry gives the reason. Each entry also runs, at f32 and at f64, the checks of
every sample written, of the cut, of the two widths and of no allocation, where the node has what they read; an entry
that leaves one out states why. The entry of a node with an event output says what it releases (M74): the check runs the
node in a graph whose wire and node are then removed, or gives the reason it asks for no final call. An entry compares the two widths over a stated horizon where they part for good after it,
and on samples away from the steps where the node is a staircase. The entry of a sink, a node with no output, names what
reads it and runs the checks of its readings: the same at every cut and with or without the idle reports, the same at both
widths, and finite after a block of non-finite input. `docs/check-nodes.sh` refuses a node type with no entry.

*Test* (`tutti-nodes-contract`): `convolution`; `delays`; `distortion`; `dynamics`; `filters`; `gains`; `modulators`; `reverbs`; `spatial`;
`spectral`; `modulation`; `oscillators`; `resonators`; `synthesis`; `inlets_and_the_feedback_return`;
`taps_and_the_feedback_send`; `level_and_stereo_meters`; `loudness_meters`; `midi_to_cv`;
`instruments`; `midi_effects`; `a_sink_read_by_the_call_is_given_the_frames_of_each_call`;
`noise_between_the_steps_is_exact_at_both_widths`; `widths_that_stray_within_a_horizon_are_caught`;
`a_centre_read_on_one_output_passes_beside_an_output_that_holds_nothing`;
`a_late_response_on_the_output_read_is_caught`; `a_centre_read_on_an_output_the_node_lacks_is_refused`.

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
whatever the renderer's cut, and a node's output is the same bits at every block length. A node first called past frame 0 is
the one exception: it takes the cells' values at once in that call. A node woken from a skip (N8) reads at the points of its grid
and nowhere else, as one called all along does. A control input whose runner takes it per frame (N5) has no
grid and is cut-independent by construction. A cell written at a stated frame (`Instance::with_tweak_at`) lands at that frame at every
block length, and the output is still the same bits.

*Test* (`tutti-nodes-contract`): `a_tweak_at_a_frame_lands_at_that_frame_whatever_the_blocks_are`;
`a_node_whose_cell_is_written_at_a_frame_passes_the_check_of_the_cut`;
(`tutti-nodes-control`): `the_points_are_the_multiples_of_the_step_however_the_stream_is_cut`; `the_cells_tile_the_block`;
(`tutti-nodes-contract`): `an_output_that_depends_on_where_the_stream_is_cut_is_caught`;
(`tutti-nodes-filter`): `a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at`;
(`tutti-nodes-dynamics`): `a_modulated_compressor_is_the_same_bits_whatever_the_blocks_are_cut_at`;
`a_driven_upward_node_is_the_same_bits_whatever_the_blocks_are_cut_at`; `a_driven_multiband_is_the_same_bits_whatever_the_blocks_are_cut_at`;
`a_driven_gate_is_the_same_bits_whatever_the_blocks_are_cut_at`; `a_driven_limiter_is_the_same_bits_whatever_the_blocks_are_cut_at`;
`a_driven_brickwall_is_the_same_bits_whatever_the_blocks_are_cut_at`; `a_driven_leveller_is_the_same_bits_whatever_the_blocks_are_cut_at`;
`a_driven_shaper_is_the_same_bits_whatever_the_blocks_are_cut_at`; (`tutti-nodes-gain`): `the_crossfade_passes_the_checks_at_f64_mono`;
and the contract's `output_does_not_depend_on_the_cut` over every node: `every_response_passes_the_checks_at_f64_mono`, `every_wave_passes_the_checks_at_f64`, `the_compressor_passes_the_checks_with_a_side_chain`; (`tutti-nodes-delay`): `a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at`; `the_swept_delay_passes_the_checks_at_f64_mono`; `the_vibrato_passes_the_checks_at_f64_mono`; `the_phaser_passes_the_checks_at_f64_mono`; (`tutti-nodes-modulator`): `a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at`; `the_tremolo_passes_the_checks_at_f64_mono`; `the_auto_pan_passes_the_checks_at_f64`; `the_ring_modulator_passes_the_checks_at_f64_mono`; `the_frequency_shifter_passes_the_checks_at_f64_mono`.

<a id="n16"></a>**N16.** A node shall make its design again only when a value it is made from moved: `tutti_nodes_control::DesignedValues`
holds the values the design was last made for and answers `update` for a stretch's values, bit for bit. A control input that is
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

<a id="n94"></a>**N94.** A slew node shall move each channel of its signal toward the input by a one-pole step a frame, with the time
constant of its rise where the input is above the output and of its fall otherwise, over the dsp's `Follower`: after a time
constant the output has covered `1 - 1/e` of the way, and a time of zero follows at once. Both times are cells, each moved in
octaves by a mono control input and read on the grid. It has no latency. It reports idle once its inputs are silent and every
channel is exactly 0.

*Test* (`tutti-nodes-filter`): `the_output_rises_at_the_rise_time_and_falls_at_the_fall_time`;
`a_time_of_zero_follows_the_signal_at_once`; `a_control_input_of_one_octave_doubles_its_own_time`;
`each_channel_is_smoothed_on_its_own`; `a_slew_reports_idle_once_its_output_is_exactly_zero_and_skipping_changes_no_bit`;
`a_slew_whose_output_has_not_reached_zero_is_never_skipped`; `a_rise_written_while_the_slew_is_skipped_is_heard`;
`a_slew_first_called_late_takes_its_cells_at_once`; `the_slew_passes_the_checks_at_both_widths_mono_and_stereo`;
`the_slews_two_widths_agree_to_a_few_units_in_the_last_place`.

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
dsp's `DELAY_SLEW`, an eighth of a frame of delay per frame, because a delay that moves bends the pitch it reads. The node
shall aim the delay at its two cells on the grid and give it the two control inputs as `DelaySignals` (`Control::modulation`):
each frame of an input is added to the ramped value of that frame and is never ramped itself, so a time input at audio rate
moves the read at audio rate and a jump in it is a jump of the delay, while a jump of the cell under it still ramps. The dsp
clamps the sum into the line and into the stable range of the feedback, a frame that is not finite adds nothing, and an input of
zeros is the cells alone, bit for bit.

*Test* (`tutti-nodes-delay`): `an_impulse_appears_at_exactly_the_delay_in_frames`; `echo_k_has_amplitude_feedback_to_the_k`; `each_channel_is_its_own_line`;
`a_time_written_to_the_cell_glides_at_an_eighth_of_a_frame_per_frame`; `a_cell_written_under_a_wired_time_input_still_glides`;
`a_time_input_moves_the_read_at_the_frame_it_moves`; `a_sine_on_the_time_input_moves_the_read_frame_by_frame`;
`a_time_input_adds_seconds_to_the_cell`; `control_inputs_of_zeros_and_of_nan_leave_the_echo_train_of_the_cells_to_the_bit`;
`a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at`; `honouring_the_idle_reports_gives_the_same_bits_with_audio_rate_control_inputs`.

<a id="n23"></a>**N23.** The feedback delay's tail shall be the dsp delay's to `Idle::FLOOR` (`Delay::tail`), which follows the time and the
feedback the delay is aimed at and is never shorter than the ring-out to that floor, so the node reports idle only once the echoes
are 120 dB down (or the lines are exactly at rest, `Delay::is_at_rest`, whichever comes first, N35) and a ring-out longer than the silence counted so far is never reported as idle.
The figure is that of the cells: what a control input added while the signal sounded is not part of it.

*Test* (`tutti-nodes-delay`): `the_output_is_the_echo_train_until_the_ring_out_is_over_and_exact_zero_after_it`;
`a_ring_out_longer_than_the_silence_is_never_reported_as_idle`.

<a id="n102"></a>**N102.** A feedback delay made `synced` shall be as long as its note (`NoteTimes`, one for every channel or one each) at
the tempo of the published transport at the frame it comes out at (`Io::output_frame`), read on the grid, playing or stopped. A
new tempo, from a publication or from the tempo map along the song, shall move the time as a written time does (N22), at
`DELAY_SLEW`; a node's first call takes the tempo at once. The node has no time control input. A publication shall wake it, and
under a tempo map that changes it shall not be skipped while the transport plays. A delay in seconds is unchanged.

*Test* (`tutti-nodes-delay`): `a_synced_delay_is_its_note_at_the_tempo_and_glides_to_a_new_one`;
`a_synced_delay_follows_a_tempo_change_along_the_song_at_its_output_frame`; `a_stopped_transport_gives_the_tempo_where_it_stands`;
`a_publication_between_prepare_and_the_first_call_is_taken_at_once`;
`a_time_cell_written_before_the_first_call_still_glides_from_the_built_time`; `each_channel_of_a_synced_delay_has_its_note`;
`a_publication_wakes_a_silent_synced_delay`; `a_moving_tempo_map_published_to_a_silent_synced_delay_keeps_it_called`;
`a_tempo_that_changes_along_the_song_reaches_a_silent_synced_delay`; `a_synced_delay_reports_idle_once_it_has_rung_out`;
`a_synced_delay_passes_the_checks`.

<a id="n24"></a>**N24.** A swept delay shall read at the delay `centre + depth * sin(2 pi (rate n / fs + c * spread))` frames on
channel `c` at frame `n` of the graph's outputs, with the oscillator at phase 0 at frame 0 (wherever the node was added, N35), so that an impulse that enters at
`m - d(m)` leaves at frame `m`. The vibrato's depth shall be the one that gives its swing, `(2^(swing / 1200) - 1) / (2 pi rate)`
seconds. A swept delay reads between frames with a cubic Hermite spline. A control input of a swept delay or a vibrato is added to
its control's ramped value at every frame and is never ramped itself, so a written cell still moves at the dsp's `DELAY_SLEW`
under a wired input; the oscillator's phase at a frame is the sum of the steps of the frames before it, and a vibrato's depth at a
frame is the one its swing and rate of that frame give.

*Test* (`tutti-nodes-delay`): `a_swept_delay_reads_at_the_centre_plus_the_depth_times_the_sine_of_the_frame`;
`the_second_channel_of_a_quarter_cycle_spread_is_a_quarter_cycle_ahead`; `echo_k_of_a_swept_delay_has_amplitude_feedback_to_the_k`;
`a_delay_between_two_frames_is_read_with_a_cubic_hermite_spline`;
`a_vibrato_reads_at_the_centre_plus_the_depth_of_its_swing_times_the_sine_of_the_frame`;
`a_cell_written_under_a_wired_input_still_glides`; `a_swing_written_under_a_wired_input_still_glides`;
`audio_rate_inputs_give_the_same_bits_in_blocks_of_1_17_64_and_512_frames`;
`audio_rate_vibrato_inputs_give_the_same_bits_in_blocks_of_1_17_64_and_512_frames`;
`a_swept_delay_skipped_between_audio_rate_inputs_gives_the_bits_of_one_that_runs_the_silence`;
`a_vibrato_skipped_between_audio_rate_inputs_gives_the_bits_of_one_that_runs_the_silence`.

<a id="n25"></a>**N25.** A node whose dsp runner has an oscillator that runs with the frames shall report idle by the same rule as any
other node (N7) and shall move the oscillator on, in the first call after a skip, by the frames that were skipped: the distance
from the end of the call that reported to the `output_frame` of the call (`Idle::start_block`), through the dsp's `advance`. A node a
write wakes (N8), as every such node is, does so before it reads its cells, so a rate (or a shift, or a frequency) written while
it was skipped applies from the write's block, on the phase the old value left. A node whose product with
silence is a negative zero (the ring modulator's carrier is negative half the time) writes exact zeros for a silent signal, because
a skipped call writes `+0.0`. A swept delay, a vibrato and a phaser move the oscillator on by `advance(skipped)` whether the report came from the tail (the line
cleared) or from the exact rest (nothing cleared).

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
`every_channel_has_the_same_gain`; `a_depth_written_to_the_cell_reaches_its_value_in_one_grid_step`;
`a_depth_written_under_a_wired_depth_input_still_ramps`; `a_sine_on_the_depth_input_moves_the_gain_frame_by_frame`;
`a_sine_on_the_rate_input_moves_the_wave_frame_by_frame`.

<a id="n28"></a>**N28.** An auto-pan shall scale the left channel by `cos(pi/4 (1 + p))` and the right by `sin(pi/4 (1 + p))` at the position
`p = d u` for the depth `d` and the wave `u` in `-1..=1` at that frame (the MIDI Default Pan Formula). The squares of the two gains shall
sum to 1 at every frame, so that a source in both channels keeps its power across the sweep; each side shall be `sqrt(1/2)`
(-3 dB) at the centre, and a depth of 1 shall be hard right at the crest of the wave and hard left at its trough.

*Test* (`tutti-nodes-modulator`): `a_pan_at_the_centre_scales_each_side_by_the_square_root_of_a_half`;
`a_full_depth_pan_is_hard_right_at_the_crest_and_hard_left_at_the_trough`;
`a_half_depth_pan_reaches_three_eighths_of_a_quarter_turn_either_side`; `a_negative_depth_sweeps_the_opposite_way`;
`the_power_of_a_source_in_both_channels_is_one_at_every_frame`;
`a_sine_on_the_rate_input_and_on_the_depth_input_moves_the_position_frame_by_frame`.

<a id="n104"></a>**N104.** A tremolo, an auto-pan, a swept delay, a vibrato or a phaser made `synced` shall read the published transport at the
frame each sample comes out at and have its wave, at that frame, at the phase of the song position on the transport's grid of its
length in beats, as N103 states it for an LFO, so that a cycle starts, at phase 0, on the frame of each line. While it follows the
song, from the first call on and from a stop into play, it shall put the wave at that phase at every frame with the dsp's `follow`,
and rest on a stopped position's. Where the position is more than two frames' motion from where the wave, run on at the song's speed,
would be (a seek, a loop wrap, a meter change that moves the grid, a length or a transport written), it shall put the wave there with
the dsp's `locate`, which glides: the output does not step. The glide is 10 ms long, 50 ms on a phaser, and on a swept delay or
a vibrato as much longer as keeps the delay moving, on top of the sweep, at no more than the dsp's `DELAY_SLEW`; the output is
that of the new position, exactly, once it has run. A channel a spread puts ahead stays that far ahead. It shall have no rate control
input and no rate cell, and its constructor shall take no rate: the length of a cycle is the only rate of a synced node, and a
rate that was taken and not read would say otherwise (`SweptDelay::synced` takes a `SyncedSweep`). Its length shall be read on the grid, and a write to it shall wake a skipped node (N8). A synced vibrato's depth shall be the one
that gives its swing (N24) at the rate `tempo / (60 * length)` hertz of the tempo in force, playing or stopped, taken on the grid;
A publication, and a change queued in the block, shall wake a synced node when it is skipped, and under a tempo map or a meter that changes, or a loop, it shall
not be skipped while the transport plays (N102). Each free node is unchanged.

*Test* (`tutti-nodes-control`): `a_playing_transports_place_is_the_frames_and_whole_on_a_lines_frame`;
`a_stopped_transports_place_is_its_beats_at_every_frame`;
`the_cycles_of_a_length_pass_at_the_tempo_while_playing_and_stand_while_stopped`;
`a_wave_is_put_on_the_song_where_it_starts_and_where_the_song_jumps`; `frames_passed_at_once_are_the_frames_followed`;
`a_wave_is_left_alone_only_where_the_song_runs_at_one_speed`;
(`tutti-nodes-modulator`): `a_synced_tremolo_has_the_songs_phase_and_phase_zero_on_each_grid_lines_frame`;
`a_synced_auto_pan_has_the_songs_phase_and_phase_zero_on_each_grid_lines_frame`;
`a_publication_takes_a_synced_tremolo_to_the_new_position`; `a_synced_square_tremolo_is_the_dsps_at_the_songs_rate_and_place`;
`a_synced_tremolo_and_auto_pan_pass_the_checks`; `a_synced_tremolo_and_auto_pan_are_skipped_on_silence_and_give_the_same_bits`;
`a_synced_tremolo_and_auto_pan_under_a_loop_are_not_skipped_while_it_plays`;
`a_free_tremolo_and_a_free_auto_pan_are_the_dsps_to_the_bit`; (`tutti-nodes-delay`):
`a_synced_swept_delay_reads_at_the_songs_phase_and_at_the_centre_on_each_grid_lines_frame`;
`a_synced_swept_delay_takes_a_publication_and_a_length_written`;
`a_synced_sweep_goes_one_cycle_a_division_at_the_tempo`; `the_synced_chorus_and_flanger_sweeps_are_the_free_ones_without_their_rate`;
`a_synced_phaser_is_the_dsps_with_each_channel_at_the_songs_place`; `a_synced_swept_delay_and_phaser_pass_the_checks`;
`a_synced_swept_delay_and_phaser_are_skipped_at_rest_and_give_the_same_bits`;
`a_synced_swept_delay_and_phaser_under_a_loop_are_not_skipped_while_it_plays`;
`a_synced_vibrato_reads_at_the_songs_phase_with_the_depth_of_its_swing_at_the_tempo`;
`a_synced_vibrato_takes_a_new_tempo_and_a_length_written`; `a_synced_vibratos_swing_input_moves_the_depth`;
`a_synced_vibrato_passes_the_checks`; `a_synced_vibrato_is_skipped_at_rest_and_woken_by_a_publication`;
`a_synced_vibrato_under_a_changing_tempo_is_not_skipped_while_it_plays`.

<a id="n29"></a>**N29.** A ring modulator shall multiply every channel by one sine carrier that is at phase 0 at frame 0 of the graph's outputs, wherever the node was added (N35). A sine of
amplitude `a` at `f` through a carrier at `fc` shall give two sines, at `|f - fc|` and at `f + fc`, each of amplitude `a / 2`, and none at `f`
or at `fc`. A change of the carrier's frequency shall bend the phase's slope and not jump it.

*Test* (`tutti-nodes-modulator`): `two_sines_give_the_sum_and_the_difference_frequencies_at_half_the_amplitude`;
`a_carrier_of_a_quarter_cycle_a_frame_multiplies_by_the_sine_of_a_quarter_turn_per_frame`;
`every_channel_is_multiplied_by_the_same_carrier`; `a_sine_on_the_frequency_input_moves_the_carrier_frame_by_frame`;
`honouring_the_idle_reports_gives_the_same_bits_with_audio_rate_control_inputs`.

<a id="n30"></a>**N30.** A frequency shifter shall move a sine at `f` to `f + s` for the shift `s`, exactly in frequency and at the amplitude of the
input, or to `|f + s|` when that is below zero. The frequency shall be exact to a millihertz, measured by the drift of the phase of
the output's correlation with a sine of the wanted frequency, over two windows of a whole number of cycles that start 100 frames
apart. Within the quadrature band of the dsp (0.002 to 0.998 of the Nyquist frequency) the sideband at `|f - s|` shall be under
`tan(QUADRATURE_ERROR / 2)`, 0.0062, of the wanted one (-44 dB). The channels shall share one carrier.

*Test* (`tutti-nodes-modulator`): `a_sine_shifted_up_by_1_khz_comes_out_at_exactly_4_khz_at_the_amplitude_of_the_input`;
`a_sine_shifted_down_by_1_khz_comes_out_at_exactly_2_khz`; `the_image_of_a_shift_is_under_0_0062_of_the_wanted_sine`;
`a_shift_of_zero_leaves_a_sine_at_its_frequency_and_amplitude`; `every_channel_is_shifted_by_the_same_carrier`;
`noise_on_the_shift_input_moves_the_shift_frame_by_frame`.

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
infinity shall leave them at rest, and the next block shall start from silence (N10). The dsp `Oversampler` resets itself
after such a block, so the node adds no scan of its own.

*Test* (`tutti-nodes-distortion`): `the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block`;
`every_node_passes_the_checks_at_f32_mono`; `every_node_passes_the_checks_at_f64_stereo`.

<a id="n34"></a>**N34.** A node that reports idle with an oversampler shall add the round trip's ring-out to the runner's tail
(rounded up to frames of the graph's rate), and the runner's tail shall be its dsp answer to `Idle::FLOOR` (`DiodeClipper::tail`,
`TubeStage::tail`), with no doubling. A memoryless curve with no oversampler and no order of antialiasing has `Tail::None`. The tube
stage rests at exactly 0 (the dsp solves its bias point to the float), so it reports once its coupling capacitor has rung out, and a stage that
never forgets (the hysteresis stage's remanence, `Tail::Unbounded` at every floor) shall never report idle, because a skipped call would write
a zero where the call it replaces writes that rest level (N8).

*Test* (`tutti-nodes-distortion`): `a_memoryless_waveshaper_reports_idle_in_the_first_silent_block`;
`an_oversampled_waveshaper_reports_idle_after_the_ring_of_its_half_bands`;
`a_clipper_reports_idle_when_its_ring_is_120_db_down_and_not_before`; `the_tube_stage_reports_idle_once_its_coupling_capacitor_has_rung_out`; `a_tube_stage_at_rest_outputs_exactly_zero_in_both_floats`;
`the_hysteresis_stage_never_reports_idle`; `a_crusher_reports_idle_once_its_hold_has_passed`;
`honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_node`.

<a id="n93"></a>**N93.** A quantizer node shall requantize its signal to the sample format it is built with, over the dsp's
`Quantizer`: each sample rounded to the format's step (half to even, clipped to the range) with the dither of a shape given
when it is built added first, seeded by a construction value that decides the noise, and with a noise shaper's error feedback
where one is given. It shall count the samples it clips. It has no latency. With neither dither nor noise shaping it has no
state, so it reports idle in the first silent block; with either it shall never report, since dithered silence is noise and the
dsp states no tail for the fed-back error.

*Test* (`tutti-nodes-distortion`): `without_dither_each_sample_is_the_nearest_step_and_halves_go_to_even`;
`triangular_dither_gives_an_error_of_no_mean_and_a_power_of_a_quarter_of_a_step_squared`;
`rectangular_dither_gives_an_error_of_no_mean_and_a_power_that_follows_the_input`;
`first_order_noise_shaping_keeps_the_mean_that_rounding_alone_loses`; `the_seed_decides_the_noise`;
`the_two_channels_get_noise_of_their_own`; `each_channel_is_quantized_from_its_own_input`;
`a_sample_over_the_range_comes_out_at_the_top_step_and_is_counted`;
`a_quantizer_of_no_noise_reports_idle_at_once_and_one_with_noise_never`;
`honouring_the_idle_reports_of_a_quantizer_of_no_noise_gives_the_same_bits`; `the_quantizer_passes_the_checks`;
`the_two_widths_of_a_quantizer_agree_to_a_step`.

## 1.11 Dynamics

<a id="n35"></a>**N35.** A node shall report idle only where the state it leaves is the state the silence would have left. The dsp runners clear to a
gain of 0 dB (`Dynamics::reset`), so a node whose gain rests elsewhere while its key is silent reports when the runner says it is at rest
(`is_at_rest` of `Dynamics`, `Gate`, `DynamicEq` and `Leveller`: one more frame of silence changes no state) and does not clear it, by
`Idle::rest_runner`: an upward compressor or an upward band whose curve lifts the level of silence (a threshold over `Db::FLOOR`, a ratio over 1
and a range over 0 dB) rests at the lift; a gate whose threshold is at `Db::FLOOR` opens on silence, and an expander rests part open; a
leveller keeps the cut a programme asked for through the silence that follows, because silence is under every gate. Whether the rest is the
clear is the runner's answer (`Dynamics::rest`, `Gate::rest`, `DynamicEq::rest`: 0 when it is), not a figure of the node's: a runner whose rest
is the clear keeps its tail and is cleared when it has run, which comes before a runner that is at rest only once the flush-to-zero has taken its
states to 0. A runner with an `advance` (`DynamicEq`, `Leveller`: the design interval, the position in the hop of 100 ms) is moved on by the
frames skipped in the first call after the skip. Being at rest is a matter of the controls, at offsets of zero: a node is
skipped only while its control inputs are silent, whatever they drove before.

A dsp `reset` clears signal state only and keeps every count anchored on absolute frames, so the node's clear in the call that reports is
a `reset` and the skipped frames are given to the runner's `advance` afterwards, in frames of the rate the runner runs at (a runner behind
an oversampler counts exactly the factor for each frame of the graph's). A dsp `restart` goes back to the start of a timeline or a random
stream and is not an idle clear.

A node that counts frames (an oscillator's phase, a design interval, a hop, a chunk, a position in a hold, a stride of 8 frames, a partition of a convolver) shall count those of the
graph's outputs, wherever it was first called: the frames before its first call are frames it was skipped for (`Idle::start_block`), and
a first call past frame 0 is taken as the call after a report is, so it plays the bits of the same node called from frame 0 through
silence. A generator, which never reports idle, does not: an oscillator's phase starts at its first call and a noise or chaos
stream when it is prepared.

A count that depends on the value of a cell (the bit crusher's position in its hold) is moved on at the value the node had, before
the cell is read: a write wakes the node (N8), so the frames before the write count at the old hold, as in a node called through the
silence. A crusher first called past frame 0 counts the frames before the call at the hold it takes there. The HRTF renderer is moved on by
`HrtfBinaural::advance`, its glide and the position of every convolver in its partition with it.

*Test* (`tutti-nodes-distortion`): `a_skipped_circuit_ramps_on_the_chunks_of_one_called_through_the_silence`;
`a_circuit_first_called_late_plays_as_one_called_from_the_start`;
`a_skipped_crusher_captures_on_the_frames_of_one_called_through_the_silence`;
`a_crusher_first_called_late_plays_as_one_called_from_the_start`;
`a_hold_written_while_skipped_counts_from_the_frame_the_node_reads_it`; (`tutti-nodes-spatial`):
`a_response_longer_than_the_partition_sounds_the_same_bits_after_a_skip_as_after_the_silence`;
`every_cell_of_the_width_wakes_it`; `every_cell_of_the_distance_wakes_it`; `every_cell_of_the_panner_wakes_it`;
`every_cell_of_vbap_wakes_it`; `every_cell_of_the_hrtf_wakes_it`;
`a_long_response_bearing_written_while_skipped_is_heard_from_the_first_call_after_it`; `a_woken_width_reports_idle_before_it_has_arrived`;
`a_woken_panner_reports_idle_before_its_gains_have_arrived`; `a_woken_distance_waits_for_its_tail_and_not_for_its_arrival`;
`a_distance_is_idle_once_the_tail_of_the_move_that_was_made_has_run`;
`honouring_the_idle_reports_of_a_long_response_gives_the_same_bits_as_dropping_them`;
`a_renderer_first_called_late_plays_as_one_called_from_the_start`; (`tutti-nodes-dynamics`):
`a_driven_filter_skipped_over_the_silences_gives_the_bits_of_the_filter_run_through_them`;
`an_upward_band_that_lifts_silence_skips_to_the_bits_of_running_the_silence`;
(`tutti-nodes-idle`): `the_frames_before_a_first_call_are_skipped_from_frame_0_and_the_call_is_resumed`;
`a_first_call_at_frame_0_skipped_nothing_and_is_not_resumed`; (`tutti-nodes-delay`):
`a_chorus_and_a_flanger_first_called_mid_stream_sweep_at_the_graphs_phase`;
`a_vibrato_first_called_mid_stream_sweeps_at_the_graphs_phase`; `a_phaser_first_called_mid_stream_sweeps_at_the_graphs_phase`;
(`tutti-nodes-modulator`): `a_tremolo_first_called_mid_stream_plays_its_wave_at_the_graphs_phase`;
`an_auto_pan_first_called_mid_stream_plays_its_wave_at_the_graphs_phase`;
`a_ring_modulator_first_called_mid_stream_plays_its_carrier_at_the_graphs_phase`;
`a_shifter_first_called_mid_stream_plays_its_carrier_at_the_graphs_phase`; (`tutti-nodes-filter`):
`a_filter_first_called_mid_stream_counts_its_frames_from_the_graphs_frame_0`;
`a_filter_first_called_inside_the_graphs_stream_reads_its_inputs_at_the_graphs_multiples_of_8`; (`tutti-nodes-dynamics`):
`a_dynamic_eq_first_called_mid_stream_designs_on_the_graphs_interval`;
`a_leveller_first_called_mid_stream_completes_its_hops_on_the_graphs_grid`; (`tutti-nodes-reverb`):
`a_network_first_called_mid_stream_modulates_at_the_graphs_phase`; `a_plate_first_called_mid_stream_modulates_at_the_graphs_phase`;
`a_freeverb_first_called_mid_stream_counts_its_chunks_from_frame_0`; `a_spring_first_called_mid_stream_counts_its_chunks_from_frame_0`;
`a_network_first_called_far_into_the_stream_is_moved_on_by_every_frame_before_it`;
`a_network_resumed_after_a_long_skip_is_moved_on_by_every_frame_skipped`;
`a_rate_written_before_a_first_call_past_frame_0_has_run_since_frame_0`;
`a_plate_first_called_far_into_the_stream_is_moved_on_by_every_frame_before_it`;
`a_plate_resumed_after_a_long_skip_is_moved_on_by_every_frame_skipped`;
(`tutti-nodes-oscillator`):
`an_oscillator_starts_its_phase_at_its_first_call`; `a_minblep_oscillator_starts_its_phase_at_its_first_call`;
`a_wavetable_oscillator_starts_its_phase_at_its_first_call`; `a_noise_starts_its_stream_when_it_is_added`;
`a_chaos_starts_its_orbit_when_it_is_added`; (`tutti-nodes-contract`): `a_node_that_counts_the_frames_it_was_called_for_is_caught`.

A runner at rest is at rest exactly: the filter states of a ring end at 0 under flush-to-zero, so a skipped
band that lifts silence gives the bits of running the silence, which the contract's `idle_is_honest` compares to the bit, and the node's own check
(`skipping_equals_running`) compares with a node that is never skipped to the bit as well, with no bound. The leveller that cut a programme comes to rest in `f32`
(about 3.2 s at 48 kHz) as in `f64`.

A tail of a gain runner counts the ring of its key filter before the follower's (`Dynamics::tail`, `Gate::tail`); a node built with a key
filter (N91) has that ring in its figure, and one without has the follower's alone. `DynamicEq` and `EnvelopeFilter` state `Tail::Unknown` while a ramp is
in flight and while silence would still design other coefficients (the level, the movement, the detector's mean square), and their
nodes state it in a call with sound as well, so that the silence is counted from the first figure stated after a sound (N7).

The state-variable filter's `ModulatedSvf` answers it too (every state exactly 0), and states no tail while it ramps or after a
call with an offset on an input. A runner of a feedback line answers the same question for the delay family and the reverb family: `Delay`, `ModulatedDelay`, `Phaser`, `Comb`,
`FdnReverb`, `PlateReverb`, `SpringReverb` and `Freeverb` (and the strings) are at rest when every state the next frame reads is exactly 0, so silent
input gives exactly 0 out for ever, and a node over one asks `Idle::rest_runner` with it. A quiet call reports when the tail has run, clearing the runner,
or when the runner is at rest, clearing nothing, whichever comes first: a tail that is `Tail::Unknown` (a
network whose modulation outruns its decay) reports by the exact rest alone, a tail that is longer than the way to exact rest (a
flanger at a feedback of 0.95) is not waited for, and an `f32` runner that reaches exact 0
before its proven tail reports sooner. What a feedback line carries was fed round at the feedback of then, so
after a delay's feedback is lowered, by its cell or by a control input that drove it, the tail stays the longer one until the
lines are silent. While a node is skipped its sweep, its chunk count and its ramps move by `advance(skipped)`, and the runner is not
cleared. A reverb that never fades (frozen, `Tail::Unbounded`) does not count the silence it is given and is never at rest while it keeps sound.

*Test* (`tutti-nodes-dynamics`): `an_upward_compressor_that_lifts_silence_is_skipped_once_its_gain_is_at_rest`;
`a_driven_upward_compressor_is_skipped_once_it_is_at_rest_again`;
`an_upward_compressor_that_lifts_silence_gives_the_bits_of_one_that_runs_the_silence`;
`an_upward_compressor_that_leaves_silence_alone_is_skipped`;
`an_upward_band_that_lifts_silence_is_skipped_once_its_detector_has_fallen_to_rest`;
`an_upward_band_that_lifts_silence_skips_to_the_bits_of_running_the_silence`;
`an_upward_band_that_lifts_silence_passes_the_contracts_honest_idle_to_the_bit`;
`an_upward_band_that_leaves_silence_alone_is_skipped`; `a_gate_at_the_level_of_silence_is_skipped_once_it_is_open`;
`a_gate_that_rests_open_gives_the_bits_of_one_that_runs_the_silence`;
`an_expander_that_rests_part_open_is_skipped_once_it_is_at_rest`;
`an_expander_that_rests_part_open_gives_the_bits_of_one_that_runs_the_silence`;
`a_leveller_that_cut_the_programme_is_skipped_once_it_is_at_rest_in_both_widths`;
`a_cut_that_the_silence_keeps_gives_the_same_bits_when_the_leveller_is_skipped`;
`a_leveller_whose_range_is_zero_is_skipped_once_its_window_has_emptied`; (`tutti-nodes-delay`):
`a_flanger_at_a_feedback_of_0_95_is_skipped_through_its_silence_and_honouring_it_gives_the_same_bits`;
`a_feedback_that_an_input_drove_past_0_8_reports_idle_only_once_the_line_is_at_rest`;
(`tutti-nodes-filter`): `a_filter_whose_states_are_zero_reports_idle_without_waiting_for_its_tail`; `the_idle_reports_of_a_feedback_comb_at_a_damping_of_1_are_honest`; `a_feedforward_comb_reports_idle_once_the_delay_has_passed_after_the_sound`;
(`tutti-nodes-reverb`): `a_spring_reports_idle_when_its_runner_is_at_rest_before_the_tail_has_run`;
`a_plate_reports_idle_when_its_modulated_runner_is_at_rest_before_the_tail_has_run`;
`a_plate_whose_modulation_outruns_its_decay_has_no_proven_tail_and_reports_idle_at_rest`;
`a_network_reports_idle_when_its_modulated_lines_are_at_rest_before_the_tail_has_run`;
`a_network_whose_modulation_outruns_its_decay_has_no_proven_tail_and_reports_idle_at_rest`;
`a_frozen_plate_with_sound_in_it_is_never_idle`; `a_frozen_network_with_sound_in_it_is_never_idle`; `a_frozen_freeverb_with_sound_in_it_is_never_idle`;
`silence_counted_while_frozen_does_not_cut_the_ring_after_a_thaw`.

<a id="n36"></a>**N36.** The crossover and the multiband compressor shall report idle by N7 with the figure of their dsp runner to
`Idle::FLOOR` (`Crossover::tail`, the longest of its bands, bounded in closed form from the poles and residues of each band's
sections and never short; `Multiband::tail`, which bounds the sum of the bands with the most makeup and takes the compressors' gains
coming to rest). Both runners state `Tail::Unknown` while a split moves, so a split written in the silence is reached first, and
then the silence is counted against the figure of the new design. Both clear their states in the call that
reports, the multiband not while a makeup, a bypass or a solo ramps (`Multiband::is_ramping`), and a write to any of its cells wakes it (N8). A split the cells hold out of order or
out of range is moved into the crossover's range by the dsp's clamped design (`CrossoverDesign::clamped`, each split at least
0.1 percent above the one before it and under 0.499 of the rate); the crossover node keeps its own spacing of 1 percent on its
cells first, and what its control inputs add is kept by the runner's clamp alone. The multiband's bands rest at 0 dB for every threshold the node takes (the
lowest is `Db::FLOOR`), which the clear reaches, and `Multiband::is_at_rest` comes later than the tail (the flush-to-zero must take the bands'
states to 0), so the node reports by the tail.

*Test* (`tutti-nodes-dynamics`): `the_multiband_is_skipped_once_its_crossover_and_gains_have_rung_out`;
`a_multiband_never_reports_idle_while_a_signal_or_control_input_has_sound`; `a_split_below_the_one_before_it_is_read_just_above_it`;
`a_split_past_the_top_is_read_just_under_it`; `a_count_of_splits_the_crossover_cannot_make_is_refused_when_the_node_is_prepared`;
`a_multiband_with_makeup_reports_idle_when_the_dsps_tail_has_run`;
(`tutti-nodes-filter`): `the_output_is_the_dsp_crossovers_until_the_ring_out_is_over_and_exact_zero_after_it`;
`the_idle_reports_are_honest_for_every_layout`; `a_split_written_in_the_silence_reports_no_idle_while_the_splits_move`.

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

<a id="n91"></a>**N91.** A compressor, a gate, an expander and an upward node shall read its key through the dsp's `KeyFilter`
when it is built with a filter (`with_key_filter`, a high-pass or a band-pass), and as it is when it is not. The filter is on the
detector's side alone and never on the signal. Its cutoff and quality shall be cells with control inputs (N1), declared only for
a node with a filter, the cutoff kept inside `Svf::cutoff_range` and moved in octaves, the quality inside `Svf::MIN_Q` to
`Svf::MAX_Q`; both are aimed on the grid (N5). The figure of the filter's ring assumes a key within full scale, and the node's
documentation says so. The multiband has no key filter: its dsp tail is proven for unfiltered band keys only.

*Test* (`tutti-nodes-dynamics`): `a_high_passed_key_drives_the_gain_with_the_high_pass_of_its_level`;
`a_band_passed_key_drives_the_gain_with_the_band_pass_of_its_level_at_the_quality_of_the_cell`;
`the_filter_inputs_move_the_cutoff_in_octaves_and_add_to_the_quality`;
`a_band_pass_on_its_own_signal_turns_down_the_centre_and_leaves_a_low_tone_alone`;
`a_key_filter_adds_the_cutoff_and_quality_inputs_after_the_makeups`; `a_gate_with_a_high_passed_key_stays_closed_on_a_bass_note`;
`an_expander_with_a_high_passed_key_holds_its_range_on_a_bass_note`;
`an_upward_compressor_with_a_high_passed_key_lifts_by_its_range_on_a_bass_note`;
`an_upward_expander_with_a_high_passed_key_leaves_the_signal_on_a_bass_note`;
`the_compressor_passes_the_checks_with_a_filtered_key`; `the_gate_and_the_upward_nodes_pass_the_checks_with_a_filtered_key`;
`honouring_the_idle_reports_of_a_filtered_compressor_gives_the_same_bits`;
`a_cutoff_written_while_a_filtered_compressor_is_skipped_is_heard`.

## 1.12 Meters

<a id="n38"></a>**N38.** A meter shall be a sink: a node whose declaration has its signal input (and control inputs, by N1) and no
audio output. The graph runs a node with no outputs on every block and reads the same source into any number of sinks, so a meter
is wired beside the path it measures and a pass-through would only copy the signal. A meter that measures speakers shall take its
weights from the sound system of the `ChannelMap` it is built over and refuse a map with no speakers when it is built.

*Test* (`tutti-nodes-meter`): `the_level_meters_pass_the_checks`; `the_loudness_meter_passes_the_checks`; `the_true_peak_meter_passes_the_checks`;
`the_stereo_meter_passes_the_checks`; `a_discrete_map_is_refused`; `the_channels_of_a_5_1_map_weigh_as_the_table_says`.

<a id="n39"></a>**N39.** A meter's reading shall leave the audio thread in a `tutti_rt_seqlock` cell that a `Readout` reads, whole: the
exact quantity and the output frame it is current at are copied as one pair, so that a reader never sees a quantity with another
reading's frame, and neither is rounded or cut to fit a word. The frame is `Io::output_frame()` plus the block's frames, the frame at the end of the block. The node writes each cell once per block (the readings of N41 once per second of
output frames) with no allocation, no lock and no log. The writers of the cells are lent to the processor when the node is prepared, and come back when it drops; a node whose
processor is alive refuses to prepare.

*Test* (`tutti-nodes-meter`): `the_reading_is_stamped_with_the_output_frame_at_the_end_of_the_block`;
`the_stereo_reading_is_stamped_with_the_end_of_its_block`;
`a_level_is_read_to_the_last_digit_not_to_a_hundredth_of_a_decibel`; `a_balance_is_read_to_the_last_digit_not_to_a_32000th`;
`a_frame_past_48_bits_is_stamped_whole`; `a_meter_prepared_again_writes_the_readings_it_wrote_before`;
`a_reading_comes_out_bit_for_bit`; `nothing_measured_keeps_its_frame`; `a_reader_never_pairs_a_quantity_with_another_frame`;
`the_level_meters_pass_the_checks`.

<a id="n40"></a>**N40.** A meter shall never report idle. Its reading is stamped with the frame of every block, and a reader
tells a quiet signal from a stalled graph by the stamp advancing, which a skipped node would stop; the integrated loudness and
the kept true peak are running state that a skipped silence would leave stale; and the work of a block of silence is the
followers' one multiply a sample. The contract's idle check, which needs the report to be honest, therefore expects no block
skipped.

*Test* (`tutti-nodes-meter`): `the_level_meters_pass_the_checks`; `the_loudness_meter_passes_the_checks`;
`the_true_peak_meter_passes_the_checks`; `the_stereo_meter_passes_the_checks`.

<a id="n41"></a>**N41.** A reading that takes a pass over a store (the integrated loudness and the loudness range, each over
a histogram of 1000 bins) shall be written once per second of output frames, by the block that reaches a new second (and by the block that takes a reset of N42), so that its stamp does not depend on how long the blocks before it were, and the
pass shall be bounded by what the meter was built with: the histograms are a fixed size, whatever the length of the programme. A
cheaper reading (the momentary and short-term loudness) is written every block.

*Test* (`tutti-nodes-meter`): `the_slow_readings_are_refreshed_once_per_second`;
`the_slow_readings_are_first_written_by_the_block_that_reaches_a_second`.

<a id="n42"></a>**N42.** A measurement that runs from the start of the signal (the true peaks, of the true-peak meter and of the loudness meter, the integrated loudness and the
loudness range) shall be started again by a `Reset` the app raises from any thread and the node takes once per block; the block that
takes it measures from nothing and a reading of nothing yet is `None`.

*Test* (`tutti-nodes-meter`): `a_reset_starts_the_measurement_again`; `a_reset_clears_the_hold`;
`the_loudness_meter_reads_the_true_peak_of_each_channel`; `each_channel_reads_the_true_peak_of_its_own_full_scale_sine`.

<a id="n43"></a>**N43.** The figures of the meters shall be those the standards give, through the node: a full-scale sine reads 0 dBFS
on the peak meter (a quarter-rate sine of samples 0, 1, 0, -1) and -3.01 dBFS on the RMS meter; the peak meter's default fall is 20 dB in 1.7 s
(IEC 60268-18) and the RMS meter's default rise is 99% of the power in 300 ms (the VU meter of IEC 60268-17); a 0 dBFS 997 Hz sine
in one channel reads -3.01 LKFS (BS.1770-5 Annex 1) and a stereo sine at -23.0 dBFS reads -23.0 LUFS momentary, short-term and
integrated within 0.1 LU (EBU Tech 3341); a part 30 dB under the rest is under the relative gate and leaves the integrated loudness
where it was (BS.1770-5 eq. 6); two tones 10 LU apart have a loudness range of 10 LU within 1 LU (EBU Tech 3342 V4, table 1, case 1); a full-scale tone at a quarter of the
sample rate with its samples 45 degrees from its peaks reads 0 dB TP where the samples read -3.01 dBFS (BS.1770-5 Annex 2,
Attachment 1); a surround channel weighs 1.41 and the LFE nothing (Table 4). The true-peak meter and the loudness meter read
the true peak of each channel on its own, the LFE's too. The stereo meter's correlation and balance of identical channels are
exactly 1 and 0, and of inverted channels exactly -1 and 0.

*Test* (`tutti-nodes-meter`): `a_full_scale_sine_peaks_at_0_dbfs`; `a_full_scale_sine_reads_minus_3_01_dbfs_on_an_rms_meter`;
`the_peak_falls_20_db_in_1_7_seconds`; `the_rms_reaches_99_percent_of_the_power_in_300_ms`;
`a_full_scale_997_hz_sine_in_one_channel_reads_minus_3_01_lkfs`; `a_stereo_sine_at_minus_23_dbfs_reads_minus_23_lufs`;
`a_part_30_db_under_the_rest_is_gated_out_of_the_integrated_loudness`; `two_tones_10_lu_apart_have_a_range_of_10_lu`;
`a_tone_with_samples_45_degrees_from_its_peaks_reads_0_db_tp_not_minus_3`; `the_channels_of_a_5_1_map_weigh_as_the_table_says`;
`each_channel_reads_the_true_peak_of_its_own_full_scale_sine`; `the_loudness_meter_reads_the_true_peak_of_each_channel`;
`a_sine_and_its_inverse_correlate_at_exactly_one_and_minus_one`.

<a id="n44"></a>**N44.** A reading shall not depend on where the blocks were cut: an RMS level, the stereo readings and the momentary
loudness at a frame are the same bits at every block length. The stereo meter shall smooth the five mean products of the two
channels a frame at a time and read the correlation and the balance from the smoothed sums, so that each part of the signal
weighs by its level and not by the number of frames. A peak reading is the highest level the follower had within the block, so
it is the block's.

A meter has no output, so the contract reads its readings (the checks of a sink): every meter gives the same readings at the
same frames at every cut, a peak reading compared as the largest over the blocks between two frames that both cuts end a block on.

*Test* (`tutti-nodes-meter`): `the_level_meters_pass_the_checks`; `the_loudness_meter_passes_the_checks`;
`the_true_peak_meter_passes_the_checks`; `the_stereo_meter_passes_the_checks`; `a_zero_time_follows_the_signal_at_once`;
`the_correlation_weighs_each_part_by_its_level`; `silence_after_a_signal_keeps_its_correlation_and_lowers_its_levels`.

## 1.13 Sources

A *source* is a node with no signal input: its output is a stream (a wave, a table, noise, an orbit) scaled by an amplitude.
The oscillator, the minBLEP oscillator, the pulse oscillator, the two hard-synced oscillators, the wavetable oscillator, the
noise node and the chaos node are the sources.

<a id="n45"></a>**N45.** A source shall report idle only while its amplitude is exactly zero and its amplitude control input is
silent. In that state it shall write `+0.0` to the whole block, mark the output silent for the renderer, and leave its stream
where it was (the phase, the corrections, the orbit, the generator): the first block with an amplitude is the stream's next
block. A skipped call does the same, so the stream of a skipped source is where that of one called all along is, with no
`advance`. It shall read every one of its cells in that state too, though it applies none, so that a write wakes it once
(`Processor::wakes`) and it is skipped again. A write to the amplitude cell wakes it, and is heard from the block it lands
before. With sound on the control input at an amplitude of zero it shall not mark the output, nor report. At any other
amplitude it shall never report, whatever its dsp offers.

*Test* (`tutti-nodes-oscillator`): `a_sounding_source_is_never_skipped_whatever_its_control_inputs_do`;
`an_amplitude_of_zero_writes_positive_zero_and_marks_the_output_silent`;
`an_amplitude_of_zero_with_sound_on_the_amplitude_input_is_not_marked_silent`;
`a_nonzero_amplitude_does_not_mark_the_output_silent`; `a_write_to_the_amplitude_cell_is_heard_after_a_source_has_been_silent`;
`an_oscillator_wakes_for_each_of_its_cells`; `a_minblep_oscillator_wakes_for_each_of_its_cells`;
`a_pulse_wakes_for_each_of_its_cells`; `a_synced_oscillator_wakes_for_each_of_its_cells`;
`a_minblep_synced_oscillator_wakes_for_each_of_its_cells`;
`a_wavetable_oscillator_wakes_for_each_of_its_cells`; `a_noise_wakes_for_its_cell`; `a_chaos_wakes_for_each_of_its_cells`;
`the_orbit_stays_at_its_start_while_the_amplitude_is_zero`.

<a id="n46"></a>**N46.** The band-limited sources shall play the wave of their dsp at a stated figure. A minBLEP saw or square is
the naive wave exactly at every frame outside the table's span after a jump, and its jumps are one a cycle (a saw's rising
zero crossings over a second count the frequency); a saw or square of 7007.8125 Hz, which has three harmonics below Nyquist
at 48 kHz, has everything off its three lines more than 85 dB under the fundamental with a table of 16 crossings at 64 entries
to the sample, where the naive saw has it over -40 dB. A wavetable oscillator at one table sample a frame (750 Hz at 48 kHz for
64 samples) plays its first level, which is the waveform sample for sample, at a position of 0; a position of 1 plays the last
waveform, one half of three the middle one, and a position between two is their linear blend; at half a sample a frame it is
within the dsp's interpolation bound of the waveform's formula; a table of a naive saw played at that note has everything off
its lines more than 120 dB under the fundamental. The table of either is built on the control side and given to the node in an
`Arc`: the node builds nothing that allocates a transform.

*Test* (`tutti-nodes-oscillator`): `a_saw_away_from_its_jumps_is_the_ramp_of_the_phase_at_every_frame`;
`a_saw_wraps_once_a_cycle_so_its_rising_zero_crossings_count_the_frequency`;
`a_square_is_plus_amplitude_for_half_a_period_then_minus_away_from_its_edges`;
`a_saw_at_7007_8125_hz_has_its_aliases_more_than_85_db_under_its_fundamental`;
`a_square_at_7007_8125_hz_has_its_aliases_more_than_85_db_under_its_fundamental`;
`a_table_that_is_the_ideal_step_leaves_the_aliases_of_the_naive_saw`;
`a_frequency_input_of_plus_one_octave_doubles_the_frequency_of_a_minblep_wave`;
`at_one_table_sample_a_frame_the_first_waveform_is_played_sample_for_sample`;
`a_position_of_one_plays_the_last_waveform_and_one_half_plays_the_middle_one`;
`a_position_between_two_waveforms_is_their_linear_blend`;
`half_the_step_reads_between_the_samples_at_the_dsps_interpolation_bound`;
`a_frequency_input_of_plus_one_octave_doubles_the_step_to_one_sample_a_frame`;
`a_position_input_of_one_half_plays_the_middle_waveform`; `a_position_input_past_the_last_waveform_reads_as_the_last`;
`a_saw_table_at_7007_8125_hz_has_its_aliases_more_than_120_db_under_its_fundamental`.

<a id="n92"></a>**N92.** A pulse oscillator shall play the dsp's band-limited pulse, high for its width of each cycle and low for the
rest, with a mean of twice the width less one times its amplitude, and shall take its width (0 to 1, a control input adding to
it) at every frame. A hard-synced oscillator shall take the master and the slave as frequencies, each a control with an input
in octaves read at every frame, since the dsp keeps the master's phase and takes no sync signal; the master's wrap shall reset
the wave, which away from its jumps is the naive wave at the slave's rate, whether the reset is corrected with PolyBLEP and
PolyBLAMP or with a minBLEP.

*Test* (`tutti-nodes-oscillator`): `a_pulse_is_high_for_its_width_of_the_cycle_and_has_a_mean_of_twice_the_width_less_one`;
`a_width_input_adds_to_the_width`; `a_width_input_is_read_at_every_frame`; `a_frequency_input_of_plus_one_octave_halves_the_period_of_a_pulse`;
`a_synced_saw_restarts_with_the_master_and_climbs_at_the_slaves_rate`;
`a_minblep_synced_saw_is_the_naive_synced_saw_away_from_its_jumps`; `a_master_input_of_plus_one_octave_halves_the_period_of_the_sync`;
`a_slave_input_of_plus_one_octave_doubles_the_slaves_rate_and_keeps_the_period`; `the_pulse_passes_the_checks`;
`the_synced_oscillators_pass_the_checks`; `a_pulse_starts_its_phase_at_its_first_call`;
`a_synced_oscillator_starts_its_phases_at_its_first_call`.

<a id="n47"></a>**N47.** A noise node shall be seeded when it is built, and the seed shall decide the stream: the same seed gives the
same samples bit for bit, another seed other samples, and every prepare of the node starts the stream again at the seed. At
amplitude `a` white noise is in `-a..a` with a variance of `a^2 / 3` and a power of that per bin at every frequency; pink
falls 3.01 dB for each octave of frequency (the power per hertz halves) and brown 6.02 dB, each within half a decibel from one
octave band to the next over the bands the dsp states (94 Hz to 1.5 kHz for pink, to 6 kHz for brown, at 48 kHz), by a Welch
estimate of 2^20 frames of a fixed seed in segments of 8192; brown stays within 10.24 `a`. A control input of +20 dB multiplies the
variance by 100.

*Test* (`tutti-nodes-oscillator`): `the_same_seed_gives_the_same_stream_and_another_seed_another`;
`white_noise_of_amplitude_a_has_a_variance_of_a_squared_over_three_and_a_flat_spectrum_at_it`;
`pink_noise_falls_3_01_db_an_octave_within_half_a_decibel`;
`brown_noise_falls_6_02_db_an_octave_within_half_a_decibel_above_its_corner`;
`brown_noise_stays_within_the_leaky_integrators_bound`;
`an_amplitude_input_of_plus_20_db_multiplies_the_variance_by_one_hundred`.

<a id="n48"></a>**N48.** A chaos node shall run its system one step a sample from a start the system's bound contains, and refuse a
start it does not at construction, never later. Its output is the dsp's, within `-1..1`, times the amplitude, and the same
system and start give the same samples bit for bit. The figures are the closed forms of the system: the logistic map at a rate of
2.5 converges to its fixed point `1 - 1/r`, whose output is 0.2, and its first step from 0.3 has the output `2 * 0.525 - 1`; the
Henon map leaves the origin for (1, 0) and stays at its fixed point; the Lorenz and Rossler systems stay at their fixed points
for two units of time, and their first step from (1, 1, 1) follows the Taylor series of `x`. A node has no frequency control, the
system's own coefficients (N100) fixing how fast it moves.

*Test* (`tutti-nodes-oscillator`):
`the_logistic_map_at_rate_two_and_a_half_converges_to_its_fixed_point_one_minus_one_over_r`;
`the_henon_map_leaves_the_origin_for_the_point_one_zero_and_is_fixed_at_its_fixed_point`;
`the_lorenz_system_started_on_a_fixed_point_stays_on_it_for_two_time_units`;
`the_rossler_system_started_on_a_fixed_point_stays_on_it_for_two_time_units`;
`the_flows_start_at_one_one_one_where_the_first_step_follows_the_taylor_series_of_x`;
`every_classical_system_stays_within_the_amplitude_and_keeps_moving`; `the_same_system_gives_the_same_samples_bit_for_bit`;
`a_start_outside_the_systems_bound_is_refused`; `an_amplitude_input_of_minus_20_db_divides_the_logistic_output_by_ten`.

<a id="n100"></a>**N100.** The coefficients of a chaos node's system, and the step of a flow, shall be controls by N1, each in the range of
its dsp type, which is the type of its cell, a control input adding to it. The node shall read them on a grid of 16 frames and give them to the dsp's
`retarget`, so a change goes on from the orbit's state and never restarts it, at an amplitude of zero too. A change the dsp
refuses (a new bound that leaves the start out) shall keep every coefficient as it was and be counted in the node's reading, as
`Losses::refused`; an orbit put back at its start is counted there as `Losses::lost`.

*Test* (`tutti-nodes-oscillator`): `a_coefficient_change_goes_on_from_the_state_at_the_next_grid_point`;
`a_change_the_dsp_refuses_is_counted_and_leaves_the_output_as_it_was`; `an_orbit_put_back_at_its_start_is_counted`;
`a_coefficient_input_adds_to_the_cell_and_stops_at_the_range_of_the_dsp`;
`a_coefficient_written_while_the_amplitude_is_zero_is_taken_at_the_next_grid_point`;
`the_ports_of_a_chaos_node_are_the_amplitude_input_then_the_coefficient_inputs_then_the_output`.

## 1.14 Taps

<a id="n49"></a>**N49.** A node that is one end of a ring (a tap, and the nodes of the framework that feed or drain one) shall never report
idle, whether the ring's other end is an app or another node (the halves of a feedback pair). A tap that was skipped leaves a
hole in a recording that nothing in the ring marks, and nothing in a ring can wake a node the renderer skips; a node that sends
into a ring that is read elsewhere would starve its return, and a return that is skipped lets its send write past frames nobody
read. Its documentation says so.

*Test* (`tutti-nodes-tap`): `a_tap_never_reports_idle_so_silence_is_recorded_at_its_frames`;
`an_event_tap_is_called_every_block_even_with_no_event`; (`tutti-nodes-feedback`):
`neither_half_reports_idle_over_a_silent_input`.

<a id="n50"></a>**N50.** An audio tap shall copy every frame of every block it is called for into its ring with the output frame
the frame comes out at (`Io::output_frame`), and a read shall give the frames back bit for bit in order, whatever the block
lengths, with the output frame of the first frame of the span. A read never crosses a gap: where the frames written do not
continue the frames before (a loss, or a jump of the output frame), the span ends and the next read starts the next one. A tap has
one processor at a time: a `prepare` while the processor of an earlier one is alive is refused by name, and one after it dropped
gives the new processor the same rings, whose first frames start a new span.

*Test* (`tutti-nodes-tap`): `the_frames_read_are_the_frames_written_bit_for_bit_with_their_stamps_f32`;
`the_frames_read_are_the_frames_written_bit_for_bit_with_their_stamps_f64`;
`a_read_into_a_short_buffer_takes_the_span_in_pieces_without_a_gap`;
`a_jump_of_the_output_frame_starts_a_span_and_a_jump_forward_is_a_gap`;
`a_tap_prepared_again_while_its_processor_is_alive_is_refused_by_name`;
`a_tap_prepared_again_after_its_processor_dropped_goes_on_with_a_new_span`.

<a id="n51"></a>**N51.** A tap whose ring is full shall refuse the newest: of a block that does not fit, the frames from the first
that does not fit to the last of the block are lost (a ring with no room loses the whole block), and of the events of a block the
first that does not fit and every one after it. Every lost frame or event is added to `Losses::lost` of a cumulative counter
that a read never resets, and the next span the reader gets reports the gap of exactly the frames lost. A block whose span the
ring has no room to note is lost whole and counted the same. Nothing is allocated or waited on for any of it.

*Test* (`tutti-nodes-tap`): `a_full_ring_loses_exactly_the_newest_frames_and_counts_them`;
`a_block_into_a_full_ring_is_lost_whole_and_counted`; `a_gap_appears_exactly_where_frames_were_lost`;
`a_span_the_mark_ring_cannot_note_is_lost_whole_and_counted`; `a_full_ring_loses_exactly_the_newest_events_and_counts_them`;
`the_contract_finds_no_allocation_in_process_with_a_ring_that_fills`.

<a id="n52"></a>**N52.** An event tap shall give each event with the output frame of its offset (the block's output frame and the
event's offset in the block), in order. A read answers `Starved` while the ring is empty and the tap is there and `Ended` once
the tap is gone and the ring is empty; it never waits.

*Test* (`tutti-nodes-tap`): `events_come_out_with_the_output_frame_of_their_offset`;
`a_read_answers_starved_until_the_tap_is_gone_and_ended_after`;
`an_event_tap_prepared_again_is_refused_while_alive_and_goes_on_after_the_drop`.


## 1.15 Feedback

<a id="n53"></a>**N53.** A loop shall re-enter the graph through a pair of nodes around one ring, never a cycle: a send, which has
an input and no output, and a return, which has an output and no input. The ring holds `D` frames at the start of every block
with `D` no less than the graph's largest block, and starts with `D` frames of silence, so the return's output is the send's input
delayed by exactly `D` frames, bit for bit, at every block length. `prepare` of either half shall refuse a `D` shorter than the
largest block by name (`DelayShorterThanBlock`). Either half shall be preparable again once its previous processor is dropped and
refuse by name (`PreviousProcessorAlive`) while it is alive; the return's `prepare` fills the ring with silence again, so after both
are prepared again the ring holds `D` frames as at the first `prepare`; the drop is a flag store. The delay is musical: the latency is none.

*Test* (`tutti-nodes-feedback`): `the_return_is_the_send_delayed_by_exactly_the_delay_at_every_block_length`;
`a_delay_longer_than_the_largest_block_is_exact_too`; `every_channel_of_a_stereo_pair_is_delayed_alone`;
`a_delay_shorter_than_the_largest_block_is_refused_by_name_by_each_half`; `a_delay_of_exactly_the_largest_block_is_accepted`;
`a_delay_of_no_frames_is_refused`; `a_restart_with_a_largest_block_over_the_delay_is_refused_by_name`;
`a_pair_prepared_again_after_both_processors_are_dropped_holds_the_delay_bit_for_bit`;
`a_second_prepare_with_the_first_processor_alive_is_refused_by_name`; `the_send_has_one_input_and_no_output_and_the_return_one_output_and_no_input`;
`the_delay_is_not_latency`; `a_prepare_starts_a_half_over_and_the_ring_with_it`;
`a_loop_through_a_gain_of_a_half_echoes_the_impulse_at_each_multiple_of_the_delay`.

<a id="n54"></a>**N54.** The two halves of a pair shall read and write frames no block can share, so the result does not depend on
which half runs first or on whether they run at the same time: the send writes the `D` frames ahead of the ones the return
reads, in samples that are atomic words. A graph with a loop shall render the same bits on one participant and on many.

*Test* (`tutti-nodes-feedback`): `the_return_is_the_send_delayed_by_exactly_the_delay_at_every_block_length`;
`the_two_halves_called_at_once_on_two_threads_play_the_same_bits`;
`loops_render_the_same_bits_on_one_participant_and_on_many`.

<a id="n55"></a>**N55.** A half that finds the other called a different number of times, or for a different block length, shall
count the frames of the block as lost (`Losses::lost` of a cumulative `SharedCounter<Losses>`, which the two halves add to) and go on without waiting: the return writes silence and the send writes nothing. A pair called in step
loses nothing, a non-finite sample is passed on once and kept nowhere, and neither half allocates.

*Test* (`tutti-nodes-feedback`): `a_pair_called_in_step_over_many_blocks_loses_nothing`;
`a_return_called_more_often_than_its_send_plays_silence_and_counts_the_frames`;
`a_send_called_more_often_than_its_return_skips_the_write_and_counts_the_frames`;
`halves_called_for_different_block_lengths_count_the_frames`;
`a_return_whose_send_is_gone_plays_silence_and_counts_every_frame_after_the_first`;
`a_non_finite_sample_comes_out_once_and_latches_nothing`.

## 1.16 Spatial

<a id="n56"></a>**N56.** A node that changes the width of its signal shall declare the map of each port, and shall refuse at its
construction a map that does not fit what it was built with (a speaker map as wide as the layout has speakers, an ambisonic format
the coders support); the graph refuses a wire to a port of another map, so no node converts a width it was not asked to. The
panner, the VBAP panner, the ambisonic encoder and the HRTF renderer take a mono port and write a wider one; the ambisonic decoder
and the fold take one map and write another.

*Test* (`tutti-nodes-spatial`): `the_ports_are_the_mono_source_then_the_position_input_then_the_stereo_output`;
`the_ports_are_the_source_then_the_three_inputs_then_one_output_of_the_speaker_map`;
`the_ports_are_the_source_then_the_two_inputs_then_the_field`; `the_ports_are_the_field_then_one_output_of_the_speaker_map`;
`the_ports_are_the_source_map_then_the_destination_map`; `the_ports_are_the_source_then_the_two_inputs_then_the_stereo_output`;
`a_map_of_another_width_than_the_layout_is_refused_where_the_node_is_built`;
`a_format_that_is_not_acn_with_sn3d_or_n3d_is_refused_where_the_node_is_built`;
`speakers_and_a_field_are_not_folded_into_each_other_and_a_channel_without_a_place_is_refused`.

<a id="n57"></a>**N57.** The panner shall give the gains of `tutti_dsp_spatial::pan_gains` for the position and the law, written as
the source times each gain: the centre is 0.5 on each side (6.02 dB down) under the linear law, `1/sqrt(2)` (3.01 dB down) under the
square-root and sine laws and `sqrt(cos(pi/4) / 2)` (4.5 dB down) under the compromise law; the gains sum to 1 under the linear
law and their squares under the power laws at every position; the hard ends are exactly 1 and exactly 0 under every law.

*Test* (`tutti-nodes-spatial`): `the_centre_is_half_each_under_the_linear_law_which_is_6_db_down`;
`the_centre_is_one_over_root_two_each_under_the_constant_power_laws_which_is_3_db_down`;
`the_centre_of_the_compromise_law_is_4_5_db_down`; `a_position_of_a_half_has_the_gains_of_each_law`;
`the_gains_sum_to_one_under_the_linear_law_and_their_squares_under_the_power_laws`;
`the_hard_ends_are_one_and_exact_zero_under_every_law`.

<a id="n58"></a>**N58.** The mid/side node shall write `M = (L + R) / 2` and `S = (L - R) / 2`, or `L = M + S` and `R = M - S`, so that
decoding what encoding wrote returns the pair to within a rounding and bit for bit where the sum and the difference are exact. The
width node shall write `L' = M + w S` and `R' = M - w S`: at 0 the two channels are the same bits, at 1 the pair, and a larger width
keeps the mid. The polarity node shall write the input times -1 exactly on the channels it was built to invert and copy the others
bit for bit. A node whose output for a silent input is not the zero of its sign (a flip of zeros is -0.0) shall write +0.0 to it.

*Test* (`tutti-nodes-spatial`): `the_mid_is_the_half_sum_and_the_side_the_half_difference`;
`decoding_adds_and_subtracts_the_side`; `decoding_what_encoding_wrote_gives_the_pair_back_to_the_rounding`;
`a_width_of_zero_gives_two_identical_channels_the_mid`; `a_width_of_one_leaves_the_pair_as_it_is`;
`a_larger_width_scales_the_side_and_keeps_the_mid`;
`an_inverted_channel_is_its_input_times_minus_one_exactly_and_the_others_are_copied`;
`every_channel_of_a_node_that_inverts_all_is_negated_bit_for_bit`;
`a_zero_becomes_a_zero_of_the_other_sign_and_a_nan_stays_a_nan`;
`a_channel_the_map_lacks_is_refused_where_the_node_is_built`.

<a id="n59"></a>**N59.** The distance node shall delay the input by `r / c` and scale it by `r_ref / max(r, r_ref)`, so that a source at
3.43 m is 480 frames late at 48 kHz and `1/3.43` as loud, doubling the distance beyond the reference is 6.02 dB down and a source
inside the reference is not louder than at it. With an air cutoff the output shall pass the one-pole low-pass of DC gain 1 whose
cutoff is `fc_ref r_ref / max(r, r_ref)`, limited to Nyquist, and a moving distance shall bend the pitch by `1 - u / c` for a path
that grows at `u`. The node declares no latency (the delay is the effect, exempt from N12), reports the dsp's tail to `Idle::FLOOR`
(`Distance::tail`: exact without air, the air's ring-out added with it) and reports idle once the silence has lasted the tail,
whether or not the distance has arrived: a glide or a move at the slew goes on over the skipped frames (N8).

*Test* (`tutti-nodes-spatial`): `an_impulse_at_3_43_m_arrives_480_frames_later_at_one_over_3_43`;
`the_level_is_the_reference_over_the_distance_and_never_more_than_one`;
`doubling_the_distance_beyond_the_reference_is_6_db_down`;
`a_reference_of_100_m_passes_a_source_at_10_m_at_full_level_and_one_at_200_m_at_half`;
`the_air_has_unit_gain_at_dc_and_a_cutoff_that_falls_with_the_distance`;
`a_source_inside_the_reference_has_the_air_of_the_reference`; `a_cutoff_beyond_nyquist_is_limited_to_it`;
`a_receding_source_plays_flat_by_the_speed_over_the_speed_of_sound`;
`the_delayed_sound_is_heard_through_blocks_whose_input_is_marked_silent`;
`a_distance_reports_idle_once_the_delay_and_the_read_have_rung_out`; `the_tail_with_air_is_the_dsps_tail_to_the_floor`;
`a_woken_distance_waits_for_its_tail_and_not_for_its_arrival`; `a_distance_is_idle_once_the_tail_of_the_move_that_was_made_has_run`.

<a id="n60"></a>**N60.** The VBAP node shall give the gains of `SpeakerLayout::gains` for the direction the controls give, scaled to
unit power: a source on a speaker is that speaker alone, one half way between the two speakers of a pair is `1/sqrt(2)` on each, a
source between a stereo pair follows the tangent law, and a source at the middle of a triplet of orthogonal speakers is `1/sqrt(3)`
on each. The gains of a direction no pair or triplet contains shall be those of the speaker nearest it by angle, at gain 1 (the lowest index of two
that are as near; a bearing that is NaN or infinite is the front), so every direction has gains, the starting one included, and the HRTF
node shall weigh a direction no base of its set contains as the measurement nearest it. A map as wide as the layout has speakers is
the one refusal when the node is built. The gains above are those of a point. A spread control from 0 (where it starts) to 180
degrees shall widen the source by `SpeakerLayout::mdap_gains`: the mean power of the virtual sources that far from the direction,
so the squares of the gains still sum to 1; on a quad, a source at the front with a spread of 60 has `cos 15 / sqrt 2` on the
front speakers and `sin 15 / sqrt 2` on the back ones, and with 90, 1/2 on every speaker.

*Test* (`tutti-nodes-spatial`): `a_spread_source_at_the_front_of_a_quad_has_the_mean_power_of_its_two_virtual_sources`;
`a_source_on_a_speaker_is_that_speaker_alone`;
`a_source_half_way_between_two_speakers_is_one_over_root_two_on_each`;
`a_source_between_a_stereo_pair_follows_the_tangent_law_at_unit_power`;
`the_squares_of_the_gains_sum_to_one_wherever_the_source_sits_in_a_base`;
`a_source_at_the_middle_of_an_octant_is_one_over_root_three_on_its_three_speakers`;
`a_direction_no_base_contains_is_panned_to_the_nearest_speaker_at_full_gain`; `a_direction_nearer_the_second_speaker_is_panned_to_it`;
`a_starting_direction_no_base_contains_starts_on_the_nearest_speaker`; `a_direction_no_base_contains_is_the_nearest_measurement`;
`a_starting_direction_no_base_contains_starts_on_the_nearest_measurement`.

<a id="n61"></a>**N61.** The ambisonic nodes shall be in the AmbiX convention: ACN order, `acn = n^2 + n + m`, the real spherical
harmonics without the Condon-Shortley phase, scaled SN3D or N3D (SN3D times `sqrt(2n + 1)` in degree `n`), the first four channels
`1, y, z, x` with `y = sin(az) cos(el)`, `z = sin(el)` and `x = cos(az) cos(el)`, and the degree-2 channels the table of the AmbiX
paper. A format of another order or scaling shall be refused at the node's construction. A rotation shall carry a source at a bearing
to the bearing plus the turn of the front, a roll shall be positive from the left toward the top, and a rotation shall keep the
energy of every degree in every frame once arrived. The roll shall be an arc (`ArcDegrees`), from the cell and its control input,
a turn either way: a roll of 30 degrees leaves `cos 30` of a source on the left there and carries `sin 30` of it up; during a glide the blend of the two matrices dips below the input's energy by
`(1 - k)^2 + k^2` at step `k` of a straight glide between two orthogonal first-order fields. The sampling decoder shall give a plane wave
the gains `(1 + 3 cos g) / 8` on the vertices of a cube at first order.

*Test* (`tutti-nodes-spatial`): `first_order_is_one_y_z_x_for_a_source_at_the_front_left_up_and_back`;
`first_order_at_45_degrees_is_the_sine_and_cosine_of_the_bearing_times_the_cosine_of_the_height`;
`second_order_is_the_ambix_table_at_the_front_left_and_up`;
`n3d_is_sn3d_times_the_root_of_two_n_plus_one_in_degree_n`;
`a_quarter_turn_of_the_front_carries_a_source_ahead_to_the_left`;
`a_turn_of_the_front_along_the_horizon_by_t_carries_a_source_at_a_bearing_to_that_bearing_plus_t`;
`raising_the_front_to_the_top_carries_a_source_ahead_up`;
`a_roll_of_90_degrees_about_the_front_carries_a_source_on_the_left_up`;
`a_roll_of_30_degrees_leaves_cos_30_on_the_left_and_sin_30_up`;
`second_order_follows_the_turn_of_the_front_along_the_horizon`;
`a_rotation_keeps_the_energy_of_every_degree_in_every_frame`;
`a_glide_blends_the_two_matrices_so_the_energy_dips_between_and_returns_after`;
`the_same_rotation_turns_an_n3d_field_as_it_turns_an_sn3d_one`;
`the_sampling_decoder_of_a_cube_gives_one_plus_three_cosine_over_eight`;
`an_n3d_field_decodes_to_the_same_feeds_as_the_sn3d_field_of_the_same_wave`;
`the_all_round_decoder_of_a_ring_puts_a_source_on_a_speaker_loudest_on_it`.

<a id="n62"></a>**N62.** The fold node shall have the coefficients of `tutti_dsp_spatial::Fold`, which for a 5.1 signal and a stereo
destination are those of ITU-R BS.775-2 (Annex 4, Table 2): `L' = L + 0.7071 C + 0.7071 LS`, `R' = R + 0.7071 C + 0.7071 RS`, the
low-frequency channel dropped unless the levels ask for it. A speaker both maps have shall go across at gain 1, the same map shall be
copied bit for bit, a destination speaker nothing feeds shall be silent, and one ambisonic format shall be converted to another
by the scale of each degree.

*Test* (`tutti-nodes-spatial`): `a_5_1_signal_folds_to_stereo_by_bs_775_at_minus_3_db_and_the_lfe_is_dropped`;
`only_the_centre_of_a_5_1_signal_is_minus_3_db_on_each_side`;
`a_level_the_caller_states_replaces_the_standard_and_the_lfe_can_be_sent_to_the_front`;
`a_lone_centre_feeds_the_front_pair_at_gain_one_and_a_5_1_destination_leaves_the_rest_silent`;
`a_stereo_pair_folds_to_mono_as_its_average`;
`the_same_map_is_copied_bit_for_bit_and_a_speaker_in_both_maps_goes_across_at_one`;
`an_ambisonic_format_is_converted_to_another_by_the_scale_of_each_degree`.

<a id="n63"></a>**N63.** A spatial node that glides its coefficients (the panner, the width, the distance, VBAP, the ambisonic encoder
and rotator, the HRTF renderer) shall aim them on the grid (N15), reach the aim in 16 frames in a straight line unless the dsp says
otherwise. It may report idle during a glide, since it moves the glide on over the skipped frames (N8). A node whose gain for a
silent input could be a negative zero shall write +0.0, and a node that clears a convolver or a delay line after a block that wrote a NaN or an infinity shall pass the
non-finite block on and clear it (N10). The responses of the HRTF renderer shall be those of the set it is given: a source on a
measured direction is that measurement's pair of responses, and one between two is their blend by the tangent law. A graph at
another rate than the set's shall be refused by `prepare` with both rates.

*Test* (`tutti-nodes-spatial`): `a_new_position_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point`;
`a_new_width_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point`;
`a_new_direction_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point`;
`a_woken_panner_reports_idle_before_its_gains_have_arrived`; `a_woken_width_reports_idle_before_it_has_arrived`;
`a_woken_encoder_reports_idle_before_its_coefficients_have_arrived`; `a_woken_rotator_reports_idle_before_it_has_arrived`;
`a_nan_in_the_signal_is_passed_on_and_the_convolvers_are_cleared_after_it`;
`an_encoder_first_called_late_plays_as_one_called_from_the_start`;
`a_rotator_first_called_late_plays_as_one_called_from_the_start`;
`a_distance_first_called_late_plays_as_one_called_from_the_start`;
`a_panner_first_called_late_plays_as_one_called_from_the_start`;
`a_vbap_panner_first_called_late_plays_as_one_called_from_the_start`;
`a_width_first_called_late_plays_as_one_called_from_the_start`;
`a_source_on_a_measured_direction_is_heard_through_that_measurements_responses`;
`a_source_between_two_measurements_is_the_blend_of_their_responses_by_the_tangent_law`;
`a_renderer_reports_idle_once_the_response_has_rung_out_and_not_while_it_sounds`;
`a_set_of_another_rate_than_the_graphs_is_refused`.

## 1.17 Reverb

<a id="n64"></a>**N64.** The reverb nodes that take a signal through a dsp reverb (Freeverb, the feedback delay network, the plate and the
spring) shall compose what the dsp leaves to the caller around it: a pre-delay before it, a width behind it and a wet level behind that,
each a control by N1, and shall output the wet signal alone, because the blend with the dry input is the graph's mix (the convolution reverb, N80, has a dry level beside it, off by default). The pre-delay is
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

<a id="n65"></a>**N65.** A reverb node shall start its response where its runner does, and the figure of each node is stated in frames at the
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

<a id="n66"></a>**N66.** The decay time of a reverb node shall be measured by Schroeder's backward integration of the squared impulse response,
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

<a id="n67"></a>**N67.** A reverb node shall report idle by N7 with the dsp reverb's tail to `Idle::FLOOR` (`tail(floor)` of `Freeverb`, `FdnReverb`,
`PlateReverb` and `SpringReverb`, with no doubling), or by N35 when the reverb and the pre-delay are exactly at rest (`is_at_rest`), and with the longest the pre-delay can be at present added to it: the aim of the pre-delay, or
the last longest less an eighth of a frame for each frame since (the slew), whichever is more, and two frames for the read between two. A pre-delay
written down glides, so the impulse that entered at the longer delay is still in the line while the cell reads 0, and the tail covers it. The
node clears the reverb and the pre-delay in the call that a tail first reports, clears nothing in one that the exact rest reports, and takes the first call after a report
as N8 says. A reverb whose tail is `Tail::Unbounded` (frozen) neither counts the silence nor reports while it keeps sound.

The feedback delay network, the plate, the spring and Freeverb keep the phase of their modulation, the count of their chunks of 32 frames and their ramps since
they were last cleared (from frame 0 if never). A write to a cell wakes a skipped reverb (N8). The first call after a skip moves the reverb on by the frames skipped (the dsp's `advance`, bit for bit as running the
silence would leave them, with the lines empty), and the ramps of the pre-delay, the width and the wet level with it, before it reads a cell, so the phase continues through a skip and honouring a report gives the same bits as dropping it
for any depth of modulation and any length of skip. Freeverb moves its chunk count and its ramps on, which the test of the skip that is not a whole number of chunks pins.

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
`a_pre_delay_written_while_the_reverb_is_skipped_glides_from_the_block_that_wakes_it`;
`a_pre_delay_that_glided_away_while_skipped_adds_nothing_to_the_next_tail`;
`a_cell_written_before_a_first_call_past_frame_0_is_taken_at_once`;
`every_cell_of_the_plate_wakes_it`; `every_cell_of_the_fdn_wakes_it`; `every_cell_of_freeverb_wakes_it`; `every_cell_of_the_spring_wakes_it`;
`a_plate_reports_idle_when_the_dsps_tail_to_the_floor_has_run`; `a_skip_that_is_not_a_whole_number_of_chunks_gives_the_bits_of_running_the_silence`;
`a_high_longer_than_the_mid_is_read_as_the_mid_and_the_network_still_moves`;
`a_size_written_while_the_network_is_skipped_glides_from_the_block_that_wakes_it`;
`a_decay_written_while_the_network_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_decay_written_while_the_plate_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_decay_written_while_the_spring_is_skipped_is_heard_in_full_from_the_first_call_after_it`;
`a_pre_delay_longer_than_the_springs_tail_is_not_cut_off_by_the_report`;
`a_pre_delay_written_down_keeps_the_longer_delay_in_the_tail_while_it_glides`.

<a id="n68"></a>**N68.** The early reflections node shall put each tap's signal at its frame with its gain on its channel: an impulse puts `g` at
the frame of a whole delay and `g (1 - f)` and `g f` at it and the next for a delay with the fraction `f`, and nothing anywhere else; the input is
the mean of its channels; the output has one channel more than the highest a tap feeds. The list of taps is the node's: a tap the dsp refuses is
refused when the node is built, and the delays are in frames, so a list is for one sample rate. The node has no control and reports idle after
the dsp's exact tail, the last tap's delay rounded up and one frame more.

*Test* (`tutti-nodes-reverb`): `an_impulse_comes_out_at_each_tap_with_its_gain_and_nowhere_else`; `the_input_is_the_mean_of_its_channels`;
`a_tap_at_a_delay_of_zero_is_the_direct_sound`; `a_tap_that_the_dsp_refuses_is_refused_when_the_node_is_built`;
`the_ports_are_the_signal_then_the_output_of_the_width_the_taps_feed`;
`the_reflections_report_idle_once_the_last_tap_has_passed_and_not_before`; `a_reflection_never_reports_idle_while_its_input_has_sound`;
`the_reflections_are_not_latency`.

<a id="n69"></a>**N69.** The decorrelator node shall give each channel a sparse filter of its own whose energy gain is 1, so that equal energy leaves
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

<a id="n99"></a>**N99.** A shimmer node shall be the dsp's `Shimmer`, with the network's controls, a pre-delay, a width and a wet level as N64
composes them, and the amount of the feedback that goes through the shifter as a control of the dsp's range, 0 to 1. The interval and the
shifter's window are construction values, because the dsp's gain bound and loop delay follow from them. It declares the dsp's latency, and
its sound has rung out by the dsp's `tail`. It shall report idle only once the dsp's `is_at_rest` answers for the whole loop and the
pre-delay is at rest, and shall move the dsp on by `advance` over the frames it was skipped for (N8).

*Test* (`tutti-nodes-reverb`): `the_node_plays_the_dsps_shimmer_bit_for_bit`; `an_octave_up_puts_energy_at_twice_the_frequency`;
`the_latency_is_the_dsps`; `the_sound_has_rung_out_at_the_dsps_tail`; `a_shimmer_reports_idle_at_rest_and_plays_on_bit_for_bit`; `a_shimmer_that_still_rings_is_not_skipped`;
`every_cell_of_the_shimmer_wakes_it`;
`an_amount_input_adds_to_the_cell`; `a_freeze_of_a_shimmer_is_taken_at_the_next_grid_point_and_holds_the_sound`;
`the_ports_are_the_signal_then_the_eleven_control_inputs_then_the_output`.

## 1.18 Inlets

An *inlet* is a node with no input that plays what a producer outside the graph writes into a ring: the producer holds the
writer, the node the reader, and neither waits for the other. A node that holds one end of a ring never reports idle (N49).

<a id="n70"></a>**N70.** The plain inlet shall play the frames of its ring one for one and bit for bit, in the order written,
whole frames at a time. A block that finds fewer frames in the ring than it has shall play what there is, then silence
(`Sample::SILENCE`), and count each missing frame once, whatever the width, as `Losses::lost`, readable from the writer. The
writer's push shall write all of its frames or none, shall never wait, and shall return the frames it refused in a
`PushError` (`Full`, or `Disconnected` once the node is dropped). A view of another width than the inlet's shall be refused
with `PushError::Width`, which names both widths, and shall write nothing and count nothing as lost; a push never panics.

An audio inlet shall state which input frame it played at which output frame, as one value any thread reads: the output
frame of the graph, the input frame there counted in the frames its writer accepted, from 0, and the input frames per output
frame, 1 for the plain inlet. It shall state none before a frame has played, write it from each block that plays one and
keep it through a gap, and the count shall go on when the node is prepared again. The writer shall state the frames it has
accepted so far.

*Test* (`tutti-nodes-inlet`): `the_plain_inlets_position_is_a_whole_frame_f32`; `the_plain_inlets_position_is_a_whole_frame_f64`;
`a_position_counts_in_the_frames_of_the_graphs_outputs`; `a_position_goes_on_counting_when_the_node_is_prepared_again`;
`the_plain_inlet_passes_frames_bit_for_bit_in_the_order_written`;
`planes_and_interleaved_pushes_write_the_same_frames`; `the_writer_counts_the_frames_it_accepted`; `an_empty_ring_plays_silence_and_counts_every_missing_frame`;
`a_short_ring_plays_what_it_has_then_silence_and_counts_exactly_the_rest`; `a_full_ring_refuses_a_push_whole_and_returns_the_frames`;
`a_push_after_the_node_is_dropped_comes_back_disconnected`; `a_push_of_the_wrong_width_is_refused_by_name_and_changes_nothing`;
`the_writer_of_a_following_inlet_refuses_a_push_of_the_wrong_width`; `the_plain_inlet_passes_the_checks_at_f32_mono`;
`the_plain_inlet_passes_the_checks_at_f64_stereo`; `the_plain_inlet_plays_the_same_stream_at_both_widths`; `no_inlet_reports_idle`.

<a id="n71"></a>**N71.** An inlet shall be made for the nominal rate of its producer, and a graph that runs at another rate shall
be refused by `prepare` with `InletError::RateMismatch`, which names both rates. An inlet never resamples between nominal
rates. A ring that cannot hold what the following inlet needs (N73) shall be refused with `InletError::RingTooSmall`, which
carries the frames needed and the frames it has.

*Test* (`tutti-nodes-inlet`): `a_graph_at_another_rate_is_refused_by_name_with_both_rates`;
`a_ring_too_small_for_the_target_the_delay_and_a_block_is_refused_with_need_and_have`; `the_error_text_names_need_and_have`.

<a id="n72"></a>**N72.** The following inlet shall correct clock drift only, at the graph's own nominal rate: a PI loop on the
ring's fill (`FillController`: the error against the set point through two one-pole low-passes with their corner at `10 w`, then a critically damped
PI loop; natural frequency `w = 2 pi bandwidth / rate`, bandwidth 0.05 Hz by default)
shall steer the ratio of a sinc resampler within a `ClockRatio` of 0.999 to 1.001 (1000 ppm either way). The controller's set
point shall be the mean of the fills of the first second it observes, each weighted by its block, to the nearest frame, or the
fill it is given to hold; during that second the ratio shall be 1 plus what the loop has learned, and it shall not jump when
the loop closes. For a producer `d` fast
the fill and the ratio shall follow the model of `FillController`'s documentation, with a peak error of `0.452 d / w` frames at
`t = 0.82 / w`, within 1% of that peak after `8 / w`; the ratio shall approach `1 + d`, overshooting it by up to 22% of `d`, so
the drift it follows as modelled is up to about 810 ppm, a drift past that leaves the model of the loop and one past 1000 ppm
pins the ratio at the end of the band, where the ring fills or runs dry. At the default bandwidth a producer level with the
graph that pushes up to 2048 frames at a time shall swing the ratio by under 10 ppm peak to peak. After the loop has
converged nothing shall be lost. The integral shall stop where the clamped ratio stops. The ratio is input frames per output frame; the
resampler's own ratio is its inverse.

*Test* (`tutti-nodes-inlet`): `the_fill_and_the_ratio_follow_the_models_response`;
`the_peak_error_is_the_drift_over_the_bandwidth_times_the_models_figure`;
`the_set_point_is_the_mean_fill_of_the_first_second`; `a_restart_keeps_what_was_learned_and_takes_a_new_set_point`;
`the_ratio_hardly_moves_with_the_producers_pushes`; `a_sine_pushed_in_blocks_of_1024_has_no_sidebands_of_the_pushes`;
`a_drifting_producer_leaves_only_the_beat_of_pushes_and_blocks`; `the_ratio_stays_inside_the_band_and_does_not_wind_up`;
`a_long_block_does_not_destabilise_the_loop`; `the_bandwidth_is_range_checked`; `the_ratio_is_range_checked_to_1000_ppm`;
`a_producer_50_ppm_fast_is_followed_and_nothing_is_lost`; `a_producer_50_ppm_slow_is_followed_and_nothing_is_lost`;
`a_producer_800_ppm_fast_is_followed_and_nothing_is_lost`; `a_producer_800_ppm_slow_is_followed_and_nothing_is_lost`;
`a_producer_past_the_band_pins_the_ratio_and_fills_the_ring`; `a_producer_below_the_band_pins_the_ratio_and_runs_the_ring_dry`.

<a id="n73"></a>**N73.** The following inlet shall declare no latency: a source has no input to align, and a declared latency would delay every parallel path of the mix for a live input. The resampler's delay at the nominal rate (31 frames, `OUTPUT_DELAY`) and the fill the loop keeps make the lead, which is a reading: the target until the first
second of a start has played, the mean fill of that second from then. At
equal rates the output shall be the input delayed by `OUTPUT_DELAY` (within 5e-3 for a signal inside the sinc's passband),
and a sine shall come out at its own frequency whichever way the producer drifts (within 5e-8 cycles per frame at 1 kHz after
the loop converges). A target under the largest block at the top of the band and two frames shall be raised to that. The ring
shall hold the target, the resampler's delay and the input one block of the largest length reads at
the top of the band, or `prepare` refuses it (N71).

The inlet shall play silence, and count nothing, until the ring has the target and the frame the resampler takes ahead; it
shall then drop the older frames, so that the output is the lead behind the newest frame from its first frame. From then the
distance at the start of a block shall be within a push and an output callback of the lead. With no drift, the delay shall
move by at most 11 frames from the first block of a start, whatever the lengths of the pushes and the callbacks, for pushes
of up to 2048 frames at 48 kHz. A ring that runs dry twice in a row within a start's first second shall be started on the
target itself. A block's missing input shall be
fed to the resampler as silence and each missing frame counted; the inlet shall then wait for the target again, count every
frame of silence until it plays, and start with an empty resampler, an empty low-pass, a new set point and the integral its loop had, which
the frames that ran out shall have moved by under 1 ppm at a target of 2048 frames and the default bandwidth. A block shall not
allocate, the resampler being built in `prepare`.

The following inlet's position (N70) shall have the fraction its resampler reads at, with the resampler's delay taken in, so
that the output frame it states carries that input frame, at any ratio and after a new start, with the frames a start
dropped counted.

*Test* (`tutti-nodes-inlet`): `a_position_is_the_accepted_frame_played_at_equal_rates_f32`;
`a_position_is_the_accepted_frame_played_at_equal_rates_f64`; `a_position_holds_for_a_drifting_producer`;
`a_position_is_right_again_after_running_dry`; `the_following_inlet_declares_no_latency_and_its_lead_is_the_reading`; `the_lead_is_the_target_and_the_resamplers_delay`;
`equal_rates_give_the_input_delayed_by_the_output_delay`; `a_sine_passes_at_its_own_frequency_whichever_way_the_producer_drifts`;
`nothing_plays_and_nothing_is_lost_until_the_ring_has_the_target`; `a_start_plays_the_targets_distance_behind_the_newest_frame`;
`the_lead_holds_from_the_first_block_within_a_push_and_a_block`;
`a_start_keeps_its_delay_whatever_the_pushes_and_callbacks`; `a_start_after_a_gap_keeps_its_delay`; `a_target_under_a_block_is_raised_to_it`;
`a_ring_that_ran_dry_counts_every_frame_until_it_plays_again`; `a_new_start_empties_the_resamplers_window`;
`a_new_start_keeps_the_ratio_the_loop_learned`; `a_gap_hardly_moves_what_the_loop_learned`;
`the_writer_of_a_following_inlet_refuses_a_push_the_ring_cannot_hold`;
`a_block_allocates_nothing_while_the_ratio_moves_and_the_ring_runs_dry`; `the_following_inlet_passes_the_checks_at_f32_mono`;
`the_following_inlet_passes_the_checks_at_f64_stereo`; `the_following_inlet_plays_the_same_stream_at_both_widths`.
The following inlet is the one node not given `output_does_not_depend_on_the_cut`: its ratio follows the fill once per block,
the same place in every block of a producer's pushes. At equal rates its output shall be the same bit for bit at any cut,
and with a drifting producer two cuts shall read the stream within a frame of each other.

*Test* (`tutti-nodes-inlet`): `at_equal_rates_the_output_does_not_depend_on_the_cut`;
`a_drifting_producer_is_read_within_a_frame_at_any_cut`.

<a id="n74"></a>**N74.** A node that holds one end of a ring shall survive the graph preparing it again (a restart with another
configuration): `prepare` shall take the ring end and the writers of the readings back once the previous processor has been
dropped, which gives them back on the control side, and shall refuse with `InletError::AlreadyPrepared` while a previous
processor is alive. The following inlet shall rebuild its resampler and its loop for the new block size and refuse a nominal
rate that no longer matches.

*Test* (`tutti-nodes-inlet`): `a_node_prepares_again_once_its_processor_is_dropped_and_not_before`;
`a_following_inlet_prepares_again_with_a_new_block_size`; `an_event_inlet_prepares_again_once_its_processor_is_dropped_and_not_before`.

<a id="n75"></a>**N75.** The event inlet shall play each event of its ring at the offset of its frame (a frame of the graph's
outputs) in the block that holds it, whatever the cut, and leave an event due after the block for a later one. An event whose
frame is before the block, or before the offset of the event placed ahead of it, shall play at the earliest offset still open and
count as `Losses::late`; an event the event port's rate refuses shall be dropped and count as `Losses::refused`; a push to a full
ring shall return the event. The event inlet does no drift correction.

*Test* (`tutti-nodes-inlet`): `an_event_plays_at_the_offset_of_its_frame_in_the_block_that_holds_it`;
`a_block_played_in_pieces_gives_each_event_its_frame_whatever_the_cut`;
`an_event_past_its_frame_plays_at_the_first_offset_and_counts_as_late`;
`an_event_before_the_one_ahead_of_it_plays_at_that_one_offset_and_counts_as_late`;
`a_full_ring_refuses_a_push_and_returns_the_event`; `events_the_port_rate_refuses_are_dropped_and_counted_as_refused`;
`process_allocates_nothing_while_it_plays_events`.

## 1.19 Convolution

<a id="n76"></a>**N76.** A convolution node shall take its impulse response as taps and the sample rate they were made at, and
transform it on the control side. It shall not resample: a graph at another rate is refused by name at `prepare`, and a
response the node cannot take (another rate, width, partition or latency, a longer one than its capacity) is refused at the
publish and given back. A response of one path serves every channel alone; otherwise each channel has its own, and a matrix
response sums into each output the paths from every input. Taps that are not finite are refused.

*Test* (`tutti-nodes-convolution`): `a_graph_at_another_rate_is_refused_by_name`;
`a_publish_the_node_cannot_take_is_refused_and_given_back`; `a_response_that_is_not_of_the_nodes_widths_is_refused`;
`taps_that_cannot_be_transformed_are_refused`; `each_channel_is_convolved_with_its_own_path_or_with_the_one_shared`;
`a_matrix_sums_into_each_output_the_paths_from_every_input`; `a_delta_gives_the_input_delayed_by_the_latency`;
`two_taps_about_a_partition_boundary_are_the_direct_convolution`.

<a id="n77"></a>**N77.** The declared latency (N12) shall be the convolver's, none for a direct head (the default, with a partition of 512
frames) and a partition for a latent one, plus the delay the caller states the taps to have (the centre of a linear-phase
filter). It shall not change with a new response. A cabinet, an equalizer of linear or minimum phase and a crosstalk
canceller are responses of these two nodes, not nodes of their own.

*Test* (`tutti-nodes-convolution`): `the_latency_declared_is_the_partition_or_none_and_the_delay_of_the_taps`;
`the_default_partitioning_is_512_frames_with_no_latency`; (`tutti-nodes-contract`, the `convolver` entries of the table,
N111): `convolution`; (`tutti-nodes-convolution`):
`a_delayed_delta_puts_the_sound_at_the_latency_and_the_delay`; `a_linear_phase_equalizer_declares_its_centre_and_gains_as_its_taps_do`;
`a_crosstalk_cancellers_taps_are_the_paths_of_a_matrix`.

<a id="n78"></a>**N78.** A convolution node shall report idle by N7 with the response's tail to `Idle::FLOOR`, the longest of its paths, and during a
fade the longer of the two responses'. It shall not report during a fade. A block with a NaN or an infinity in its input
clears the convolver after it.

*Test* (`tutti-nodes-convolution`): `a_node_is_called_for_the_tail_of_its_response_to_the_floor`; `taps_under_the_floor_add_no_tail`;
`a_tail_is_the_longest_of_the_paths`; `the_tail_of_a_fade_is_the_longer_of_the_two_responses`;
`a_shorter_fade_still_counts_the_longer_tail`; `a_longer_response_taken_before_the_node_has_rested_rings_out_to_its_own_tail`;
`a_node_stays_awake_through_a_fade_and_applies_it`; `a_nan_in_a_fade_clears_the_node_and_leaves_the_new_response`;
`the_convolver_writes_every_sample_allocates_nothing_and_clears_a_nan`;
`the_matrix_convolver_writes_every_sample_allocates_nothing_and_clears_a_nan`;
`honouring_the_idle_reports_gives_the_bits_of_dropping_them`.

<a id="n79"></a>**N79.** A convolution node shall take a new response while it renders, through its handle, and fade to it linearly over
the fade length: the output in the fade is the two responses' outputs mixed, and after it the new one's alone. One publish may
be in flight: a second one, before the first is applied, is refused and given back. A publish is applied, a
`Generation` the handle's `applied` has reached, once its fade has ended. Where the response in force has rung out (the node
has had no sound for its tail to `Idle::FLOOR`), the new one is taken at once, from a cleared state, with no sound from
before. The audio thread shall neither allocate nor free. The handle shall drop the response a fade went from once it has seen
the fade applied, so that only the response in force stays. A handle keeps at most one earlier response, the one the last
publish went from, freed by `applied` once it has seen the fade's end, or by the next publish.

*Test* (`tutti-nodes-convolution`): `the_response_a_fade_went_from_is_dropped_once_it_is_seen_applied`;
`reclaim_frees_the_response_a_block_still_borrowed_when_it_was_dropped`; `a_fade_is_the_linear_mix_of_the_two_responses_and_ends_on_the_new_one`;
`a_matrix_fades_to_its_new_response_alike`; `a_second_publish_before_the_first_is_applied_is_refused_and_given_back`;
`a_publish_is_applied_when_the_fade_has_ended`; `a_publish_is_faded_to_whole_and_the_next_waits_for_it`;
`a_node_that_has_rung_out_takes_the_new_response_at_once`; `a_node_that_has_had_no_sound_takes_the_new_response_at_once`;
`a_response_taken_after_the_old_one_has_rung_out_hears_nothing_from_before`;
`a_node_has_one_processor_at_a_time_and_a_new_one_takes_the_last_response`;
`a_node_taking_new_responses_allocates_and_frees_nothing`;
`a_fade_does_not_depend_on_the_cut_and_honouring_the_reports_across_one_changes_no_bit`;
`the_output_does_not_depend_on_the_cut_or_on_when_the_node_is_added`; `the_two_widths_play_the_same`;
`a_response_published_while_skipped_is_heard_from_the_first_call_after_it`; `every_write_to_a_convolver_wakes_it`.

<a id="n80"></a>**N80.** The convolution reverb shall be a pre-delay, a convolution (N76, N79) and a width as N64 gives them, with a wet level and a dry
level in decibels beside each other. The dry level starts at silence, so the default is the wet signal alone, and the dry
signal is not pre-delayed; output channel `c` takes input channel `c` modulo the input's width. It has no latency: a response
with one is refused. It reports idle by N67, with the response's tail; a response of one tap has none, and the pre-delay's line
is counted all the same.

*Test* (`tutti-nodes-reverb`): `the_output_is_the_wet_convolution_and_the_dry_signal_at_their_levels`;
`the_pre_delay_moves_the_wet_signal_by_exactly_its_frames_and_not_the_dry`;
`a_width_of_zero_gives_two_channels_alike_and_one_leaves_the_response`; `a_mono_signal_reaches_both_ears_of_a_stereo_room`;
`a_new_response_is_faded_to_under_the_reverb`; `a_response_with_a_latency_is_refused`;
`a_reverb_is_not_idle_while_its_pre_delay_holds_sound`; `the_convolution_reverb_passes_the_checks`;
`every_write_to_the_convolution_reverb_wakes_it`.

## 1.20 Synthesis

<a id="n81"></a>**N81.** A gate, a trigger, an excitation, a bow's velocity, a mouth pressure and the gain of a `Vca` are signals that
drive a node, not values an app sets: each shall be an audio input with no cell, the exception to N1. A node that had a cell for one
could not tell a wire that reads 0 from no wire, and a write to a gate's cell would wake nothing. An unwired one reads silence.
A gate or a trigger is high at 0.5 and above and low below it, a NaN keeps the state of the frame before, and both are read at every
frame. No synthesis node takes events: a node that reads notes is a node of its own, in the crate that reads MIDI.

*Test* (`tutti-nodes-modulation`): `a_rising_gate_starts_the_attack_on_its_own_frame`;
`a_gate_that_is_not_a_number_keeps_the_state_of_the_frame_before`; `a_rising_trigger_under_a_high_gate_attacks_from_the_level`;
(`tutti-nodes-gain`): `a_vca_is_the_product_of_the_signal_and_the_gain_on_every_channel`.

<a id="n82"></a>**N82.** A `Vca` shall report idle in any block in which one of its inputs is silent, writing `+0.0` marked silent. The
envelope shall report idle once its release has ended, the block is all zeros and its inputs are silent, and shall clear nothing:
an idle envelope is where a new one is but for its design. Its attack, decay, sustain and release inputs are read at every frame (N5);
its cells, and its delay and hold inputs, on the grid.

*Test* (`tutti-nodes-gain`): `a_vca_with_either_input_silent_is_silent_and_skipped_once_both_are`; `the_vca_passes_the_checks`;
(`tutti-nodes-modulation`): `delay_hold_decay_sustain_and_release_take_their_frames`;
`a_decibel_release_falls_its_depth_over_its_time`; `each_stage_input_adds_to_its_cell`;
`a_sustain_written_between_grid_points_glides_from_the_next_one`; `a_stage_time_past_the_longest_reads_as_the_longest`;
`the_envelope_passes_the_checks`; `a_released_envelope_is_skipped_and_the_next_gate_starts_it_as_a_called_one`;
`a_release_written_while_skipped_is_heard_from_the_first_call_after_it`; `every_cell_of_the_envelope_wakes_it`;
`an_envelope_first_called_late_takes_its_cells_at_once`;
`a_block_is_marked_silent_when_its_level_is_all_zeros_and_not_before`.

<a id="n83"></a>**N83.** A resonator or a string shall take what drives it as its first audio input and each control as a cell with a control input
(N1): frequencies in octaves, the rest added as they are (N2). `ModalBank` and `FormantFilter` shall be given their control inputs to
read at their own stride, over their ramps; a string shall read its controls on the grid and glide its pitch to a new one over the
grid's frames; the bow's force, which the dsp takes per frame, at every frame. Each shall be at what it was moved to when a write is
heard after a skip, and a node first called past frame 0 shall have its cells.

*Test* (`tutti-nodes-resonator`): `each_mode_rings_at_its_frequency_and_falls_60_db_in_its_decay`;
`the_frequency_and_decay_cells_move_every_mode_by_the_first_ones_ratio`; `the_frequency_input_adds_octaves_and_the_decay_input_seconds`;
`a_stereo_bank_strikes_each_channel_alone`; `a_sine_comes_out_at_the_vowels_response`;
`the_mix_cell_and_input_move_every_formant_toward_the_other_vowel`; `the_voice_and_vowel_cells_choose_the_table`;
`a_pick_comb_takes_away_the_pulse_a_positions_share_of_the_period_later`;
`a_string_with_no_loss_filter_returns_the_pulse_each_period_at_its_decay_gain`; `a_plucked_string_sounds_the_pitch_of_its_loop`;
`a_string_of_no_decay_time_passes_the_pulse_and_does_not_ring`; `each_control_input_of_a_waveguide_string_adds_to_its_cell`;
`a_waveguide_pulse_reaches_the_pickup_after_the_length_between_them`; `a_waveguide_string_sounds_the_pitch_of_its_length`;
`a_bowed_string_sounds_its_pitch_for_as_long_as_it_is_bowed`; `a_bows_force_input_adds_to_its_cell_at_every_frame`;
`each_control_input_of_a_plucked_and_a_bowed_string_adds_to_its_cell`; `each_control_input_of_a_clarinet_adds_to_its_cell`;
`a_pitch_written_to_a_ringing_string_glides_to_it_over_the_grid`; `a_node_of_this_crate_first_called_late_takes_its_cells_at_once`;
`a_pitch_written_to_a_resting_string_has_arrived_when_it_is_next_struck`.

<a id="n84"></a>**N84.** A resonator or a string shall report idle once its signal and control inputs are silent and either its state is exactly at
rest or its dsp's tail at the idle floor, and after it the node's latency (N109), has passed, which it shall clear after.
A string or a wind instrument is brought to rest sooner by what it stores (N127). A pick comb's tail is its delay, which is the comb and
not a latency. A bowed string whose velocity is silent under a force above 0 shall take the dsp's tail of a still bow. A clarinet
whose mouth pressure is silent shall take the dsp's tail, which holds against any reed, and shall report idle as soon as its bore is
exactly at rest.

*Test* (`tutti-nodes-resonator`): `the_modal_resonator_passes_the_checks`; `the_formant_filter_passes_the_checks`;
`the_pick_comb_passes_the_checks`; `the_plucked_string_passes_the_checks`; `the_waveguide_string_passes_the_checks`;
`the_bowed_string_passes_the_checks`; `the_clarinet_passes_the_checks`; `the_flute_passes_the_checks`; `every_cell_of_the_flute_wakes_it`;
`a_driven_control_input_keeps_a_silent_resonator_awake`;
`a_pick_combs_delayed_pulse_is_heard_before_it_reports_idle`; `a_clarinet_sounds_its_pitch_under_a_steady_breath`;
`a_clarinet_is_skipped_once_the_breath_stops_and_its_bore_is_at_rest`; `a_string_under_a_still_bow_is_skipped_by_its_tail`;
`every_cell_of_the_modal_and_formant_resonators_wakes_them`; `every_cell_of_the_clarinet_wakes_it`;
`every_cell_of_the_pick_comb_and_the_strings_wakes_them`.

<a id="n101"></a>**N101.** `Flute` shall give the dsp's flute driven by the mouth pressure on its first input, with controls for the
frequency (in octaves on its input, up to an eighth of the rate), the jet ratio, the jet offset and the noise, each in
the dsp's range. It shall clear the bore and the jet by N127 and report idle once they are exactly at rest and its inputs are
silent; it shall count no tail of frames. The breath's noise keeps its place through the clear, which frames of no pressure
do not move.

*Test* (`tutti-nodes-resonator`): `a_blown_flute_sounds_its_pitch_to_two_cents`;
`a_jet_of_half_the_ratio_overblows_the_flute_to_the_octave`; `the_flute_is_the_dsps_flute_at_its_controls`;
`each_control_input_of_a_flute_adds_to_its_cell`; `a_flute_is_silent_and_skipped_once_the_breath_stops`;
`a_noisy_breath_after_the_ring_out_takes_its_noise_up_where_it_left_it_at_any_cut`;
`a_flute_rings_as_the_dsps_until_what_it_stores_is_under_the_floor`.

<a id="n127"></a>**N127.** A plucked, waveguide or bowed string, a clarinet, a flute, a brass instrument, a double reed and a piano note shall drop
what it stores (its dsp's reset) once its dsp's `tail_now` at the floor answers that nothing can be heard, so that it reports
idle far sooner than the ring-out after the loudest input has passed. The floor is `Idle::FLOOR` as an absolute amplitude of
the output, 1e-6 where an output of 1.0 is full scale: never more than N7's floor allows. The node shall ask once its signal
input has been exact zeros for a step of the control grid, at frames of the graph's outputs that are at least its largest
block apart, so that it asks at most once a block, each ask reading every stored frame, and the frame the sound is dropped
at does not depend on the cut. Before that frame the output shall be the dsp's, bit for bit, and from it on the dsp's sound
would have stayed under the floor.

*Test* (`tutti-nodes-resonator`): `a_plucked_string_reports_idle_from_what_it_stores`;
`a_waveguide_string_reports_idle_from_what_it_stores`; `a_bowed_string_reports_idle_from_what_it_stores`;
`a_clarinet_reports_idle_from_what_it_stores`; `a_flute_reports_idle_from_what_it_stores`;
`a_brass_instrument_reports_idle_from_what_it_stores`; `a_double_reed_reports_idle_from_what_it_stores`;
`a_piano_note_reports_idle_from_what_its_strings_store`; `what_a_resonator_stores_is_dropped_at_the_same_frame_at_any_cut`.

<a id="n128"></a>**N128.** `PianoNote` shall give the dsp's struck string, with the force on the bridge in newtons as its output. A frame of
its strike input above 0 after one that is not shall throw the hammer at that frame, its value the speed in m/s and 10 at
most; a NaN keeps the state of the frame before, and a strike input that stays above 0 strikes once. The strings' controls
shall be cells with control inputs read on the grid (N83); the hammer's five cells shall be read on the grid and what their
control inputs add at the strike's frame. The cells of the two decay times (at the fundamental, and at 4 kHz or twice the
pitch where that is higher) and of the bridge's admittance shall be ratios to the dsp's figures of a piano at the pitch in
force, 1 at the start, and the strings shall take the figures of a new pitch when they take the pitch, ringing or not. A
decay time a ratio makes shall be at most `MAX_DECAY` and an admittance at most 1 s/kg. The stiffness written shall take
effect at the next strike that finds the note at rest. It shall declare the dsp's
latency, count the dsp's tail after any blow and the latency after it, unknown while the hammer is on its way or on the
strings, and drop what its strings store by N127, the floor being an amplitude of the force, 1 µN.

*Test* (`tutti-nodes-resonator`): `a_piano_note_is_the_dsps_struck_string_and_a_strike_is_an_onset`;
`the_hammers_cells_and_inputs_are_what_strikes`; `each_control_input_of_a_piano_notes_strings_adds_to_its_cell`;
`a_piano_note_sounds_its_pitch_and_its_stiffness`; `a_piano_note_reports_idle_from_what_its_strings_store`;
`a_piano_note_rings_at_each_pitch_as_a_piano_does_there`; `a_piano_notes_bridge_is_a_pianos_at_each_pitch`;
`a_piano_notes_high_decay_is_a_pianos_at_each_pitch`; `a_ringing_piano_note_takes_the_decay_of_the_pitch_it_is_moved_to`;
`a_piano_ratio_is_finite_and_not_negative`; `a_stiffness_written_while_a_note_rings_leaves_it_as_it_is`;
`a_stiffness_written_is_in_force_at_the_next_note_from_rest`; `the_piano_note_passes_the_checks`;
`every_cell_of_the_piano_note_wakes_it`.

<a id="n109"></a>**N109.** `BowedString` shall take its pitch range, its lowest and its highest, when it is built, with no default for either, and clamp its frequency to it
and to an eighth of the graph's rate. It shall run the dsp's string at the oversampling factor the dsp takes for that range, or at
the factor set on the node, and declare the dsp's latency (N12): none at a factor of 1. Its output is the dsp's, the force
on the bridge with no body after it. It shall lose its upper partials by the `BowedLoss` set on it, a cello's string's unless
one is set, and its force cell shall start at the dsp's default force.

*Test* (`tutti-nodes-resonator`): `a_bowed_strings_latency_is_the_delay_of_an_impulse`;
`a_violins_range_sounds_3500_hz_to_2_8_cents`; `a_pitch_above_a_bowed_strings_highest_sounds_the_highest`;
`an_oversampled_bowed_string_is_idle_only_after_its_latency_too`; `a_bowed_strings_loss_is_set_on_the_node`;
`a_bowed_strings_default_force_speaks_at_a_slow_stroke`.

<a id="n114"></a>**N114.** `Brass` shall give the dsp's brass instrument driven by the mouth pressure on its first input, set by the note
that sounds (`pitch`, in octaves on its input), the harmonic of the bore that note is (`Harmonic`, 1 to 8, 4 unless set), a
bend of the lips (`lip_offset`, 0 unless set, in cents on its input), the lip damping and the bell's reflection pole. The
dsp's bore shall be `pitch / harmonic` and its lips `lip_for(pitch)` moved by the offset. It shall take its range of notes
when it is built as `BowedString` takes its pitch range (N109), clamp the pitch to it and to an eighth of the graph's rate,
hold a bore as long as the eighth harmonic of the lowest note needs, run the dsp's bore at the oversampling factor the dsp
takes for that range, or at the factor set on the node, and declare the dsp's latency (N12). It shall report idle by N84,
with the latency after the dsp's tail.

*Test* (`tutti-nodes-resonator`): `a_brass_instrument_sounds_its_pitch_to_3_5_cents_on_each_harmonic`;
`a_write_to_the_pitch_alone_moves_a_brass_instruments_note`; `a_lip_offset_bends_a_brass_instruments_note`;
`the_brass_is_the_dsps_brass_at_its_controls`; `a_low_note_keeps_its_bore_on_every_harmonic`;
`a_harmonic_is_a_number_from_1_to_8`; `each_control_input_of_a_brass_instrument_adds_to_its_cell`;
`a_brass_instrument_declares_the_dsps_latency`; `a_brass_instrument_rings_as_the_dsps_for_its_tail_and_latency_and_then_rests`;
`the_brass_instrument_passes_the_checks`; `every_cell_of_the_brass_instrument_wakes_it`.

<a id="n115"></a>**N115.** `DoubleReed` shall give the dsp's double reed driven by the mouth pressure on its first input, with controls for
the frequency (in octaves on its input), the reed's aperture and pressure recovery, the bore's apex ratio and the radiation loss.
It shall take its pitch range when it is built, and clamp its frequency to it and to an eighth of the graph's rate. It shall
declare no latency and report idle by N84 with the dsp's tail.

*Test* (`tutti-nodes-resonator`): `a_double_reed_sounds_its_pitch_to_3_5_cents`; `the_double_reed_is_the_dsps_at_its_controls`;
`each_control_input_of_a_double_reed_adds_to_its_cell`; `a_double_reed_rings_as_the_dsps_for_its_tail_and_then_rests`;
`the_double_reed_passes_the_checks`; `every_cell_of_the_double_reed_wakes_it`.

<a id="n85"></a>**N85.** A synthesis node (`Fm`, `Additive`, `Vosim`, `Fof`, `Grains`) has controls and no signal input, and shall never report
idle: it has no amplitude that rests it in every case, and a voice is shaped by an envelope through a `Vca`. It shall take its cells
at its first call, wherever that falls on the grid, with no ramp, and its streams count from that call. Its cells shall be read on
the grid, and the inputs its dsp takes per frame (the FM frequency and index, the VOSIM fundamental and amplitude, the FOF
fundamental and amplitude) at every frame. An FM voice shall declare the delay of its down-sampling filter, rounded up, as its
latency. `Fof` and `Grains` shall count the grains they drop (`Losses::refused`).

*Test* (`tutti-nodes-synthesis`): `an_fm_pair_has_sidebands_at_the_bessel_figures_of_its_index`;
`an_fm_voice_is_as_late_as_the_latency_it_declares`; `an_additive_bank_is_the_sum_of_its_partials_below_nyquist`;
`vosim_is_a_train_of_squared_sine_pulses_each_a_share_of_the_one_before`; `fof_is_a_damped_sine_started_each_period_and_summed`;
`fof_counts_the_grains_it_has_no_room_for`; `a_grain_is_the_recording_at_its_position_and_pitch_under_a_hann_window`;
`a_granular_player_counts_the_grains_it_has_no_room_for`; `each_control_input_of_an_fm_voice_adds_to_its_cell`;
`each_control_input_of_an_additive_bank_adds_to_its_cell`; `each_control_input_of_a_vosim_adds_to_its_cell`;
`each_control_input_of_a_fof_adds_to_its_cell`; `each_control_input_of_a_granular_player_adds_to_its_cell`;
`the_fm_voice_passes_the_checks`; `the_additive_bank_passes_the_checks`; `the_vosim_passes_the_checks`; `the_fof_passes_the_checks`;
`the_granular_player_passes_the_checks`; `a_cell_written_before_the_first_call_is_played_from_its_first_frame`;
`a_source_first_called_off_the_grid_plays_from_its_first_frame`.

## 1.21 Modulation sources

<a id="n87"></a>**N87.** `Lfo` shall give the wave of `tutti_dsp_oscillator::Lfo` as a mono control signal whose phase is 0 at frame
0 of the graph's outputs, wherever the node was added, with its rate taken on the grid (N15) and the phase kept when the rate
moves. It shall report idle only at a rate of 0 with its rate control input silent (N113). A node first called past frame 0 shall take its rate in that call and run the frames before at it.

*Test* (`tutti-nodes-modulation`): `a_sine_lfo_follows_sin_two_pi_f_n_over_the_rate`;
`a_triangle_and_a_square_have_their_values_at_the_quarters_of_the_period`; `a_negative_rate_runs_the_wave_backwards`;
`an_octave_on_the_rate_input_gives_the_output_of_twice_the_rate`;
`a_rate_written_between_grid_points_is_taken_at_the_next_and_keeps_the_phase`;
`an_lfo_first_called_mid_stream_plays_its_wave_at_the_graphs_phase`;
`an_lfo_first_called_mid_stream_takes_the_rate_written_before_that_call`; `an_lfo_that_moves_never_reports_idle`.

<a id="n88"></a>**N88.** `EnvelopeFollower` shall give the peak level of the loudest channel of its input as a mono control signal,
smoothed with the attack time on a rise and the release time on a fall, each a time constant taken on the grid. It shall report
idle once its inputs have been silent for the frames its release takes to reach `Idle::FLOOR`, or once its level is exactly 0.

*Test* (`tutti-nodes-modulation`): `the_attack_and_release_cover_one_minus_one_over_e_in_their_time_constant`;
`an_attack_of_zero_reaches_the_level_in_the_first_frame`; `the_follower_reads_the_loudest_channel`;
`each_control_input_adds_seconds_to_its_time`; `a_time_written_between_grid_points_is_taken_at_the_next_one`;
`a_follower_first_called_mid_stream_takes_the_cells_written_before_that_call`;
`the_follower_reports_after_the_release_reaches_the_floor`; `honouring_the_idle_reports_gives_the_same_bits`.

<a id="n103"></a>**N103.** An `Lfo` made `synced` shall read the published transport at the frame each sample comes out at
(`Io::output_frame`) and give the wave at the phase of the song position: a cycle of its length in beats starts, at phase 0, on
each line of the transport's grid of that length (`Transport::next_grid_frame`). It shall keep the lock through a change of
tempo, take the new position's phase at a seek or a loop wrap, and hold the phase of a stopped position. Its length shall be
read on the grid, and it shall have no rate control input. A free `Lfo` (N87) is unchanged.

*Test* (`tutti-nodes-modulation`): `the_phase_is_zero_on_each_grid_lines_frame`;
`between_frames_each_cycle_starts_on_the_first_frame_past_its_line`;
`the_cycles_keep_to_the_lines_through_a_tempo_change`; `a_loop_wrap_puts_the_phase_back_at_the_loop_starts`;
`a_stopped_transport_holds_the_phase_of_its_position`; `a_publication_takes_the_phase_to_the_new_position`;
`a_meter_change_off_the_grid_starts_a_cycle`; `a_length_written_is_taken_at_the_next_grid_point`;
`a_random_wave_takes_the_value_of_its_place_in_the_song`; `a_synced_lfo_passes_the_checks`.

<a id="n106"></a>**N106.** `Automation` shall give, as a mono control signal, the value of its
`tutti_dsp_interpolation::BreakpointCurve` at the beat the published transport reads at the frame each sample comes out at
(`Io::output_frame`), at every frame: through a change of tempo, a loop wrap and a seek, and at the beat a stopped
transport stands on. The values are offsets in the kind of the control input they are wired into (N1), over the value of
that control's cell. A curve published in place of the one playing shall be swapped whole at the start of the next call.

*Test* (`tutti-nodes-modulation`): `each_frame_reads_the_curve_at_its_beat_under_a_tempo_ramp`;
`a_loop_wrap_puts_the_value_back_at_the_loop_starts`; `a_published_transport_takes_the_value_to_its_position`;
`a_stopped_transport_gives_the_value_at_its_beat_in_every_frame`; `a_published_curve_is_played_from_the_next_call`;
`a_value_past_an_f32_stays_finite_in_an_f32_graph`; `the_automation_passes_the_checks`.

<a id="n107"></a>**N107.** `Automation` shall report idle only while the transport is stopped: where its curve reads exactly 0
there its output is `+0.0` and marked silent, and elsewhere it names the value it reads (N113). While the transport plays it
shall never report, whatever the curve reads, as nothing wakes a node when the song reaches the next point. A publication
of a transport or of a curve shall wake it.

*Test* (`tutti-nodes-modulation`): `a_stopped_node_at_zero_is_skipped_and_a_publication_wakes_it`;
`a_stopped_node_at_a_level_is_skipped_at_it`; `a_node_with_a_playing_transport_is_never_skipped`; `a_negative_zero_is_written_as_the_zero_a_skip_reads`.

<a id="n108"></a>**N108.** `AutomationRecorder` shall record the mono signal of its `AudioTap` (N50) as breakpoints: while the
transport it is drained with plays, one for each frame that is a multiple of its period, counted from frame 0 of the graph's
outputs, at or after the frame that transport counts from, with the beat the transport reads at the frame, the signal's
value and `Law::Linear`. The points do not depend on the block cut or on when the ring is drained. A stopped transport
and a sample that is not finite give none, and what the full ring refused is counted (N51).

*Test* (`tutti-nodes-modulation`): `a_point_is_taken_every_period_while_the_transport_plays`;
`a_period_of_no_frames_is_one_frame`; `a_stopped_transport_takes_no_point_and_empties_the_ring`;
`frames_before_the_frame_playback_counts_from_take_no_point`; `the_beats_go_round_the_loop`;
`a_sample_that_is_not_finite_takes_no_point`; `the_frames_a_full_ring_refuses_are_counted`.

<a id="n105"></a>**N105.** `Metronome` shall give the click of `tutti_dsp_synthesis::Click` as mono audio, each click starting on the frame
on which playback reaches a beat of the meter at the frame the sample comes out at (`Io::output_frame`): the accent on the
first beat of each bar and the normal click on the others, the beats being the signature's (an eighth in 7/8). The beats shall
keep to the song through a change of tempo or of meter, a loop wrap and a seek. A stopped transport shall give no click but a count-in's (N112), and
a click sounding when it stops shall ring to its end. Its level is a gain in decibels, taken on the grid (N15). It shall report
idle once the transport has been stopped, with no count-in to come, for the length of a click, and a publication of the
transport or of the count-in shall wake it. A node first called past frame 0, part way through a click, shall give the rest of
it, as one running since before the click does.

*Test* (`tutti-nodes-metronome`): `each_click_starts_on_the_frame_its_beat_is_reached_under_a_tempo_ramp`;
`the_accent_is_on_the_first_beat_of_each_bar_through_a_change_of_meter`;
`a_beat_is_the_meters_and_a_change_off_the_quarter_note_starts_a_bar`;
`a_loop_wrap_clicks_on_the_loop_starts_beat_and_a_seek_on_the_beat_it_lands_on`;
`a_loop_wrap_into_another_meter_takes_the_beats_of_that_meter_from_the_wrap`;
`a_stopped_transport_gives_no_click_and_a_click_rings_out_at_a_stop`; `the_level_scales_the_clicks_and_the_floor_is_silence`;
`a_stopped_metronome_is_skipped_and_a_publication_wakes_it`; `the_metronome_passes_the_checks`;
`a_metronome_added_part_way_through_a_click_gives_the_rest_of_it`.

<a id="n112"></a>**N112.** `Metronome` shall count in the `CountIn` published to it: a click on each beat of its whole bars before
the frame the transport is to start on, the bars and beats being the signature's and the tempo's at the start beat, the accent
on the first beat of each bar, on each frame before that start on which the transport does not move. Publishing none shall
call the count off.

*Test* (`tutti-nodes-metronome`): `a_count_in_clicks_whole_bars_up_to_the_play_start`;
`a_count_in_takes_the_tempo_and_the_beat_of_the_start`;
`a_count_in_runs_up_to_a_start_published_ahead_and_none_calls_it_off`; `a_skipped_metronome_wakes_for_a_count_in`.

## 1.22 Spectral nodes

<a id="n89"></a>**N89.** `PitchShifter` shall move the pitch of every channel by its shift, within -24 to 24 semitones, at the same
duration, and write `dry * (1 - mix) + wet * mix` with the dry input as late as the declared latency, which is the dsp shifter's.
The shift is taken on the grid (N15), and the mix ramps over it.

*Test* (`tutti-nodes-spectral`): `the_declared_latency_is_the_dsp_shifters`;
`an_octave_up_and_down_moves_a_sine_to_twice_and_half_its_frequency`; `a_shift_past_two_octaves_reads_as_two_octaves`;
`a_mix_of_zero_is_the_input_late_by_the_latency_to_the_bit`;
`a_mix_of_a_half_gives_half_of_the_input_and_half_of_the_shifted_sine`;
`each_control_input_gives_the_output_of_the_cell_at_the_moved_value`;
`a_mix_written_while_sound_plays_reaches_its_value_in_one_grid_step`.

<a id="n90"></a>**N90.** `PitchShifter` shall end its output at the latency and the dsp's tail after the last nonzero input, the longest tail of
the shifts in force since that frame, and then report idle. The stream shall start at the first nonzero input, and from a rest
after it shall be moved on by the dsp's `advance` over the frames the node is called or skipped for, so that the output is what
running the silence gives and does not depend on the block cut or on whether the node was skipped.

*Test* (`tutti-nodes-spectral`): `the_node_reports_after_the_latency_and_the_dsps_tail`;
`the_output_ends_within_the_latency_and_the_tail`; `a_shift_raised_during_the_ring_out_does_not_cut_it_short`;
`a_stream_that_rested_plays_on_as_the_dsps_shifter_run_through_the_silence`; `honouring_the_idle_reports_gives_the_same_bits`.

<a id="n95"></a>**N95.** `Denoiser` shall scale each bin of each frame by the gain its `GainRule` gives against the noise, as the
dsp's denoiser does, with one gain for every channel. The noise is a profile the app publishes, taken at the next analysis
frame, or a `MinimumStatistics` tracker whose frame period is the hop at the rate the node is prepared at. A rule or a
profile of other bins than the window's shall be refused where it is given. The rule's settings shall be controls of the
dsp's types (the over-subtraction or the smoothing, and the floor), read on the grid
(N15), given to the rule in place so that what it keeps of earlier frames stays, and applied from the next analysis frame.

*Test* (`tutti-nodes-spectral`): `the_denoiser_raises_the_snr_of_a_sine_in_noise_by_fifteen_decibels`;
`the_node_is_the_dsps_stream_to_the_bit_through_its_ring_out`; `a_tracking_denoiser_is_the_dsps_over_a_tracker_of_the_hops_period`;
`a_published_profile_is_the_noise_from_the_next_frame`; `a_profile_or_a_rule_of_other_bins_is_refused`;
`the_declared_latency_is_the_window`; `the_denoiser_passes_the_checks_at_both_widths`;
`each_setting_of_a_subtraction_moves_a_running_denoiser_as_the_dsps_setter_does`;
`each_setting_of_a_wiener_rule_moves_a_running_denoiser_as_the_dsps_setter_does`;
`each_setting_of_a_log_spectral_rule_moves_a_running_denoiser_as_the_dsps_setter_does`;
`every_cell_of_the_denoiser_wakes_it`.

<a id="n96"></a>**N96.** A spectral node over a processor of `tutti-dsp-spectral-mask` shall end its output at the declared latency and the
dsp's tail after the last nonzero sample of any of its inputs, and then report idle. The next nonzero input shall start the stream as a new one.

*Test* (`tutti-nodes-spectral`): `the_denoiser_reports_after_the_latency_and_the_dsps_tail`;
`a_denoiser_that_rested_tracks_the_noise_anew_whatever_the_blocks_are`; `honouring_the_idle_reports_gives_the_same_bits`;
`the_separation_reports_after_the_latency_and_the_dsps_tail`; `honouring_a_separations_idle_reports_gives_the_same_bits`;
`a_separation_that_rested_starts_again_as_a_new_one_whatever_the_blocks_are`;
`the_vocoder_reports_after_the_latency_and_the_dsps_tail`; `honouring_a_vocoders_idle_reports_gives_the_same_bits`;
`a_vocoder_that_rested_starts_again_as_a_new_one_whatever_the_blocks_are`.

<a id="n97"></a>**N97.** `Hpss` shall write the harmonic part of its input to its first output and the percussive part to its second, both
from one dsp separation of the two parts, with the declared latency the dsp's: the window and the lookahead of the longest
median along time. That longest window is fixed at construction, since it sets the latency. The mask rule's kind (`MaskKind`)
and the windows of the two medians (`KernelLength`; along time, up to that longest) shall be settings, and the margin of a
binary mask (`Margin`) and the power of a soft one (`Power`) controls, each the dsp's type. They are read on the grid (N15)
and apply from the next analysis frame.

*Test* (`tutti-nodes-spectral`): `a_sine_comes_out_harmonic_and_a_click_train_percussive`;
`each_output_is_the_dsps_part_to_the_bit_through_its_ring_out`;
`each_control_of_a_separation_moves_a_running_stream_as_the_dsps_setter_does`;
`each_control_input_of_a_separation_adds_to_its_cell_on_the_grid`; `every_cell_of_the_separation_wakes_it`;
`the_window_along_time_moves_under_the_longest_ones_latency`;
`a_separation_skipped_after_its_control_input_ends_takes_its_cells`;
`the_separation_passes_the_checks_at_both_widths`; (`tutti-nodes-contract`, the separation's entry of the table, N111):
`spectral`.

<a id="n98"></a>**N98.** `CrossSynthesizer` shall give each channel of the carrier the spectral envelope of the same channel of the
modulator, as the dsp's cross-synthesizer does under the node's `Lifter`, with the latency and the tail the dsp's: the
window, and a window less one frame. The lifter shall be a setting (the dsp's `Lifter`), read on the grid (N15), that applies
from the next analysis frame. A cutoff that is not under half the window shall be refused: the node keeps the one it has,
and counts it once (`Losses::refused`).

*Test* (`tutti-nodes-spectral`): `noise_under_a_sine_takes_its_energy_at_the_sines_frequency`;
`each_channel_is_the_dsps_over_that_channel_of_carrier_and_modulator`; `a_silent_modulator_gives_silence`;
`the_declared_latency_of_a_vocoder_is_the_window`; `the_vocoders_ports_are_the_carrier_then_the_modulator_then_the_output`;
`an_odd_window_and_a_lifter_past_half_the_window_are_refused`; `the_vocoder_passes_the_checks_at_both_widths`;
`a_lifter_written_to_a_running_vocoder_moves_it_as_the_dsps_setter_does`;
`a_lifter_past_half_the_window_is_refused_and_counted`; `a_lifter_refused_before_the_node_is_prepared_is_counted`;
`every_cell_of_the_vocoder_wakes_it`.

## 1.23 The plugin node

<a id="n120"></a>**N120.** `PluginNode` shall have the ports its plugin was activated with, in the plugin's order: one audio input or output for each
active audio port, with its channels, and one event input or output for each note port. A control input for each parameter the app names comes
after the audio inputs, in the order they were added. A parameter the plugin lacks, one it lets a host neither automate nor modulate, one with a
control input already and one past the ports a node may have shall be refused with an error when it is added, and the node stays as it was.
The node declares the plugin's latency.

*Test* (`tutti-nodes-plugin`): `a_control_that_is_refused_is_an_error`;
`a_control_past_the_inputs_a_node_can_have_is_refused`; `the_plugins_events_reach_the_graph`; the node's entry of
the table (N111).

<a id="n121"></a>**N121.** A parameter with a control input shall have the value of its cell with the offset of the input added, both in the
parameter's whole range as 0 to 1, read on the grid (N15) and given to the plugin at the frame it changes. A CLAP parameter that takes
modulation gets the offset as a modulation, which leaves the value the plugin shows and saves alone,
and gets it again in each block, since a plugin may drop it with a state it loads; any other gets the sum as its value. A
parameter without a control input is the app's to set through the plugin's controller, and the node carries what is set there.

*Test* (`tutti-nodes-plugin`): `a_control_input_moves_its_parameter`; `a_plugin_at_rest_is_woken`.

<a id="n122"></a>**N122.** The node of a plugin in a server shall wait for each block, and at most as long as the limit the app gave it. This
is the exception R42 of the graph reference makes for a node whose sound another process makes: the audio thread waits for it nowhere else, and the wait has a bound.
A block that is not there by then, one the plugin fails and one of a server that has ended shall be silence, and
counted in `PluginReadings::blocks_lost`. A server that has ended is not waited for. After a block the plugin did not take or failed, the
plugin is reset, and the notes it had sounding are ended on the wires.

*Test* (`tutti-nodes-plugin`): `a_late_block_is_silent_and_counted`; `a_server_that_ended_is_silence`;
`a_failed_block_is_silent_and_counted`; `a_limit_without_end_waits_for_the_block`;
`the_notes_of_a_server_that_ended_are_ended`; `the_notes_of_a_plugin_that_was_dropped_are_ended`.

<a id="n123"></a>**N123.** The node shall report idle only after a block with silence and no event on its inputs and exact zeros on its outputs, and
where the plugin is done: a CLAP plugin says so with the status of the block; a VST 3 plugin or an Audio Unit, which says nothing, is done when its tail
has passed and no note is down, and one without an audio input only while the song is stopped, since it may play by the
transport, and never when it sends events, since it may have one to send later. An event the node has still to send keeps it from resting. The node shall wake for a value set on the controller or in a cell, for a transport published, and for a plugin
that asks to be called.

*Test* (`tutti-nodes-plugin`): `a_clap_plugin_rests_when_it_says_so`; `a_plugin_that_has_only_a_tail_rests_after_it`;
`a_plugin_with_sound_or_a_lost_block_does_not_rest`;
`a_plugin_that_has_only_a_tail_and_makes_events_from_events_does_not_rest`; `a_plugin_at_rest_is_woken`; `a_new_tail_is_taken`.

<a id="n124"></a>**N124.** The plugin's processor shall come back to the app when the graph has dropped the node, prepared or not
(`PluginControls::take_back`), so that the app deactivates the plugin on the main thread. A second `prepare` shall be refused. So
shall a sample rate, a render mode or a longer block than the plugin was activated for, and a refusal keeps the processor in the node.

*Test* (`tutti-nodes-plugin`): `the_processor_comes_back_when_the_node_is_gone`; `another_configuration_is_refused`.

<a id="n125"></a>**N125.** The node shall tell the plugin the transport as it is at the first frame of the block at the graph's output, and a steady time that
never goes back: a block starts at the output frame, or where the block before it ended when that is later.
A block shall be cut into one call before each queued change of the transport and one from it, so that the plugin is told each
change on its frame, with the events and the parameter points of the block at their frames all the same; the calls of one block share
the limit of a plugin in a server (N122).
The node shall tell the plugin that the host records while the value the app hands it (`with_recording`) is on, at the
start of a block, whether the song plays or not, and that it does not when it is handed none; a write of that value shall
wake the node.

*Test* (`tutti-nodes-plugin`): `the_plugin_is_told_the_transport`; `a_queued_change_is_told_on_its_frame`;
`a_block_takes_a_full_queue_of_changes`; `the_steady_time_never_goes_back`;
`the_plugin_is_told_that_the_host_records`; `one_recording_value_reaches_every_node`;
`a_write_of_recording_wakes_a_plugin_at_rest`.

<a id="n126"></a>**N126.** The packets of an event input shall reach the plugin as its format's events, each at its frame, a System Exclusive message
when its last packet is there. What the plugin sends shall go out as MIDI 2.0 packets on the event output of its port, at its frame, within the
declared rate, and each note it leaves on is ended on the wires (M74). A note-off that finds no room goes out with the next block that has it. A message the format has no event for is counted in `PluginReadings::unsupported`, and an event that finds no
room in `input_lost` or `output_lost`.

*Test* (`tutti-nodes-plugin`): `notes_reach_the_plugin_at_their_frames`; `sysex_reaches_the_plugin_whole`;
`the_plugins_events_reach_the_graph`; `what_the_plugin_sounds_is_released`; `messages_without_an_event_are_counted`;
`messages_of_other_groups_are_counted`; `a_note_down_in_one_of_two_groups_is_down`;
`a_note_off_without_room_is_sent_later`.

<a id="n129"></a>**N129.** A synced node shall follow each change queued on the transport on its frame: a start, a stop, a seek, a tempo, a meter and a
loop, wherever in a block it falls and however far latency compensation has the node run ahead, with the output it gives when the
change is published on the first frame of a block. It reads the transport with `SyncedTransport` and takes the one in force on each
frame. A change published after the node rendered its frame shall be followed from the next frame and counted once as lost.

*Test* (`tutti-nodes-contract`): `queued_changes_are_on_their_frames_in_a_graph_with_latency`;
(`tutti-nodes-control`): `a_change_published_after_its_frame_was_rendered_is_counted_once`;
`a_skipped_node_wakes_in_the_block_of_a_queued_change`; (`tutti-nodes-delay`, `tutti-nodes-modulator`, `tutti-nodes-modulation`,
`tutti-nodes-metronome`): `a_queued_change_of_the_song_sounds_on_its_frame`; (`tutti-nodes-midi`):
`a_queued_change_of_the_song_is_sent_on_its_frame`; (`tutti-nodes-clip`):
`a_clip_plays_a_queued_song_as_one_made_as_it_comes`; `a_streamed_clip_loads_a_queued_song_ahead`;
`a_queued_tempo_is_followed_or_primed_for`; `a_queued_seek_inside_a_block_is_primed_for`;
`a_queued_stop_fades_and_the_start_after_it_is_primed_for`; `a_block_takes_a_full_queue`.

[R13 and R17 of the graph reference]: https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/nodes-wires.md
