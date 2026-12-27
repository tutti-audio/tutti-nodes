//! [`ChannelMap`].

use tutti_midi1::MidiChannel;
use tutti_ump::{Address, Group};

use crate::effect::NoteEffect;
use tutti_ump::sender::NoteMap;

/// Moves messages from one Group and channel to another.
///
/// A *channel* is one of 16 parts of a MIDI connection, and a *Group* is one of 16 such connections
/// inside a Universal MIDI Packet. This is a [`NoteEffect`] whose settings are [`Routes`].
///
/// # What a change of route does
///
/// A sounding note keeps its route: its Note Off and its per-note messages go where its Note On
/// went ([`Relay`](tutti_ump::sender::Relay)).
///
/// A message for a whole channel (controllers, pitch bend, pressure, program) goes by the route in
/// force. A damper pedal that is down when its route changes stays down on the old channel, so
/// change a route with the pedals up. A message with no channel passes unchanged.
///
/// # Examples
///
/// Channel 1 goes to channel 10:
///
/// ```
/// use tutti_midi_effects::{ChannelMap, Routes};
/// use tutti_midi1::MidiChannel;
/// use tutti_ump::{Address, Group};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let from = MidiChannel::MIN.into();
/// let to = Address { group: Group::MIN, channel: MidiChannel::new(9).unwrap() };
/// let mut map = ChannelMap::new(64, Routes::identity().with(from, to));
/// let mut out = Vec::new();
/// map.receive(on(60), |packet| {
///     out.push(packet);
///     true
/// });
/// assert_eq!(out, [Ump::masked([0x2099_3C64, 0, 0, 0])]);
/// ```
pub type ChannelMap = NoteEffect<Routes>;

const GROUPS: usize = 16;
const CHANNELS: usize = 16;

/// Where each Group and channel goes, the settings of [`ChannelMap`]: a table of all 256.
///
/// See [`ChannelMap`] for an example.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Routes {
    /// By Group, then by channel.
    to: [[Address; CHANNELS]; GROUPS],
}

impl Routes {
    /// Returns routes that send every Group and channel to itself.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::Routes;
    /// use tutti_midi1::MidiChannel;
    /// use tutti_ump::Address;
    ///
    /// let routes = Routes::identity();
    /// for channel in MidiChannel::all() {
    ///     let address = Address::from(channel);
    ///     assert_eq!(routes.to(address), address);
    /// }
    /// assert_eq!(routes, Routes::default());
    /// ```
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
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::Routes;
    /// use tutti_midi1::MidiChannel;
    /// use tutti_ump::{Address, Group};
    ///
    /// let first = Address::from(MidiChannel::MIN);
    /// let tenth = Address { group: Group::MIN, channel: MidiChannel::new(9).unwrap() };
    /// let mut routes = Routes::identity();
    /// routes.set(first, tenth);
    /// assert_eq!(routes.to(first), tenth);
    /// assert_eq!(routes.to(tenth), tenth);
    /// ```
    pub fn set(&mut self, from: Address, to: Address) {
        self.to[from.group.index()][from.channel.index()] = to;
    }

    /// Returns these routes with what comes from `from` sent to `to`.
    ///
    /// See [`ChannelMap`] for an example.
    #[must_use]
    pub fn with(mut self, from: Address, to: Address) -> Self {
        self.set(from, to);
        self
    }

    /// Returns where what comes from `from` goes.
    ///
    /// See [`set`](Self::set) for an example.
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
