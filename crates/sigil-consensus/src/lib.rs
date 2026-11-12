//! SIGIL epoch-2 consensus core (2026-10-30) — pure, deterministic PoW operations for Option A
//! (hash-only permissionless PoW): the integer WORK a block's target represents, and the difficulty
//! TARGET every node derives from the DAG's validated past, so a miner can never set its own
//! difficulty. No I/O, no floats, no env overrides; it imports no node or API code. Dormant until a
//! fresh epoch-2 genesis wires it in.
//!
//! HONESTY NOTE: the retarget here has the correct SHAPE (window-average target scaled by
//! observed-vs-expected timespan, clamped, with a bootstrap) and exact integer math — but it is
//! SIGIL's own engine. It MUST be differential-tested against the pinned Kaspa DAA (kip-0004 +
//! rusty-kaspa `difficulty.rs` / `window.rs`) before mainnet. The sampled sparse window, the
//! minimum-timestamp removal are the remaining hardening deltas (the past-median-time + future-drift rules
//! landed in `timestamp.rs`, 2026-11-12), to be tracked
//! in docs/consensus-v2/UPSTREAM.lock with a frozen commit SHA, license and golden vectors.

#![forbid(unsafe_code)]

pub mod difficulty;
pub mod fork_choice;
pub mod timestamp;
pub mod work;
