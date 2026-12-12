//! A size in bytes that stops at the largest number instead of overflowing. Sizes come from a
//! phone's file listing, a backup's `run.json` or a disk; a damaged one can say anything, and
//! with overflow checks on (as the released app has them) adding a huge one would panic the job.

// Numbers and places in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use std::iter::Sum;
use std::ops::{Add, AddAssign};

/// A number of bytes. Adding saturates: a sum that would pass `u64::MAX` stays there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub u64);

impl Bytes {
    /// `n` kibibytes, as `df` and `du` count them.
    pub fn kib(n: u64) -> Bytes {
        Bytes(n.saturating_mul(1024))
    }

    /// What is left of `self` once `other` is taken away; none when `other` is more.
    pub fn less(self, other: Bytes) -> Bytes {
        Bytes(self.0.saturating_sub(other.0))
    }
}

impl From<u64> for Bytes {
    fn from(n: u64) -> Self {
        Bytes(n)
    }
}

impl From<Bytes> for u64 {
    fn from(b: Bytes) -> Self {
        b.0
    }
}

impl Add for Bytes {
    type Output = Bytes;
    fn add(self, other: Bytes) -> Bytes {
        Bytes(self.0.saturating_add(other.0))
    }
}

impl Add<u64> for Bytes {
    type Output = Bytes;
    fn add(self, other: u64) -> Bytes {
        Bytes(self.0.saturating_add(other))
    }
}

impl AddAssign for Bytes {
    fn add_assign(&mut self, other: Bytes) {
        self.0 = self.0.saturating_add(other.0);
    }
}

impl AddAssign<u64> for Bytes {
    fn add_assign(&mut self, other: u64) {
        self.0 = self.0.saturating_add(other);
    }
}

impl Sum for Bytes {
    fn sum<I: Iterator<Item = Bytes>>(sizes: I) -> Bytes {
        sizes.fold(Bytes(0), Add::add)
    }
}

impl Sum<u64> for Bytes {
    fn sum<I: Iterator<Item = u64>>(sizes: I) -> Bytes {
        sizes.fold(Bytes(0), Add::add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sum_past_the_largest_number_stays_there() {
        let mut total = Bytes(u64::MAX - 1);
        total += 5;
        assert_eq!(total, Bytes(u64::MAX));
        assert_eq!([u64::MAX, 1, 2].into_iter().sum::<Bytes>(), Bytes(u64::MAX));
        assert_eq!([Bytes(2), Bytes(3)].into_iter().sum::<Bytes>(), Bytes(5));
    }

    #[test]
    fn kibibytes_and_differences_never_overflow() {
        assert_eq!(Bytes::kib(3), Bytes(3072));
        assert_eq!(Bytes::kib(u64::MAX), Bytes(u64::MAX));
        assert_eq!(Bytes(5).less(Bytes(7)), Bytes(0));
        assert_eq!(Bytes(7).less(Bytes(5)), Bytes(2));
    }
}
