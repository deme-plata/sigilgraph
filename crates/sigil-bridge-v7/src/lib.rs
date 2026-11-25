//! sigil-bridge-v7 — the SIGIL ⇄ Polygon bridge for a v7-only, privacy-only chain (2026-11-25).
//!
//! The bridge inside `sigil-api` cannot run on sigil-g3: its vault makes 64-bit v1 notes the chain
//! refuses, and a lock could only spend a PUBLIC balance while every wallet keeps its coins
//! private. Here the vault is an ordinary v7 wallet with its own seed:
//!
//! * LOCK   = a normal private payment to the vault's SIGIL address, memo = the 0x address.
//! * MINT   = this program mints the same amount on Polygon, once, after the SIGIL finality
//!            certificate covers the note and every configured node holds it at that position.
//! * BURN   = `burn(amount, destSigilAddress)` on Polygon, taken only from finalized blocks and
//!            only when two independent RPC providers return the same log.
//! * UNLOCK = a normal private payment from the vault to that SIGIL address.
//!
//! No consensus change, no block-maker change, nothing on the node. What it does NOT remove: one
//! vault seed and one minter key. See [`policy`] for the one rule that holds at all times.

pub mod evm;
pub mod ledger;
pub mod memo;
pub mod policy;
pub mod service;
pub mod sigil;

/// SIGIL has 10 decimals (glyphs), the wrapped token 18.
pub const SHIFT: u128 = 100_000_000;
/// 1 SIGIL in glyphs.
pub const ONE: u128 = 10_000_000_000;

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// "12.5" — for people, never parsed back.
pub fn fmt_sigil(glyphs: u128) -> String {
    let (w, f) = (glyphs / ONE, glyphs % ONE);
    if f == 0 {
        return w.to_string();
    }
    format!("{w}.{f:010}").trim_end_matches('0').to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shift_matches_the_chain_s_decimals() {
        assert_eq!(super::SHIFT, 10u128.pow(18 - sigil_state::SIGIL_DECIMALS as u32));
        assert_eq!(super::ONE, 10u128.pow(sigil_state::SIGIL_DECIMALS as u32));
        assert_eq!(super::fmt_sigil(12_500_000_000), "1.25");
        assert_eq!(super::fmt_sigil(1), "0.0000000001");
        assert_eq!(super::fmt_sigil(30_000_000_000), "3");
    }
}
