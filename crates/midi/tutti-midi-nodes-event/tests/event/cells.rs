//! Each node that reads a published cell names it (N110).

use crate::time::session;
use tutti_midi_nodes_event::{
    Arpeggiator, ChannelMap, ClipPlayer, ClipTimeline, ClockOut, MidiDelay, MidiFilter, NoteRepeat,
    Pass, Routes, VelocityCurve, VelocityLaw,
};
use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_units::{BeatDuration, Hz};

#[test]
fn a_synced_arpeggiator_names_its_transport_and_its_pattern() {
    names_the_cells_it_reads::<f64, _>(
        || Arpeggiator::synced(&session(), BeatDuration::new(1.0), 1).0,
        2,
    );
}

#[test]
fn a_free_arpeggiator_names_its_pattern() {
    names_the_cells_it_reads::<f64, _>(|| Arpeggiator::free(Hz::new(8.0), 1).0, 1);
}

#[test]
fn a_synced_note_repeat_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || NoteRepeat::synced(&session(), BeatDuration::new(1.0)).0,
        1,
    );
}

#[test]
fn a_synced_midi_delay_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || MidiDelay::synced(&session(), BeatDuration::new(1.0)).0,
        1,
    );
}

#[test]
fn a_channel_map_names_its_routes() {
    names_the_cells_it_reads::<f64, _>(|| ChannelMap::new(Routes::identity()).0, 1);
}

#[test]
fn a_midi_filter_names_its_pass() {
    names_the_cells_it_reads::<f64, _>(|| MidiFilter::new(Pass::default()).0, 1);
}

#[test]
fn a_velocity_curve_names_its_law() {
    names_the_cells_it_reads::<f64, _>(|| VelocityCurve::new(VelocityLaw::default()).0, 1);
}

#[test]
fn a_clock_out_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(|| ClockOut::new(&session()).0, 1);
}

#[test]
fn a_clip_player_names_its_transport_and_its_clip() {
    names_the_cells_it_reads::<f64, _>(
        || ClipPlayer::new(&session(), ClipTimeline::default()).0,
        2,
    );
}
