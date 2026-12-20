# 1. Node conventions

<a id="s1"></a>

A *control* is a value of a node that an app moves while the node renders: a cutoff, a frequency, an amplitude. The
graph carries no value and no ramp, so a node owns its controls ([R13 and R17 of the graph reference]). A node's
*cell* is a `tutti_param::Param<U>`, a lock-free cell in the control's own unit that an app writes from any thread. A
node's *control input* is a mono audio input port that the node declares for a control, and the value it carries is the
control's *offset*.

## 1.1 Controls

<a id="n1"></a>**N1.** A control shall be a cell the node owns and the app writes, and a mono audio control input that the
node always declares, whether or not anything is wired to it. The node shall read the cell once per block, and shall return
the cell's handle to the app together with the node, so that a write to a clone of the handle is a write to the cell the
node reads. A node shall declare its signal ports first, then its control inputs, in the order its documentation gives;
a node with no signal input declares the control inputs first.

*Test* (`tutti-nodes-filter`): `the_ports_are_the_signal_then_the_cutoff_input_then_the_resonance_input`; `a_write_to_the_cutoff_cell_after_prepare_moves_the_response_from_the_next_block`;
(`tutti-nodes-oscillator`): `the_ports_are_the_frequency_input_then_the_amplitude_input_then_the_output`; `a_write_to_the_frequency_cell_after_prepare_moves_the_pitch_from_the_next_block`.

<a id="n2"></a>**N2.** The value a control input carries shall be an offset added to the cell in the control's own unit,
by `tutti_nodes_control::Offset`, in one of three forms: `Linear` gives `value + offset` (a mix, a pan, a time, a
resonance), `Octaves` gives `value * 2^offset` (a frequency) and `Decibels` gives `value * 10^(offset / 20)` (a gain).
Each form shall map the offset 0 to the value itself. The input shall never replace the cell, because a node cannot tell a
wire to silence from no wire: a control that took the input as its value would read 0 Hz when the modulator happens to
output 0.

*Test* (`tutti-nodes-control`): `linear_adds_the_offset_to_the_value`; `octaves_scales_the_value_by_two_to_the_offset`;
`decibels_scales_the_value_by_ten_to_the_offset_over_twenty`; `an_offset_of_zero_moves_nothing_in_any_unit`;
(`tutti-nodes-filter`): `a_control_input_of_plus_one_octave_gives_the_response_of_the_cell_at_twice_the_cutoff`; `a_resonance_input_adds_to_the_resonance_in_q_itself`;
(`tutti-nodes-oscillator`): `a_frequency_input_of_plus_one_octave_doubles_the_frequency`; `an_amplitude_input_of_plus_20_db_multiplies_the_amplitude_by_ten`.

<a id="n3"></a>**N3.** An unwired control input reads silence, which is the offset 0, so a node shall give the same output
whether the input is flagged silent (`Io::audio_input_is_silent`) or reads explicit zeros. A node may skip the per-frame
or per-stretch read while its control inputs are flagged silent.

*Test* (`tutti-nodes-contract`): `silent_control_equals_cell`; `a_node_that_reads_the_silence_flag_as_a_value_is_caught`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f64_mono`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f64`.

<a id="n4"></a>**N4.** An offset that is NaN or infinite shall move nothing, and so shall one whose result is not finite (an
offset of 5000 octaves): the control reads as the cell. A cell is a range-checked unit, so it cannot hold a NaN.

*Test* (`tutti-nodes-control`): `a_nan_or_infinite_offset_returns_the_value_unchanged`; `an_offset_whose_result_overflows_returns_the_value_unchanged`;
`a_zero_value_stays_zero_where_the_scale_overflows`; (`tutti-nodes-filter`): `a_nan_or_infinite_control_input_moves_nothing`;
(`tutti-nodes-oscillator`): `a_nan_or_infinite_control_input_moves_nothing`.

<a id="n5"></a>**N5.** A node whose runner is retargeted shall read its control inputs on a grid. While every control
input is flagged silent it retargets once per block, to the cells' values. Otherwise it retargets every `GRID` frames, from the
first frame of the block, at the value each control input has at the first frame of the stretch, and the runner ramps between
designs. `GRID` is 16 frames for the filter. A node whose runner takes its control per frame shall read the control input at
every frame.

*Test* (`tutti-nodes-filter`): `the_filter_is_retargeted_every_16_frames_at_the_control_value_of_the_first_frame_of_the_stretch`;
(`tutti-nodes-oscillator`): `the_frequency_input_is_read_at_every_frame_and_the_phase_integrates_it`; `an_amplitude_input_is_read_at_every_frame`.

<a id="n6"></a>**N6.** The node, not the offset, shall clamp the value a control reads to the range the node can play: the
filter's cutoff to 20 Hz up to 0.499 of the sample rate it is prepared for, its resonance to 0.01 up to 1000, the oscillator's
amplitude to at most 1 000 000. The clamp is applied after the offset, and a cell keeps what was written. A value above the
top shall play at the top, not at the last value that worked.

*Test* (`tutti-nodes-filter`): `a_cutoff_below_the_lowest_reads_as_the_lowest`; `a_cutoff_above_the_highest_reads_as_the_highest_not_as_the_last_design_that_worked`;
`a_resonance_below_the_lowest_reads_as_the_lowest`; `a_resonance_above_the_highest_reads_as_the_highest`; `a_cell_outside_the_range_is_clamped_where_the_filter_reads_it`;
(`tutti-nodes-oscillator`): `an_amplitude_past_the_largest_reads_as_the_largest_and_stays_finite_at_f32`; `an_amplitude_input_cannot_take_the_gain_past_the_largest`.

## 1.2 Idle

<a id="n7"></a>**N7.** A node whose output rings after its input stops shall report idle (`Io::report_idle`) once its
signal input and every control input have been silent for its tail: `tutti_nodes_idle::RingOut` counts the silent frames
against a `Tail` and says when. With `Tail::None` the first silent block is enough, and with `Tail::Unbounded` or
`Tail::Unknown` the node never reports. The tail shall be the runner's, measured to a floor low enough that the report cuts
nothing audible (the filter's is 120 dB down).

*Test* (`tutti-nodes-idle`): `a_tail_of_100_frames_is_rung_out_on_the_second_silent_block_of_64`; `a_tail_is_rung_out_at_exactly_its_length`;
`a_block_with_sound_starts_the_count_again`; `no_tail_is_rung_out_on_the_first_silent_block_and_not_on_a_block_with_sound`;
`an_unbounded_or_unknown_tail_is_never_rung_out`; (`tutti-nodes-filter`): `the_output_is_the_dsp_filters_until_the_ring_out_is_over_and_exact_zero_after_it`;
`a_ring_out_longer_than_the_silence_is_never_reported_as_idle`; `a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count`; `a_filter_never_reports_idle_while_a_control_input_has_sound`; `a_filter_never_reports_idle_while_its_input_has_sound`.

<a id="n8"></a>**N8.** Honouring a node's idle reports and dropping them shall give the same bits. A node that reports idle
shall therefore clear its recursive state in the call that reports, so that a skipped call and a call on silence both give
exact `+0.0`, and shall take the first call after a report as a restart, jumping the runner to the cells' values. A node
that has no input to wake it shall not report idle: a write to a cell wakes nothing, so a skipped oscillator would stay
silent after its amplitude is raised.

*Test* (`tutti-nodes-contract`): `idle_is_honest`; `an_idle_report_over_a_kept_state_is_caught`;
(`tutti-nodes-filter`): `honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_response`;
(`tutti-nodes-oscillator`): `a_write_to_the_amplitude_cell_is_heard_after_the_oscillator_has_been_silent`;
`a_source_with_no_signal_input_is_honest_about_idle_and_is_never_skipped`.

## 1.3 The audio thread

<a id="n9"></a>**N9.** A node shall write every sample of every audio output on every call. A node that marks an output
silent (`Io::silence_audio_output`) shall have written `+0.0` to it.

*Test* (`tutti-nodes-contract`): `writes_every_output_sample`; `an_unwritten_sample_is_caught`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`; `every_response_passes_the_checks_at_f32_stereo`;
`the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f32`;
`an_amplitude_of_zero_writes_positive_zero_and_marks_the_output_silent`.

<a id="n10"></a>**N10.** A node shall never latch a NaN or an infinity from its input: a block that wrote one is passed on and
the node's recursive state is cleared after it, so that the block after it is finite. A NaN or infinity on a control input is
no offset (N4).

*Test* (`tutti-nodes-contract`): `non_finite_input_does_not_latch`; `a_latched_nan_is_caught`; `an_infinity_is_delivered_to_the_node_as_an_infinity_at_f32`;
`an_infinity_is_delivered_to_the_node_as_an_infinity_at_f64`; (`tutti-nodes-filter`): `every_response_passes_the_checks_at_f64_stereo`.

<a id="n11"></a>**N11.** `process` shall not allocate or free: a node builds every buffer in `prepare`.

*Test* (`tutti-nodes-contract`): `process_does_not_allocate`; `a_node_that_allocates_nothing_in_process_passes_at_f32_and_f64`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`; (`tutti-nodes-oscillator`): `every_wave_passes_the_checks_at_f64`.

## 1.4 Latency and width

<a id="n12"></a>**N12.** A node shall declare the runner's latency, and the first response to an impulse shall be at the
impulse's frame plus the latency. The filter's runner has none.

*Test* (`tutti-nodes-contract`): `impulse_arrives_at_latency`; `a_delay_that_is_not_declared_is_caught`; `a_latency_that_is_not_delivered_is_caught`;
(`tutti-nodes-filter`): `every_response_passes_the_checks_at_f32_mono`.

<a id="n13"></a>**N13.** A node shall be a `Node<F>` for every graph float `F`, and its `f32` and `f64` outputs shall agree
to a few units in the last place of an `f32`: 1e-6 for the filter and the oscillator at the amplitudes the tests use.

*Test* (`tutti-nodes-filter`): `f32_and_f64_agree_to_the_bound_for_every_response`; (`tutti-nodes-oscillator`): `f32_and_f64_agree_to_a_few_units_in_the_last_place`.

## 1.5 The responses

<a id="n14"></a>**N14.** The filter's responses shall have the gains of their analog prototypes at the cutoff, because the
design pre-warps the cutoff: a low-pass and a high-pass have gain `Q`, the band-pass 1, the constant-skirt band-pass `Q`, the
notch 0 and the all-pass 1; a low-pass has gain 1 and a high-pass 0 at DC. A sine at 1 kHz at 48 kHz shall have a period of 48
frames and its peak at the amplitude.

*Test* (`tutti-nodes-filter`): `a_low_pass_has_gain_one_at_dc_and_q_at_the_cutoff`; `a_butterworth_low_pass_is_3_db_down_at_the_cutoff`;
`a_low_pass_two_octaves_above_the_cutoff_has_the_warped_prototype_gain`; `a_high_pass_has_gain_zero_at_dc_and_q_at_the_cutoff`;
`a_band_pass_has_gain_one_at_its_centre_and_zero_at_dc`; `a_constant_skirt_band_pass_has_gain_q_at_its_centre`;
`a_notch_has_gain_one_at_dc_and_zero_at_its_centre`; `an_all_pass_has_gain_one_everywhere`;
(`tutti-nodes-oscillator`): `a_sine_at_1_khz_at_48_khz_repeats_every_48_frames`;
`a_sine_has_its_zero_at_frame_0_and_its_peak_at_the_amplitude_a_quarter_period_on`; `a_sine_follows_sin_two_pi_f_n_over_the_rate_at_every_frame`.

[R13 and R17 of the graph reference]: https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/nodes-wires.md
