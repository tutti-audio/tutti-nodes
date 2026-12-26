//! The control values a node last did its costly work for.

/// Remembers the control values a node last worked for, to skip the work while none moves.
///
/// A filter, say, computes its coefficients from its cutoff and resonance. That is costly, and
/// gives the same result for the same values.
///
/// # Examples
///
/// A cutoff and a resonance:
///
/// ```
/// use tutti_nodes_control::DesignedValues;
///
/// let mut designed = DesignedValues::new([1_000.0, 0.7]);
/// assert!(!designed.update([1_000.0, 0.7])); // nothing moved
/// assert!(designed.update([2_000.0, 0.7])); // design again
/// assert!(!designed.update([2_000.0, 0.7]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DesignedValues<const N: usize> {
    bits: [u64; N],
}

impl<const N: usize> DesignedValues<N> {
    /// Creates the record of work done for `values`.
    ///
    /// See [`DesignedValues`] for an example.
    #[must_use]
    pub fn new(values: [f64; N]) -> Self {
        Self {
            bits: values.map(f64::to_bits),
        }
    }

    /// Records `values`, and returns whether they differ from the last ones.
    ///
    /// They are compared bit for bit, so 0.0 and -0.0 differ and a NaN equals the same NaN.
    ///
    /// See [`DesignedValues`] for an example.
    pub fn update(&mut self, values: [f64; N]) -> bool {
        let bits = values.map(f64::to_bits);
        let moved = bits != self.bits;
        self.bits = bits;
        moved
    }
}
