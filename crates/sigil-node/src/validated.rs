//! Validated blocks (roadmap step 4 — the permissionless core).
//!
//! From `sigil_header::VALIDATED_BLOCKS_ACTIVATION_HEIGHT` (r3 from genesis; dormant on g3/g2), a
//! follower stops trusting the producer's mutation list for TRANSPARENT money and instead proves the
//! block from its carried signed transactions. Private (shielded) and DEX mutations already
//! self-verify inside the chokepoint (STARK proofs / k-invariant / conservation), so this closes the
//! remaining gap: a block-maker must not be able to MINT native SIGIL beyond the schedule, or MOVE
//! anyone's transparent balance without their signature.
//!
//! Method — **balance-delta accounting**, chosen because the coinbase's per-miner split is
//! producer-local state a follower cannot re-derive (no share map in the block). Instead of
//! re-deriving the exact mutation list, we:
//!   1. bind the carried txs to `header.txs_merkle_root` (the header hash covers that root, so this
//!      pins which body belongs to this block — the 2026-10-09 "first copy wins" tampered-body class);
//!   2. verify every carried tx's signature;
//!   3. re-execute the carried txs on a clone of the PARENT state to get the native per-wallet delta
//!      that *signed transactions* account for (`udelta`);
//!   4. require the block's actual native per-wallet delta minus `udelta` — i.e. the coinbase — to be
//!      a NON-NEGATIVE credit for every wallet (no unexplained debit = no theft), summing to at most
//!      the deterministic `ABSOLUTE_MAX_REWARD_PER_BLOCK` (no over-mint). The constant is
//!      rate/clock-independent, so every honest node computes the identical bound — no split.
//!
//! Soundness: any wallet whose native balance drops must be a `udelta` debit (a signed spend); any
//! net native creation is bounded by the per-block ceiling. The coinbase's DISTRIBUTION among miners
//! stays the producer's prerogative (it is paying its own earned, bounded reward) — that cannot forge
//! or steal value.
//!
//! Not yet covered here (follow-ons, tracked in the plan): a consensus replay-nonce (needs the
//! producer to emit nonce bumps so roots stay symmetric — audit H5), and the rare self-send of this
//! block's own coinbase (a carried tx that spends coinbase funds would fail the pre-coinbase
//! re-execution; rejected with a clear log under the gate — handle before any g3 activation, which is
//! dormant). The per-block ceiling here is the loose, deterministic bound; the exact emission-curve
//! binding is a later step.

use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use sigil_emission::controller::ABSOLUTE_MAX_REWARD_PER_BLOCK;
use sigil_state::{SigilState, StateMutation, WalletId, NATIVE};

use crate::block::Block;

/// Recompute the sequential-BLAKE3 tx root the producer put in `header.txs_merkle_root`
/// (mirrors `mint.rs`: fold each `tx.hash()` in order). Pure.
pub fn txs_merkle_root(block: &Block) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    for t in &block.txs {
        h.update(&t.tx.hash());
    }
    *h.finalize().as_bytes()
}

/// Verify a block under the validated-blocks rule. `parent` is the state BEFORE the block applied;
/// `post` is the state AFTER `commit_state_transition` applied `block.transition`. Returns `Ok(())`
/// if the block is self-proving, `Err` (→ the caller turns it into STATE DIVERGENCE) otherwise.
pub fn verify_validated_block(parent: &SigilState, post: &SigilState, block: &Block, height: u64) -> Result<()> {
    // 1. Bind the carried txs to the signed header root. A block that carries NO txs has no body
    //    to bind — the header root is vestigial (and producers/test builders encode "empty"
    //    inconsistently as blake3("") or all-zeros), so skip the bind and let step 4 bound it. This
    //    is sound: with no signed txs, `udelta` is zero, so every native change is attributed to the
    //    coinbase, which step 4 requires to be a non-negative credit per wallet (a stripped debit →
    //    unexplained negative → reject) summing to ≤ the ceiling (a stripped transfer → over-mint →
    //    reject). The header hash also covers txs_merkle_root, so rewriting it breaks the producer sig.
    if !block.txs.is_empty() && txs_merkle_root(block) != block.header.txs_merkle_root {
        return Err(anyhow!(
            "validated block h={height}: carried txs do not match header.txs_merkle_root"
        ));
    }

    // 2. Every carried tx must carry a valid signature (the live apply path never re-checked this).
    for (i, tx) in block.txs.iter().enumerate() {
        // E2-min B1 (2026-12-07): a private payment or a withdrawal names no wallet and carries no
        // signature. Its proof is its authorisation (`SignedTx::precheck` says the same). It is not
        // waved through: step 3 re-runs it through the real chokepoint on THIS node, which verifies
        // the proof and fails the block if the proof does not hold.
        if matches!(tx.tx, sigil_tx::SigilTx::ShieldedSend { .. } | sigil_tx::SigilTx::Unshield { .. }) {
            continue;
        }
        tx.verify_signature()
            .map_err(|e| anyhow!("validated block h={height}: tx #{i} ({}) bad signature: {e}", hex::encode(tx.tx.hash())))?;
    }

    // 3. Re-execute the carried txs on a clone of the parent → the native delta signed txs explain.
    //    Each tx goes through the real `apply_tx_at` + chokepoint, exactly as the producer built it.
    let mut u = parent.clone();
    for tx in &block.txs {
        let res = sigil_tx::apply_tx_at(&u, tx, height)
            .map_err(|e| anyhow!("validated block h={height}: re-exec of tx {} failed (apply_tx): {e}", hex::encode(tx.tx.hash())))?;
        sigil_state::commit_state_transition(&mut u, &sigil_state::StateTransition { at_height: height, mutations: res.mutations }, height)
            .map_err(|e| anyhow!("validated block h={height}: re-exec of tx {} failed (commit): {e}", hex::encode(tx.tx.hash())))?;
    }

    // 4. Delta accounting over every wallet whose native balance the block or the re-execution
    //    touched (gathered from the SetBalance mutations on both sides — any native change IS a
    //    SetBalance). coinbase_credit[w] = block_delta[w] − udelta[w] must be ≥ 0 for every wallet,
    //    and Σ coinbase_credit ≤ the deterministic per-block ceiling.
    let mut wallets: BTreeMap<WalletId, ()> = BTreeMap::new();
    for m in &block.transition.mutations {
        match m {
            StateMutation::SetBalance { wallet, token, .. } if *token == NATIVE => {
                wallets.insert(*wallet, ());
            }
            // 2026-11-12: a deposit debits `from` INSIDE the chokepoint, with no `SetBalance` in the
            // list — so "any native change IS a SetBalance" was false, and a fabricated `Shield` of a
            // victim's balance (no signed tx carried) never entered this set: the block passed with
            // the victim drained into a note the maker chose (tooth
            // `forged_shield_of_a_victims_public_balance_is_rejected`, red before this arm). An honest
            // deposit is unaffected: its carried tx re-executes the same debit, so the credit is 0.
            StateMutation::Shield { from, .. } => {
                wallets.insert(*from, ());
            }
            _ => {}
        }
    }
    // u's native SetBalances too (a re-executed send credits a recipient the block prefix may also
    // have touched — make sure every such wallet is in the candidate set).
    // (We read balances directly below, so it is enough to also include each tx's parties.)
    for tx in &block.txs {
        wallets.insert(tx.from_pubkey, ());
        for w in tx_native_counterparties(&tx.tx) {
            wallets.insert(w, ());
        }
    }

    let mut total_coinbase: i128 = 0;
    for (w, _) in &wallets {
        let block_delta = post.balance_of(w, &NATIVE) as i128 - parent.balance_of(w, &NATIVE) as i128;
        let u_delta = u.balance_of(w, &NATIVE) as i128 - parent.balance_of(w, &NATIVE) as i128;
        let coinbase_credit = block_delta - u_delta;
        if coinbase_credit < 0 {
            return Err(anyhow!(
                "validated block h={height}: wallet {} loses {} native not explained by any signed tx (forged debit)",
                hex::encode(w), -coinbase_credit
            ));
        }
        total_coinbase += coinbase_credit;
    }
    if total_coinbase > ABSOLUTE_MAX_REWARD_PER_BLOCK as i128 {
        return Err(anyhow!(
            "validated block h={height}: coinbase mints {} native > per-block ceiling {} (forged mint)",
            total_coinbase, ABSOLUTE_MAX_REWARD_PER_BLOCK
        ));
    }
    Ok(())
}

/// Wallets (besides the fee payer) whose NATIVE balance a transparent tx moves — today just a
/// `Send`'s recipient. Shielded/DEX txs move no transparent third-party balance (their value lives
/// in the pool / pools, verified separately), so they contribute none.
fn tx_native_counterparties(tx: &sigil_tx::SigilTx) -> Vec<WalletId> {
    match tx {
        sigil_tx::SigilTx::Send { to, .. } => vec![*to],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    //! The teeth. A well-formed block must pass; the four ways a block-maker could cheat the
    //! transparent ledger — mint past the ceiling, debit a wallet it never got a signature from,
    //! lie about which body a signed header commits to, or carry a tx with a bad signature — must
    //! each be refused. These live INSIDE the crate so they can reach `crate::block::__test_chain`
    //! (the `pub(crate)` header fixture) and the verifier directly, with no live chain.
    use super::*;
    use crate::block::Block;
    use sigil_state::{commit_state_transition, SigilState, StateMutation, StateTransition};
    use sigil_tx::{ed25519_sign_tx, wallet_id_from_pubkey, SigilTx, SignedTx};

    const MINER: WalletId = [1u8; 32];
    const VICTIM: WalletId = [7u8; 32];
    /// 1 SIGIL at 10 decimals — a legal coinbase, comfortably under the 2-SIGIL per-block ceiling.
    const ONE_SIGIL: u128 = 10_000_000_000;

    /// A height-1 header from the test fixture, its body set to `muts`/`txs`, with the signed-tx
    /// root bound HONESTLY (so step 1 passes unless a test tampers it afterwards).
    fn block_with(muts: Vec<StateMutation>, txs: Vec<SignedTx>) -> Block {
        let mut b = crate::block::__test_chain(1).remove(0);
        b.transition = StateTransition { at_height: 1, mutations: muts };
        b.txs = txs;
        b.header.txs_merkle_root = txs_merkle_root(&b);
        b
    }

    /// The post-state a follower reaches: clone the parent and apply the block's claimed mutations
    /// through the REAL `commit_state_transition`, exactly as `commit_checked` does before verify.
    fn post_of(parent: &SigilState, block: &Block) -> SigilState {
        let mut p = parent.clone();
        commit_state_transition(&mut p, &block.transition, 1).expect("apply claimed transition");
        p
    }

    /// Give a wallet a starting NATIVE balance via the public commit path (genesis height 0).
    fn fund(state: &mut SigilState, wallet: WalletId, amount: u128) {
        let t = StateTransition {
            at_height: 0,
            mutations: vec![StateMutation::SetBalance { wallet, token: NATIVE, amount }],
        };
        commit_state_transition(state, &t, 0).expect("fund");
    }

    #[test]
    fn honest_coinbase_only_block_is_accepted() {
        let parent = SigilState::new();
        let block = block_with(
            vec![StateMutation::SetBalance { wallet: MINER, token: NATIVE, amount: ONE_SIGIL }],
            vec![],
        );
        let post = post_of(&parent, &block);
        verify_validated_block(&parent, &post, &block, 1)
            .expect("an honest coinbase-only block must pass the validated-blocks rule");
    }

    #[test]
    fn over_mint_beyond_the_ceiling_is_rejected() {
        let parent = SigilState::new();
        let block = block_with(
            vec![StateMutation::SetBalance {
                wallet: MINER,
                token: NATIVE,
                amount: ABSOLUTE_MAX_REWARD_PER_BLOCK as u128 + 1,
            }],
            vec![],
        );
        let post = post_of(&parent, &block);
        let err = verify_validated_block(&parent, &post, &block, 1).unwrap_err().to_string();
        assert!(err.contains("forged mint"), "expected a forged-mint rejection, got: {err}");
    }

    #[test]
    fn forged_debit_without_a_signed_tx_is_rejected() {
        // The producer pays itself a legal coinbase AND quietly debits a victim by 500, carrying
        // NO signed transaction that could authorise the debit.
        let mut parent = SigilState::new();
        fund(&mut parent, VICTIM, 1_000);
        let block = block_with(
            vec![
                StateMutation::SetBalance { wallet: MINER, token: NATIVE, amount: ONE_SIGIL },
                StateMutation::SetBalance { wallet: VICTIM, token: NATIVE, amount: 500 },
            ],
            vec![],
        );
        let post = post_of(&parent, &block);
        let err = verify_validated_block(&parent, &post, &block, 1).unwrap_err().to_string();
        assert!(err.contains("forged debit"), "expected a forged-debit rejection, got: {err}");
    }

    #[test]
    fn tampered_tx_root_is_rejected() {
        // A block that CARRIES a tx, but whose signed header points at a DIFFERENT tx root — the
        // 2026-10-09 "first copy wins" tampered-body class. The bind (step 1) must catch it. (An
        // empty body has no root to bind, so this case only exists when txs are carried.)
        let sk = [5u8; 32];
        let pk = ed25519_dalek::SigningKey::from_bytes(&sk).verifying_key().to_bytes();
        let from = wallet_id_from_pubkey(&pk);
        let signed = ed25519_sign_tx(
            SigilTx::Send { from, to: [8u8; 32], amount: 1, token: NATIVE, fee: 0 },
            &sk,
            &pk,
        );
        let parent = SigilState::new();
        let mut block = block_with(vec![], vec![signed]);
        block.header.txs_merkle_root = [9u8; 32]; // lie about which body this header commits to
        let post = post_of(&parent, &block);
        let err = verify_validated_block(&parent, &post, &block, 1).unwrap_err().to_string();
        assert!(err.contains("txs_merkle_root"), "expected a tx-root bind rejection, got: {err}");
    }

    #[test]
    fn bad_signature_is_rejected() {
        // Sign a Send with a real key, then mutate its amount: the Ed25519 signature now covers the
        // OLD digest, so the signature check (step 2) fails. `from` is unchanged, so precheck
        // (signer==payer) passes and we reach the real crypto verification.
        let sk = [3u8; 32];
        let pk = ed25519_dalek::SigningKey::from_bytes(&sk).verifying_key().to_bytes();
        let from = wallet_id_from_pubkey(&pk);
        let mut signed = ed25519_sign_tx(
            SigilTx::Send { from, to: [9u8; 32], amount: 1, token: NATIVE, fee: 0 },
            &sk,
            &pk,
        );
        if let SigilTx::Send { ref mut amount, .. } = signed.tx {
            *amount = 2;
        }
        let parent = SigilState::new();
        let block = block_with(vec![], vec![signed]);
        let post = post_of(&parent, &block);
        let err = verify_validated_block(&parent, &post, &block, 1).unwrap_err().to_string();
        assert!(err.contains("bad signature"), "expected a bad-signature rejection, got: {err}");
    }

    /// E2-min B1 (2026-12-07): a private payment skips the signature step because its proof is its
    /// authorisation. Skipping is not accepting: a carried payment whose proof is junk is still refused,
    /// by the re-execution in step 3, and not for a missing signature.
    #[test]
    fn a_carried_private_payment_is_judged_by_its_proof_not_waved_through() {
        let junk = SigilTx::ShieldedSend {
            anchor: [1u8; 32],
            nullifier: [2u8; 32],
            extra_nullifiers: Vec::new(),
            cm_outs: vec![[3u8; 32], [4u8; 32]],
            fee: sigil_state::shielded::SHIELDED_FEE,
            proof: vec![0u8; 64],
            note_ciphertexts: Vec::new(),
        };
        let payer = junk.fee_payer();
        let carried = SignedTx {
            tx: junk,
            from_pubkey: payer,
            nonce: 0,
            sig_scheme: sigil_header::SigScheme::Ed25519Hot,
            sig: sigil_header::SignatureBytes(vec![0u8; 64]),
            pubkey: sigil_header::PubKeyBytes(Vec::new()),
        };
        let parent = SigilState::new();
        let block = block_with(
            vec![StateMutation::SetBalance { wallet: MINER, token: NATIVE, amount: ONE_SIGIL }],
            vec![carried],
        );
        let post = post_of(&parent, &block);
        let err = verify_validated_block(&parent, &post, &block, 1).unwrap_err().to_string();
        assert!(err.contains("re-exec"), "refused when it is re-run on this node, got: {err}");
        assert!(!err.contains("bad signature"), "and not for a signature it never needed, got: {err}");
    }

    /// 2026-11-12, found by a probe during the open-block-making review. A block-maker fabricates a DEPOSIT of the victim's whole public balance into a private note
    /// whose commitment the maker chose. No signed transaction is carried. A `Shield` mutation debits
    /// `from` inside the chokepoint without a `SetBalance`, so the question is whether step 4's wallet
    /// set ever looks at the victim.
    #[test]
    fn forged_shield_of_a_victims_public_balance_is_rejected() {
        let mut parent = SigilState::new();
        fund(&mut parent, VICTIM, 1_000);
        let envelope = sigil_header::IS_G3.then(|| {
            let a = sigil_shield::wallet_v7::AccountV7::from_seed([7u8; 32]);
            sigil_shield::wallet_v7::seal_output_v7(1, a.blinding(0), &a.pk_enc_hex(), "").unwrap().0
        });
        let block = block_with(
            vec![
                StateMutation::SetBalance { wallet: MINER, token: NATIVE, amount: ONE_SIGIL },
                StateMutation::Shield { from: VICTIM, amount: 1_000, cm: [9u8; 32], note_ciphertext: envelope },
            ],
            vec![],
        );
        let post = post_of(&parent, &block);
        assert_eq!(post.balance_of(&VICTIM, &NATIVE), 0, "the forged deposit did drain the victim");
        let err = verify_validated_block(&parent, &post, &block, 1).unwrap_err().to_string();
        assert!(err.contains("forged debit"), "a deposit nobody signed must be refused as a forged debit, got: {err}");
    }
}
