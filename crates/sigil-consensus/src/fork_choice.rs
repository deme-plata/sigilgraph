//! Work-weighted fork choice (brick 5A) — the rule that lets the braid pick a winner with no
//! trusted producer: the branch carrying the most *verified* proof-of-work wins. Pure and
//! deterministic, matching the existing `sigil_dagknight::ghostdag::select_tip` convention exactly
//! — **more work wins; on an exact tie, the lower block hash wins** — but computed with real
//! arbitrary-precision work (`num-bigint`), because true 256-bit block work and its accumulation
//! overflow the braid's current `u128 blue_work`. Widening the braid to carry this is the wiring
//! step that follows; this module is the rule it will carry.

use crate::work::block_work;
use num_bigint::BigUint;
use num_traits::Zero;

/// The total verified work on a branch: the sum of each block's [`block_work`]. Arbitrary precision
/// — a long chain of hard blocks exceeds `u128`, so saturating there would silently misjudge the
/// heaviest branch. `targets` are the per-block difficulty targets along the branch.
pub fn cumulative_work<'a>(targets: impl IntoIterator<Item = &'a [u8; 32]>) -> BigUint {
    targets.into_iter().map(block_work).fold(BigUint::zero(), |acc, w| acc + w)
}

/// Should candidate `b` replace the current best `a` as the selected tip? The exact rule the braid
/// uses: `b` wins if it carries strictly more work, or ties on work and has the lower hash. Pure
/// comparison, so the result is independent of the order candidates are presented in.
pub fn b_beats_a(a_work: &BigUint, a_hash: &[u8; 32], b_work: &BigUint, b_hash: &[u8; 32]) -> bool {
    b_work > a_work || (b_work == a_work && b_hash < a_hash)
}

/// The selected tip among `candidates` (each a `(cumulative_work, block_hash)`): the heaviest
/// verified work, lower hash breaking an exact tie. `None` for an empty set. Deterministic and
/// order-independent — every honest node, given the same candidate set, chooses the same tip.
pub fn select_tip(candidates: &[(BigUint, [u8; 32])]) -> Option<[u8; 32]> {
    candidates.iter().reduce(|a, b| {
        if b_beats_a(&a.0, &a.1, &b.0, &b.1) {
            b
        } else {
            a
        }
    }).map(|(_, h)| *h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigil_header::pow_v2::POW_LIMIT;

    fn hash(byte: u8) -> [u8; 32] {
        [byte; 32]
    }

    #[test]
    fn more_work_wins_regardless_of_hash() {
        let light = BigUint::from(10u32);
        let heavy = BigUint::from(1000u32);
        // b heavier than a → b wins, even with a higher hash.
        assert!(b_beats_a(&light, &hash(0x01), &heavy, &hash(0xff)));
        // b lighter than a → a stays, even with a lower hash.
        assert!(!b_beats_a(&heavy, &hash(0xff), &light, &hash(0x01)));
    }

    #[test]
    fn an_exact_tie_breaks_on_the_lower_hash() {
        let w = BigUint::from(500u32);
        assert!(b_beats_a(&w, &hash(0x80), &w, &hash(0x10)), "equal work, lower hash b wins");
        assert!(!b_beats_a(&w, &hash(0x10), &w, &hash(0x80)), "equal work, higher hash b loses");
    }

    #[test]
    fn cumulative_work_exceeds_u128_without_overflow() {
        // target = 1 ⇒ W = 2^255 per block; a few of those blow past u128 (max ~3.4e38 ≈ 2^128).
        let hard = {
            let mut t = [0u8; 32];
            t[31] = 1;
            t
        };
        let total = cumulative_work([&hard, &hard, &hard]);
        assert_eq!(total, block_work(&hard) * BigUint::from(3u32));
        assert!(total > BigUint::from(u128::MAX), "real accumulated work must survive past u128");
    }

    #[test]
    fn select_tip_is_deterministic_and_order_independent() {
        // Three branches; the middle one is heaviest.
        let a = (cumulative_work([&POW_LIMIT, &POW_LIMIT]), hash(0x30)); // 2 easy blocks
        let mut hard = POW_LIMIT;
        hard[0] = 0x01; // much harder ⇒ far more work
        let b = (cumulative_work([&hard, &hard, &hard]), hash(0x20)); // heaviest
        let c = (cumulative_work([&POW_LIMIT]), hash(0x10)); // 1 easy block

        let want = hash(0x20);
        assert_eq!(select_tip(&[a.clone(), b.clone(), c.clone()]), Some(want));
        // Any order gives the same answer.
        assert_eq!(select_tip(&[c, b, a]), Some(want));
        assert_eq!(select_tip(&[]), None);
    }

    #[test]
    fn a_tie_in_select_tip_picks_the_lower_hash() {
        let w = cumulative_work([&POW_LIMIT, &POW_LIMIT]);
        let hi = (w.clone(), hash(0x90));
        let lo = (w, hash(0x11));
        assert_eq!(select_tip(&[hi.clone(), lo.clone()]), Some(hash(0x11)));
        assert_eq!(select_tip(&[lo, hi]), Some(hash(0x11)));
    }
}
