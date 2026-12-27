//! All Sound Off, and random streams checked against the invariants.

use super::*;

/// SplitMix64 from a fixed seed, for the random message tests.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// A draw in `0..n` from the stream.
fn random_below(rng: &mut SplitMix64, n: u64) -> u64 {
    rng.next_u64() % n
}

/// One voice per note, in an exclusive group by the key's parity.
struct Parity;

impl Patch for Parity {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        let key = strike.key;
        spec(VoiceSpec {
            group: NonZeroU16::new(u16::from(key.get() % 2) + 1),
            scope: 0,
            tag: 0,
        });
    }
}

fn starts_in(commands: &[VoiceCommand], v: VoiceId) -> bool {
    commands
        .iter()
        .any(|c| matches!(c, VoiceCommand::Start { id, .. } if *id == v))
}

/// M1 p.25: All Sound Off silences every note sounding on its channel. No
/// voice of the channel is left, whatever moved its sound away from the
/// note rules before: a Mono takeover, a Portamento Control, an exclusive
/// group's damping, a pedal or a release still running.
#[test]
fn all_sound_off_leaves_no_voice_on_its_channel() {
    for stream in 0..600u64 {
        let mut rng = SplitMix64::new(0x5EED ^ (stream + 1).wrapping_mul(0xD1B5_4A32_D192_ED03));
        let rules = POLY
            .with_mode([Mode::Poly, Mode::Mono, Mode::Legato][(stream % 3) as usize])
            .with_polyphony(NonZeroUsize::new(6).unwrap())
            .with_exclusive_groups(true)
            .with_redamper(true)
            .with_retrigger(if stream % 2 == 0 {
                Retrigger::Replace
            } else {
                Retrigger::Layer
            });
        let mut s = Sim::new(rules);
        for _ in 0..120 {
            let c = random_below(&mut rng, 2) as u8;
            let k = 40 + random_below(&mut rng, 8) as u8;
            let down = if random_below(&mut rng, 2) == 0 {
                127
            } else {
                0
            };
            match random_below(&mut rng, 14) {
                0..=3 => {
                    s.note_on_with(c, k, &Parity);
                }
                4..=6 => {
                    s.note_off_with(c, k, &Parity);
                }
                7 => {
                    s.control_change(c, [64, 65, 66, 68][(k % 4) as usize], down);
                }
                8 => {
                    s.control_change(c, 84, k);
                }
                9 => {
                    let number = [123, 126, 127][(k % 3) as usize];
                    s.control_change(c, number, u8::from(number == 126));
                }
                10 => {
                    if !s.voices.is_empty() {
                        let at = random_below(&mut rng, s.voices.len() as u64) as usize;
                        let gone = s.voices[at].id;
                        s.end(gone);
                    }
                }
                _ => {
                    s.control_change(c, 120, 0);
                    let left = s.core.notes.iter().filter(|n| n.channel.get() == c);
                    assert_eq!(left.count(), 0, "stream {stream}: channel {c}");
                }
            }
        }
    }
}

/// Random streams of notes (one and two layers), pedals, panics and
/// resets, in every mode and strategy, against what must hold after every
/// message:
/// - never more voices than the polyphony;
/// - `Steal::Never` disturbs no sounding voice when it drops a note;
/// - a mono or legato channel has at most one unreleased voice for each
///   layer, all on the key at the top of its key stack when it has one;
/// - after every key and pedal is let go, no note is unreleased;
/// - every command names a voice the instrument has.
#[test]
fn random_streams_keep_their_invariants() {
    for stream in 0..400u64 {
        let mut rng = SplitMix64::new(
            0x9E37_79B9_7F4A_7C15 ^ (stream + 1).wrapping_mul(0xD1B5_4A32_D192_ED03),
        );
        let mode = [Mode::Poly, Mode::Mono, Mode::Legato][(stream % 3) as usize];
        let steal = [
            Steal::By(Order::Oldest),
            Steal::By(Order::Newest),
            Steal::By(Order::Quietest),
            Steal::By(Order::HighestNote),
            Steal::By(Order::LowestNote),
            Steal::Never,
        ][((stream / 3) % 6) as usize];
        let rules = POLY
            .with_mode(mode)
            .with_steal(steal)
            .with_polyphony(NonZeroUsize::new(6).unwrap())
            .with_retrigger(if stream % 2 == 0 {
                Retrigger::Replace
            } else {
                Retrigger::Layer
            });
        let layers = stream % 4 >= 2;
        let mut s = Sim::new(rules);
        // What the keys are, in the order they went down.
        let mut order: [Vec<u8>; 2] = [vec![], vec![]];
        let mut pedal = [false; 2];
        let mut sostenuto_down = [false; 2];
        // Each channel's Mono or Poly flag, which the Mode messages move.
        let mut mono = [mode != Mode::Poly; 2];
        // Voices a pedal kept from when the channel was Poly: a Mono
        // channel takes over one a layer and leaves the others to the pedal.
        let mut from_poly: [Vec<VoiceId>; 2] = [vec![], vec![]];
        let pair = Pair { group: 0, scope: 0 };
        for _ in 0..80 {
            let c = random_below(&mut rng, 2) as u8;
            let channel_index = usize::from(c);
            // Many distinct keys, so a Mono channel keeps a long stack.
            let k = 40 + random_below(&mut rng, 24) as u8;
            let before: Vec<VoiceId> = s.voices.iter().map(|v| v.id).collect();
            let full = s.voices.len() >= 6;
            let choice = random_below(&mut rng, 16);
            let is_note_message = choice <= 8;
            let commands = match choice {
                0..=4 => {
                    order[channel_index].retain(|&x| x != k);
                    order[channel_index].push(k);
                    if layers {
                        s.note_on_with(c, k, &pair)
                    } else {
                        s.note_on(c, k)
                    }
                }
                5..=8 => {
                    order[channel_index].retain(|&x| x != k);
                    if layers {
                        s.note_off_with(c, k, &pair)
                    } else {
                        s.note_off(c, k)
                    }
                }
                9 => {
                    pedal[channel_index] = !pedal[channel_index];
                    s.control_change(c, 64, if pedal[channel_index] { 127 } else { 0 })
                }
                10 => {
                    order[channel_index].clear();
                    let number = [120, 123, 124, 125, 126, 127][random_below(&mut rng, 6) as usize];
                    match number {
                        126 => {
                            if !mono[channel_index] {
                                from_poly[channel_index] = s
                                    .core
                                    .notes
                                    .iter()
                                    .filter(|n| n.channel.get() == c)
                                    .map(|n| n.id)
                                    .collect();
                            }
                            mono[channel_index] = true;
                        }
                        127 => mono[channel_index] = false,
                        _ => {}
                    }
                    s.control_change(c, number, u8::from(number == 126))
                }
                11 => {
                    pedal[channel_index] = false;
                    sostenuto_down[channel_index] = false;
                    s.control_change(c, 121, 0)
                }
                12 => {
                    sostenuto_down[channel_index] = !sostenuto_down[channel_index];
                    s.control_change(
                        c,
                        66,
                        if sostenuto_down[channel_index] {
                            127
                        } else {
                            0
                        },
                    )
                }
                _ => {
                    // The instrument ends a voice by itself (a sample ran
                    // out): the core is told at the next note message.
                    if !s.voices.is_empty() {
                        let at = random_below(&mut rng, s.voices.len() as u64) as usize;
                        let gone = s.voices[at].id;
                        s.end(gone);
                    }
                    vec![]
                }
            };
            assert!(
                s.voices.len() <= 6,
                "stream {stream}: {} voices",
                s.voices.len()
            );
            if is_note_message {
                // Every command names a voice the instrument has, or one
                // this very message starts.
                for command in &commands {
                    let named = match *command {
                        VoiceCommand::Release { id, .. }
                        | VoiceCommand::Cut(id)
                        | VoiceCommand::Damp(id)
                        | VoiceCommand::Recapture(id)
                        | VoiceCommand::Retarget { id, .. }
                        | VoiceCommand::Tune { id, .. }
                        | VoiceCommand::Control { id, .. }
                        | VoiceCommand::Cleared { id, .. } => Some(id),
                        VoiceCommand::Start { steal, .. } => steal,
                        VoiceCommand::ResetPitches
                        | VoiceCommand::Retune { .. }
                        | VoiceCommand::Role { .. } => None,
                    };
                    if let Some(v) = named {
                        assert!(
                            before.contains(&v) || starts_in(&commands, v),
                            "stream {stream}: {command:?} names a voice the instrument lacks"
                        );
                    }
                }
                // And the core keeps no voice the instrument lacks.
                assert!(
                    s.core
                        .notes
                        .iter()
                        .all(|n| s.voices.iter().any(|v| v.id == n.id)),
                    "stream {stream}: the core holds a voice the instrument ended"
                );
            }
            if steal == Steal::Never && full && !mono[channel_index] && choice <= 4 {
                assert!(
                    before.iter().all(|b| s.voices.iter().any(|v| v.id == *b)),
                    "stream {stream}: Never disturbed a voice: {commands:?}"
                );
            }
            {
                for channel_number in
                    (0..2u8).filter(|&channel_number| mono[usize::from(channel_number)])
                {
                    // The receiver's keys that are down are the stream's, in
                    // the order struck.
                    let keys: Vec<u8> = s
                        .core
                        .channel_notes()
                        .keys_down(MidiChannel::new(channel_number).unwrap())
                        .map(|down| down.key.get())
                        .collect();
                    assert_eq!(
                        keys,
                        order[usize::from(channel_number)],
                        "stream {stream}: channel {channel_number}'s keys"
                    );
                    let unreleased: Vec<&Note> = s
                        .core
                        .notes
                        .iter()
                        .filter(|n| n.channel.get() == channel_number && n.release_number.is_none())
                        .filter(|n| !from_poly[usize::from(channel_number)].contains(&n.id))
                        .collect();
                    let layers_n = if layers { 2 } else { 1 };
                    for tag in 0..layers_n {
                        assert!(
                            unreleased.iter().filter(|n| n.tag == tag).count() <= 1,
                            "stream {stream}: two unreleased voices of layer {tag} on channel {channel_number}"
                        );
                    }
                    if let Some(&top) = keys.last() {
                        assert!(
                            unreleased.iter().all(|n| n.key.get() == top),
                            "stream {stream}: channel {channel_number} sounds {:?}, the last key down is {top}",
                            unreleased.iter().map(|n| n.key).collect::<Vec<_>>()
                        );
                    }
                }
            }
        }
        // Let everything go.
        for c in 0..2u8 {
            if pedal[usize::from(c)] {
                s.control_change(c, 64, 0);
            }
            if sostenuto_down[usize::from(c)] {
                s.control_change(c, 66, 0);
            }
            // A mono channel that returned to a key that is down needs the keys
            // let go again to reach the last.
            for _ in 0..2 {
                for k in 40..64u8 {
                    if layers {
                        s.note_off_with(c, k, &pair);
                    } else {
                        s.note_off(c, k);
                    }
                }
            }
        }
        assert!(
            s.core.notes.iter().all(|n| n.release_number.is_some()),
            "stream {stream}: a note is still unreleased after every key and pedal went: {:?}",
            s.core
                .notes
                .iter()
                .filter(|n| n.release_number.is_none())
                .count()
        );
    }
}
