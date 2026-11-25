//! chronos — ONE signed stablecoin action must execute exactly ONCE.
//!
//! Found by reading 2026-11-25: pending USDS actions ride in every candidate until they settle,
//! `SigilTx` carries no nonce, and (unlike shielded payments since 2026-09-08) nothing skipped an
//! action the chain being extended already carries. Driven through the real mint + settle code, in
//! the order the live node runs it, with an independent follower.

mod common;
use common::*;

use ed25519_dalek::{Signer, SigningKey};
use sigil_header::{PubKeyBytes, SigScheme, SignatureBytes};
use sigil_state::NATIVE;
use sigil_tx::{SigilTx, SignedTx};
use sigil_usds::{USDS, VAULT};

fn as_signed(tx: SigilTx) -> SignedTx {
    let payer = tx.fee_payer();
    SignedTx { tx, from_pubkey: payer, nonce: 0, sig_scheme: SigScheme::Ed25519Hot, sig: SignatureBytes(vec![0u8; SigScheme::Ed25519Hot.expected_sig_len()]), pubkey: PubKeyBytes(Vec::new()) }
}

struct Run {
    vault: u128,
    supply_user: u128,
    executions: u128,
    second_user: u128,
}

struct Setup {
    h: Harness,
    sk: SigningKey,
    user: [u8; 32],
}

impl Setup {
    fn sign(&self, m: String) -> String {
        hex::encode(self.sk.sign(m.as_bytes()).to_bytes())
    }
    fn mint(&self, a: u128, nonce: u64) {
        let from = hex::encode(self.user);
        self.h.api.usds.submit_mint(&from, a, &self.sign(format!("sigil-rpc/v1|usds_mint|{from}|{a}|nonce={nonce}")), nonce).expect("queued");
    }
    fn transfer(&self, to: [u8; 32], amt: u128, nonce: u64) {
        let (from, toh) = (hex::encode(self.user), hex::encode(to));
        self.h.api.usds.submit_transfer(&from, &toh, amt, &self.sign(format!("sigil-rpc/v1|usds_transfer|{from}|{toh}|{amt}|nonce={nonce}")), nonce).expect("queued");
    }
}

const A: u128 = 1_000_000;

/// A funded user, a price, and one mint of `A` settled.
fn setup(gate: bool, after: bool, fixed: bool) -> Setup {
    std::env::set_var("SIGIL_DAG_FINAL_DEPTH", FINAL_DEPTH);
    let sk = SigningKey::from_bytes(&[0x42; 32]);
    let user = sk.verifying_key().to_bytes();
    // Block rewards are public coins; pay them to the test user so it can mint.
    std::env::set_var("SIGIL_PRODUCER_WALLET", hex::encode(user));
    let mut h = Harness::new(OfferPolicy::Fixed);
    h.gate = gate;
    h.certify_after_drain = after;
    h.drop_carried = fixed;
    tick_until(&mut h, 60, "the user has public coins", |h| h.chain.state().balance_of(&user, &NATIVE) > 400 * A);
    let master = h.chain.state().master_wallet().expect("master");
    h.extra_txs.push(as_signed(SigilTx::OraclePush { authority: master, price_usd_e8: 100_000_000_000, fee: 0 }));
    tick_until(&mut h, 12, "a price", |h| sigil_oracle::read_price(h.chain.state()) > 0);
    let mut s = Setup { h, sk, user };
    s.mint(A, 1);
    tick_until(&mut s.h, 12, "the mint settles", |h| h.chain.state().balance_of(&VAULT, &NATIVE) > 0);
    for _ in 0..12 {
        s.h.tick();
    }
    s
}

/// One mint of `A`, then one transfer of part of it, through the real loop.
fn run(gate: bool, after: bool, fixed: bool) -> Run {
    let mut s = setup(gate, after, fixed);
    let vault = s.h.chain.state().balance_of(&VAULT, &NATIVE);
    let supply_user = s.h.chain.state().balance_of(&s.user, &USDS);
    let (to, amt) = ([0x77u8; 32], 1_000u128);
    s.transfer(to, amt, 2);
    tick_until(&mut s.h, 12, "the transfer settles", |h| h.chain.state().balance_of(&to, &USDS) > 0);
    for _ in 0..12 {
        s.h.tick();
    }
    let second_user = s.h.chain.state().balance_of(&to, &USDS);
    assert_eq!(s.h.follower.state().roots(), s.h.chain.state().roots(), "producer and follower agree");
    assert_eq!(s.h.api.usds.pending_len(), 0, "nothing is left pending");
    println!("fixed={fixed} gate={gate} after={after}: vault {vault} for one mint of {A} ({}x), transfer {second_user} for one of {amt} ({}x)", vault / A, second_user / amt);
    Run { vault, supply_user, executions: vault / A, second_user: second_user / amt }
}

/// The loop as it ran until 2026-11-25: the incident stays reproducible.
#[test]
fn chronos_without_the_rule_one_signed_action_runs_more_than_once() {
    let depth = run(false, false, false);
    assert!(depth.executions > 1 && depth.second_user > 1, "depth rule: {}x", depth.executions);
    let live = run(true, true, false);
    assert_eq!((live.executions, live.second_user), (2, 2), "the live order under certificates");
}

#[test]
fn chronos_one_signed_stablecoin_action_executes_once() {
    for (name, r) in [
        ("depth rule", run(false, false, true)),
        ("certified before settling", run(true, false, true)),
        ("certified after settling (live)", run(true, true, true)),
    ] {
        assert_eq!(r.executions, 1, "{name}: one signed mint took the collateral {}x", r.executions);
        assert_eq!(r.vault, A, "{name}");
        assert_eq!(r.second_user, 1, "{name}: one signed transfer moved {}x the amount", r.second_user);
        assert!(r.supply_user > 0, "{name}");
    }
}

/// Two IDENTICAL payments are two payments: the rule must not swallow the second one.
#[test]
fn chronos_two_identical_transfers_are_both_paid() {
    for (gate, after) in [(false, false), (true, true)] {
        let mut s = setup(gate, after, true);
        let (to, amt) = ([0x78u8; 32], 1_000u128);
        for nonce in [2u64, 3] {
            s.transfer(to, amt, nonce);
        }
        for _ in 0..40 {
            s.h.tick();
        }
        assert_eq!(s.h.chain.state().balance_of(&to, &USDS), 2 * amt, "gate={gate} after={after}");
        assert_eq!(s.h.api.usds.pending_len(), 0);
    }
}

/// A nation action (a price push through its own queue) is applied once, not in every block for
/// 40 minutes: a later price is never overwritten by an older one, nor re-stamped as fresh.
#[test]
fn chronos_a_settled_price_push_is_retired() {
    for (gate, after) in [(false, false), (true, true)] {
        let mut s = setup(gate, after, true);
        let master = s.h.chain.state().master_wallet().unwrap();
        for price in [100_000_000_001u128, 100_000_000_002] {
            s.h.api.nation.queue_for_test(SigilTx::OraclePush { authority: master, price_usd_e8: price, fee: 0 });
            for _ in 0..14 {
                s.h.tick();
            }
            assert_eq!(sigil_oracle::read_price(s.h.chain.state()), price, "gate={gate} after={after}");
            assert_eq!(s.h.api.nation.pending_count(), 0, "the settled push is retired");
        }
        let stamped = sigil_oracle::read_price_height(s.h.chain.state());
        for _ in 0..20 {
            s.h.tick();
        }
        assert_eq!(sigil_oracle::read_price(s.h.chain.state()), 100_000_000_002, "the newest price stays");
        assert_eq!(sigil_oracle::read_price_height(s.h.chain.state()), stamped, "and is not re-stamped");
    }
}
