//! Which Member Channel an MPE output gives a new note: [`IdleLongest`], a
//! [`MemberChoice`] for [`Sender`](tutti_mpe::sender::Sender).
//!
//! ```
//! use tutti_mpe::Zones;
//! use tutti_mpe::sender::Sender;
//! use tutti_voicing::mpe::IdleLongest;
//!
//! let _sender = Sender::<Zones, _>::with_choice(IdleLongest);
//! ```

use core::cmp::Reverse;

use tutti_mpe::sender::{Candidate, MemberChoice};

/// **A note takes a Member Channel of its own** while one plays none: the one
/// idle longest. With none idle it shares one that does not play its key, if
/// there is one: the one that plays the fewest notes, and of those was given a
/// note longest ago (M2-120 section 3.6.1 leaves the choice to the sender).
/// The lowest channel takes a tie.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct IdleLongest;

impl MemberChoice for IdleLongest {
    fn pick<'m>(&mut self, members: &'m [Candidate]) -> &'m Candidate {
        members
            .iter()
            .min_by_key(|m| match m.notes() {
                0 => (false, 0, Reverse(m.since_note_off())),
                notes => (m.plays_key(), notes, Reverse(m.since_note_on())),
            })
            // A zone has a Member at least.
            .unwrap_or(&members[0])
    }
}
