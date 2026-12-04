//! 2026-12-04 — the post-quantum checkpoint RULE (`sigil_header::HYBRID_CHECKPOINT_REQUIRED_HEIGHT`), driven through
//! the real minter (`mint_next_block`), the real chokepoint (`ChainTip::apply` → `check_block`) and the real solve
//! picker (`take_creditable_solve_from`), with real SQIsign-L5 + Ed25519 keys. The rule is dormant in every build
//! (`u64::MAX`); each test switches it on for its own thread with the simulation override, so every "refused above
//! activation" assertion has an "accepted below activation" twin on the SAME block — that twin is the control.

use std::collections::{HashMap, VecDeque};

use sigil_api::mining::AcceptedSolve;
use sigil_header::SigScheme;
use sigil_state::WalletId;

use crate::block::Block;
use crate::chain::ChainTip;
use crate::genesis::build_genesis;
use crate::mint::mint_next_block;
use crate::producer_signing::{configured_hybrid_producer_wallet, locked};
use crate::solve_credit::{credit_age, take_creditable_solve_from};

const SEED: &str = "SIGIL_PRODUCER_SIGNING_SEED_HEX";
const SEED_FILE: &str = "SIGIL_PRODUCER_SIGNING_SEED_FILE";
const SQ_SK: &str = "SIGIL_PRODUCER_SQISIGN_SK_HEX";
const SQ_PK: &str = "SIGIL_PRODUCER_SQISIGN_PK_HEX";
const TRUSTED: &str = "SIGIL_TRUSTED_PRODUCER_ID_HEX";
const ENFORCE: &str = "SIGIL_HYBRID_ENFORCE";
const WINDOW: &str = "SIGIL_MINING_CREDIT_WINDOW";
const NAMES: [&str; 7] = [SEED, SEED_FILE, SQ_SK, SQ_PK, TRUSTED, ENFORCE, WINDOW];

/// Saves the env the tests touch and the rule override; restores both on drop (also on a failed assertion).
struct Scene(Vec<(&'static str, Option<String>)>);
impl Scene {
    fn new() -> Self {
        let saved = NAMES.iter().map(|k| (*k, std::env::var(k).ok())).collect();
        for k in NAMES {
            std::env::remove_var(k);
        }
        rule_off();
        Scene(saved)
    }
}
impl Drop for Scene {
    fn drop(&mut self) {
        rule_off();
        for (k, v) in &self.0 {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn rule_on(activation: u64, interval: u64) {
    sigil_header::override_hybrid_checkpoint_rule_for_simulation(activation, interval);
}
fn rule_off() {
    sigil_header::override_hybrid_checkpoint_rule_for_simulation(u64::MAX, 0);
}

/// A block-maker key set: one SQIsign-L5 pair + one Ed25519 seed.
struct Keys {
    sk: Vec<u8>,
    pk: Vec<u8>,
    seed: [u8; 32],
}
fn keys(seed_byte: u8) -> Keys {
    let (sk, pk) = flux_sqisign::keygen();
    Keys { sk, pk, seed: [seed_byte; 32] }
}
/// Make `k` this node's block-making keys; returns its hybrid identity (what `header.producer` names).
fn use_keys(k: &Keys) -> WalletId {
    std::env::set_var(SQ_SK, hex::encode(&k.sk));
    std::env::set_var(SQ_PK, hex::encode(&k.pk));
    std::env::set_var(SEED, hex::encode(k.seed));
    configured_hybrid_producer_wallet().expect("both legs configured")
}
fn ed25519_only(seed_byte: u8) {
    std::env::remove_var(SQ_SK);
    std::env::remove_var(SQ_PK);
    std::env::set_var(SEED, hex::encode([seed_byte; 32]));
}
fn trust(list: &str) {
    std::env::set_var(TRUSTED, list);
}

fn genesis_chain() -> ChainTip {
    let mut c = ChainTip::new();
    c.apply(build_genesis().expect("genesis")).expect("genesis applies");
    c
}
fn mint(chain: &ChainTip, solve: Option<&AcceptedSolve>) -> anyhow::Result<Block> {
    mint_next_block(chain, vec![], &[], None, solve, None, None).map(|(b, _)| b)
}
/// Mint (the real minter) and apply until the next block to make is at `next`.
fn grow_to(chain: &mut ChainTip, next: u64) {
    while chain.height() < next {
        let b = mint(chain, None).expect("mint");
        chain.apply(b).expect("apply");
    }
}
/// A credited solve for the block `chain` makes next, shaped like a near-miss credit (PoW fields zero, `bits` kept).
fn solve_at(chain: &ChainTip, miner: WalletId) -> AcceptedSolve {
    AcceptedSolve {
        wallet: miner,
        height: chain.height(),
        parent_hash: chain.parent_hash(),
        nonce: 0,
        blake4_hash: 0,
        vdf: flux_vdf::VdfProof { y: vec![], pi: vec![], t: 0 },
        bits: 16,
        shares: HashMap::from([(miner, 3u64)]),
    }
}
fn err_text(r: anyhow::Result<()>) -> String {
    format!("{:#}", r.expect_err("must be refused"))
}

/// The honest path: the real minter signs exactly the checkpoint heights SQIsign+Ed25519 and the real chokepoint
/// accepts them; every other height stays Ed25519-only.
#[test]
fn an_honest_hybrid_checkpoint_is_accepted() {
    let _g = locked();
    let _s = Scene::new();
    let k = keys(0x41);
    let id = use_keys(&k);
    trust(&hex::encode(id));
    rule_on(4, 4);
    let mut chain = genesis_chain();
    grow_to(&mut chain, 9); // blocks 1..=8, checkpoints 4 and 8
    for h in 1..=8u64 {
        let hdr = &chain.get(h).expect("in the window").header;
        if h % 4 == 0 {
            assert_eq!(hdr.sig_scheme, SigScheme::HybridSqiEd25519, "checkpoint {h} is post-quantum signed");
            assert_eq!(hdr.producer, id, "checkpoint {h} names the trusted block-maker");
        } else {
            assert_eq!(hdr.sig_scheme, SigScheme::Ed25519Hot, "height {h} is not a checkpoint: the fast signature");
        }
    }
    assert_eq!(chain.height(), 9);
}

/// THE BYPASS this rule closes: a block signed Ed25519-only at a checkpoint height. Today it passes even with
/// `SIGIL_HYBRID_ENFORCE=1` (the enforce switch only judges blocks that chose the hybrid scheme). Above activation it
/// is refused whatever the switch says, and the producer refuses to make it; below activation it applies as today.
#[test]
fn an_ed25519_only_block_at_a_checkpoint_is_refused_above_activation_and_accepted_below() {
    let _g = locked();
    let _s = Scene::new();
    ed25519_only(0x42); // a block-maker without a SQIsign key — or a forger
    trust(&hex::encode([0x77u8; 32]));
    let mut chain = genesis_chain();
    grow_to(&mut chain, 4);
    let b4 = mint(&chain, None).expect("rule off: mints as today");
    assert_eq!((b4.header.height, b4.header.sig_scheme), (4, SigScheme::Ed25519Hot));

    // Today, enforce on, rule off: accepted. This is the hole.
    std::env::set_var(ENFORCE, "1");
    chain.clone().apply(b4.clone()).expect("rule off + SIGIL_HYBRID_ENFORCE=1: still accepted (the bypass)");

    rule_on(4, 4);
    for enforce in [None, Some("0"), Some("1")] {
        match enforce {
            Some(v) => std::env::set_var(ENFORCE, v),
            None => std::env::remove_var(ENFORCE),
        }
        let e = err_text(chain.clone().apply(b4.clone()));
        assert!(e.contains("post-quantum checkpoint"), "enforce={enforce:?}: {e}");
    }
    let e = format!("{:#}", mint(&chain, None).expect_err("the producer will not make a checkpoint it cannot sign"));
    assert!(e.contains("post-quantum checkpoint"), "{e}");

    rule_off();
    std::env::remove_var(ENFORCE);
    chain.apply(b4).expect("below activation: byte-identical behaviour, the block applies");
}

/// Valid SQIsign+Ed25519 crypto from a key that is not on the trusted list: refused above activation even in
/// observe-only mode (`SIGIL_HYBRID_ENFORCE` unset); below activation observe-only applies it, as today.
#[test]
fn a_hybrid_checkpoint_from_an_untrusted_key_is_refused_even_in_observe_only_mode() {
    let _g = locked();
    let _s = Scene::new();
    let k = keys(0x43);
    let id = use_keys(&k);
    trust(&hex::encode(id));
    rule_on(4, 4);
    let mut chain = genesis_chain();
    grow_to(&mut chain, 4);
    let b4 = mint(&chain, None).expect("trusted at mint time");
    assert_eq!(b4.header.sig_scheme, SigScheme::HybridSqiEd25519);

    trust(&hex::encode([0xEEu8; 32])); // the network trusts someone else
    let e = err_text(chain.clone().apply(b4.clone()));
    assert!(e.contains("not a pinned trusted producer"), "{e}");

    rule_off();
    chain.apply(b4).expect("below activation, observe-only: logged and applied, as today");
}

/// A rotated block-maker key: the retired id keeps verifying the checkpoints of its own epoch (also on a fresh
/// replay from genesis), and the new id is refused before its `@from` height.
#[test]
fn a_retired_block_maker_key_still_verifies_its_own_epoch() {
    let _g = locked();
    let _s = Scene::new();
    let old = keys(0x44);
    let new = Keys { seed: old.seed, ..keys(0x44) }; // same Ed25519 key, new SQIsign key = a new hybrid id
    let id_old = use_keys(&old);
    let id_new = use_keys(&new);
    assert_ne!(id_old, id_new);
    let list = format!("{},{}@8", hex::encode(id_old), hex::encode(id_new));
    rule_on(4, 4);

    use_keys(&old);
    trust(&list);
    let mut chain = genesis_chain();
    grow_to(&mut chain, 4);
    let base = chain.clone();
    let b4_old = mint(&chain, None).expect("old key, its epoch");

    use_keys(&new);
    trust(&hex::encode(id_new)); // only to let the minter make the block — the network's list is `list`
    let b4_new = mint(&base, None).expect("minted");
    trust(&list);
    let e = err_text(base.clone().apply(b4_new));
    assert!(e.contains("not a pinned trusted producer"), "new id before its @8: {e}");

    chain.apply(b4_old).expect("the old id verifies its own epoch");
    grow_to(&mut chain, 8); // 5..=7 Ed25519 (same seed)
    let b8 = mint(&chain, None).expect("new key from 8");
    assert_eq!(b8.header.producer, id_new);
    chain.apply(b8).expect("the new id verifies from its @8");

    // A node syncing from genesis after the rotation accepts both epochs.
    let mut fresh = genesis_chain();
    for h in 1..=8u64 {
        fresh.apply(chain.get(h).unwrap().clone()).unwrap_or_else(|e| panic!("replay {h}: {e:#}"));
    }
    assert_eq!(fresh.get(4).unwrap().header.producer, id_old);
    assert_eq!(fresh.parent_hash(), chain.parent_hash());
}

/// The miner-solve trap. A credited solve names the MINER as `header.producer`, which the block-maker cannot sign
/// for. Above activation: such a block at a checkpoint is refused, the minter refuses to make one, and the solve
/// picker leaves the queue untouched at the checkpoint and credits the solve — once — at the next height.
#[test]
fn a_solved_block_at_a_checkpoint_is_refused_and_the_producer_never_makes_one() {
    let _g = locked();
    let _s = Scene::new();
    let k = keys(0x45);
    let id = use_keys(&k);
    trust(&hex::encode(id));
    std::env::set_var(WINDOW, "20");
    let mut chain = genesis_chain();
    grow_to(&mut chain, 4);
    let at4 = chain.clone();
    let miner: WalletId = [0x5A; 32];
    let s = solve_at(&chain, miner);

    let b4_solved = mint(&chain, Some(&s)).expect("rule off: a solve at height 4 mints as today");
    assert_eq!(b4_solved.header.producer, miner);
    assert_ne!(b4_solved.header.difficulty, 0);

    rule_on(4, 4);
    let e = err_text(chain.clone().apply(b4_solved.clone()));
    assert!(e.contains("mining solve"), "{e}");
    let e = format!("{:#}", mint(&chain, Some(&s)).expect_err("the minter refuses a solve at a checkpoint"));
    assert!(e.contains("mining solve"), "{e}");

    // The picker at the checkpoint: nothing taken, nothing lost.
    let mut q: VecDeque<AcceptedSolve> = VecDeque::from([s.clone()]);
    let mut pops = 0;
    let got = take_creditable_solve_from(|| { pops += 1; q.pop_front() }, chain.parent_hash(), chain.height());
    assert!(got.is_none() && pops == 0 && q.len() == 1, "deferred: the queue is untouched at the checkpoint");

    let b4 = mint(&chain, None).expect("the block-maker's own checkpoint");
    assert_eq!(b4.header.sig_scheme, SigScheme::HybridSqiEd25519);
    chain.apply(b4).expect("honest checkpoint");

    // Next height: the same solve is credited (as a near-miss), exactly once.
    let got = take_creditable_solve_from(|| { pops += 1; q.pop_front() }, chain.parent_hash(), chain.height())
        .expect("credited one block late");
    assert_eq!((pops, q.len()), (1, 0), "popped once — it cannot be paid twice");
    assert_eq!((got.wallet, &got.shares), (miner, &s.shares), "same miner, same shares");
    assert_eq!((got.nonce, got.blake4_hash, got.vdf.t), (0, 0, 0), "PoW fields of another height are not embedded");
    let before = chain.state().balance_of(&miner, &sigil_state::NATIVE);
    let b5 = mint(&chain, Some(&got)).expect("height 5 is not a checkpoint: a solved block is fine");
    chain.apply(b5).expect("non-checkpoint solved block accepted");
    assert!(chain.state().balance_of(&miner, &sigil_state::NATIVE) > before, "the miner was paid");

    rule_off();
    at4.clone().apply(b4_solved).expect("below activation: a solved block at height 4 applies, as today");
}

/// The deferral does not shorten a solve's life: a checkpoint height is not counted against the credit window, so a
/// solve that was creditable at the checkpoint is still creditable one block later. Below activation the age is the
/// plain difference, as today.
#[test]
fn a_deferred_solve_keeps_its_full_credit_window() {
    let _g = locked();
    let _s = Scene::new();
    std::env::set_var(WINDOW, "20");
    let sol = |h: u64| AcceptedSolve {
        wallet: [h as u8; 32],
        height: h,
        parent_hash: [0x99; 32],
        nonce: 0,
        blake4_hash: 0,
        vdf: flux_vdf::VdfProof { y: vec![], pi: vec![], t: 0 },
        bits: 16,
        shares: HashMap::new(),
    };
    for a in [0u64, 1, 79, 80, 99, 100, 101, 5_000] {
        for b in [0u64, 1, 80, 99, 100, 101, 120, 5_000] {
            assert_eq!(credit_age(a, b), b.saturating_sub(a), "rule off: age = plain difference ({a}->{b})");
        }
    }
    let mut q = VecDeque::from([sol(79), sol(80)]);
    assert!(take_creditable_solve_from(|| q.pop_front(), [1; 32], 101).is_none(), "rule off: both stale at 101");

    rule_on(100, 100);
    assert_eq!(credit_age(80, 101), 20, "height 100 is not counted");
    assert_eq!(credit_age(79, 101), 21);
    assert_eq!(credit_age(80, 100), 20);
    let mut q = VecDeque::from([sol(79), sol(80)]);
    let got = take_creditable_solve_from(|| q.pop_front(), [1; 32], 101).expect("the 80 solve is still in its window");
    assert_eq!(got.height, 80);
    assert!(q.is_empty(), "79 dropped as stale, exactly as without the rule");
}

/// Blocks that are not at a checkpoint are not the rule's business: Ed25519-only blocks from a key nobody pinned, and
/// a block that credits an exact solve (PoW fields kept), apply above activation exactly as below it.
#[test]
fn non_checkpoint_blocks_are_unaffected() {
    let _g = locked();
    let _s = Scene::new();
    ed25519_only(0x46);
    trust(&hex::encode([0x77u8; 32])); // not this key
    rule_on(4, 4);
    let mut chain = genesis_chain();
    grow_to(&mut chain, 3); // 1..=2: Ed25519-only, untrusted key, above activation: fine

    // Height 3 credits an exact solve: the picker hands it over unchanged, the block applies.
    let s3 = AcceptedSolve { nonce: 77, blake4_hash: 5, ..solve_at(&chain, [0x5B; 32]) };
    let mut q = VecDeque::from([s3.clone()]);
    let got = take_creditable_solve_from(|| q.pop_front(), chain.parent_hash(), chain.height()).expect("exact match");
    assert_eq!((got.nonce, got.blake4_hash, got.bits), (77, 5, 16), "an exact solve keeps its PoW fields");
    let b3 = mint(&chain, Some(&got)).expect("3 is not a checkpoint: a solve is fine");
    assert!(crate::producer_signing::header_carries_mining_solve(&b3.header));
    chain.apply(b3).expect("a solved block off the checkpoint applies above activation");

    // 4 is a checkpoint and this node has no SQIsign key: it will not make it.
    assert!(mint(&chain, None).is_err());
    rule_off();
    let b4 = mint(&chain, None).expect("rule off");
    chain.apply(b4).expect("rule off");
    rule_on(4, 4);
    grow_to(&mut chain, 8); // 5..=7: Ed25519-only again, above activation
    assert_eq!(chain.height(), 8);
    for h in 5..=7u64 {
        assert_eq!(chain.get(h).unwrap().header.sig_scheme, SigScheme::Ed25519Hot);
    }
}
