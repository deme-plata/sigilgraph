//! Block WORK — the integer amount of expected hashing a difficulty target represents:
//! `W(T) = floor(2^256 / (T + 1))`. Accumulated chain work is the sum of block works. Arbitrary
//! precision (`num-bigint`) — no overflow, no saturating truncation. This is the quantity
//! GHOSTDAG fork choice compares: the braid with the heaviest *verified* work wins.

use num_bigint::BigUint;
use num_traits::One;

/// 2^256 as a `BigUint`.
fn two_pow_256() -> BigUint {
    BigUint::one() << 256
}

/// The work a single valid block of difficulty `target` represents: `floor(2^256 / (target + 1))`.
///
/// A lower target (harder to hit) means more work. `target` is 32 bytes unsigned big-endian and is
/// nonzero for any valid block (enforced by `PowV2Header::validate_shape`); work is maximal only at
/// the degenerate `target = 0`. Work is taken from the *required* target, never from how unusually
/// low a winning digest happened to be — so a miner gains nothing by withholding an ordinary win.
pub fn block_work(target: &[u8; 32]) -> BigUint {
    let t = BigUint::from_bytes_be(target);
    two_pow_256() / (t + BigUint::one())
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_traits::Zero;
    use sigil_header::pow_v2::POW_LIMIT;

    #[test]
    fn the_easiest_target_is_the_least_work() {
        // target = POW_LIMIT (2^255 - 1): W = floor(2^256 / 2^255) = 2.
        assert_eq!(block_work(&POW_LIMIT), BigUint::from(2u32));
    }

    #[test]
    fn harder_targets_are_strictly_more_work() {
        let easy = POW_LIMIT; // ~2^255
        let mut mid = POW_LIMIT;
        mid[0] = 0x3f; // ~2^254, about half ⇒ about double the work
        let hardest = {
            let mut t = [0u8; 32];
            t[31] = 1; // target == 1 ⇒ W = 2^256/2 = 2^255
            t
        };
        assert!(block_work(&mid) > block_work(&easy));
        assert!(block_work(&hardest) > block_work(&mid));
        assert!(!block_work(&hardest).is_zero());
    }

    #[test]
    fn accumulated_work_is_just_summation() {
        let one = block_work(&POW_LIMIT);
        let total: BigUint = [POW_LIMIT, POW_LIMIT, POW_LIMIT].iter().map(block_work).sum();
        assert_eq!(total, one * BigUint::from(3u32));
    }
}
