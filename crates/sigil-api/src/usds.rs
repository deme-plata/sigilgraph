//! usds.rs — the wallet-authenticated USDS mint/redeem surface.
//!
//! Same shape as [`crate::send::SendBridge`] / [`crate::dex::DexBridge`]:
//! authenticate an RPC-style signed message here, hand the producer a
//! ready-to-include [`SigilTx`]. All the real math (the 105% collateral
//! buffer + the sigil-bank protocol fee) lives in `sigil_usds::plan_mint` /
//! `plan_redeem`, which `apply_tx` calls when the tx is actually applied —
//! this bridge adds no new consensus logic, only the authenticate-and-queue
//! step, same division of labor as every other bridge in this crate. See
//! `send` module docs for why a confirm-on-settle pending pool (not a
//! pop-once queue) is required on this braid.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sigil_header::{PubKeyBytes, SigScheme, SignatureBytes};
use sigil_state::WalletId;
use sigil_tx::{SigilTx, SignedTx};

use crate::hex32;

/// **The retry budget is bounded by FINALITY, not by wall-clock guesswork.**
/// A pending tx retires only via `confirm_applied`, which the producer calls only
/// for a candidate that has landed on the SETTLED spine — and settlement is gated on
/// `Braid::finalized_height()` = `tip - final_depth`, with `final_depth = 512`
/// (`sigil_dagknight::BraidConfig`). At the rate this network actually produces —
/// **measured 6.28 blk/s live on Epsilon, 2026-08-26** — that is `512 / 6.28 =`
/// **~81.5 seconds** before a freshly-proposed candidate can settle *at the very best*.
///
/// The previous value here was **60s**, i.e. BELOW that floor: a tx gave up ~21s before
/// the earliest instant it could possibly land, so it was not a race or an edge case —
/// nothing submitted through this path could ever complete. That is exactly how the
/// SIGIL->Polygon bridge went its entire life without minting once
/// (`✗ bridge lock gave up after 402 attempts / 60.1s`, vault balance `0`), and how
/// shielded registration never landed a note before its own 2026-08-24 fix.
///
/// The old doc comment claimed "a fresh candidate is minted roughly every producer tick,
/// tens of ms — a generous multi-second budget". **That mental model was the bug.** The
/// offer cadence is one per CANDIDATE MINT (measured ~6.7/s, matching the block rate),
/// and the thing being waited on is finality, not ticks.
///
/// 2_400s (40 min) is the value `shielded.rs` already settled on, and gives real margin
/// over the WORST case rather than the happy path: `computed_final` additionally clamps
/// the finality line to `pending_floor - 1`, so a single pending block whose parent never
/// arrives stalls finality for minutes until the `pending_max_tip_lag` / `max_window`
/// escape hatches fire.
///
/// `MAX_ATTEMPTS` is sized so it cannot become the new accidental limiter — at ~9 offers/s
/// worst case, covering 2_400s needs ~21.6k. It is a runaway backstop; `MAX_AGE` is
/// deliberately the binding bound, because that is the one tied to finality.
/// (This is not hypothetical: `shielded.rs` raised MAX_AGE to 2_400s on 2026-08-24 but
/// left `MAX_ATTEMPTS = 600`, so it simply started dying at 92s instead of 60s —
/// `✗ shielded tx gave up after 600 attempts / 92.0s`, observed live.)
const MAX_ATTEMPTS: u32 = 30_000;
/// How long a pending tx may stay pending before it is dropped. Must exceed the
/// finality lag documented on `MAX_ATTEMPTS` above.
const MAX_AGE: Duration = Duration::from_secs(2_400);

struct Pending {
    /// What goes into the block. For mint/redeem/transfer the placeholder form ([`to_signed`]); for a master's
    /// issue/retire (usdsIssuer-20261206) the master's OWN signature, which the block carries so every node can
    /// check it again.
    stx: SignedTx,
    tx_hash: [u8; 32],
    attempts: u32,
    first_seen: Instant,
}

/// Authenticated, not-yet-confirmed USDS mint/redeem/transfer actions, plus
/// the per-wallet replay guard (shared across all actions — same "one
/// watermark per wallet" reasoning as `DexBridge`).
///
/// **Keyed by `(tx_hash, req_nonce)`, not by `tx_hash` alone** — the same
/// fix `send.rs` took on 2026-09-02. A `SigilTx` carries no nonce, so two
/// identical actions (same wallet, same amount) hash identically; keying on
/// the hash alone made the second one a silent no-op that still answered
/// `ok:true` with a real-looking txid. Two receipts, one transfer.
/// `confirm_applied` retires ONE entry per settled hash, oldest first.
pub struct UsdsBridge {
    pending: Mutex<HashMap<([u8; 32], u64), Pending>>,
    nonce_watermark: Mutex<HashMap<WalletId, u64>>,
}

impl Default for UsdsBridge {
    fn default() -> Self {
        Self { pending: Mutex::new(HashMap::new()), nonce_watermark: Mutex::new(HashMap::new()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsdsBridgeError {
    BadFromAddress,
    BadToAddress,
    ZeroAmount,
    BadSignatureEncoding,
    SignatureInvalid,
    ReplayedNonce,
    /// usdsIssuer-20261206: the request is not an issue or retire (only those travel with the master's signature).
    NotAnIssuerAction,
    /// usdsIssuer-20261206: another request with this issue number is already waiting for a block on this node.
    IssueNumberWaiting,
}

impl UsdsBridgeError {
    pub fn message(self) -> &'static str {
        match self {
            UsdsBridgeError::BadFromAddress => "from must be a 64-hex address",
            UsdsBridgeError::BadToAddress => "to must be a 64-hex address",
            UsdsBridgeError::ZeroAmount => "amount must be > 0",
            UsdsBridgeError::BadSignatureEncoding => "sig must be 128 hex chars (64 bytes)",
            UsdsBridgeError::SignatureInvalid => "signature does not match the sending wallet",
            UsdsBridgeError::ReplayedNonce => "req_nonce must be greater than the last accepted nonce for this wallet",
            UsdsBridgeError::NotAnIssuerAction => "only a USDS issue or retire travels with the master's own signature",
            UsdsBridgeError::IssueNumberWaiting => "another request with this issue number is already waiting for a block; wait for it to land (GET /v1/usds/issuer shows the next number)",
        }
    }
}

fn verify_sig(actor: &WalletId, msg: &str, sig_hex: &str) -> Result<(), UsdsBridgeError> {
    let sig_hex = sig_hex.strip_prefix("0x").unwrap_or(sig_hex);
    let sig_bytes = hex::decode(sig_hex).map_err(|_| UsdsBridgeError::BadSignatureEncoding)?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| UsdsBridgeError::BadSignatureEncoding)?;
    let vk = VerifyingKey::from_bytes(actor).map_err(|_| UsdsBridgeError::SignatureInvalid)?;
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify(msg.as_bytes(), &sig).map_err(|_| UsdsBridgeError::SignatureInvalid)
}

fn check_nonce(watermark: &Mutex<HashMap<WalletId, u64>>, from: WalletId, req_nonce: u64) -> Result<(), UsdsBridgeError> {
    let mut wm = watermark.lock().unwrap();
    let last = wm.get(&from).copied().unwrap_or(0);
    if req_nonce <= last {
        return Err(UsdsBridgeError::ReplayedNonce);
    }
    wm.insert(from, req_nonce);
    Ok(())
}

fn to_signed(tx: SigilTx) -> SignedTx {
    let payer = tx.fee_payer();
    SignedTx {
        tx,
        from_pubkey: payer,
        nonce: 0,
        sig_scheme: SigScheme::Ed25519Hot,
        sig: SignatureBytes(vec![0u8; SigScheme::Ed25519Hot.expected_sig_len()]),
        pubkey: PubKeyBytes(Vec::new()),
    }
}

impl UsdsBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// `sigil-rpc/v1|usds_mint|{from}|{sigil_amount}|nonce={req_nonce}`
    pub fn submit_mint(
        &self,
        from_hex: &str,
        sigil_amount: u128,
        sig_hex: &str,
        req_nonce: u64,
    ) -> Result<[u8; 32], UsdsBridgeError> {
        let from = hex32(from_hex).ok_or(UsdsBridgeError::BadFromAddress)?;
        if sigil_amount == 0 {
            return Err(UsdsBridgeError::ZeroAmount);
        }
        let msg = format!("sigil-rpc/v1|usds_mint|{from_hex}|{sigil_amount}|nonce={req_nonce}");
        verify_sig(&from, &msg, sig_hex)?;
        check_nonce(&self.nonce_watermark, from, req_nonce)?;

        let tx = SigilTx::UsdsMint { from, sigil_amount, fee: 0 };
        Ok(self.queue(tx, req_nonce))
    }

    /// A plain USDS transfer, wallet-signed. Consensus accepts a transparent
    /// non-native `Send` from `sigil_usds::USDS_LIVE_HEIGHT` on (before that
    /// `apply_tx` refuses it as `TokenSendNotActive`, and the producer never
    /// includes it). Fee 0: the fee is native and this route exists for
    /// wallets that hold only USDS (a welfare recipient, a coin claimant).
    /// Message: `sigil-rpc/v1|usds_transfer|{from}|{to}|{amount}|nonce={req_nonce}`.
    pub fn submit_transfer(
        &self,
        from_hex: &str,
        to_hex: &str,
        amount: u128,
        sig_hex: &str,
        req_nonce: u64,
    ) -> Result<[u8; 32], UsdsBridgeError> {
        let from = hex32(from_hex).ok_or(UsdsBridgeError::BadFromAddress)?;
        let to = hex32(to_hex).ok_or(UsdsBridgeError::BadToAddress)?;
        if amount == 0 {
            return Err(UsdsBridgeError::ZeroAmount);
        }
        let msg = format!("sigil-rpc/v1|usds_transfer|{from_hex}|{to_hex}|{amount}|nonce={req_nonce}");
        verify_sig(&from, &msg, sig_hex)?;
        check_nonce(&self.nonce_watermark, from, req_nonce)?;

        let tx = SigilTx::Send { from, to, amount, token: sigil_usds::USDS, fee: 0 };
        Ok(self.queue(tx, req_nonce))
    }

    /// `sigil-rpc/v1|usds_redeem|{from}|{usds_amount}|nonce={req_nonce}`
    pub fn submit_redeem(
        &self,
        from_hex: &str,
        usds_amount: u128,
        sig_hex: &str,
        req_nonce: u64,
    ) -> Result<[u8; 32], UsdsBridgeError> {
        let from = hex32(from_hex).ok_or(UsdsBridgeError::BadFromAddress)?;
        if usds_amount == 0 {
            return Err(UsdsBridgeError::ZeroAmount);
        }
        let msg = format!("sigil-rpc/v1|usds_redeem|{from_hex}|{usds_amount}|nonce={req_nonce}");
        verify_sig(&from, &msg, sig_hex)?;
        check_nonce(&self.nonce_watermark, from, req_nonce)?;

        let tx = SigilTx::UsdsRedeem { from, usds_amount, fee: 0 };
        Ok(self.queue(tx, req_nonce))
    }

    fn queue(&self, tx: SigilTx, req_nonce: u64) -> [u8; 32] {
        // `check_nonce` already guarantees (wallet, req_nonce) is fresh, so
        // (hash, req_nonce) is fresh too: this insert never no-ops.
        self.queue_signed(to_signed(tx), req_nonce)
    }

    fn queue_signed(&self, stx: SignedTx, key_nonce: u64) -> [u8; 32] {
        let tx_hash = stx.tx.hash();
        self.pending.lock().unwrap().insert((tx_hash, key_nonce), Pending {
            stx,
            tx_hash,
            attempts: 0,
            first_seen: Instant::now(),
        });
        tx_hash
    }

    /// usdsIssuer-20261206: a master's issue/retire with its signature, checked here the way every follower checks
    /// it (`SignedTx::verify_signature`: the master's Ed25519 key over `sigil_tx::wallet_auth::wallet_message`, which
    /// names the chain tag and the issue number). Whether it fits the chain — issuer mode, master, tag, next number,
    /// purpose, balances — is the caller's dry run against the tip; the block applies the same checks again.
    pub fn issuer_signed(tx: SigilTx, nonce: u64, sig_hex: &str) -> Result<SignedTx, UsdsBridgeError> {
        if !matches!(tx, SigilTx::UsdsIssue { .. } | SigilTx::UsdsRetire { .. }) {
            return Err(UsdsBridgeError::NotAnIssuerAction);
        }
        let sig_hex = sig_hex.strip_prefix("0x").unwrap_or(sig_hex);
        let sig: [u8; 64] = hex::decode(sig_hex)
            .map_err(|_| UsdsBridgeError::BadSignatureEncoding)?
            .try_into()
            .map_err(|_| UsdsBridgeError::BadSignatureEncoding)?;
        let stx = SignedTx::wallet_signed(tx, nonce, sig).ok_or(UsdsBridgeError::NotAnIssuerAction)?;
        stx.verify_signature().map_err(|_| UsdsBridgeError::SignatureInvalid)?;
        Ok(stx)
    }

    /// Queue a verified issue/retire from [`Self::issuer_signed`]. Keyed by its issue number: posting the same signed
    /// request twice is ONE entry (the chain could apply it only once anyway), and a DIFFERENT request with a number
    /// that is already waiting here is refused — only one of the two could ever land, and the master should know
    /// which one before it happens.
    pub fn submit_issuer(&self, stx: SignedTx) -> Result<[u8; 32], UsdsBridgeError> {
        let n = stx.nonce;
        let hash = stx.tx.hash();
        let taken = self.pending.lock().unwrap().values().any(|p| {
            p.stx.sig_scheme == SigScheme::WalletMessageEd25519 && p.stx.nonce == n && p.tx_hash != hash
        });
        if taken {
            return Err(UsdsBridgeError::IssueNumberWaiting);
        }
        Ok(self.queue_signed(stx, n))
    }

    /// Snapshot every still-pending mint/redeem for the producer's CURRENT
    /// mint attempt — same non-destructive shape as every other bridge here.
    pub fn snapshot_for_mint(&self) -> Vec<SignedTx> {
        let mut guard = self.pending.lock().unwrap();
        let mut out = Vec::with_capacity(guard.len());
        guard.retain(|(hash, _), p| {
            if p.attempts >= MAX_ATTEMPTS || p.first_seen.elapsed() >= MAX_AGE {
                eprintln!(
                    "\u{2717} usds action gave up after {} attempts / {:.1}s (still not landed) hash={}",
                    p.attempts, p.first_seen.elapsed().as_secs_f64(), hex::encode(hash)
                );
                return false;
            }
            p.attempts += 1;
            out.push(p.stx.clone());
            true
        });
        // usdsIssuer-20261206: the master's issues/retires must land in number order (each must be exactly the next
        // one), so they go last and ascending; everything else keeps its order (a stable sort, all at key 0).
        out.sort_by_key(|s| if s.sig_scheme == SigScheme::WalletMessageEd25519 { s.nonce } else { 0 });
        out
    }

    /// Retire ONE pending entry per settled hash (oldest first) — two
    /// identical actions are two entries, and one settlement retires one.
    pub fn confirm_applied(&self, hashes: &[[u8; 32]]) {
        if hashes.is_empty() {
            return;
        }
        let mut guard = self.pending.lock().unwrap();
        for h in hashes {
            let victim = guard
                .iter()
                .filter(|(_, p)| p.tx_hash == *h)
                .min_by_key(|(_, p)| p.first_seen)
                .map(|(k, _)| *k);
            if let Some(k) = victim {
                guard.remove(&k);
            }
        }
    }

    pub fn pending_len(&self) -> usize {
        self.pending.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signer() -> (ed25519_dalek::SigningKey, WalletId) {
        let sk = ed25519_dalek::SigningKey::generate(&mut rand::rngs::OsRng);
        let addr = sk.verifying_key().to_bytes();
        (sk, addr)
    }

    fn sign(sk: &ed25519_dalek::SigningKey, msg: &str) -> String {
        use ed25519_dalek::Signer;
        hex::encode(sk.sign(msg.as_bytes()).to_bytes())
    }

    #[test]
    fn a_correctly_signed_mint_is_accepted_and_queued() {
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let msg = format!("sigil-rpc/v1|usds_mint|{from_hex}|1000|nonce=1");
        let sig = sign(&sk, &msg);

        let bridge = UsdsBridge::new();
        let hash = bridge.submit_mint(&from_hex, 1000, &sig, 1).unwrap();
        assert_eq!(bridge.pending_len(), 1);

        let snap = bridge.snapshot_for_mint();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].tx.hash(), hash);
        assert!(snap[0].precheck().is_ok(), "placeholder-signed tx must pass precheck");
        match &snap[0].tx {
            SigilTx::UsdsMint { from: f, sigil_amount, .. } => {
                assert_eq!(*f, from);
                assert_eq!(*sigil_amount, 1000);
            }
            other => panic!("expected UsdsMint, got {other:?}"),
        }
        assert_eq!(bridge.pending_len(), 1, "NOT destructive");
    }

    #[test]
    fn a_correctly_signed_redeem_is_accepted_and_queued() {
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let msg = format!("sigil-rpc/v1|usds_redeem|{from_hex}|500|nonce=1");
        let sig = sign(&sk, &msg);

        let bridge = UsdsBridge::new();
        let hash = bridge.submit_redeem(&from_hex, 500, &sig, 1).unwrap();
        let snap = bridge.snapshot_for_mint();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].tx.hash(), hash);
        match &snap[0].tx {
            SigilTx::UsdsRedeem { from: f, usds_amount, .. } => {
                assert_eq!(*f, from);
                assert_eq!(*usds_amount, 500);
            }
            other => panic!("expected UsdsRedeem, got {other:?}"),
        }
    }

    #[test]
    fn confirm_applied_retires_only_the_named_hashes() {
        let (sk1, from1) = signer();
        let (sk2, from2) = signer();
        let from1_hex = hex::encode(from1);
        let from2_hex = hex::encode(from2);
        let msg1 = format!("sigil-rpc/v1|usds_mint|{from1_hex}|10|nonce=1");
        let msg2 = format!("sigil-rpc/v1|usds_mint|{from2_hex}|20|nonce=1");
        let sig1 = sign(&sk1, &msg1);
        let sig2 = sign(&sk2, &msg2);

        let bridge = UsdsBridge::new();
        let h1 = bridge.submit_mint(&from1_hex, 10, &sig1, 1).unwrap();
        let h2 = bridge.submit_mint(&from2_hex, 20, &sig2, 1).unwrap();
        assert_eq!(bridge.pending_len(), 2);

        bridge.confirm_applied(&[h2]);
        assert_eq!(bridge.pending_len(), 1);
        let snap = bridge.snapshot_for_mint();
        assert_eq!(snap[0].tx.hash(), h1);
    }

    #[test]
    fn a_tampered_amount_fails_verification() {
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let msg = format!("sigil-rpc/v1|usds_mint|{from_hex}|1000|nonce=1");
        let sig = sign(&sk, &msg);

        let bridge = UsdsBridge::new();
        let err = bridge.submit_mint(&from_hex, 9_000_000, &sig, 1).unwrap_err();
        assert_eq!(err, UsdsBridgeError::SignatureInvalid);
        assert_eq!(bridge.pending_len(), 0);
    }

    #[test]
    fn someone_elses_signature_cannot_authorize_a_mint() {
        let (_attacker_sk, attacker_addr) = signer();
        let (victim_sk, _victim_addr) = signer();
        let attacker_hex = hex::encode(attacker_addr);
        let msg = format!("sigil-rpc/v1|usds_mint|{attacker_hex}|500|nonce=1");
        let sig = sign(&victim_sk, &msg);

        let bridge = UsdsBridge::new();
        let err = bridge.submit_mint(&attacker_hex, 500, &sig, 1).unwrap_err();
        assert_eq!(err, UsdsBridgeError::SignatureInvalid);
    }

    #[test]
    fn a_replayed_nonce_is_rejected_even_with_a_valid_signature() {
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let msg = format!("sigil-rpc/v1|usds_mint|{from_hex}|10|nonce=5");
        let sig = sign(&sk, &msg);

        let bridge = UsdsBridge::new();
        bridge.submit_mint(&from_hex, 10, &sig, 5).unwrap();
        let err = bridge.submit_mint(&from_hex, 10, &sig, 5).unwrap_err();
        assert_eq!(err, UsdsBridgeError::ReplayedNonce);
    }

    #[test]
    fn zero_amount_is_rejected_before_touching_the_pending_pool() {
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let msg = format!("sigil-rpc/v1|usds_mint|{from_hex}|0|nonce=1");
        let sig = sign(&sk, &msg);

        let bridge = UsdsBridge::new();
        assert_eq!(
            bridge.submit_mint(&from_hex, 0, &sig, 1).unwrap_err(),
            UsdsBridgeError::ZeroAmount
        );
    }

    #[test]
    fn two_identical_mints_are_two_entries_and_settle_one_at_a_time() {
        // The duplicate-payment bug class (send.rs, 2026-09-02): same wallet,
        // same amount, two nonces → two DISTINCT pending entries, and one
        // settlement retires exactly one of them.
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let bridge = UsdsBridge::new();
        let h1 = bridge.submit_mint(&from_hex, 10, &sign(&sk, &format!("sigil-rpc/v1|usds_mint|{from_hex}|10|nonce=1")), 1).unwrap();
        let h2 = bridge.submit_mint(&from_hex, 10, &sign(&sk, &format!("sigil-rpc/v1|usds_mint|{from_hex}|10|nonce=2")), 2).unwrap();
        assert_eq!(h1, h2, "content-addressed: identical actions hash identically");
        assert_eq!(bridge.pending_len(), 2, "…but they are two actions");
        assert_eq!(bridge.snapshot_for_mint().len(), 2);
        bridge.confirm_applied(&[h1]);
        assert_eq!(bridge.pending_len(), 1, "one settlement retires ONE");
        bridge.confirm_applied(&[h1]);
        assert_eq!(bridge.pending_len(), 0);
    }

    #[test]
    fn a_correctly_signed_transfer_queues_a_usds_send() {
        let (sk, from) = signer();
        let from_hex = hex::encode(from);
        let to_hex = "22".repeat(32);
        let msg = format!("sigil-rpc/v1|usds_transfer|{from_hex}|{to_hex}|250|nonce=1");
        let sig = sign(&sk, &msg);
        let bridge = UsdsBridge::new();
        let hash = bridge.submit_transfer(&from_hex, &to_hex, 250, &sig, 1).unwrap();
        let snap = bridge.snapshot_for_mint();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].tx.hash(), hash);
        match &snap[0].tx {
            SigilTx::Send { from: f, to, amount, token, fee } => {
                assert_eq!(*f, from);
                assert_eq!(hex::encode(to), to_hex);
                assert_eq!(*amount, 250);
                assert_eq!(*token, sigil_usds::USDS, "must move USDS, never native");
                assert_eq!(*fee, 0);
            }
            other => panic!("expected Send, got {other:?}"),
        }
        // A mint signature cannot authorize a transfer (distinct message tag).
        let mint_sig = sign(&sk, &format!("sigil-rpc/v1|usds_mint|{from_hex}|250|nonce=2"));
        assert_eq!(bridge.submit_transfer(&from_hex, &to_hex, 250, &mint_sig, 2).unwrap_err(), UsdsBridgeError::SignatureInvalid);
        assert_eq!(bridge.submit_transfer(&from_hex, "nope", 1, &sig, 3).unwrap_err(), UsdsBridgeError::BadToAddress);
    }

    /// usdsIssuer-20261206: an issue travels with the master's own signature, queued once, in number order.
    #[test]
    fn a_master_signed_issue_is_queued_with_its_signature_in_number_order() {
        use ed25519_dalek::Signer;
        let (sk, master) = signer();
        let chain = [0x7Au8; 32];
        let issue = |amount: u128| SigilTx::UsdsIssue { authority: master, to: [0x22; 32], amount, purpose: "faucet".into(), chain, fee: 0 };
        let sig_for = |tx: &SigilTx, n: u64| sign(&sk, &sigil_tx::wallet_auth::wallet_message(tx, n).unwrap());
        let bridge = UsdsBridge::new();
        // numbers 2 and 1, posted out of order; number 2 twice
        for n in [2u64, 1, 2] {
            let tx = issue(100 * n as u128);
            let stx = UsdsBridge::issuer_signed(tx.clone(), n, &sig_for(&tx, n)).expect("the master's signature verifies");
            bridge.submit_issuer(stx).expect("queued (the repeat is the same request)");
        }
        assert_eq!(bridge.pending_len(), 2, "the same signed request twice is one entry");
        // a DIFFERENT request with a number that is already waiting: refused, so only one can ever be in flight
        let other_two = issue(999);
        let stx = UsdsBridge::issuer_signed(other_two.clone(), 2, &sig_for(&other_two, 2)).unwrap();
        assert_eq!(bridge.submit_issuer(stx).unwrap_err(), UsdsBridgeError::IssueNumberWaiting);
        assert_eq!(bridge.pending_len(), 2);
        let snap = bridge.snapshot_for_mint();
        assert_eq!(snap.iter().map(|s| s.nonce).collect::<Vec<_>>(), vec![1, 2], "number order");
        for s in &snap {
            assert_eq!(s.sig_scheme, SigScheme::WalletMessageEd25519, "the block carries the master's signature");
            assert!(s.verify_signature().is_ok(), "and a follower can check it");
        }
        // another key, a tampered amount, a non-issuer action: refused at the door
        let (other, _) = signer();
        let tx = issue(5);
        let theirs = hex::encode(other.sign(sigil_tx::wallet_auth::wallet_message(&tx, 3).unwrap().as_bytes()).to_bytes());
        assert_eq!(UsdsBridge::issuer_signed(tx.clone(), 3, &theirs).unwrap_err(), UsdsBridgeError::SignatureInvalid);
        let good = sig_for(&tx, 3);
        assert_eq!(UsdsBridge::issuer_signed(issue(6), 3, &good).unwrap_err(), UsdsBridgeError::SignatureInvalid);
        assert_eq!(UsdsBridge::issuer_signed(tx.clone(), 4, &good).unwrap_err(), UsdsBridgeError::SignatureInvalid, "the number is signed");
        let send = SigilTx::Send { from: master, to: [0x22; 32], amount: 1, token: sigil_usds::USDS, fee: 0 };
        assert_eq!(UsdsBridge::issuer_signed(send, 3, &good).unwrap_err(), UsdsBridgeError::NotAnIssuerAction);
        assert_eq!(UsdsBridge::issuer_signed(tx, 3, "zz").unwrap_err(), UsdsBridgeError::BadSignatureEncoding);
    }

    #[test]
    fn malformed_addresses_and_signatures_are_rejected_cleanly() {
        let bridge = UsdsBridge::new();
        assert_eq!(
            bridge.submit_mint("not-hex", 1, &"00".repeat(64), 1).unwrap_err(),
            UsdsBridgeError::BadFromAddress
        );
        let ok32 = "11".repeat(32);
        assert_eq!(
            bridge.submit_mint(&ok32, 1, "zz", 1).unwrap_err(),
            UsdsBridgeError::BadSignatureEncoding
        );
    }
}
