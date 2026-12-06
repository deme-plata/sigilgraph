//! chronos — USDS issuer mode end to end (usdsIssuer-20261206).
//!
//! A chain whose genesis names the master and switches USDS to issuer mode; the master's signed issues and retire
//! go through the API door (`sigil_api::usds_issuer_submit`: signature, dry run, queue); the REAL producer loop mints
//! and settles them; an independent follower re-applies every block the spine applied, and its `ChainTip::apply`
//! refuses any body whose roots do not match its header (the 2026-09-10 incident's seam — a producer cannot be rolled
//! back out of its own blocks, so header-vs-body agreement is tested before any chain emits the new shape).
//!
//! Then the two attacks the signature rule exists for, played against the producer itself: a block-maker that
//! re-includes an already applied issue, and one that invents an issue with a placeholder or a foreign signature.

mod common;
use common::*;

use ed25519_dalek::{Signer, SigningKey};
use sigil_events::SigilEvent;
use sigil_header::{PubKeyBytes, SigScheme, SignatureBytes};
use sigil_tx::{wallet_auth, SigilTx, SignedTx};
use sigil_usds::USDS;

const ALICE: [u8; 32] = [0x11; 32];
/// 10^15 dollars of USDS (1e8 base units per $1) — "unlimited" in practice, and far past 2^53.
const FLOAT: u128 = 1_000_000_000_000_000 * 100_000_000;

struct Master {
    sk: SigningKey,
    id: [u8; 32],
}

impl Master {
    fn new() -> Self {
        let sk = SigningKey::from_bytes(&[0x4D; 32]);
        let id = sk.verifying_key().to_bytes();
        Self { sk, id }
    }

    /// What the signer tool does: read the chain tag and the next number from the node, sign the exact text.
    fn sign(&self, h: &Harness, make: impl FnOnce([u8; 32]) -> SigilTx) -> (SigilTx, u64, String) {
        let (chain, n) = {
            let s = h.api.state.read().unwrap();
            (sigil_usds::read_issuer_chain(&s), sigil_usds::next_issuer_nonce(&s))
        };
        let tx = make(chain);
        let sig = hex::encode(self.sk.sign(wallet_auth::wallet_message(&tx, n).unwrap().as_bytes()).to_bytes());
        (tx, n, sig)
    }

    fn issue(&self, h: &Harness, to: [u8; 32], amount: u128, purpose: &str) -> (SigilTx, u64, String) {
        let id = self.id;
        self.sign(h, |chain| SigilTx::UsdsIssue { authority: id, to, amount, purpose: purpose.into(), chain, fee: 0 })
    }

    fn retire(&self, h: &Harness, amount: u128, purpose: &str) -> (SigilTx, u64, String) {
        let id = self.id;
        self.sign(h, |chain| SigilTx::UsdsRetire { authority: id, amount, purpose: purpose.into(), chain, fee: 0 })
    }
}

/// The door's answer: `Ok(())` when queued, `Err(reason)` when refused.
fn door(h: &Harness, (tx, n, sig): (SigilTx, u64, String)) -> Result<(), String> {
    let v = sigil_api::usds_issuer_submit(&h.api, tx, n, &sig).0;
    if v["ok"] == true {
        Ok(())
    } else {
        Err(v["error"].as_str().unwrap_or("?").to_string())
    }
}

fn supply(h: &Harness) -> u128 {
    sigil_usds::read_supply(h.chain.state())
}

/// Every issuer event the spine applied, as (kind, number), in chain order.
fn issuer_events(h: &Harness) -> Vec<(&'static str, u64)> {
    h.applied_blocks.iter().flat_map(|b| b.events.iter()).filter_map(|e| match e {
        SigilEvent::UsdsIssued { nonce, .. } => Some(("issue", *nonce)),
        SigilEvent::UsdsRetired { nonce, .. } => Some(("retire", *nonce)),
        _ => None,
    }).collect()
}

fn issuer_chain(gate: bool, after: bool) -> (Harness, Master) {
    std::env::set_var("SIGIL_DAG_FINAL_DEPTH", FINAL_DEPTH);
    let m = Master::new();
    let genesis = sigil_node::genesis::build_genesis_with(Some(m.id)).expect("issuer genesis");
    let mut h = Harness::with_genesis(OfferPolicy::Fixed, genesis);
    h.gate = gate;
    h.certify_after_drain = after;
    (h, m)
}

fn run(gate: bool, after: bool) {
    let (mut h, m) = issuer_chain(gate, after);
    let label = format!("gate={gate} after={after}");
    assert!(sigil_usds::issuer_mode(h.chain.state()), "{label}");
    assert_eq!(supply(&h), 0, "{label}: an issuer genesis creates no USDS");

    // 1 + 2: two issues, one at a time (numbers have no gaps; the door dry-runs each against the tip)
    door(&h, m.issue(&h, m.id, FLOAT, "issuer float for the test chain")).expect("issue #1 queued");
    // a DIFFERENT request with the same number while #1 is still waiting: refused at the door (only one could land)
    let early = door(&h, m.sign(&h, |chain| SigilTx::UsdsIssue { authority: m.id, to: ALICE, amount: 1, purpose: "early".into(), chain, fee: 0 }));
    assert!(early.as_ref().is_err_and(|e| e.contains("already waiting")), "{label}: {early:?}");
    tick_until(&mut h, 40, "issue #1 settles", |h| supply(h) == FLOAT);
    door(&h, m.issue(&h, ALICE, 500, "faucet")).expect("issue #2 queued");
    tick_until(&mut h, 40, "issue #2 settles", |h| h.chain.state().balance_of(&ALICE, &USDS) == 500);
    // 3: a retire, from the master's own USDS
    door(&h, m.retire(&h, 1_000, "retire test")).expect("retire #3 queued");
    tick_until(&mut h, 40, "retire #3 settles", |h| sigil_usds::read_retired(h.chain.state()) == 1_000);
    for _ in 0..12 {
        h.tick();
    }
    assert_eq!(h.api.usds.pending_len(), 0, "{label}: nothing left pending");

    // exactly once each, in number order, and the blocks carry the master's signature (a follower can check it)
    assert_eq!(issuer_events(&h), vec![("issue", 1), ("issue", 2), ("retire", 3)], "{label}");
    // Does the block BODY carry the signed request (so a follower can check the master's signature itself)? Only on
    // a validated-blocks chain (`sigil-r3` from genesis; the plan for the 12-18 chain, brick B3). Under g3 rules the
    // body carries the state changes and events only, and a follower trusts the block-maker's list — for every
    // balance, USDS included. That is the known open gap B3 closes; this test states it instead of hiding it.
    let carried: Vec<&SignedTx> = h.applied_blocks.iter().flat_map(|b| b.txs.iter())
        .filter(|t| matches!(t.tx, SigilTx::UsdsIssue { .. } | SigilTx::UsdsRetire { .. })).collect();
    if sigil_header::validated_blocks_required(1) {
        assert_eq!(carried.iter().map(|t| t.nonce).collect::<Vec<_>>(), vec![1, 2, 3], "{label}: each signed request in exactly one applied block");
        for t in &carried {
            assert_eq!(t.sig_scheme, SigScheme::WalletMessageEd25519, "{label}");
            assert!(t.verify_signature().is_ok(), "{label}: the signature survives into the block body");
        }
    } else {
        assert!(carried.is_empty(), "{label}: g3 rules carry no transactions in the body");
    }
    let s = h.chain.state();
    assert_eq!(supply(&h), FLOAT + 500 - 1_000, "{label}");
    assert_eq!((sigil_usds::read_issued(s), sigil_usds::read_retired(s), sigil_usds::read_issuer_nonce(s)), (FLOAT + 500, 1_000, 3), "{label}");
    assert_eq!(s.balance_of(&m.id, &USDS), FLOAT - 1_000, "{label}");
    assert_eq!(h.follower.state().roots(), h.chain.state().roots(), "{label}: producer and follower agree");

    // attack A — a block-maker re-includes the applied issue #2 (signature still valid): refused, nothing paid twice
    let replay = {
        let s = h.chain.state();
        let tx = SigilTx::UsdsIssue { authority: m.id, to: ALICE, amount: 500, purpose: "faucet".into(), chain: sigil_usds::read_issuer_chain(s), fee: 0 };
        let text = wallet_auth::wallet_message(&tx, 2).unwrap();
        SignedTx::wallet_signed(tx, 2, m.sk.sign(text.as_bytes()).to_bytes()).unwrap()
    };
    assert!(replay.verify_signature().is_ok(), "{label}: a genuine, already applied signed issue");
    let replay_hash = replay.tx.hash();
    h.extra_txs.push(replay);
    for _ in 0..4 {
        h.tick();
    }
    assert!(h.rejections.iter().any(|r| r.hash == replay_hash && r.reason.contains("issue number")),
        "{label}: the re-included issue is refused by its number");
    assert_eq!(h.chain.state().balance_of(&ALICE, &USDS), 500, "{label}: Alice was paid once");

    // attack B — a block-maker invents issue #4 with the placeholder signature, and with a key that is not the master
    let next = sigil_usds::next_issuer_nonce(h.chain.state());
    let chain = sigil_usds::read_issuer_chain(h.chain.state());
    let invented = SigilTx::UsdsIssue { authority: m.id, to: ALICE, amount: 9_000_000_000, purpose: "invented".into(), chain, fee: 0 };
    let placeholder = SignedTx {
        tx: invented.clone(),
        from_pubkey: m.id,
        nonce: next,
        sig_scheme: SigScheme::Ed25519Hot,
        sig: SignatureBytes(vec![0u8; SigScheme::Ed25519Hot.expected_sig_len()]),
        pubkey: PubKeyBytes(Vec::new()),
    };
    let thief = SigningKey::from_bytes(&[0x66; 32]);
    let msg = wallet_auth::wallet_message(&invented, next).unwrap();
    let foreign = SignedTx::wallet_signed(invented.clone(), next, thief.sign(msg.as_bytes()).to_bytes()).unwrap();
    h.extra_txs.push(placeholder);
    h.extra_txs.push(foreign);
    for _ in 0..4 {
        h.tick();
    }
    let refusals: Vec<&str> = h.rejections.iter().filter(|r| r.hash == invented.hash()).map(|r| r.reason.as_str()).collect();
    assert!(refusals.iter().any(|r| r.contains("master's own signature")), "{label}: placeholder refused: {refusals:?}");
    assert!(refusals.iter().any(|r| r.contains("signature")), "{label}: foreign key refused: {refusals:?}");
    assert_eq!(h.chain.state().balance_of(&ALICE, &USDS), 500, "{label}: no invented USDS");
    assert_eq!(sigil_usds::read_issuer_nonce(h.chain.state()), 3, "{label}: no number was used up");

    // the door: a replayed request, and one signed for another chain, are refused with the chain's reason
    let (tx, _, _) = m.issue(&h, ALICE, 500, "faucet");
    let old_sig = hex::encode(m.sk.sign(wallet_auth::wallet_message(&tx, 2).unwrap().as_bytes()).to_bytes());
    let again = door(&h, (tx, 2, old_sig)).unwrap_err();
    assert!(again.contains("issue number"), "{label}: {again}");
    let elsewhere = door(&h, m.sign(&h, |_| SigilTx::UsdsIssue { authority: m.id, to: ALICE, amount: 1, purpose: "x".into(), chain: [0x7B; 32], fee: 0 })).unwrap_err();
    assert!(elsewhere.contains("another chain"), "{label}: {elsewhere}");

    for _ in 0..6 {
        h.tick();
    }
    assert_eq!(h.follower.state().roots(), h.chain.state().roots(), "{label}: producer and follower still agree");
    println!("{label}: issued {} retired {} outstanding {} after {} ticks, settled h={}",
        sigil_usds::read_issued(h.chain.state()), sigil_usds::read_retired(h.chain.state()), supply(&h), h.ticks, h.chain.height());
}

#[test]
fn chronos_usds_issuer_chain_issues_once_per_signature_and_follower_agrees() {
    run(false, false); // the depth rule
    run(true, true); // certified after settling (the live order)
}

/// On a chain whose genesis did not switch issuer mode on (g3 today), the door refuses by name, even a perfectly
/// signed request, and the status route says so.
#[test]
fn chronos_an_ordinary_chain_refuses_issue_at_the_door() {
    std::env::set_var("SIGIL_DAG_FINAL_DEPTH", FINAL_DEPTH);
    let h = Harness::new(OfferPolicy::Fixed);
    let m = Master::new();
    let refusal = door(&h, m.issue(&h, ALICE, 1, "faucet")).unwrap_err();
    assert!(refusal.contains("not part of this chain"), "{refusal}");
    assert!(!sigil_usds::issuer_mode(h.chain.state()));
    assert_eq!(h.api.usds.pending_len(), 0);
}
