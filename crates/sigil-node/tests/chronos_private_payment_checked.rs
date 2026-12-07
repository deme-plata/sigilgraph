//! chronos gate — E2-min brick B1, the proof step (2026-12-07): A CHECKING NODE ACCEPTS A PRIVATE
//! PAYMENT BY ITS PROOF.
//!
//! Companion of `chronos_wallet_sig_carried.rs`. With the validated-blocks rule ON from the
//! first block, every node asks each carried request for its wallet's signature. A private
//! payment names no wallet and has none: its proof is its authorisation. Asked for a signature
//! anyway, a checking node cannot accept the block that carries one, so on such a chain a
//! private payment never settled (measured with this brick taken out again, the mutant run of
//! 2026-12-07: 60 ticks, nothing).
//!
//! The gate runs the REAL loop with a REAL deposit and a REAL payment (real proof), and the
//! independent follower re-checks every block (`validated::verify_validated_block`):
//!   1. deposit (by the wallet's signature) and payment (by its proof) both settle, and the
//!      follower accepted every block on the way — asserted by the harness on every tick;
//!   2. the block carries the payment without any wallet's name or signature;
//!   3. follower and block-maker end on the same roots.
//! That a junk proof is still refused is pinned next to the rule itself
//! (`validated::tests::a_carried_private_payment_is_judged_by_its_proof_not_waved_through`).
//!
//! Run under `--profile release-fast`, with `SIGIL_NETWORK` set to a g3-family network.

mod common;
use common::*;

use sigil_api::shielded::TxOutcome;
use sigil_header::SigScheme;
use sigil_shield::wallet_v7::{AccountV7, NoteStoreV7};
use sigil_state::NATIVE;
use sigil_tx::SigilTx;

#[test]
#[cfg_attr(debug_assertions, ignore = "STARK prover needs debug_assertions off — run with --profile release-fast")]
fn chronos_a_checking_follower_accepts_a_private_payment_by_its_proof() {
    if !sigil_header::IS_G3 {
        eprintln!("built for {}: this gate drives the g3-family door (v7 notes); nothing to run", sigil_header::NETWORK_ID_STR);
        return;
    }
    std::env::set_var("SIGIL_DAG_FINAL_DEPTH", FINAL_DEPTH);
    sigil_header::override_validated_blocks_activation_for_simulation(1);
    assert!(sigil_header::validated_blocks_required(1));

    let alice_sk = ed25519_dalek::SigningKey::from_bytes(&[0x5E; 32]);
    let alice_addr = alice_sk.verifying_key().to_bytes();
    std::env::set_var("SIGIL_PRODUCER_WALLET", hex::encode(alice_addr));
    let alice = AccountV7::from_seed([0x5E; 32]);
    let bob = AccountV7::from_seed([0xB0; 32]);
    let mut store = NoteStoreV7::new();
    let mut h = Harness::new(OfferPolicy::Fixed);

    let amount: u128 = 1_000_000;
    tick_until(&mut h, 40, "Alice has mined enough to deposit", |h| h.chain.state().balance_of(&alice_addr, &NATIVE) >= amount);
    let (dep_hash, slot) = g3_deposit(&mut h, &alice_sk, alice_addr, &alice, &mut store, amount);
    tick_until(&mut h, 40, "the deposit settles", |h| matches!(h.status(&dep_hash), Some(TxOutcome::Applied)));

    let (bundle, cts) = g3_build_payment(&h, &alice, &bob, &mut store, slot, 400_000);
    let pay_hash = g3_submit_payment(&h, &bundle, &cts).expect("the payment is accepted at the door");
    tick_until(&mut h, 60, "the private payment settles while the follower re-checks every block", |h| {
        matches!(h.status(&pay_hash), Some(TxOutcome::Applied)) && nf_spent(h, &bundle.nullifier)
    });
    for _ in 0..4 {
        h.tick();
    }

    assert_eq!(pay_tree_len(&h), 3, "the deposit and the payment's two outputs, each once");
    assert_eq!(h.follower.height(), h.chain.height());
    assert_eq!(h.follower.state().roots(), h.chain.state().roots(), "follower and block-maker agree");
    assert_eq!(h.follower.state().shielded_pool_root(), h.chain.state().shielded_pool_root(), "on the private pool too");

    let carriers: Vec<&sigil_node::block::Block> =
        h.applied_blocks.iter().filter(|b| b.txs.iter().any(|t| t.tx.hash() == pay_hash)).collect();
    assert_eq!(carriers.len(), 1, "one settled block carries the payment");
    let carried = carriers[0].txs.iter().find(|t| t.tx.hash() == pay_hash).expect("carried");
    assert!(matches!(carried.tx, SigilTx::ShieldedSend { .. }));
    assert_eq!(carried.from_pubkey, [0u8; 32], "no wallet is named");
    assert!(carried.pubkey.0.is_empty() && carried.sig.0.iter().all(|b| *b == 0), "and no signature: the proof is the authorisation");
    let dep = h.applied_blocks.iter().flat_map(|b| b.txs.iter()).find(|t| t.tx.hash() == dep_hash).expect("the deposit was carried too");
    assert_eq!(dep.sig_scheme, SigScheme::WalletMessageEd25519, "the deposit beside it went in by its wallet's signature");
    eprintln!(
        "chronos[private payment, checked chain]: {} blocks re-checked by the follower, payment in block h={}, pool holds {} notes",
        h.applied_blocks.len(), carriers[0].header.height, pay_tree_len(&h)
    );

    sigil_header::override_validated_blocks_activation_for_simulation(u64::MAX);
    std::env::remove_var("SIGIL_DAG_FINAL_DEPTH");
}
