//! The LFO of `SynthVoice` runs from the note's start whether or not a depth reads it, so a depth
//! raised in the middle of a note finds the wave where it would have been.

use tutti_nodes_instrument::{InstrumentVoice, Modulation, SynthVoice};
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::{ControlValue, Velocity};
use tutti_units::{Cents, Normalized, SampleRate, Semitones};
use tutti_voice_allocation::{NoteStart, NoteVoice, VoiceSpec};

/// A depth too small to move any bit of the output, and not 0: the LFO is read at every frame.
const BARELY: f64 = 1e-300;

fn voice() -> SynthVoice {
    let (mut voice, _) = SynthVoice::new();
    voice.prepare(SampleRate::HZ_48000);
    voice.start(
        &NoteStart {
            channel: MidiChannel::MIN,
            key: NoteNumber::new(69).unwrap(),
            tune: Semitones::new(0.0),
            own_pitch: None,
            pressure: ControlValue::MIN,
            velocity: Velocity::new(u16::MAX),
            spec: VoiceSpec {
                group: None,
                scope: 0,
                tag: 0,
            },
            glide: None,
        },
        &(),
    );
    voice
}

/// Every depth of the LFO at its part of `scale`: the pitch, the filter and the amplitude.
fn depths(cents: f64, filter: f64, amplitude: f64) -> Modulation {
    Modulation {
        lfo_pitch: Cents::new(cents),
        lfo_filter: Cents::new(filter),
        lfo_amplitude: Normalized::clamped(amplitude),
        ..Modulation::default()
    }
}

/// The bits of `voice`'s next frames under `modulation`, in calls of `length` frames.
fn bits(voice: &mut SynthVoice, modulation: &Modulation, length: usize) -> Vec<u64> {
    let mut heard = vec![0.0_f64; 3_000];
    for out in heard.chunks_mut(length) {
        voice.render_mono(modulation, out);
    }
    heard.into_iter().map(f64::to_bits).collect()
}

#[test]
fn a_depth_raised_during_a_note_finds_the_wave_where_one_never_at_0_has_it() {
    let none = Modulation::default();
    let barely = depths(BARELY, BARELY, BARELY);
    let full = depths(100.0, 1_200.0, 0.5);
    for length in [1, 64, 700] {
        let (mut unread, mut read, mut plain) = (voice(), voice(), voice());
        let before = bits(&mut unread, &none, length);
        assert!(before == bits(&mut read, &barely, length));
        assert!(before == bits(&mut plain, &none, length));
        let after = bits(&mut unread, &full, length);
        assert!(
            after == bits(&mut read, &full, length),
            "the wave is elsewhere in calls of {length}"
        );
        // The depths are heard, so the comparison above is of the wave.
        assert!(after != bits(&mut plain, &none, length));
    }
}
