//! The values a design was last made for.

/// The `N` control values a node's design was last made for, so the node makes it again only when
/// a value moved.
///
/// A design made again for the values it already has is the design it has, so skipping it changes
/// no output bit and saves the cost of the design: a filter whose control inputs are silent and
/// whose cells stay put is not redesigned at each point of its [`Grid`](crate::Grid).
///
/// ```
/// use tutti_nodes_control::DesignedValues;
///
/// let mut designed = DesignedValues::new([1_000.0, 0.7]);
/// assert!(!designed.update([1_000.0, 0.7]));
/// assert!(designed.update([2_000.0, 0.7]));
/// assert!(!designed.update([2_000.0, 0.7]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DesignedValues<const N: usize> {
    bits: [u64; N],
}

impl<const N: usize> DesignedValues<N> {
    /// The record of a design made for `values`.
    #[must_use]
    pub fn new(values: [f64; N]) -> Self {
        Self {
            bits: values.map(f64::to_bits),
        }
    }

    /// Whether `values` differ from those last given (bit for bit), and records them.
    pub fn update(&mut self, values: [f64; N]) -> bool {
        let bits = values.map(f64::to_bits);
        let moved = bits != self.bits;
        self.bits = bits;
        moved
    }
}
