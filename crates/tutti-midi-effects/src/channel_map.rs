//! [`ChannelMap`].

use tutti_midi1::MidiChannel;
use tutti_ump::{Address, Group};

use crate::effect::NoteEffect;
use crate::ledger::NoteMap;

/// Channel voice messages moved from one Group and channel to another.
///
/// The notes of the input are followed by a [`NoteLedger`](crate::NoteLedger), so a route that
/// changes while a note sounds leaves its Note Off and its per-note messages where the Note On
/// went. Channel-wide messages (controllers, pitch bend, pressure, program) go by the route in
/// force: a damper pedal that is down when its route changes stays down on the channel it was
/// sent to, so change a route with the pedals up. A message with no channel passes unchanged.
///
/// ```
/// use tutti_midi_effects::{ChannelMap, Routes};
/// use tutti_midi1::MidiChannel;
/// use tutti_ump::{Group, Ump};
///
/// let from = MidiChannel::MIN.into();
/// let to = tutti_ump::Address { group: Group::MIN, channel: MidiChannel::new(9).unwrap() };
/// let mut map = ChannelMap::new(64, Routes::identity().with(from, to));
/// let mut out = Vec::new();
/// map.receive(Ump::masked([0x2090_3C64, 0, 0, 0]), |packet| {
///     out.push(packet);
///     true
/// });
/// assert_eq!(out, [Ump::masked([0x2099_3C64, 0, 0, 0])]);
/// ```
pub type ChannelMap = NoteEffect<Routes>;

const GROUPS: usize = 16;
const CHANNELS: usize = 16;

/// Where each Group and channel goes, the settings of [`ChannelMap`]: a table of all 256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Routes {
    /// By Group, then by channel.
    to: [[Address; CHANNELS]; GROUPS],
}

impl Routes {
    /// Every Group and channel to itself.
    #[must_use]
    pub fn identity() -> Self {
        let mut to = [[Address::from(MidiChannel::MIN); CHANNELS]; GROUPS];
        for (row, group) in to.iter_mut().zip(Group::all()) {
            for (slot, channel) in row.iter_mut().zip(MidiChannel::all()) {
                *slot = Address { group, channel };
            }
        }
        Self { to }
    }

    /// Sends what comes from `from` to `to`.
    pub fn set(&mut self, from: Address, to: Address) {
        self.to[from.group.index()][from.channel.index()] = to;
    }

    /// These routes with what comes from `from` sent to `to`.
    #[must_use]
    pub fn with(mut self, from: Address, to: Address) -> Self {
        self.set(from, to);
        self
    }

    /// Where what comes from `from` goes.
    #[must_use]
    pub fn to(&self, from: Address) -> Address {
        self.to[from.group.index()][from.channel.index()]
    }
}

impl Default for Routes {
    fn default() -> Self {
        Self::identity()
    }
}

impl NoteMap for Routes {
    fn address(&self, from: Address) -> Option<Address> {
        Some(self.to(from))
    }
}
