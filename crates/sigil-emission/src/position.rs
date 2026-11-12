//! REWARD BY POSITION — the block subsidy as a rule every node computes (epoch-2; 2026-11-12).
//!
//! Why this exists. The live controller ([`crate::controller`]) STEERS the reward: it reads a wall
//! clock, a locally smoothed block rate and a floating-point correction, so two honest nodes do not
//! get the same number for the same block. That is fine while followers copy the block-maker's
//! figure; it cannot be a validity rule once anyone may make blocks. The validated-blocks checker
//! therefore only bounds the coinbase at `ABSOLUTE_MAX_REWARD_PER_BLOCK` (2 SIGIL) — 192 times the
//! schedule (open-block-making review, finding F3/F7).
//!
//! The rule here needs nothing but the block's POSITION — how many rewarded blocks came before it —
//! and one network constant, the number of blocks in an era. No clock, no rate estimate, no floats,
//! no supply input, no state: a pure function, identical on every node and in every language.
//!
//! It is the SAME schedule the controller aims at, restated per block instead of per second:
//! era `k` has the budget `ERA_0_TOTAL >> k` (era 0 = half the cap) and lasts `blocks_per_era`
//! blocks, i.e. 4 Julian years at the network's target block rate. Real time follows the block
//! rate, which the difficulty rule holds near its target (as in Bitcoin).
//!
//! The subsidy is defined through the CUMULATIVE curve, not by dividing the era budget per block:
//!
//! ```text
//! released(p)  = Σ_{k < era(p)} budget(k)  +  floor( budget(era(p)) · into_era(p) / blocks_per_era )
//! subsidy(p)   = released(p + 1) − released(p)
//! ```
//!
//! so every era pays out EXACTLY its budget (blocks differ by at most one glyph), the total can
//! never exceed the sum of the budgets — which is below `MAX_SUPPLY` by construction — and there is
//! no rounding dust to steer and no minimum reward to enforce. Late eras, whose budget is smaller
//! than their block count, pay one glyph on some blocks and nothing on the rest.
//!
//! Dormant: no consensus caller. It becomes a rule only when an epoch-2 genesis names it.

use crate::controller::{ERA_0_TOTAL, NUM_ERAS, SECONDS_PER_HALVING};

/// Blocks in one era (4 Julian years) for a network whose target block interval is
/// `target_interval_ms`. 125 ms (8 blocks/s) → 1,009,843,200; 1,000 ms → 126,230,400.
/// A zero interval is meaningless and answers 0 (every caller treats 0 as "no schedule").
pub const fn blocks_per_era(target_interval_ms: u64) -> u64 {
    if target_interval_ms == 0 {
        return 0;
    }
    // 126,230,400 s × 1,000 fits u64 with room to spare.
    SECONDS_PER_HALVING * 1_000 / target_interval_ms
}

/// The emission budget of era `k`: `ERA_0_TOTAL >> k`, and nothing from era 64 on.
pub const fn era_budget(k: u64) -> u128 {
    if k >= NUM_ERAS {
        0
    } else {
        ERA_0_TOTAL >> k
    }
}

/// Everything all 64 eras can ever release: `Σ floor(ERA_0_TOTAL / 2^k)`. Strictly below
/// `MAX_SUPPLY` (the halving series never reaches twice its first term).
pub fn total_schedule() -> u128 {
    (0..NUM_ERAS).map(era_budget).sum()
}

/// Glyphs released by the first `position` rewarded blocks (positions `0 .. position`).
/// Monotone, exact, and capped at [`total_schedule`]. `blocks_per_era == 0` releases nothing.
pub fn released_before(position: u64, blocks_per_era: u64) -> u128 {
    if blocks_per_era == 0 {
        return 0;
    }
    let era = position / blocks_per_era;
    if era >= NUM_ERAS {
        return total_schedule();
    }
    let into_era = (position % blocks_per_era) as u128;
    let full: u128 = (0..era).map(era_budget).sum();
    // budget ≤ 1.05e17, into_era < 2^64 → the product is far below u128::MAX.
    full + era_budget(era) * into_era / blocks_per_era as u128
}

/// The subsidy of the rewarded block at `position` (the first one is position 0).
pub fn subsidy_at(position: u64, blocks_per_era: u64) -> u128 {
    let next = match position.checked_add(1) {
        Some(n) => released_before(n, blocks_per_era),
        // The very last representable position: nothing is left to release after it.
        None => total_schedule(),
    };
    next - released_before(position, blocks_per_era)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::split_block_reward;
    use sigil_state::MAX_SUPPLY;

    /// 8 blocks a second — today's g3 rate.
    const B8: u64 = blocks_per_era(125);
    /// 1 block a second — the rate the review proposes for the first open epoch.
    const B1: u64 = blocks_per_era(1_000);

    #[test]
    fn the_era_length_is_four_julian_years_of_blocks() {
        assert_eq!(B8, 1_009_843_200);
        assert_eq!(B1, 126_230_400);
        assert_eq!(blocks_per_era(0), 0);
    }

    /// The rule reproduces what the live network pays today: about 0.0104 SIGIL a block at 8/s
    /// (measured 2026-10-30) and 0.0832 SIGIL a second (measured 2026-11-12: 0.08319).
    #[test]
    fn it_pays_what_the_network_pays_today() {
        let per_block_8 = subsidy_at(0, B8);
        assert!((103_976_538..=103_976_539).contains(&per_block_8), "got {per_block_8}");
        let per_block_1 = subsidy_at(0, B1);
        assert!((831_812_305..=831_812_306).contains(&per_block_1), "got {per_block_1}"); // 1.05e17 / 126,230,400 = 831,812,305.1
        // Same coins per second at either rate, to within one glyph per block.
        let eight_blocks: u128 = (0..8).map(|p| subsidy_at(p, B8)).sum();
        assert!(eight_blocks.abs_diff(per_block_1) <= 8, "{eight_blocks} vs {per_block_1}");
    }

    #[test]
    fn every_era_pays_exactly_its_budget_and_halves() {
        for b in [B8, B1, 1_000, 7] {
            assert_eq!(released_before(0, b), 0);
            assert_eq!(released_before(b, b), era_budget(0), "era 0 pays exactly half the cap");
            assert_eq!(released_before(2 * b, b), era_budget(0) + era_budget(1));
            assert_eq!(era_budget(1), era_budget(0) / 2);
            // The first block of era 1 pays half of the first block of era 0 (± 1 glyph).
            assert!(subsidy_at(b, b).abs_diff(subsidy_at(0, b) / 2) <= 1);
        }
    }

    #[test]
    fn the_total_never_reaches_the_cap() {
        let total = total_schedule();
        assert!(total < MAX_SUPPLY, "{total} must stay below the cap {MAX_SUPPLY}");
        // …and misses it by less than one SIGIL (the tail of the halving series + flooring).
        assert!(MAX_SUPPLY - total < 10u128.pow(10), "missing {}", MAX_SUPPLY - total);
        for b in [B8, B1, 3] {
            assert_eq!(released_before(u64::MAX, b), total, "nothing is released past the last era");
            assert_eq!(subsidy_at(u64::MAX, b), 0);
        }
    }

    /// The subsidies of ANY run of blocks add up to the cumulative curve — so it cannot matter how
    /// many makers produced them, in what order they were found, or how the run is cut into pieces.
    #[test]
    fn subsidies_sum_to_the_curve_over_any_range() {
        let b = 1_000u64; // a small era so the walk crosses several halvings
        let mut seed = 0x5161_1e55_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed >> 33
        };
        for _ in 0..200 {
            let start = next() % (70 * b);
            let len = next() % 3_000;
            let sum: u128 = (start..start + len).map(|p| subsidy_at(p, b)).sum();
            assert_eq!(sum, released_before(start + len, b) - released_before(start, b));
        }
        // Monotone: a later position never has released less.
        let mut prev = 0u128;
        for p in (0..70 * b).step_by(137) {
            let r = released_before(p, b);
            assert!(r >= prev);
            prev = r;
        }
    }

    /// With ten decimals the schedule runs until an era's budget is a single glyph: era 56. After
    /// that there is nothing left to pay. (At either rate that is 228 years; "64 eras" is nominal.)
    #[test]
    fn the_last_glyph_leaves_in_era_56() {
        assert_eq!(era_budget(56), 1);
        assert_eq!(era_budget(57), 0);
        for b in [B8, B1] {
            let after_56 = released_before(57 * b, b);
            assert_eq!(after_56, total_schedule());
            assert!(released_before(56 * b, b) < after_56, "era 56 still pays its one glyph");
        }
    }

    /// The four lanes split a position's subsidy with nothing created or lost.
    #[test]
    fn the_lanes_split_a_subsidy_exactly() {
        for p in [0u64, 1, B1 - 1, B1, 5 * B1 + 17, 40 * B1] {
            let r = subsidy_at(p, B1);
            assert_eq!(split_block_reward(r).total(), r);
        }
    }
}
