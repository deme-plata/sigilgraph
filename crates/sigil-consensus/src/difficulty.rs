//! Difficulty — the required TARGET a node DERIVES from the validated DAG past, so a miner can
//! never set its own difficulty (self-reported hashrate is never an input). Window-based retarget:
//! average the window's targets, scale by the observed-vs-expected timespan, clamp both the
//! adjustment and the result; bootstrap to a fixed target until enough history exists. Exact
//! integer math — identical on every node.
//!
//! See the crate doc: these are devnet candidates and SIGIL's own retarget shape, to be
//! differential-tested against the pinned Kaspa DAA before mainnet.

use num_bigint::BigUint;
use num_traits::{One, Zero};
use sigil_header::pow_v2::POW_LIMIT;

/// Target mean block interval — 125 ms = 8 blocks/second (devnet candidate).
pub const TARGET_BLOCK_INTERVAL_MS: u64 = 125;
/// Number of blocks sampled for one retarget window (~5 min at 8/s; devnet candidate, pending the
/// sampled sparse-window port).
pub const DIFFICULTY_WINDOW: usize = 2_400;
/// Below this many samples, use [`initial_target`] (bootstrap).
pub const MIN_HISTORY: usize = 240;
/// One window cannot move difficulty by more than this factor (observed-timespan clamp).
pub const MAX_ADJUSTMENT_FACTOR: u64 = 4;
/// Bootstrap: expected hashes per block win at the chosen launch hashrate (Codex §7 estimate,
/// ~10 MH/s · 8 wins/s ⇒ ~1.25M hashes/win). Replace with a measured full-template benchmark.
pub const INITIAL_EXPECTED_HASHES_PER_WIN: u64 = 1_250_000;

/// One block in the retarget window: its timestamp and the target it was mined against.
#[derive(Clone, Copy, Debug)]
pub struct TargetSample {
    /// Block timestamp, milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    /// The difficulty target the block was mined against (32 bytes unsigned big-endian).
    pub target: [u8; 32],
}

fn two_pow_256() -> BigUint {
    BigUint::one() << 256
}

/// The bootstrap target used until `MIN_HISTORY` samples exist: `floor(2^256 / expected_hashes) - 1`,
/// clamped to `POW_LIMIT`.
pub fn initial_target() -> [u8; 32] {
    let t = two_pow_256() / BigUint::from(INITIAL_EXPECTED_HASHES_PER_WIN);
    let t = if t > BigUint::one() { t - BigUint::one() } else { BigUint::one() };
    clamp_to_pow_limit(t)
}

/// The required target for a block whose validated DAG-past retarget window is `window`. Only the
/// targets and the min/max timestamps are used, so it is robust to the exact sample order. Fewer
/// than [`MIN_HISTORY`] samples → [`initial_target`].
///
/// `new = avg_target · observed_timespan / expected_timespan`, with the observed timespan clamped to
/// `[expected/K, expected·K]` and the result clamped to `[1, POW_LIMIT]`. Blocks arriving faster
/// than schedule (observed < expected) lower the target (harder); slower raises it (easier).
pub fn expected_target(window: &[TargetSample]) -> [u8; 32] {
    let n = window.len();
    if n < MIN_HISTORY {
        return initial_target();
    }
    let sum: BigUint = window.iter().map(|s| BigUint::from_bytes_be(&s.target)).sum();
    let avg = sum / BigUint::from(n as u64);

    let min_ts = window.iter().map(|s| s.timestamp_ms).min().unwrap();
    let max_ts = window.iter().map(|s| s.timestamp_ms).max().unwrap();
    let observed = max_ts.saturating_sub(min_ts).max(1);
    let expected = ((n as u64 - 1) * TARGET_BLOCK_INTERVAL_MS).max(1);

    let lo = (expected / MAX_ADJUSTMENT_FACTOR).max(1);
    let hi = expected.saturating_mul(MAX_ADJUSTMENT_FACTOR);
    let observed = observed.clamp(lo, hi);

    let new = avg * BigUint::from(observed) / BigUint::from(expected);
    clamp_to_pow_limit(new)
}

/// Clamp a target to `[1, POW_LIMIT]` and return it as 32 big-endian bytes.
fn clamp_to_pow_limit(t: BigUint) -> [u8; 32] {
    let limit = BigUint::from_bytes_be(&POW_LIMIT);
    let t = if t.is_zero() {
        BigUint::one()
    } else if t > limit {
        limit
    } else {
        t
    };
    to_be_32(&t)
}

/// A `BigUint` known to be ≤ 2^256-1 as 32 big-endian bytes, left-padded with zeros.
fn to_be_32(n: &BigUint) -> [u8; 32] {
    let b = n.to_bytes_be();
    let mut out = [0u8; 32];
    let len = b.len().min(32);
    out[32 - len..].copy_from_slice(&b[b.len() - len..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` samples spread evenly over `span_ms`, all mined against `target`.
    fn window(n: usize, target: [u8; 32], span_ms: u64) -> Vec<TargetSample> {
        let denom = (n as u64 - 1).max(1);
        (0..n)
            .map(|i| TargetSample {
                timestamp_ms: 1_000_000 + span_ms * i as u64 / denom,
                target,
            })
            .collect()
    }

    fn big(t: &[u8; 32]) -> BigUint {
        BigUint::from_bytes_be(t)
    }

    #[test]
    fn short_history_uses_the_bootstrap_target() {
        let w = window(MIN_HISTORY - 1, POW_LIMIT, 1_000);
        assert_eq!(expected_target(&w), initial_target());
        let t = big(&initial_target());
        assert!(t > BigUint::zero() && t <= big(&POW_LIMIT));
    }

    #[test]
    fn on_schedule_keeps_the_target_about_the_same() {
        let mut target = [0u8; 32];
        target[0] = 0x40; // ~2^254, comfortably below POW_LIMIT
        let expected_span = (DIFFICULTY_WINDOW as u64 - 1) * TARGET_BLOCK_INTERVAL_MS;
        let w = window(DIFFICULTY_WINDOW, target, expected_span);
        // observed == expected ⇒ new == avg == target.
        assert_eq!(expected_target(&w), target);
    }

    #[test]
    fn faster_blocks_make_it_harder_slower_make_it_easier() {
        let mut target = [0u8; 32];
        target[2] = 0x01; // ~2^240, small enough that ×4 stays below POW_LIMIT
        let expected_span = (DIFFICULTY_WINDOW as u64 - 1) * TARGET_BLOCK_INTERVAL_MS;

        // twice as fast ⇒ target roughly halves (harder)
        let fast = expected_target(&window(DIFFICULTY_WINDOW, target, expected_span / 2));
        assert!(big(&fast) < big(&target), "fast blocks must lower the target");

        // far too slow ⇒ clamped to ×4 easier, never above POW_LIMIT
        let slow = expected_target(&window(DIFFICULTY_WINDOW, target, expected_span * 100));
        assert!(big(&slow) > big(&target), "slow blocks must raise the target");
        assert!(big(&slow) <= big(&POW_LIMIT), "target never exceeds POW_LIMIT");
        assert!(big(&slow) <= big(&target) * BigUint::from(MAX_ADJUSTMENT_FACTOR), "adjustment is clamped");
    }

    #[test]
    fn the_result_is_always_in_range_and_deterministic() {
        let mut target = [0u8; 32];
        target[1] = 0x7f;
        let w = window(DIFFICULTY_WINDOW, target, 999_999);
        let a = expected_target(&w);
        let b = expected_target(&w);
        assert_eq!(a, b, "deterministic");
        let t = big(&a);
        assert!(t > BigUint::zero() && t <= big(&POW_LIMIT));
    }
}
