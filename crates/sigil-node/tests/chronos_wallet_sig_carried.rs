//! chronos gate — E2-min brick B1b (2026-12-07): THE WALLET'S OWN SIGNATURE RIDES IN THE BLOCK.
//!
//! On g2 and g3 a wallet's deposit is checked once, by the node it was sent to, and then put
//! into the block as a placeholder (number 0, an all-zero signature, no key). Every other node
//! has to take the block-maker's word for it. That works with one known block-maker and cannot
//! work on a chain where anyone may make blocks.
//!
//! This gate runs the REAL loop (`dag_build_frontier` → `mint_next_block` → `dag_drain_apply`)
//! with the validated-blocks rule ON from the first block, the way the open chain runs it:
//! every block carries its requests and the independent follower re-checks each of them
//! (`validated::verify_validated_block`, called from `ChainTip::apply`). It asks:
//!   1. A deposit made through the real door (`submit_shield_opened`, what `/v1/shield` calls)
//!      settles, and the follower accepts every block on the way. The harness asserts that on
//!      every tick. With this brick taken out again the deposit never settles (measured by
//!      the mutant run of 2026-12-07: 40 ticks, nothing).
//!   2. The block that carries the deposit carries it with the wallet's own signature and
//!      request number, and any node can verify it.
//!   3. TEETH, through the follower's own apply: the same block with the signature replaced by
//!      the old placeholder, or with the request number rewritten, is REFUSED; untouched, it is
//!      accepted. So the check is a check.
//!
//! Not in this gate, on purpose: a private payment. Its proof is its authorisation, and the
//! follower's signature step does not know that yet (the next step of B1).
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
#[cfg_attr(debug_assertions, ignore = "runs the real note code — use --profile release-fast")]
fn chronos_a_checking_follower_accepts_a_deposit_by_the_wallets_own_signature() {
    if !sigil_header::IS_G3 {
        eprintln!("built for {}: this gate drives the g3-family door (v7 notes); nothing to run", sigil_header::NETWORK_ID_STR);
        return;
    }
    std::env::set_var("SIGIL_DAG_FINAL_DEPTH", FINAL_DEPTH);
    // Every node re-checks every block from the first one, as on the open chain. Thread-local:
    // only this test's thread sees it.
    sigil_header::override_validated_blocks_activation_for_simulation(1);
    assert!(sigil_header::validated_blocks_required(1));

    let alice_sk = ed25519_dalek::SigningKey::from_bytes(&[0x5E; 32]);
    let alice_addr = alice_sk.verifying_key().to_bytes();
    std::env::set_var("SIGIL_PRODUCER_WALLET", hex::encode(alice_addr));
    let alice = AccountV7::from_seed([0x5E; 32]);
    let mut store = NoteStoreV7::new();
    let mut h = Harness::new(OfferPolicy::Fixed);

    // ── 1. a real deposit through the real door settles; the follower accepted every block ──
    let amount: u128 = 1_000_000;
    tick_until(&mut h, 40, "Alice has mined enough to deposit", |h| h.chain.state().balance_of(&alice_addr, &NATIVE) >= amount);
    let (dep_hash, _slot) = g3_deposit(&mut h, &alice_sk, alice_addr, &alice, &mut store, amount);
    tick_until(&mut h, 40, "the deposit settles on a chain whose follower re-checks every block", |h| {
        matches!(h.status(&dep_hash), Some(TxOutcome::Applied))
    });
    for _ in 0..4 {
        h.tick();
    }
    assert_eq!(h.follower.height(), h.chain.height());
    assert_eq!(h.follower.state().roots(), h.chain.state().roots(), "follower and block-maker agree");
    assert_eq!(pay_tree_len(&h), 1, "exactly one note in the pool: the deposit landed once");

    // ── 2. what the block carries ──────────────────────────────────────────────────────────
    let carriers: Vec<&sigil_node::block::Block> =
        h.applied_blocks.iter().filter(|b| b.txs.iter().any(|t| t.tx.hash() == dep_hash)).collect();
    assert_eq!(carriers.len(), 1, "one settled block carries the deposit");
    let target = carriers[0].clone();
    let at = target.txs.iter().position(|t| t.tx.hash() == dep_hash).expect("carried");
    let carried = target.txs[at].clone();
    assert!(matches!(carried.tx, SigilTx::Shield { .. }));
    assert_eq!(carried.sig_scheme, SigScheme::WalletMessageEd25519, "the wallet's own signature, not the placeholder");
    assert_eq!(carried.from_pubkey, alice_addr);
    assert_ne!(carried.nonce, 0, "the wallet's own request number");
    carried.verify_signature().expect("any node can check the deposit without trusting the block-maker");
    let with_requests = h.applied_blocks.iter().filter(|b| !b.txs.is_empty()).count();
    eprintln!(
        "chronos[wallet signature carried]: {} blocks re-checked by the follower, {} carry requests, deposit in block h={} with request number {}",
        h.applied_blocks.len(), with_requests, target.header.height, carried.nonce
    );

    // ── 3. TEETH: the follower's own apply refuses the same block once the signature is gone ──
    let mut pre = sigil_node::chain::ChainTip::new();
    pre.apply(sigil_node::genesis::build_genesis().expect("genesis")).expect("apply genesis");
    for b in &h.applied_blocks {
        if b.header.height >= target.header.height {
            break;
        }
        pre.apply(b.clone()).expect("replay prefix");
    }
    assert_eq!(pre.height(), target.header.height, "`height()` is the next height to apply");

    // (a) the old placeholder in its place: number 0, zero signature, no key. Same request id,
    //     so the header still commits to it; only the signature check can catch it.
    let mut placeholder = target.clone();
    placeholder.txs[at].nonce = 0;
    placeholder.txs[at].sig_scheme = SigScheme::Ed25519Hot;
    placeholder.txs[at].sig = sigil_header::SignatureBytes(vec![0u8; SigScheme::Ed25519Hot.expected_sig_len()]);
    placeholder.txs[at].pubkey = sigil_header::PubKeyBytes(Vec::new());
    let err = pre.clone().apply(placeholder).expect_err("a deposit nobody can check must not be accepted");
    assert!(err.to_string().contains("bad signature"), "refused at the signature check: {err}");

    // (b) the request number rewritten by the block-maker.
    let mut renumbered = target.clone();
    renumbered.txs[at].nonce += 1;
    let err = pre.clone().apply(renumbered).expect_err("the request number is inside the signed text");
    assert!(err.to_string().contains("bad signature"), "refused at the signature check: {err}");

    // (c) untouched, the same pre-state accepts it.
    pre.apply(target).expect("the genuine block is accepted");

    sigil_header::override_validated_blocks_activation_for_simulation(u64::MAX);
    std::env::remove_var("SIGIL_DAG_FINAL_DEPTH");
}
