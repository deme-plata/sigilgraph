//! Block timestamps — the two rules a proof-of-work chain needs before difficulty may be derived from time
//! (2026-11-12, lane sigil-2maker-1112; dormant like the rest of this crate until an epoch-2 genesis wires it).
//!
//! WHY: [`crate::difficulty::expected_target`] reads the window's earliest and latest `timestamp_ms` at face value.
//! Nothing checked those stamps, so ONE block stamped far in the future (or far in the past) stretches the observed
//! timespan to the `MAX_ADJUSTMENT_FACTOR` clamp and makes the next window up to 4× easier for everyone — a single
//! miner could do it with one block (`one_lying_stamp_moves_difficulty_without_these_rules` pins the attack).
//!
//! The rules (Bitcoin's and Kaspa's shape, SIGIL's numbers as devnet candidates):
//! 1. **After the past median** — a block's stamp must be strictly greater than the median of the newest
//!    [`MEDIAN_TIME_WINDOW`] stamps in its validated DAG past. Deterministic: every node computes the same median
//!    from the same past, so a violation is a permanent refusal ([`TimestampVerdict::NotAfterMedian`]). A miner
//!    who back-dates can only go as far back as the median, which honest blocks keep moving forward.
//! 2. **Not too far ahead of the clock** — at most [`MAX_FUTURE_DRIFT_MS`] ahead of the receiving node's clock. This
//!    reads a LOCAL clock, so it must never be a permanent refusal (a node with a slow clock would fork itself off):
//!    the verdict is "hold it and look again after `wait_ms`" ([`TimestampVerdict::TooFarInFuture`]).
//! Together they bound what one lying stamp can do to the difficulty window to the drift tolerance, which is small
//! next to the window's span (10 s against ~300 s at 8 blocks/s).
//!
//! Exact integer math, no I/O, no floats, no env overrides. Must be differential-tested against the pinned Kaspa
//! past-median-time + timestamp-deviation rules before mainnet (see the crate doc).

/// How many of the newest past stamps the median is taken over — Kaspa's past-median-time sample count. At 8
/// blocks/s that is the last ~33 s of the DAG past (devnet candidate).
pub const MEDIAN_TIME_WINDOW: usize = 263;

/// How far ahead of the receiving node's clock a stamp may be before the block is held. NTP keeps internet hosts
/// within ~1 s; 10 s is generous for that and small against the ~300 s difficulty window (devnet candidate).
pub const MAX_FUTURE_DRIFT_MS: u64 = 10_000;

/// What a node does with a block's timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimestampVerdict {
    /// Both rules hold.
    Ok,
    /// Stamp is not after the past median — invalid on every node, permanently.
    NotAfterMedian { stamp_ms: u64, median_ms: u64 },
    /// Stamp is ahead of THIS node's clock by more than the drift tolerance — hold the block, retry after `wait_ms`.
    /// Never a permanent refusal (it depends on the local clock).
    TooFarInFuture { stamp_ms: u64, now_ms: u64, wait_ms: u64 },
}

impl TimestampVerdict {
    /// True for the one verdict that is the same on every node and so may refuse a block for good.
    pub fn is_permanent_refusal(&self) -> bool {
        matches!(self, TimestampVerdict::NotAfterMedian { .. })
    }
}

/// The past median time: the LOWER median of the newest [`MEDIAN_TIME_WINDOW`] stamps in `past` (any order — the
/// newest are found by value, so the caller need not sort; duplicates count). `None` for an empty past (genesis).
/// Lower median for an even count, so every node picks the same element.
pub fn past_median_time(past: &[u64]) -> Option<u64> {
    if past.is_empty() {
        return None;
    }
    let mut v = past.to_vec();
    v.sort_unstable();
    let newest = &v[v.len().saturating_sub(MEDIAN_TIME_WINDOW)..];
    Some(newest[(newest.len() - 1) / 2])
}

/// Judge a block's stamp against its DAG past's stamps and the receiving node's clock. Rule 1 (deterministic) is
/// checked first: a block that breaks it is refused whatever the clock says.
pub fn check_timestamp(stamp_ms: u64, past: &[u64], now_ms: u64) -> TimestampVerdict {
    if let Some(median_ms) = past_median_time(past) {
        if stamp_ms <= median_ms {
            return TimestampVerdict::NotAfterMedian { stamp_ms, median_ms };
        }
    }
    let limit = now_ms.saturating_add(MAX_FUTURE_DRIFT_MS);
    if stamp_ms > limit {
        return TimestampVerdict::TooFarInFuture { stamp_ms, now_ms, wait_ms: stamp_ms - limit };
    }
    TimestampVerdict::Ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::difficulty::{expected_target, TargetSample, DIFFICULTY_WINDOW, TARGET_BLOCK_INTERVAL_MS};
    use num_bigint::BigUint;

    const T0: u64 = 1_794_500_000_000;

    /// Honest stamps: one block every 125 ms.
    fn honest(n: usize) -> Vec<u64> {
        (0..n as u64).map(|i| T0 + i * TARGET_BLOCK_INTERVAL_MS).collect()
    }

    #[test]
    fn median_is_the_lower_median_of_the_newest_window_in_any_order() {
        assert_eq!(past_median_time(&[]), None);
        assert_eq!(past_median_time(&[7]), Some(7));
        assert_eq!(past_median_time(&[4, 1, 3, 2]), Some(2), "lower median of an even count");
        // Only the newest MEDIAN_TIME_WINDOW count: 1,000 old stamps at 0 cannot drag the median down.
        let mut past = vec![0u64; 1_000];
        past.extend(honest(MEDIAN_TIME_WINDOW));
        let m = past_median_time(&past).unwrap();
        assert_eq!(m, T0 + ((MEDIAN_TIME_WINDOW as u64 - 1) / 2) * TARGET_BLOCK_INTERVAL_MS);
        // Order does not matter.
        let mut rev = past.clone();
        rev.reverse();
        assert_eq!(past_median_time(&rev), Some(m));
    }

    #[test]
    fn an_honest_next_block_passes() {
        let past = honest(MEDIAN_TIME_WINDOW);
        let next = *past.last().unwrap() + TARGET_BLOCK_INTERVAL_MS;
        assert_eq!(check_timestamp(next, &past, next), TimestampVerdict::Ok);
        // A node whose clock runs 5 s behind still accepts it (inside the drift tolerance).
        assert_eq!(check_timestamp(next, &past, next - 5_000), TimestampVerdict::Ok);
        // Genesis (empty past) has no median rule.
        assert_eq!(check_timestamp(T0, &[], T0), TimestampVerdict::Ok);
    }

    #[test]
    fn a_back_dated_block_is_refused_on_every_node() {
        let past = honest(MEDIAN_TIME_WINDOW);
        let median = past_median_time(&past).unwrap();
        for stamp in [median, median - 1, T0 - 3_600_000, 0] {
            let v = check_timestamp(stamp, &past, T0 + 60_000);
            assert_eq!(v, TimestampVerdict::NotAfterMedian { stamp_ms: stamp, median_ms: median });
            assert!(v.is_permanent_refusal());
        }
        // One past the median is allowed — the rule bounds how far back, it does not demand the newest stamp.
        assert_eq!(check_timestamp(median + 1, &past, T0 + 60_000), TimestampVerdict::Ok);
    }

    #[test]
    fn a_future_block_is_held_not_refused() {
        let past = honest(MEDIAN_TIME_WINDOW);
        let now = *past.last().unwrap();
        let stamp = now + MAX_FUTURE_DRIFT_MS + 2_500;
        let v = check_timestamp(stamp, &past, now);
        assert_eq!(v, TimestampVerdict::TooFarInFuture { stamp_ms: stamp, now_ms: now, wait_ms: 2_500 });
        assert!(!v.is_permanent_refusal(), "a local-clock verdict must never refuse for good");
        // After waiting `wait_ms`, the same block passes on the same node.
        assert_eq!(check_timestamp(stamp, &past, now + 2_500), TimestampVerdict::Ok);
        // Exactly at the tolerance is still fine.
        assert_eq!(check_timestamp(now + MAX_FUTURE_DRIFT_MS, &past, now), TimestampVerdict::Ok);
    }

    #[test]
    fn the_median_rule_wins_over_a_fast_local_clock() {
        // Rule 1 is checked first: a back-dated block stays refused even if this node's clock is far ahead.
        let past = honest(MEDIAN_TIME_WINDOW);
        let median = past_median_time(&past).unwrap();
        assert!(check_timestamp(median, &past, u64::MAX).is_permanent_refusal());
    }

    fn window_with_last(stamp_of_last: u64) -> Vec<TargetSample> {
        let target = crate::difficulty::initial_target();
        let mut w: Vec<TargetSample> =
            honest(DIFFICULTY_WINDOW).into_iter().map(|t| TargetSample { timestamp_ms: t, target }).collect();
        w.last_mut().unwrap().timestamp_ms = stamp_of_last;
        w
    }

    /// The attack these rules exist for, measured on the merged difficulty rule: one block stamped an hour ahead
    /// makes the next target the 4× clamp easier. Under the drift rule that block is held until the hour has passed
    /// on the receiving node's clock, and the most an accepted stamp can lie by is MAX_FUTURE_DRIFT_MS: ~3 %
    /// against the ~300 s window.
    #[test]
    fn one_lying_stamp_moves_difficulty_without_these_rules() {
        let honest_last = T0 + (DIFFICULTY_WINDOW as u64 - 1) * TARGET_BLOCK_INTERVAL_MS;
        let base = BigUint::from_bytes_be(&expected_target(&window_with_last(honest_last)));
        let lied = BigUint::from_bytes_be(&expected_target(&window_with_last(honest_last + 3_600_000)));
        assert_eq!(lied, base.clone() * 4u32, "one stamp an hour ahead = the 4× clamp, easier for everyone");

        // With the rules: the hour-ahead block is held on an honest clock ...
        let past = honest(DIFFICULTY_WINDOW - 1);
        assert!(matches!(check_timestamp(honest_last + 3_600_000, &past, honest_last), TimestampVerdict::TooFarInFuture { .. }));
        // ... and the worst stamp that IS accepted moves the target by at most the drift over the window's span.
        let worst = honest_last + MAX_FUTURE_DRIFT_MS;
        assert_eq!(check_timestamp(worst, &past, honest_last), TimestampVerdict::Ok);
        let bounded = BigUint::from_bytes_be(&expected_target(&window_with_last(worst)));
        let span = (DIFFICULTY_WINDOW as u64 - 1) * TARGET_BLOCK_INTERVAL_MS;
        // bounded / base = (span + drift) / span, exact up to integer division in the rule.
        assert!(bounded.clone() * span <= base.clone() * (span + MAX_FUTURE_DRIFT_MS));
        assert!(bounded * span * 1_000u32 >= base * (span + MAX_FUTURE_DRIFT_MS) * 999u32);
        assert!(MAX_FUTURE_DRIFT_MS * 100 / span <= 4, "drift stays a few percent of the window");
    }
}
