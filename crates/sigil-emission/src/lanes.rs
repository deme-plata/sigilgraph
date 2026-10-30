//! EMISSION V2 — the lane split for epoch-2 permissionless proof-of-work (2026-10-30).
//!
//! The supply cap (21M SIGIL) and the halving curve are UNCHANGED — the per-block reward `R`
//! still comes from [`crate::controller::EmissionController`]. This module only decides **who,
//! inside each block, receives `R`**: the four lanes below partition every block's reward.
//!
//!   ⚙️ Work          — the miner who solved the block's hash (PoW/ASIC), ∝ hashpower, Bitcoin-style.
//!   📱 Participation  — a hardware-blind stake/VRF lottery among light participants (a phone's lane).
//!   🛠 Dev/master     — unchanged from today's `sigil_bank::MASTER_MINING_FEE_BPS`.
//!   🌱 Commons        — unchanged from today's `sigil_bank::COMMONS_MINING_FEE_BPS`.
//!
//! Pure, deterministic integer math — identical on every node, no floats, no env overrides. There
//! is NO consensus caller yet: this is the epoch-2 reward policy, dormant until a fresh epoch-2
//! genesis wires it in. See `EMISSION-V2-SPEC.md` in the lane root.

use sigil_state::SIGIL_DECIMALS;

/// 1 SIGIL in glyphs (base units): 10^`SIGIL_DECIMALS` = 10,000,000,000.
pub const GLYPHS_PER_SIGIL: u128 = 10u128.pow(SIGIL_DECIMALS);

/// Basis-point denominator — 100 % = 10,000 bps.
pub const BPS_DENOM: u128 = 10_000;

/// ⚙️ Work lane (PoW/ASIC) — the block's hash solver. 50.00 %.
pub const WORK_LANE_BPS: u128 = 5_000;
/// 📱 Participation lane — the hardware-blind stake/VRF lottery. 43.80 %.
pub const PARTICIPATION_LANE_BPS: u128 = 4_380;
/// 🛠 Dev/master lane — same bps as `sigil_bank::MASTER_MINING_FEE_BPS`. 5.00 %.
pub const DEV_LANE_BPS: u128 = 500;
/// 🌱 Commons lane — same bps as `sigil_bank::COMMONS_MINING_FEE_BPS`. 1.20 %.
pub const COMMONS_LANE_BPS: u128 = 120;

// The four lanes PARTITION the whole block reward, so they MUST sum to 100 %. A build that
// breaks this fails here, not on chain.
const _: () =
    assert!(WORK_LANE_BPS + PARTICIPATION_LANE_BPS + DEV_LANE_BPS + COMMONS_LANE_BPS == BPS_DENOM);

/// Per-wallet weight cap in the participation lottery — 10,000 SIGIL. Holdings above this earn no
/// extra tickets, so a whale cannot swallow the phone lane.
pub const PARTICIPATION_WEIGHT_CAP: u128 = 10_000 * GLYPHS_PER_SIGIL;

/// How one block's reward is divided among the four lanes (glyphs). Always sums to the input reward.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LaneSplit {
    pub work: u128,
    pub participation: u128,
    pub dev: u128,
    pub commons: u128,
}
impl LaneSplit {
    /// The four lanes recombined — must equal the reward that produced this split.
    pub fn total(&self) -> u128 {
        self.work + self.participation + self.dev + self.commons
    }
}

/// Split one block's reward into the four lanes.
///
/// Dev, commons and participation are each `floor(reward · bps / 10_000)`; the **Work lane takes
/// the remainder**, so the four always sum to exactly `reward_glyphs` — no glyph is created or
/// destroyed, and the rounding dust lands in the security lane, never in a treasury.
pub fn split_block_reward(reward_glyphs: u128) -> LaneSplit {
    // floor(reward · bps / 10_000). reward ≤ MAX_SUPPLY (2.1e17) · 10_000 = 2.1e21 ≪ u128::MAX.
    let part = |bps: u128| reward_glyphs * bps / BPS_DENOM;
    let participation = part(PARTICIPATION_LANE_BPS);
    let dev = part(DEV_LANE_BPS);
    let commons = part(COMMONS_LANE_BPS);
    let work = reward_glyphs - participation - dev - commons; // remainder → work ⇒ exact sum
    LaneSplit { work, participation, dev, commons }
}

/// A wallet's weight (lottery tickets, in glyphs) in the participation lane: its stake, capped at
/// `cap_glyphs` (normally [`PARTICIPATION_WEIGHT_CAP`]).
///
/// 🪤 A cap resists whales but invites Sybil splitting (break 10×cap into 10 capped wallets). Pure
/// stake can be whale-resistant OR Sybil-resistant, not both; true fairness needs a scarce
/// non-stake identity signal (deferred). Capped is the testnet starting point — see the spec.
pub fn participation_weight(stake_glyphs: u128, cap_glyphs: u128) -> u128 {
    stake_glyphs.min(cap_glyphs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigil_state::MAX_SUPPLY;

    #[test]
    fn split_always_sums_to_the_reward_exactly() {
        // Including the awkward magnitudes: 0, 1 glyph, the live reward, 2 SIGIL, the whole cap,
        // and a value chosen to lose dust in every flooring division.
        let live = 104_000_000u128; // ~0.0104 SIGIL, measured on g3 2026-10-30
        for r in [0u128, 1, 7, 10_000, MIN_REWARD(), live, 2 * GLYPHS_PER_SIGIL, 10_001, 99_999, MAX_SUPPLY] {
            let s = split_block_reward(r);
            assert_eq!(s.total(), r, "lanes must sum to the reward exactly (r={r})");
        }
    }

    // MIN_REWARD lives in the controller; re-expose the value locally so this test is self-contained.
    #[allow(non_snake_case)]
    fn MIN_REWARD() -> u128 { 100_000 }

    #[test]
    fn a_clean_reward_hits_the_exact_percentages() {
        // 10,000 glyphs splits with no rounding: 5000 / 4380 / 500 / 120.
        let s = split_block_reward(10_000);
        assert_eq!(s, LaneSplit { work: 5_000, participation: 4_380, dev: 500, commons: 120 });
    }

    #[test]
    fn the_work_lane_absorbs_the_rounding_dust() {
        // 10,001 glyphs: the three floored lanes stay at their 10,000-floor, work gets the extra.
        let s = split_block_reward(10_001);
        assert_eq!(s.participation, 4_380);
        assert_eq!(s.dev, 500);
        assert_eq!(s.commons, 120);
        assert_eq!(s.work, 5_001, "the remainder (+1) goes to the security lane, not a treasury");
        assert!(s.work >= 10_001 * WORK_LANE_BPS / BPS_DENOM, "work never earns less than its floor share");
    }

    #[test]
    fn participation_weight_is_stake_capped_at_the_cap() {
        let cap = PARTICIPATION_WEIGHT_CAP;
        assert_eq!(participation_weight(0, cap), 0);
        assert_eq!(participation_weight(5 * GLYPHS_PER_SIGIL, cap), 5 * GLYPHS_PER_SIGIL, "below cap: full stake");
        assert_eq!(participation_weight(cap, cap), cap, "at the cap: full cap");
        assert_eq!(participation_weight(1_000_000 * GLYPHS_PER_SIGIL, cap), cap, "a whale is clamped to the cap");
    }
}
