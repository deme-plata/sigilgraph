//! sigil-node — SIGIL block producer + verifier. The WHOLE node lives in this library.
//!
//! 2026-10-20 (Viktor: "a single unified sigil graph binary ... so users that download the node like bitcoin
//! node"): everything that used to be `src/main.rs` — the CLI dispatch, `run_start()` (the node itself), the
//! backfill wire types — moved here unchanged, so `sigil-top` runs the exact code the network runs
//! ([`node_main`]) instead of a port of it. `src/main.rs` is a three-line shim. The "dual-declared in main.rs"
//! notes on the modules below are history: since that day every module compiles once.
//!
//! Phase 0 (the original binary doc): wires together Track C (header + state + events) into a runnable
//! binary that proves the type composition works end-to-end; `sigil-node mint-genesis` gives a well-formed
//! block 0 with all four roots computed locally.
//!
//! The durable block store is a module here so it can be shared by the node and the `chronos_sim` /
//! `footprint` measurement bins (`use sigil_node::store::BlockStore`).

pub mod store;
/// Also declared `mod coinbase;` in `main.rs` — compiles as two independent
/// copies (bin crate + lib crate), same source file. Safe because `coinbase.rs`
/// has zero `crate::`-relative deps on anything main.rs-private (checked: only
/// imports external crates). Exposed here so `chronos_send_throughput` (and any
/// future chronos bin) can drive real blocks through the real money chokepoint
/// without duplicating `build_block_body_for_shares`.
pub mod coinbase;

/// 2026-08-20: `coinbase::producer_wallet()` now calls
/// `crate::producer_signing::reconcile_producer_wallet` — dual-declared here
/// for the same reason `coinbase` itself is (so the lib-crate compile of
/// `coinbase.rs` resolves `crate::producer_signing`). Zero `crate::`-relative
/// deps of its own (only `sigil_header`/`sigil_state`/`ed25519_dalek`/`std`),
/// so this is safe by the same test as `coinbase`/`block`/`chain_log` above.
pub mod producer_signing;

/// 2026-08-20 (unified-binary Phase 2, operator-directed): same dual-declaration
/// pattern as `coinbase` above. Both `block.rs` (zero `crate::`-relative deps —
/// fully self-contained) and `chain_log.rs` (depends only on `crate::block::Block`,
/// exposed right here) are safe to share this way. Exposed so `sigil-top`'s
/// `producer` feature can depend on `sigil-node` directly and use the REAL block
/// type + REAL durable store, instead of maintaining a hand-ported duplicate that
/// could silently drift from the version `sigil-node` actually runs.
pub mod chain;
pub mod validated; // validated blocks (roadmap step 4): re-execute a block's signed txs, gated
pub mod frontier;
pub mod block;
pub mod chain_log;

/// 2026-08-23 (grogu-producer-unification Phase 2): same dual-declaration pattern as
/// `coinbase`/`producer_signing` above. Zero `crate::`-relative deps other than
/// `crate::block::Block` (already shared the same way), so exposing `build_genesis()`
/// here is what lets `sigil-top`'s `producer` feature mint the network's REAL genesis
/// instead of a hand-ported duplicate.
pub mod genesis;
pub mod mint;
pub mod dag;

/// 2026-09-08 (follower fork-recovery): dual-declared here so the chronos
/// integration test can drive the real reorg against the real `ChainTip::apply`
/// chokepoint. Depends only on `crate::block::Block` + `crate::chain::ChainTip`
/// + `sigil_state::SigilState`. See its module doc.
pub mod follower_reorg;

/// 2026-08-24 (sync-then-produce bridge): same dual-declaration pattern as the
/// modules above. Depends only on `crate::block::Block` + `crate::chain::ChainTip`,
/// both already exposed, so this is safe by the same test. Exposed so `sigil-top`'s
/// `producer` feature can verify + restore a real signed snapshot fetched from a
/// running node instead of always starting from a fresh local genesis.
pub mod snapshot;

/// 2026-08-25 (local-mining-API work): same dual-declaration pattern as the modules
/// above. Zero `crate::`-relative deps (only `sigil_api`/`sigil_header`/`flux_vdf`), so
/// exposing it here is safe by the same test. Exposed so `sigil-top`'s `producer` feature
/// credits a queued mining solve through the EXACT same tuned decision this node's own
/// live producer uses (see `solve_credit.rs`'s doc comment for the live money-loss bug
/// this logic was tuned against) instead of a hand-ported duplicate that could drift.
pub mod solve_credit;
#[cfg(test)]
mod hybrid_rule_tests; // 2026-12-04: the post-quantum checkpoint rule through the real minter + chokepoint

pub use store::{BlockStore, PrunedHeader, RetentionMode};
pub use block::Block;

// ═════════════ the node — moved from src/main.rs on 2026-10-20, unchanged (see the file doc) ═════════════

mod cli;
mod rate_governor;
mod ingest;
mod dandelion_relay; // wires sigil-dandelion's Action into real TOPIC_TXS gossip
mod wg_relay; // zero-config WireGuard side-mesh — see its module docs
mod sync_auth;
mod search_index;
mod serve_read; // header-only reads for the backfill SERVE path — see its module doc
/// The serve path's budgeted record read, for the chronos archive probe (10.7.3) — nothing else.
#[doc(hidden)]
pub mod serve_read_probe {
    pub use crate::serve_read::{clamp_budget, read_records_range_budget};
}
mod tip_proof_signer; // 2026-09-12: SQIsign tip-proof signing OFF the produce loop — see its module doc (the 0.33 blk/s wall)
mod finality_wire; // Phase 2 finality observer plumbing — zero consensus effect, see its module doc
mod peer_pick; // 2026-09-11: ask only peers whose advertised height covers the range — see its module doc
mod peer_view; // 2026-09-07: tip hash + wallet state root + finalized on the peer-heights heartbeat; per-peer agreement verdicts for the K-gauge v2
mod parent_fetch; // 2026-10-07: fetch missing DAG parents BY HASH (two producers) — see its module doc
mod grandpa_node; // 2026-10-08: GRANDPA finality behind SIGIL_FINALITY_PROTOCOL=grandpa — see its module doc

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};

use sigil_dagknight::{BlockView, Braid, BraidConfig, InsertOutcome};
use sigil_events::SigilEvent;
use sigil_header::{
    BlockHash, ProofBundle, SigScheme, SigilBlockHeaderV0, SignatureBytes, SqiSignature,
    StarkProof, WesolowskiProof, HEADER_VERSION, NETWORK_ID, SQISIGN_L5_LEN,
};
use sigil_state::{SigilState, StateMutation, StateRoots, StateTransition, WalletId};
use sigil_narwhal_mempool::MempoolBackend;
use sigil_tx::{apply_tx, ed25519_keygen, ed25519_sign_tx, SignedTx, SigilTx};
use std::sync::{Arc, Mutex};

use crate::chain::ChainTip;
use crate::cli::Cli;

/// Point-to-point backfill request, sent over the flux-p2p request-response
/// channel (NOT gossipsub). The serving node answers a single requester with a
/// `BackfillResp` — no flood re-broadcast. Wire format is shared with the
/// sigil-top client; do not change these shapes.
#[derive(serde::Serialize, serde::Deserialize)]
struct BackfillReq {
    from: u64,
    to: u64,
    /// v0.7.27: the monitor (sigil-top) only stores HEADERS, so it asks for
    /// headers-only — the node then replies with a bincode `Vec<SigilBlockHeaderV0>`
    /// (≈20× smaller than full-block JSON, no JSON lexing) under the `H` magic.
    /// Old nodes don't have this field → serde defaults it false → full-block JSON
    /// (backward compatible). Node-to-node backfill leaves it false (needs full blocks).
    #[serde(default)]
    headers_only: bool,
    /// v0.33 (1M-blk/s lane): requested response codec for the headers_only path.
    /// 0 = raw `'H'+bincode` (default — old clients omit the field), 1 = `'Z'+zstd-1`.
    /// Measured on a real 4096-header chunk: 14.0× smaller (1019 → ~73 B/header) at
    /// ~20 ms compress — the wire stops being the sync bottleneck. Old servers ignore
    /// this field (serde_json skips unknown keys) and reply 'H'; clients decode both.
    #[serde(default)]
    codec: u8,
    /// H2 verify-before-sync: the requester's signed session handshake
    /// (ed25519 over the transcript, `session_pubkey` = requester's libp2p
    /// peer-id string for channel binding). Old servers ignore the unknown
    /// field; old clients omit it → `None`. See `sync_auth`.
    // flux-wire: allow — BackfillReq is serde_json (from_slice at the responder); only the RESPONSE is bincode/MessagePack
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handshake: Option<sigil_handshake::EphemeralSessionHandshakeV0>,
    /// 2026-09-13: full-block replies as ONE zstd frame over the MessagePack body
    /// (`serve_read::BACKFILL_ZSTD_MAGIC`). Old servers ignore the field and answer raw;
    /// old clients omit it (default false) and get raw. Node-to-node sets it.
    // flux-wire: allow — BackfillReq is serde_json; a skipped field here is what lets old servers ignore it
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    zstd: bool,
    /// 2026-10-07 (roadmap step 1, two producers): fetch these blocks BY HASH
    /// (lower-case hex, at most `parent_fetch::BY_HASH_MAX`) from the DAG body
    /// store, which holds side blocks a height range can never return. Old
    /// servers ignore the field; the requester sends an empty range alongside
    /// so an old server answers with nothing. See `parent_fetch`.
    // flux-wire: allow — BackfillReq is serde_json; a skipped field here is what lets old servers ignore it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by_hash: Option<Vec<String>>,
    /// 2026-10-23 (option 1): answer full blocks as the STORED chain.log records (`SIGILR1`, see
    /// `serve_read::encode_raw_records_resp`). Omitted when false, so an old server sees identical JSON; an old server
    /// that ignores it answers in the old format, which the client still decodes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    raw: bool,
    /// 2026-10-26 (10.7.3): byte budget for a full-block (`raw`) reply — the server stops before
    /// the record that would pass it and the client asks again from the next height (see
    /// `serve_read::clamp_budget`). Omitted when `None`, so an old server sees identical JSON and
    /// answers as before; an old client never sends it and gets the old answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_bytes: Option<u64>,
}

/// Ask for stored records on full-block range requests (option 1). `SIGIL_BACKFILL_RAW=0` turns it off (A/B tests).
fn want_raw() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("SIGIL_BACKFILL_RAW").map(|v| v.trim() != "0").unwrap_or(true))
}

/// The byte budget a full-block range request carries (10.7.3): 16 MiB — four in flight on one
/// connection stay ~64 MB, about 2 s on the measured Epsilon → Stockholm link (23–38 MB/s).
/// Only with `raw` (the reply the budget is measured in). `SIGIL_BACKFILL_MAX_BYTES` overrides,
/// clamped like the server clamps it; `0` sends no budget (the pre-10.7.3 request).
fn want_max_bytes() -> Option<u64> {
    static B: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    let b = *B.get_or_init(|| {
        let b = std::env::var("SIGIL_BACKFILL_MAX_BYTES").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(16 << 20);
        (b > 0).then(|| crate::serve_read::clamp_budget(b))
    });
    b.filter(|_| want_raw())
}

#[cfg(test)]
mod by_hash_wire_tests {
    use super::*;

    #[test]
    fn an_old_request_without_by_hash_still_parses() {
        let old = br#"{"from":5,"to":9,"headers_only":false,"codec":0,"zstd":true}"#;
        let r: BackfillReq = serde_json::from_slice(old).expect("old request must parse");
        assert!(r.by_hash.is_none());
        assert_eq!((r.from, r.to), (5, 9));
    }

    #[test]
    fn a_range_request_serializes_exactly_as_before() {
        let r = BackfillReq { from: 5, to: 9, headers_only: false, codec: 0, handshake: None, zstd: true, by_hash: None, raw: false, max_bytes: None };
        let s = serde_json::to_string(&r).unwrap();
        assert!(!s.contains("by_hash"), "None must be omitted so old servers see identical JSON: {s}");
    }

    #[test]
    fn a_by_hash_request_round_trips_with_an_empty_range() {
        let hashes = vec![[7u8; 32], [9u8; 32]];
        let r = BackfillReq {
            from: 1, to: 0, headers_only: false, codec: 0, handshake: None, zstd: true,
            by_hash: Some(hashes.iter().map(crate::parent_fetch::to_hex).collect()),
            raw: false,
            max_bytes: None,
        };
        let back: BackfillReq = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
        assert!(back.from > back.to, "an old server must see an empty range");
        assert_eq!(crate::parent_fetch::parse_hashes(back.by_hash.as_deref().unwrap()), hashes);
    }
}

/// 2026-10-07 (roadmap step 1): hold this node's finality vote for height `h` while
/// its own view of `h` is incomplete — something at or below `h`, within the braid's
/// `cert_pending_grace`, is still parked waiting for parents (being fetched by hash).
/// Measured on the 4-node rehearsal net with two producers: validators voted on a view
/// that held only one producer's strand, the certificate froze that strand, and the
/// other producer's blocks were dropped when they arrived. Off when the grace is 0, so
/// a node without `SIGIL_DAG_CERT_PENDING_GRACE` votes exactly as before. Bounded: a
/// parent that never arrives holds the vote for at most `grace` heights.
fn vote_held(br: Option<&Braid>, h: u64) -> bool {
    let Some(br) = br else { return false };
    let g = br.cert_pending_grace();
    if g == 0 {
        return false;
    }
    // Same reach as the braid's certificate hold: a vote at `h` is held if `h` is at or
    // above where a parked block's missing parent can sit, and within the grace.
    let reach = sigil_dagknight::braid::CERT_HOLD_PARENT_REACH;
    let floor = br.pending_floor_height();
    let mut held = matches!(floor,
        Some(floor) if floor.saturating_sub(1 + reach) <= h && floor.saturating_add(g) > h);
    // 2026-10-17: a hold must end. The parked blocks it waits for may exist on no node any
    // more (r1 from 22:17: every voter held, so finality never moved again). Once the same
    // pending floor has held votes for SIGIL_VOTE_HOLD_MAX_SECS (default 60), vote anyway.
    if held && vote_hold_expired(floor) {
        held = false;
    }
    if held {
        static HELD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = HELD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n % 256 == 0 {
            eprintln!("⏸ finality vote held at H={h}: own view incomplete (pending floor {:?}, grace {g}; {} holds so far)",
                br.pending_floor_height(), n + 1);
        }
    }
    held
}

/// True once the same pending floor has been holding votes longer than the limit
/// (`SIGIL_VOTE_HOLD_MAX_SECS`, default 60; 0 = never expire). A new floor restarts the clock.
fn vote_hold_expired(floor: Option<u64>) -> bool {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let limit = *LIMIT.get_or_init(|| {
        std::env::var("SIGIL_VOTE_HOLD_MAX_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60)
    });
    hold_clock_expired(floor, std::time::Instant::now(), std::time::Duration::from_secs(limit))
}

fn hold_clock_expired(floor: Option<u64>, now: std::time::Instant, limit: std::time::Duration) -> bool {
    static SINCE: std::sync::Mutex<Option<(Option<u64>, std::time::Instant)>> = std::sync::Mutex::new(None);
    if limit.is_zero() {
        return false;
    }
    let Ok(mut s) = SINCE.lock() else { return false };
    let started = match *s {
        Some((f, t)) if f == floor => t,
        _ => {
            *s = Some((floor, now));
            now
        }
    };
    let expired = now.duration_since(started) >= limit;
    if expired {
        static LOGGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 256 == 0 {
            eprintln!("⏯ finality vote hold EXPIRED: pending floor {floor:?} unresolved for {}s — voting on our own complete view",
                now.duration_since(started).as_secs());
        }
    }
    expired
}

/// 2026-10-08 (roadmap step 1): SPINE voting, the caller side of the signer guard
/// (`SIGIL_FINALITY_VOTE_DEPTH > 0`; see `finality_wire::VoteGuard` for the measured
/// split that makes it necessary). Instead of a vote for every accepted block, a
/// validator votes ONCE per height, for the block its own selected spine holds
/// `vote_depth` heights below the selected tip, and only for a block that extends the
/// block it voted for last. Called after every braid change; most calls return `None`
/// because the target height has not moved.
///
/// The "extends my last vote" rule is the lock that keeps one validator's votes on one
/// chain. It is released when our last vote is no longer on our spine only if a
/// certificate at or above it names a block that IS on our spine: the committee has
/// finalized past the lock. This is the prefix rule of the roadmap in its simplest
/// form, not GRANDPA; the multi-round version is the next step.
fn spine_vote(
    finality: &mut finality_wire::FinalityWire,
    br: &Braid,
    chain: &crate::chain::ChainTip,
    dag_bodies: &std::collections::HashMap<BlockHash, crate::block::Block>,
) -> Option<Vec<u8>> {
    let depth = finality.vote_depth();
    let tip = br.selected_tip()?;
    let tip_h = br.height_of(&tip)?;
    let last = finality.last_signed();
    let floor = last.map(|(h, _)| h).unwrap_or(0);
    let mut t = tip_h.checked_sub(depth)?;
    while t > floor && !finality.is_checkpoint(t) {
        t -= 1;
    }
    if t == 0 || t <= floor && last.is_some() {
        return None;
    }
    if vote_held(Some(br), t) {
        return None;
    }
    let target = br.spine_block_at(t)?;
    // A certificate only counts for a block on the GHOSTDAG chain (`set_certified`);
    // a vote for anything else would build a certificate every node ignores.
    if !br.is_on_spine(&target) {
        return None;
    }
    if let Some((lh, lhash)) = last {
        let extends = br.is_on_spine(&lhash)
            || chain.get(lh).map(|b| b.hash()) == Some(lhash)
            || finality.latest_certificate().is_some_and(|(ch, chash)| ch >= lh && br.is_on_spine(&chash));
        if !extends {
            static LOCKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = LOCKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n % 256 == 0 {
                eprintln!("🔐 finality: vote at H={t} withheld — our last vote (H={lh}) is not on our spine and no certificate covers it ({} so far)", n + 1);
            }
            return None;
        }
    }
    let order = dag_bodies.get(&target).and_then(|b| b.header.topology_commitment);
    finality.on_spine_vote(t, target, order, finality_wire::now_ms())
}

/// Running count of by-hash parent asks, so retries rotate peers (`PeerProducerAffinity::for_parent_fetch`).
static PARENT_ASKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 2026-10-07 (roadmap step 1): ask `peer` for DAG parents BY HASH (see
/// `parent_fetch`). Off the select loop; the answer lands on `tx` and is inserted
/// into the braid there. Failures are reported, sampled, never silent.
fn spawn_parent_fetch(
    mgr: &std::sync::Arc<flux_p2p::NetworkManager>,
    peer: flux_p2p::PeerId,
    hashes: &[sigil_header::BlockHash],
    hs: &std::sync::Arc<sigil_handshake::EphemeralSessionHandshakeV0>,
    tx: &tokio::sync::mpsc::Sender<Vec<crate::block::Block>>,
) {
    let req = BackfillReq {
        from: 1,
        to: 0, // empty range: an old server ignores `by_hash` and answers with nothing
        headers_only: false,
        codec: 0,
        handshake: Some((**hs).clone()),
        zstd: true,
        by_hash: Some(hashes.iter().map(crate::parent_fetch::to_hex).collect()),
        raw: false, // answered from the in-RAM DAG body store, not chain.log
        max_bytes: None,
    };
    let mgr2 = std::sync::Arc::clone(mgr);
    let tx2 = tx.clone();
    let n_want = hashes.len();
    tokio::spawn(async move {
        static BH_FAILS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let fail = |why: String| {
            let n = BH_FAILS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n % 32 == 0 {
                eprintln!("⚠ by-hash: {n_want} DAG parents from {peer} failed: {why} ({} failures so far)", n + 1);
            }
        };
        let Ok(payload) = serde_json::to_vec(&req) else { return };
        match tokio::time::timeout(std::time::Duration::from_secs(12), mgr2.send_request(peer, payload)).await {
            Err(_) => fail("no answer in 12s".into()),
            Ok(Err(e)) => fail(format!("send_request: {e}")),
            Ok(Ok(bytes)) => match crate::serve_read::decode_backfill_resp(&bytes) {
                Ok(resp) if resp.blocks.is_empty() => fail("peer holds none of them".into()),
                Ok(resp) => {
                    let _ = tx2.send(resp.blocks).await;
                }
                Err(e) => fail(format!("decode ({} B): {e}", bytes.len())),
            },
        }
    });
}

/// Point-to-point backfill response: the requested block range serialized as
/// JSON values (each element = `serde_json::to_value(&Block)`).
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BackfillResp {
    pub(crate) blocks: Vec<crate::block::Block>,
}

// ── codec=2 SNAPSHOT WIRE — server side (LANE-B, rocky-sync-B; v3 sync sprint) ──────────
// Server emitters for A's frozen codec=2 design (docs/SIGIL_SKELETON_CODEC2_v0.md):
//   codec=3 → 'P' + bincode(SnapshotHeader)   (discovery/framing; tip-dependent)
//   codec=2 → 'S' + bincode(Vec<SkeletonRecord>)  (72 B/record skeleton page)
//   codec=4 → 'F' + bincode(SnapshotTrailer)   (DEFERRED — needs flux-fold dep + a
//             producer SQIsign over (archive_root‖anchor_height‖anchor_hash); until then
//             we serve nothing for codec=4 so the client benches+downgrades → ZERO regression)
// These MUST stay byte-identical to the client copies in sigil-top/block_sync/fetch.rs
// (bincode keys on field order+type, not the struct's name/crate). Canonical home is a
// shared crate (sigil-header) — tracked with A; duplicated here so the server compiles in
// isolation. The 4 state roots are intentionally ABSENT (B #416, DeepSeek-verified: a flat
// fold can't bind interior roots; trusted roots come only from frontier full headers or the
// signed anchor).
const SNAPSHOT_MAGIC: [u8; 4] = *b"SGSN";
const SNAPSHOT_VERSION: u16 = 1;
/// Fail-loud threshold for `Braid::finality_margin()` — a quarter of the
/// `BraidConfig::final_depth` default (512, bumped from 64 on 2026-08-15).
/// Not derived from the live config automatically (the running braid's
/// config isn't retained for later reads) — if `SIGIL_DAG_FINAL_DEPTH` is
/// ever overridden away from the default, revisit this alongside it.
const FINALITY_MARGIN_WARN_THRESHOLD: u64 = 128;

#[derive(serde::Serialize, serde::Deserialize)]
struct SkeletonRecord {
    height: u64,
    block_hash: [u8; 32],
    parent_hash: [u8; 32],
}
impl SkeletonRecord {
    fn from_header(h: &sigil_header::SigilBlockHeaderV0) -> Self {
        Self { height: h.height, block_hash: h.hash(), parent_hash: h.parent_hash }
    }

    /// Feed this record's canonical 72-byte wire image (height LE ‖ block_hash ‖
    /// parent_hash) to a hasher. Byte-identical to `bincode::serialize(self)` —
    /// see `skeleton_record_hash_into_matches_bincode` — but with NO per-record
    /// heap allocation, and no `unwrap_or_default()` that could silently hash
    /// empty bytes on a (hypothetical) serialize failure. `archive_root` is built
    /// this way over EVERY record in the chain on the serve path, so dropping the
    /// alloc matters at millions of records.
    fn hash_into(&self, hh: &mut blake3::Hasher) {
        hh.update(&self.height.to_le_bytes());
        hh.update(&self.block_hash);
        hh.update(&self.parent_hash);
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SnapshotHeader {
    magic: [u8; 4],
    version: u16,
    base_height: u64,
    anchor_height: u64,
    anchor_hash: [u8; 32],
    count: u64,
}

#[cfg(test)]
mod snapshot_wire_tests {
    use super::{SkeletonRecord, SnapshotHeader, SNAPSHOT_MAGIC, SNAPSHOT_VERSION};

    /// THE cross-crate compat invariant: a SkeletonRecord MUST be exactly 72 B under
    /// bincode (u64 + 2×[u8;32], no length prefixes) — byte-identical to the client's
    /// assertion in sigil-top/block_sync/fetch.rs. If this drifts, the wire breaks.
    #[test]
    fn skeleton_record_is_72_bytes_on_the_wire() {
        let rec = SkeletonRecord { height: 7, block_hash: [1u8; 32], parent_hash: [2u8; 32] };
        assert_eq!(bincode::serialize(&rec).unwrap().len(), 72);
    }

    /// The alloc-free serve-path hash (`hash_into`) MUST feed BLAKE3 exactly the
    /// bytes `bincode::serialize` would — otherwise the producer's `archive_root`
    /// diverges from the client's `SnapshotVerifier` and every snapshot pull fails
    /// RootMismatch. Proves both the byte image and the resulting digest match, so
    /// the perf change is provably wire-identical (not just "should be").
    #[test]
    fn skeleton_record_hash_into_matches_bincode() {
        let rec = SkeletonRecord {
            height: 0x0102_0304_0506_0708,
            block_hash: [3u8; 32],
            parent_hash: [4u8; 32],
        };
        // Manual 72-B image == bincode image, byte for byte (fixint LE, no tags).
        let mut manual = Vec::with_capacity(72);
        manual.extend_from_slice(&rec.height.to_le_bytes());
        manual.extend_from_slice(&rec.block_hash);
        manual.extend_from_slice(&rec.parent_hash);
        assert_eq!(manual, bincode::serialize(&rec).unwrap(), "manual image must equal bincode");
        // ...and hash_into digests exactly that image.
        let mut a = blake3::Hasher::new();
        rec.hash_into(&mut a);
        let mut b = blake3::Hasher::new();
        b.update(&bincode::serialize(&rec).unwrap());
        assert_eq!(
            a.finalize().as_bytes(),
            b.finalize().as_bytes(),
            "hash_into digest must equal BLAKE3(bincode(rec))"
        );
    }

    /// SnapshotHeader round-trips bincode (what the client's `bincode::deserialize::<SnapshotHeader>`
    /// consumes after the 'P' tag) and carries the frozen magic/version.
    #[test]
    fn snapshot_header_roundtrips() {
        let h = SnapshotHeader {
            magic: SNAPSHOT_MAGIC,
            version: SNAPSHOT_VERSION,
            base_height: 0,
            anchor_height: 128_000_000,
            anchor_hash: [9u8; 32],
            count: 128_000_001,
        };
        let bytes = bincode::serialize(&h).unwrap();
        let back: SnapshotHeader = bincode::deserialize(&bytes).unwrap();
        assert_eq!(back.magic, *b"SGSN");
        assert_eq!(back.version, 1);
        assert_eq!(back.anchor_height, 128_000_000);
        assert_eq!(back.count, 128_000_001);
    }
}

const SCHEMA_VERSION: u16 = HEADER_VERSION;

/// Genesis-pinned trusted release-author SQIsign pubkeys (hex). The auto-updater
/// will ONLY apply a binary whose announcement is signed by one of these keys.
/// This is the single defense against fleet-wide RCE over the `/sigil/g0/release`
/// gossip topic — a release's authorizing key must be pinned here, NEVER read
/// from the announcement itself.
///
/// ⚠️ EMPTY BY DEFAULT = auto-update is OFF (fails closed). Populate with the
/// real release key(s) — run `sigil-updater keygen`, then paste the pubkey hex
/// here (or set `SIGIL_TRUSTED_RELEASE_KEYS`, comma-separated hex) — before
/// relying on OTA upgrades.
const TRUSTED_RELEASE_KEYS_HEX: &[&str] = &[
    // "<release-author SQIsign L5 pubkey hex>",
];

/// Open the mining-history store, degrading to an in-memory store on any open
/// failure instead of crashing the node.
///
/// The mining-history store is TELEMETRY ONLY — it feeds the wallet's Network
/// Power modal, not consensus. A failure to open its one subdir (a corrupted
/// mining-history CF, a permissions glitch on the data dir) must NOT take the
/// whole node down: the node would then refuse to produce or serve blocks over
/// a UI convenience. Degrading to an ephemeral (temp-dir) store loses only
/// persistence across restarts; consensus is untouched. (If even temp_dir is
/// unwritable the environment is already doomed and `open_ephemeral` will still
/// surface it — a far rarer, genuinely-fatal condition.)
fn open_mining_history_or_ephemeral(
    path: std::path::PathBuf,
) -> sigil_api::mining_history::MiningHistoryStore {
    sigil_api::mining_history::MiningHistoryStore::open(path).unwrap_or_else(|e| {
        eprintln!(
            "⚠ mining-history store failed to open ({e}) — falling back to an in-memory \
             store. Network Power history won't persist across restarts; consensus is \
             unaffected."
        );
        sigil_api::mining_history::MiningHistoryStore::open_ephemeral()
    })
}

#[cfg(test)]
mod mining_history_degrade_tests {
    use super::open_mining_history_or_ephemeral;

    /// A telemetry-store open failure must degrade to an in-memory store, never
    /// crash the node. We force the durable open to fail by putting a regular
    /// FILE where the store directory would go: flux_db opens via create_dir_all,
    /// which errors when a non-directory already occupies the path — the exact
    /// "can't open my subdir" condition this guard exists for.
    #[test]
    fn open_failure_degrades_to_ephemeral_not_panic() {
        let blocker = std::env::temp_dir().join(format!(
            "sigil-mh-open-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(&blocker, b"not a directory").expect("write blocker file");

        // Must return a WORKING store (ephemeral fallback), not panic...
        let store = open_mining_history_or_ephemeral(blocker.clone());
        // ...and it must actually function — record a real sample through it.
        store
            .record_sample(1_000, 12.5, 4)
            .expect("ephemeral fallback store must accept samples");

        let _ = std::fs::remove_file(&blocker);
    }
}

/// Build the trusted-release-key allowlist from the compiled-in constant plus
/// the optional `SIGIL_TRUSTED_RELEASE_KEYS` env (comma-separated hex). Invalid
/// hex entries are skipped with a warning rather than crashing the node.
fn trusted_release_keys() -> Vec<Vec<u8>> {
    let mut keys: Vec<Vec<u8>> = Vec::new();
    let mut push_hex = |h: &str| {
        let h = h.trim();
        if h.is_empty() {
            return;
        }
        match hex::decode(h) {
            Ok(b) => keys.push(b),
            Err(e) => eprintln!("⚠ SIGIL_TRUSTED_RELEASE_KEYS: skipping invalid hex '{}': {}", h, e),
        }
    };
    for k in TRUSTED_RELEASE_KEYS_HEX {
        push_hex(k);
    }
    if let Ok(env_keys) = std::env::var("SIGIL_TRUSTED_RELEASE_KEYS") {
        for k in env_keys.split(',') {
            push_hex(k);
        }
    }
    keys
}

/// Blocks of a range answer whose producer signatures were checked (`verify_at_height`, all cores), the failures
/// dropped. Only [`checked_blocks`] makes one, and the catch-up channel carries nothing else — so every path that
/// fetches a range checks it where it arrives, and the main loop never waits for those checks. (2026-10-23, Viktor:
/// "do 1 and 2"; before, the main loop checked each answer and waited for the parallel pass, phase after phase.)
pub(crate) struct CheckedBlocks(Vec<crate::block::Block>);

/// Check a range answer's producer signatures on the calling (network) task and keep the blocks that pass.
pub(crate) fn checked_blocks(blocks: Vec<crate::block::Block>) -> CheckedBlocks {
    let ok = crate::dag::verify_all_parallel(&blocks);
    CheckedBlocks(blocks.into_iter().zip(ok).filter_map(|(b, ok)| ok.then_some(b)).collect())
}

/// A range request in flight already covers height `h` (ranges are inclusive at both ends).
fn range_in_flight(inflight: &std::sync::Mutex<std::collections::HashSet<(u64, u64)>>, h: u64) -> bool {
    let g = match inflight.lock() { Ok(g) => g, Err(e) => e.into_inner() };
    g.iter().any(|&(from, to)| from <= h && h <= to)
}

/// The whole sigil-node program: `args` is argv as `std::env::args()` gives it (argv[0] = the program name).
/// `src/main.rs` calls this, and so does sigil-top (2026-10-20), so both run this exact code.
pub fn node_main(args: Vec<String>) -> ExitCode {
    // 2026-08-20: without this, RUST_LOG was completely inert for this binary — no
    // tracing subscriber was ever installed, so every tracing::{info,debug,warn}!
    // call anywhere in the dependency graph (flux-p2p's gossipsub mesh/graft/prune
    // diagnostics included) was silently dropped, on every node including Epsilon.
    // Purely additive: respects RUST_LOG exactly like eprintln! output already did
    // NOT respect it (application logging here uses hardcoded eprintln!, unaffected).
    // 2026-10-20: try_init — inside sigil-top a global subscriber may already be installed (init() would
    // panic). The plain node installs none before this line, so this always succeeds there.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .try_init();


    // 2026-10-19 (g3 rehearsal): a SIGIL_NETWORK=sigil-r3 build came up as sigil-g2 — the fluxc
    // compile cache keys units by source + flags, not by env!() inputs, and restored the g2
    // sigil-header. The network is fixed at BUILD time, so the binary itself is the only
    // witness: `network-id` prints what it was really compiled as (no DB, no network), and
    // SIGIL_EXPECT_NETWORK makes `start` refuse any other id before it opens anything.
    let compiled = (sigil_header::NETWORK_ID_STR, sigil_net::NETWORK_ID_STR);
    if args.get(1).map(String::as_str) == Some("network-id") {
        println!("header={} net={} g3_rules={}", compiled.0, compiled.1, sigil_header::IS_G3);
        return if compiled.0 == compiled.1 { ExitCode::SUCCESS } else { ExitCode::from(1) };
    }
    if let Ok(want) = std::env::var("SIGIL_EXPECT_NETWORK") {
        if want != compiled.0 || want != compiled.1 {
            eprintln!("🛑 sigil-node: refusing to start — SIGIL_EXPECT_NETWORK={want} but this binary was built as \
                       header={} net={}. Rebuild for the network you mean.", compiled.0, compiled.1);
            return ExitCode::from(2);
        }
    }

    // v0.36.1 snapshot subcommands, dispatched here ahead of Cli::parse —
    // cli.rs is owned by a parallel work lane this cycle, so the two new
    // verbs live in main.rs (fold into the Cli enum at the next cli.rs touch).
    match args.get(1).map(|s| s.as_str()) {
        Some("snapshot-create") => {
            return match run_snapshot_create() {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => { eprintln!("sigil-node: {:#}", e); ExitCode::from(1) }
            };
        }
        Some("snapshot-info") => {
            return match run_snapshot_info() {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => { eprintln!("sigil-node: {:#}", e); ExitCode::from(1) }
            };
        }
        // 2026-09-13: `chainlog-recompress <dir>` — rewrite chain.log in the v2 (dictionary)
        // record format. OFFLINE: stop the node first. See chain_log::recompress_offline.
        Some("chainlog-recompress") => {
            let live = args.iter().any(|a| a == "--live");
            let dir = match args.iter().skip(2).find(|a| !a.starts_with("--")) {
                Some(d) => std::path::PathBuf::from(d),
                None => { eprintln!("usage: sigil-node chainlog-recompress [--live] <dir containing chain.log>\n  --live: first pass while the node runs (no swap); rerun without it after stopping the node"); return ExitCode::from(64); }
            };
            eprintln!("⏳ chainlog-recompress: {} ({})", dir.display(), if live { "LIVE pass — no swap" } else { "final pass — node must be STOPPED" });
            let t0 = std::time::Instant::now();
            return match chain_log::recompress_offline(&dir, live) {
                Ok((n, before, after)) => {
                    println!("✓ chainlog-recompress: {} records, {:.2} GB → {:.2} GB ({:.1}×, {} → {} B/blk) in {:.0}s; old log kept as chain.log.pre-v2",
                        n, before as f64 / 1e9, after as f64 / 1e9, before as f64 / after.max(1) as f64,
                        before / n.max(1), after / n.max(1), t0.elapsed().as_secs_f64());
                    ExitCode::SUCCESS
                }
                Err(e) => { eprintln!("sigil-node: chainlog-recompress: {}", e); ExitCode::from(1) }
            };
        }
        _ => {}
    }

    let cmd = Cli::parse(&args);

    let rc = match cmd {
        Cli::Help        => { print!("{}", Cli::usage()); return ExitCode::from(64); }
        Cli::Version     => { println!("sigil-node {} (header schema v{})",
                                       env!("CARGO_PKG_VERSION"), SCHEMA_VERSION); Ok(()) }
        Cli::Start       => run_start(),
        Cli::ShowTip     => run_show_tip(),
        Cli::MintGenesis => run_mint_genesis(),
        Cli::ProduceBlock { tx_file, broadcast, dry_run } => run_produce_block(&tx_file, broadcast, dry_run),
        Cli::WgUp { iface }   => run_wg_up(&iface),
        Cli::WgDown { iface } => run_wg_down(&iface),
        Cli::WgAddPeer { iface, public_key, endpoint, allowed_ips } =>
            run_wg_add_peer(&iface, &public_key, &endpoint, &allowed_ips),
        Cli::WgListPeers { iface } => run_wg_list_peers(&iface),
    };

    match rc {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sigil-node: {:#}", e);
            ExitCode::from(1)
        }
    }
}

fn run_start() -> Result<()> {
    use anyhow::{anyhow, Context};
    use sigil_net::{
        read_transport_env, SigilNetConfig, SigilTransport, ALL_TOPICS, NETWORK_ID_STR,
        TOPIC_PEER_HEIGHTS, TOPIC_RELEASE,
    };

    let mut cfg = SigilNetConfig::default();
    // Env-driven transport override: SIGIL_TRANSPORT=direct|wireguard:<iface>|tor|wg+tor:<iface>
    cfg.transport = read_transport_env().context("parsing SIGIL_TRANSPORT")?;
    // SIGIL_P2P_PORT moves the direct-mode listen port (default 9501) so a second
    // node can run on the same host (used to verify genesis backfill locally).
    if let Ok(p) = std::env::var("SIGIL_P2P_PORT") {
        if let Ok(n) = p.trim().parse::<u16>() {
            if n != 0 { cfg.p2p_port = n; }
        }
    }
    cfg.validate()?;

    // Resolve the libp2p listen address based on the transport mode.
    let listen_addr = resolve_listen_addr(&cfg.transport, cfg.p2p_port);

    // SIGIL_NODE_ID lets an operator pin a node's identity explicitly (so two
    // nodes on different hosts get distinct, predictable PeerIds instead of
    // colliding on the default `…-node`). Falls back to HOSTNAME-derived.
    let node_id = std::env::var("SIGIL_NODE_ID").unwrap_or_else(|_| format!(
        "sigil-{}-{}",
        NETWORK_ID_STR,
        std::env::var("HOSTNAME").unwrap_or_else(|_| "node".into())
    ));
    eprintln!("⚡ sigil-node start");
    eprintln!("   node_id:         {}", node_id);
    let local_peer_id = flux_p2p::swarm::peer_id_string(&node_id);
    eprintln!("   local_peer_id:   {}", local_peer_id);
    // v0.57 (sync): publish our peer-id so a CO-LOCATED sigil-top monitor can auto-dial us over
    // loopback (tip-complete, LAN, ~0 WAN timeouts) instead of crawling the remote fleet. Same-box
    // only; the monitor confirms 127.0.0.1:9501 is live before using it. Best-effort.
    // Zero-config WireGuard side-mesh (wg_relay.rs) — additive, never touches
    // this node's primary transport/listen address. Best-effort: a failure
    // here just means no WG side-mesh this session, direct transport is
    // unaffected either way.
    let wg_state = wg_relay::ensure_up(&cfg.db_path, &local_peer_id);
    match flux_p2p::publish_sigil_peerid(&local_peer_id) {
        Ok(()) => eprintln!("   peerid published:{}", flux_p2p::sigil_peerid_path().display()),
        Err(e) => eprintln!("   (peerid publish failed: {e})"),
    }
    eprintln!("   network_id:      {}", NETWORK_ID_STR);
    eprintln!("   transport:       {}", cfg.transport.label());
    if let Some(iface) = cfg.transport.wg_interface() {
        eprintln!("   wg_interface:    {} (operator must bring up via wg-quick(8))", iface);
    }
    if cfg.transport.needs_tor() {
        #[cfg(feature = "arti")]
        eprintln!("   tor:             arti-client linked, bootstrap on first dial");
        #[cfg(not(feature = "arti"))]
        eprintln!("   tor:             ⚠ stub mode — rebuild with --features arti for real Tor");
    }
    eprintln!("   listen_addr:     {}", listen_addr);
    eprintln!("   p2p_port:        {}", cfg.p2p_port);
    eprintln!("   api_port:        {}", cfg.api_port);
    eprintln!("   db_path:         {}", cfg.db_path.display());
    eprintln!("   bootstrap_peers: {} entries", cfg.bootstrap_peers.len());
    for p in &cfg.bootstrap_peers {
        eprintln!("                    - {}", p);
    }

    // ── H2 verify-before-sync: node identity + signed handshake + serve gate ──
    // One 12h ValidatorPeer handshake minted at startup, attached to every
    // outgoing BackfillReq; the serve path admits peers via `sync_auth_gate`
    // (log-only unless SIGIL_HANDSHAKE_REQUIRE=1). Wire-compatible both ways.
    let hs_sk = sync_auth::load_or_create_identity(&cfg.db_path);
    let sync_hs = std::sync::Arc::new(sync_auth::mint(&hs_sk, NETWORK_ID_STR, &local_peer_id, now_ms()));
    let mut sync_auth_gate = sync_auth::SyncAuth::from_env(NETWORK_ID_STR);
    eprintln!(
        "   sync-auth:       H2 handshake minted (ValidatorPeer, 12h) · enforce={}",
        sync_auth_gate.enforcing()
    );

    // Tor-only without arti = hard error. The operator asked for Tor; they get Tor or a clear failure.
    #[cfg(not(feature = "arti"))]
    if matches!(cfg.transport, SigilTransport::Tor) {
        return Err(anyhow!(
            "SIGIL_TRANSPORT=tor selected but sigil-node was built without --features arti. \
             Rebuild with: fluxc build --package sigil-node --features sigil-net/arti"
        ));
    }

    let net_config = flux_p2p::NetworkConfig {
        node_id: node_id.clone(),
        listen_addr,
        bootstrap_peers: cfg.bootstrap_peers.clone(),
        dagknight_enabled: true,  // Track A: DAGKnight BFT consensus active
        sap_enabled: true,
        x_algo_enabled: true,
        entanglement_enabled: true, // QtFT entanglement routing active
        gossipsub_topics: ALL_TOPICS.iter().map(|s| s.to_string()).collect(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("tokio runtime build")?;

    rt.block_on(async move {
        let mut mgr = flux_p2p::NetworkManager::new(net_config);
        mgr.start()
            .await
            .map_err(|e| anyhow!("flux-p2p start: {}", e))?;
        // NetworkManager is not Clone; share it across the async select loop and
        // the spawned point-to-point backfill request tasks via Arc. All of
        // publish/summary/drain_events/respond/stop/send_request take &self, so
        // the Arc is sufficient (start() above ran while still owned mutable).
        let mgr = std::sync::Arc::new(mgr);
        eprintln!("✓ flux-p2p NetworkManager started on :{}", cfg.p2p_port);
        eprintln!("  subscribed topics: {}", ALL_TOPICS.len());

        // ── Activate Tor ────────────────────────────────────────────────────
        // When the transport asks for Tor egress (`tor` / `wg+tor`), bootstrap
        // a REAL Arti client: downloads the live Tor consensus + builds an
        // entry circuit. Held in `_tor_client` for the node's lifetime so the
        // circuits stay warm; per-peer stream isolation (sigil-net-tor) is then
        // available for off-mesh dials. HONEST: this makes Tor *live in the
        // process* — routing the libp2p gossip ITSELF through Tor (a SOCKS /
        // Arti libp2p transport) is the next integration; today WG carries the
        // validator mesh and Arti stands ready for off-mesh / RPC egress.
        #[cfg(feature = "arti")]
        let _tor_client = if cfg.transport.needs_tor() {
            eprintln!("⏳ Tor: bootstrapping Arti (downloading consensus, building entry circuit)…");
            match sigil_net::TorClient::bootstrap(sigil_net::TorConfig::default()).await {
                Ok(tc) => {
                    eprintln!("✓ Tor LIVE — Arti bootstrapped, per-peer circuit isolation ready");
                    Some(tc)
                }
                Err(e) => {
                    eprintln!("🔴 Tor bootstrap failed ({e}) — continuing on the WG underlay");
                    None
                }
            }
        } else {
            None
        };

        // DEMO: prove a tiny PrivateSubmit egresses over a DEDICATED, per-layer,
        // ROTATING Tor circuit (selective-egress policy) while bulk gossip rides
        // WireGuard. Set SIGIL_TOR_DEMO_TARGET=host:port to a Tor-reachable
        // endpoint. The payload is tiny + classed PrivateSubmit, so the policy
        // routes it to Tor on circuit key `PrivateSubmit::demo-validator|e<epoch>`.
        #[cfg(feature = "arti")]
        if let (Some(tc), Ok(target)) =
            (_tor_client.as_ref(), std::env::var("SIGIL_TOR_DEMO_TARGET"))
        {
            let tc = tc.clone();
            tokio::spawn(async move {
                let mut n = 0u64;
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
                loop {
                    tick.tick().await;
                    n += 1;
                    let payload = format!("sigil-shielded-submit#{n}").into_bytes();
                    match sigil_net::tor_policy::tor_send(
                        &tc,
                        &target,
                        "demo-validator",
                        sigil_net::EgressClass::PrivateSubmit,
                        &payload,
                    )
                    .await
                    {
                        Ok(sent) => eprintln!(
                            "🧅 PrivateSubmit #{n} → Tor: {sent}B over a dedicated rotating circuit → {target}"
                        ),
                        Err(e) => eprintln!("🧅 PrivateSubmit #{n} Tor egress failed: {e}"),
                    }
                }
            });
        }

        // Bootstrap the local chain from a deterministic genesis. Every node
        // mint-genesis call produces byte-identical block 0 (see
        // GENESIS_TIMESTAMP_MS) so block 1+ can chain across nodes.
        let mut chain = ChainTip::new();
        let snap_dir = snapshot::snapshot_dir();
        // ONE-CHAIN: the adaptive emission controller (opt-in SIGIL_EMISSION_ADAPTIVE=1).
        // Persisted watermark survives restarts; genesis anchored at first run.
        let emission_genesis_ts = std::env::var("SIGIL_GENESIS_TS").ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
        let mut emission = coinbase::load_controller(&snap_dir, emission_genesis_ts);
        // S18 fix (2026-11-14, lane sigil-r3-rehearsal-1114): the settled height the reward controller's rate
        // window has been fed up to. None until the first mint tick (then it starts at the current settled tip).
        let mut rate_fed_height: Option<u64> = None;
        // S19 merge (2026-11-17): the settled-height rate feed is a change to what a block-maker emits, so it rides
        // the switch that already means "size the reward from the whole chain, not from this maker":
        // SIGIL_EMISSION_CHAINWIDE=1. Off (the live g3 maker today) = the 10.7.8 behaviour, byte for byte: the rate
        // window is fed by this maker's own mints at settle time. On = fed from the settled height (r3 S19, 43.5 h
        // with two makers: issuance 1.002x of the schedule, every 4 h window 0.984x–1.028x). Read once at boot.
        let rate_from_settled = std::env::var("SIGIL_EMISSION_CHAINWIDE").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
        if emission.is_some() {
            eprintln!("💠 adaptive emission controller LIVE — time-based halving + PID rate control (watermark persisted)");
        }
        // Memory-bound persistence: an append-only on-disk block log. On boot we
        // STREAM-replay it (one block at a time → bounded RAM) to rebuild state +
        // the recent window; older blocks stay on disk. This replaced the
        // load-the-whole-chain-into-RAM aether snapshot that OOM-killed the producer.
        let mut chain_log = chain_log::ChainLog::open(&snap_dir)
            .map_err(|e| anyhow!("open chain.log: {}", e))?;
        if chain_log.height() > 0 {
            // ── v0.36.1 GENESIS GUARD L1: before touching anything, confirm the on-disk
            // chain was produced by a binary with OUR genesis. INCIDENT 2026-06-10: a
            // diverged binary read 21.9M blocks, chain.apply REJECTED every one, it resumed
            // at H=0 and APPENDED a fresh chain to the live 57GB log (data corruption).
            // Compare genesis hashes BEFORE replay; mismatch → refuse, touch nothing.
            let expected_genesis_hash = build_genesis()
                .map_err(|e| anyhow!("build_genesis (guard): {}", e))?
                .hash();
            match chain_log.get(0) {
                Some(disk_genesis) => {
                    let disk_hash = disk_genesis.hash();
                    if disk_hash != expected_genesis_hash {
                        eprintln!("\n🛑 FATAL: genesis mismatch — refusing to start. chain.log left UNTOUCHED.");
                        eprintln!("   expected (this binary): {}", hex_short_block(&expected_genesis_hash));
                        eprintln!("   on disk (chain.log):    {}", hex_short_block(&disk_hash));
                        eprintln!("   This binary is INCOMPATIBLE with the existing chain.");
                        eprintln!("   → use a matching binary, restore a backup, or archive chain.log to start fresh.\n");
                        std::process::exit(1);
                    }
                }
                None => {
                    eprintln!("\n🛑 FATAL: chain.log reports height {} but block 0 is unreadable — refusing to start.\n",
                        chain_log.height());
                    std::process::exit(1);
                }
            }
            // ── v0.36.1 SNAPSHOT BOOT: try the producer state snapshot FIRST. A valid
            // snapshot replaces the full-log replay (~35 min over 52 GB / ~21M blocks)
            // with restore + tail replay of only the blocks since the last 📸 (seconds).
            // Every failure mode (missing / corrupt / wrong chain / ahead-of-log /
            // incomplete tail) logs WHY and falls back to the full-replay path below,
            // which stays byte-for-byte unchanged.
            let t_boot = std::time::Instant::now();
            early_stop::install(); // 2026-10-24: a stop during the rebuild saves a snapshot instead of losing the replay
            let mut booted_from_snapshot = false;
            match snapshot::load_state(&snap_dir) {
                Some(snap) if snap.snapshot_height < chain_log.height() => {
                    // Continuity gate: the snapshot's tip block must BE the chain.log
                    // block at the same height — rejects snapshots from a diverged
                    // chain or a truncated/rewritten log before any state is trusted.
                    //
                    // 2026-08-20: `get_by_height` (verifies the real height field),
                    // not `get` (trusts array-position == height, which `open()`'s
                    // startup scan doesn't actually guarantee — see its doc comment
                    // in chain_log.rs). Was `chain_log.get(...)` — that mismatch is
                    // exactly what caused every single restart to report a false
                    // "doesn't match" and fall back to a full replay, even though
                    // the snapshot was never actually corrupt or diverged.
                    let log_tip_hash = chain_log.get_by_height(snap.snapshot_height).map(|b| b.hash());
                    if snap.tip_block_hash() != log_tip_hash {
                        eprintln!("⚠ snapshot tip @H={} does not match chain.log at that height — falling back to full replay",
                            snap.snapshot_height);
                    } else {
                        let snap_h = snap.snapshot_height;
                        let mut restored = snap.restore();
                        let mut tail_applied: u64 = 0;
                        // 2026-10-24: tell the screen what is going on (its API view is silent until boot ends)
                        let tail_top = chain_log.tip_real_height().unwrap_or(snap_h);
                        let mut tail_seen: u64 = 0;
                        let mut last_pw = boot_progress_long_ago();
                        let tail_gap = std::time::Duration::from_secs(std::env::var("SIGIL_SNAPSHOT_MIN_GAP_SECS")
                            .ok().and_then(|v| v.parse().ok()).unwrap_or(60));
                        let mut tail_rs = std::time::Instant::now();
                        let tail_inflight = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        match chain_log::ChainLog::replay_from(&snap_dir, snap_h + 1, |b| {
                            if restored.apply(b).is_ok() { tail_applied += 1; }
                            tail_seen += 1;
                            if early_stop::requested() { early_stop::save_and_exit(&restored, &snap_dir, "the tail replay"); }
                            early_stop::maybe_rebuild_snapshot(&restored, &snap_dir, &mut tail_rs, tail_gap, &tail_inflight, "the tail replay");
                            if last_pw.elapsed() >= std::time::Duration::from_secs(1) {
                                write_boot_progress(&snap_dir, "tail", snap_h + tail_seen, tail_top);
                                last_pw = std::time::Instant::now();
                            }
                        }) {
                            Ok(tail_read) => {
                                // 2026-08-20 (part 2 of the same bug): `chain_log.height()`
                                // is the raw ON-DISK RECORD COUNT, which carries the exact
                                // same +1077 historical anomaly as the lookup above — it is
                                // NOT reliably "real tip height + 1" post-restart. Compare
                                // against `tip_real_height()` (reads the last record's own
                                // `header.height` field) instead, so a healthy snapshot boot
                                // isn't rejected by a unit mismatch (count vs. real height).
                                let log_next_height = chain_log.tip_real_height().map(|h| h + 1);
                                if Some(restored.height()) == log_next_height {
                                    chain = restored;
                                    booted_from_snapshot = true;
                                    eprintln!("⚡ snapshot boot: H={} + tail {} blocks ({:.1}s) → resuming at H={} (window base {})",
                                        snap_h, tail_read, t_boot.elapsed().as_secs_f64(),
                                        chain.height(), chain.window_base());
                                } else {
                                    // Tail blocks rejected → restored chain is BEHIND the log.
                                    // Producing from here would append diverging heights to the
                                    // live log (the 2026-06-10 corruption mode) — full replay
                                    // instead, which hits the L2 guard if truly incompatible.
                                    eprintln!("⚠ snapshot boot incomplete: chain H={} vs log real-tip-next {:?} (tail read {}, applied {}) — falling back to full replay",
                                        restored.height(), log_next_height, tail_read, tail_applied);
                                }
                            }
                            Err(e) => eprintln!("⚠ snapshot tail replay failed: {} — falling back to full replay", e),
                        }
                    }
                }
                Some(snap) => {
                    eprintln!("⚠ snapshot @H={} is AHEAD of chain.log (height {}) — log truncated? ignoring snapshot, full replay",
                        snap.snapshot_height, chain_log.height());
                }
                None => {
                    eprintln!("ℹ no usable state snapshot at {} ({}) — full replay",
                        snapshot::state_snapshot_path(&snap_dir).display(), snapshot::diagnose_state(&snap_dir));
                }
            }
            // ── GENESIS GUARD L2: count APPLIED vs READ during replay. If the log has
            // blocks but none apply, ABORT instead of silently falling through to a fresh
            // genesis that appends to the existing log (the exact incident failure mode).
            if !booted_from_snapshot {
            let mut applied: u64 = 0;
            // 2026-10-24: the full replay is the slow one — minutes on a PC — and the API is silent meanwhile
            let replay_top = chain_log.tip_real_height().unwrap_or(0);
            let mut seen: u64 = 0;
            let mut last_pw = boot_progress_long_ago();
            let rebuild_gap = std::time::Duration::from_secs(std::env::var("SIGIL_SNAPSHOT_MIN_GAP_SECS")
                .ok().and_then(|v| v.parse().ok()).unwrap_or(60));
            let mut last_rs = std::time::Instant::now();
            let rs_inflight = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let n = chain_log::ChainLog::replay(&snap_dir, |b| {
                if chain.apply(b).is_ok() { applied += 1; }
                seen += 1;
                if early_stop::requested() { early_stop::save_and_exit(&chain, &snap_dir, "the rebuild"); }
                // 📸 2026-10-24: a long rebuild saves along the way too, so an interrupted one resumes instead of restarting
                early_stop::maybe_rebuild_snapshot(&chain, &snap_dir, &mut last_rs, rebuild_gap, &rs_inflight, "the rebuild");
                if last_pw.elapsed() >= std::time::Duration::from_secs(1) {
                    write_boot_progress(&snap_dir, "replay", seen, replay_top);
                    last_pw = std::time::Instant::now();
                }
            }).map_err(|e| anyhow!("chain.log replay: {}", e))?;
            if n > 0 && (applied == 0 || chain.height() == 0) {
                eprintln!("\n🛑 FATAL: replay read {} blocks but applied {} (chain at H={}).", n, applied, chain.height());
                eprintln!("   Every block was REJECTED — binary incompatible with chain data.");
                eprintln!("   Refusing to re-genesis over the existing log.\n");
                std::process::exit(1);
            }
            eprintln!("♻️  RECOVERED {} blocks from chain.log (streamed, {} applied) → resuming at H={} (window base {})",
                n, applied, chain.height(), chain.window_base());
            }
        } else {
            let genesis = build_genesis().map_err(|e| anyhow!("build_genesis: {}", e))?;
            let genesis_hash = genesis.hash();
            let graw = chain_log::encode_record(&genesis).unwrap_or_default();
            chain.apply(genesis).map_err(|e| anyhow!("genesis apply: {:#}", e))?;
            let _ = chain_log.append_bytes(&graw);
            eprintln!("✓ chain initialised at H=0 — genesis hash {}",
                hex_short_block(&genesis_hash));
        }

        // Halt latch: once flipped, the node stops accepting blocks but
        // keeps gossipping its heartbeat so an operator can spot the halt
        // in fluxmux / log tail.
        let mut diverged = false;

        // Producer loop (opt-in via SIGIL_PRODUCER=1): mint + broadcast an
        // empty block every SIGIL_PRODUCE_MS (default 100ms) on the blocks
        // topic. Lets one node STREAM a chain so peers can measure cross-host
        // blocks/sec. Receivers count + apply (see the TOPIC_BLOCKS branch).
        let produce = std::env::var("SIGIL_PRODUCER")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        // 2026-12-04: the post-quantum checkpoint rule — its state, and loud warnings when this node's settings
        // disagree with the compiled network interval or could not follow / make checkpoints once it activates.
        for line in crate::producer_signing::hybrid_rule_startup_lines(produce) {
            eprintln!("{line}");
        }
        let produce_ms: u64 = std::env::var("SIGIL_PRODUCE_MS")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(100);
        // Sub-ms target: SIGIL_PRODUCE_US=200 → 5000 blocks/s setpoint.
        // Falls back to produce_ms×1000; floor 50µs so we don't spin the core.
        let produce_us: u64 = std::env::var("SIGIL_PRODUCE_US")
            .ok().and_then(|v| v.parse().ok())
            .unwrap_or_else(|| produce_ms.saturating_mul(1000).max(200));
        let feed_every: u64 = std::env::var("SIGIL_FEED_EVERY")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
        // Grace after first peer before minting block 1 — lets the gossipsub
        // mesh GRAFT so the receiver actually gets H=1 onward (otherwise it
        // joins mid-stream and gaps forever, Phase 0 has no backfill).
        let grace_ms: u64 = std::env::var("SIGIL_PRODUCE_GRACE_MS")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(4000);
        // 2026-10-17 (issue 7): catch up before producing — see the gate in the produce arm.
        let produce_boot_at = std::time::Instant::now();
        let produce_sync_margin: u64 = std::env::var("SIGIL_PRODUCE_SYNC_MARGIN")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let produce_sync_wait = std::time::Duration::from_secs(
            std::env::var("SIGIL_PRODUCE_SYNC_WAIT_S").ok().and_then(|v| v.parse().ok()).unwrap_or(20),
        );
        // 📸 v0.36.1: periodic producer state snapshot every SIGIL_SNAPSHOT_EVERY
        // blocks (default 100_000 ≈ 10 min at ~156 blk/s; 0 disables). The capture
        // (clone of state + 8192-block window) happens on the producer tick; the
        // serialize + atomic write run on a detached OS thread so the few-MB disk
        // write never stalls block production (tick uses MissedTickBehavior::Skip
        // anyway). `snap_inflight` prevents overlapping writers on the shared
        // state-snapshot.tmp path.
        let snapshot_every: u64 = std::env::var("SIGIL_SNAPSHOT_EVERY")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
        let snap_inflight = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        clear_boot_progress(&snap_dir); // boot is over: the API answers from here on
        early_stop::mark_booted(); // from here the tokio handlers decide; no raw "exit now" escape
        // 📸 2026-10-24: nodes that do not make blocks (user nodes, followers) save one along the way too —
        // every `snapshot_every` blocks while catching up, every SIGIL_SNAPSHOT_EVERY_SECS (600) at the tip —
        // so a crash, a closed window or a power cut costs minutes instead of a replay of the whole chain.
        let follower_snap_secs: u64 = std::env::var("SIGIL_SNAPSHOT_EVERY_SECS")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(600);
        // …but never closer than SIGIL_SNAPSHOT_MIN_GAP_SECS (60): at 16k blk/s a pure block rule would save every
        // ~6 s, and each save costs a SQIsign signature (1–4 s) plus ~20–30 MB of writing.
        let follower_snap_min_gap = std::time::Duration::from_secs(std::env::var("SIGIL_SNAPSHOT_MIN_GAP_SECS")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(60));
        let mut follower_snap_last_h: u64 = chain.height();
        // "Long ago", so the first block after boot already saves one. checked_sub: on Windows an Instant counts
        // from boot, and `now - 10 min` right after a PC starts would panic.
        let mut follower_snap_last_at = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(follower_snap_secs))
            .unwrap_or_else(std::time::Instant::now);
        let mut early_stop_tick = tokio::time::interval(std::time::Duration::from_millis(500));
        early_stop_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut state_snap_tick = tokio::time::interval(std::time::Duration::from_secs(30));
        state_snap_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        if !produce && (snapshot_every > 0 || follower_snap_secs > 0) {
            eprintln!("📸 state snapshot every {} blocks or {} s of progress → {}",
                snapshot_every, follower_snap_secs, snapshot::state_snapshot_path(&snap_dir).display());
        }
        if produce && snapshot_every > 0 {
            eprintln!("📸 state snapshot every {} blocks → {}",
                snapshot_every, snapshot::state_snapshot_path(&snap_dir).display());
        }
        let mut first_peer_at: Option<std::time::Instant> = None;
        let mut producing = false;
        let mut last_tip_event: u64 = 0;
        // Short producer tag for the per-block dag.html feed line.
        let prod_tag = if node_id.contains("eps") { "E" }
            else if node_id.contains("delta") { "D" }
            else if node_id.contains("gamma") { "G" }
            else if node_id.contains("beta") { "B" } else { "?" };

        // ── verify-once mempool + tx load-gen (Stargate #3 → real TPS) ───────
        // SIGIL_TXGEN=N packs up to N verify-once ed25519 txs per block. The
        // gen task SIGNS + the mempool VERIFIES each tx exactly once on ingest;
        // the producer PULLS verified txs (no re-verify) and commits their
        // count+root into the header. N=0 (default) keeps empty-block behaviour.
        let txgen: usize = std::env::var("SIGIL_TXGEN")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        // SIGIL_BRAIDPOOL_v1_1.md Phase B: MempoolBackend is the ONE mempool
        // handle this node and sigil-api's money API both hold (see its doc
        // comment for the correctness hazard that requires this). Defaults
        // to the legacy single-mutex backend unless SIGIL_BRAIDPOOL=1 —
        // byte-for-byte the same behavior as before this type existed.
        let mempool: Arc<MempoolBackend> = Arc::new(MempoolBackend::from_env());

        // ONE-CHAIN step 2: the PROPER money API (sigil-api, axum + flux-api SDKs)
        // — balance / supply / signed-send / tx-status. Shares this producer's
        // mempool + a published state snapshot. Supersedes rpcd; gated by
        // SIGIL_MONEY_API=<addr> (e.g. 0.0.0.0:8181).
        // P1 mining-onto-the-braid: the bridge the producer publishes its frontier
        // into and pops verified dual-lane solves from. Always constructed (cheap,
        // inert without a producer); the API exposes it, and `SIGIL_MINING_GATED=1`
        // makes block production wait on real work.
        // Real wallet/transaction/block search (2026-08-20, operator-directed).
        // Loads whatever was already indexed as of last shutdown (fast — no
        // full replay needed on every restart) and spawns a background
        // catch-up + poll task. See search_index.rs's module doc for why this
        // tails ChainLog instead of hooking block-apply directly: it's a
        // completely separate reader of the same durable log, so it can never
        // affect (or be affected by) the actual consensus/settlement code.
        // KILL-SWITCH (2026-08-26, operator-approved during the frozen-tip incident).
        // The indexer is a pure *reader* of ChainLog and can never corrupt consensus
        // state -- but it is NOT free: it shares this process's CPU and its cgroup RSS
        // ceiling. Measured on the live producer that day: the on-disk index was
        // ~210k blocks behind tip (indexed-to-height 1,971,511 vs tip 2,180,884), so
        // every boot re-entered a multi-hour catch-up that pinned a core (perf: 19%
        // num_bigint, 13% serde_json, drop_in_place<flux_search::Document>,
        // SearchEngine::rebuild_runtime_indexes) and grew RSS ~17 MB/s until the
        // cgroup MemoryMax OOM-killed the node -- a restart loop that never reached
        // block production at all (io: 10.4 GB read, 45 KB written).
        //
        // SIGIL_SEARCH_INDEX=0 skips BOTH the ~1.25 GB index load and the background
        // catch-up. `/search` then answers from an empty engine (zero results) instead
        // of taking the whole node down with it. Default is UNCHANGED (enabled), so
        // this is inert unless the operator sets the env var.
        // REVERT: unset SIGIL_SEARCH_INDEX (or set it to 1), restart.
        let search_enabled = std::env::var("SIGIL_SEARCH_INDEX")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        let search_engine: Arc<Mutex<flux_search::SearchEngine>> =
            Arc::new(Mutex::new(if search_enabled {
                search_index::load_or_new(&snap_dir)
            } else {
                eprintln!(
                    "🔎 search index DISABLED (SIGIL_SEARCH_INDEX=0) — /search returns \
                     no results; block production unaffected"
                );
                flux_search::SearchEngine::new()
            }));
        if search_enabled {
            search_index::spawn_indexer(
                snap_dir.clone(),
                Arc::clone(&search_engine),
                std::time::Duration::from_secs(5),
            );
        }
        let mining_bridge = Arc::new(sigil_api::mining::MiningBridge::new());
        // Wallet-authenticated send queue — the producer drains it into every
        // block's tx set unconditionally (see the `block_txs` build below),
        // same "always constructed, inert without traffic" shape as
        // `mining_bridge`. See `sigil_api::send` module docs for why this is
        // a bridge instead of routing through `Mempool::ingest`.
        let send_bridge = Arc::new(sigil_api::send::SendBridge::new());
        // SIGIL-Nation wallet-authenticated welfare-claim / citizen-attest
        // queue — same drain contract as `send_bridge`. Inert without
        // traffic, and consensus refuses nation txs below the activation
        // height anyway (sigil_bank::welfare::WELFARE_FROM_HEIGHT).
        let nation_bridge = Arc::new(sigil_api::nation::NationBridge::new());
        // PV-1 private transfers. Drained on the same contract as `send_bridge`:
        // re-embedded into every candidate, retired only when one lands on the spine.
        let shielded_bridge = Arc::new(sigil_api::shielded::ShieldedBridge::new());
        // Instant confirm DELIVERY (2026-09-12): the bus `/v1/events`, `/v1/transactions/:hash/wait`
        // and the webhook dispatcher read. The shielded bridge publishes accepted/in_block/
        // applied/rejected; the finality gate publishes certificates; the producer tips.
        // Constructed unconditionally (like the bridges) so a gate raise on a node without
        // the money API is still a no-op publish, never a missing handle.
        let events_bus = Arc::new(sigil_api::events::EventBus::new());
        shielded_bridge.set_events(Arc::clone(&events_bus));
        // Dandelion++ tx-gossip privacy relay (dandelion_relay.rs): one actor
        // task owns the DandelionRouter; everything else just sends it a Cmd.
        // Always on — no env gate, since it degrades to normal fluff-only
        // behavior with zero peers or zero traffic, same as the crate's own
        // "originate with no peers falls back to fluff" test guarantees.
        // Must come after `shielded_bridge`: spawn() wires its relay hook.
        let dandelion_tx = crate::dandelion_relay::spawn(Arc::clone(&mgr), Arc::clone(&mempool), Arc::clone(&shielded_bridge));
        // R1: tx/batch INGEST BRIDGE — the first real user-tx path into the producer
        // mempool (wallets / rpcd-forwarder / loadgen). Env-gated by SIGIL_API_PORT;
        // shares the mempool Arc like the TXGEN feeder. Off unless set.
        if let Some(api_port) = std::env::var("SIGIL_API_PORT").ok()
            .and_then(|s| s.parse::<u16>().ok()).filter(|p| *p > 0)
        {
            crate::ingest::spawn(Arc::clone(&mempool), dandelion_tx.clone(), api_port);
            eprintln!("\u{1f310} tx ingest API on :{api_port} — POST /tx, POST /batch, GET /mempool");
        }
        // SIGIL <-> Polygon bridge — admin/relayer are real SIGIL wallet
        // addresses (32-byte Ed25519 pubkeys), NOT Polygon/EVM addresses;
        // configured via env so no key material is ever hardcoded in source.
        // `admin_wallet` can only pause/rotate, never unlock — see bridge
        // module docs for why that split is deliberate. Absent env vars
        // leave the bridge inert (submit_lock/unlock/pause all reject)
        // rather than defaulting to some implicit trusted address.
        let bridge_bridge = Arc::new(sigil_api::bridge::BridgeBridge::new(
            std::env::var("SIGIL_BRIDGE_ADMIN_WALLET").ok().as_deref().and_then(sigil_api::hex32),
            std::env::var("SIGIL_BRIDGE_RELAYER_WALLET").ok().as_deref().and_then(sigil_api::hex32),
        ));
        // The bridge's SHIELDED vault. Since the privacy-only change consensus refuses
        // every transparent `Send`, so a lock is now a `Shield` into a vault-owned note
        // and the vault needs a real key — see `sigil_api::bridge_vault`. Absent seed =
        // no vault = locking refuses loudly; it never falls back to the retired shape.
        {
            use sigil_api::bridge_vault::{BridgeVault, DEFAULT_LEDGER_PATH, DEFAULT_SEED_PATH};
            let seed_path = std::env::var("SIGIL_BRIDGE_VAULT_SEED")
                .unwrap_or_else(|_| DEFAULT_SEED_PATH.to_string());
            let ledger_path = std::env::var("SIGIL_BRIDGE_VAULT_LEDGER")
                .unwrap_or_else(|_| DEFAULT_LEDGER_PATH.to_string());
            match BridgeVault::open(std::path::Path::new(&seed_path), std::path::Path::new(&ledger_path)) {
                Ok(v) => {
                    let pk = v.public_key_hex();
                    bridge_bridge.set_vault(Arc::new(v));
                    println!("🔐 bridge vault loaded — shielded pk {pk} (seed {seed_path})");
                }
                Err(e) => {
                    // Not fatal: a node that does not run the bridge is a normal node.
                    println!("ℹ bridge vault NOT loaded ({seed_path}: {e}) — /v1/bridge/lock will refuse");
                }
            }
        }
        // Wallet-authenticated swap / add-liquidity / remove-liquidity queue —
        // same "always constructed, inert without traffic" shape as
        // `send_bridge`/`bridge_bridge`. See `sigil_api::dex` module docs.
        let dex_bridge = Arc::new(sigil_api::dex::DexBridge::new());
        // Wallet-authenticated USDS mint/redeem queue — same shape as
        // `dex_bridge`. See `sigil_api::usds` / `sigil_usds` module docs.
        let usds_bridge = Arc::new(sigil_api::usds::UsdsBridge::new());
        // USDS <-> Polygon bridge — a SEPARATE instance from `bridge_bridge`
        // (native SIGIL), its own vault/admin/relayer, its own env vars, on
        // purpose (see `sigil_api::usds_bridge` module docs for why the two
        // bridges must never share a trust boundary).
        let usds_polygon_bridge = Arc::new(sigil_api::usds_bridge::UsdsBridgeBridge::new(
            std::env::var("SIGIL_USDS_BRIDGE_ADMIN_WALLET").ok().as_deref().and_then(sigil_api::hex32),
            std::env::var("SIGIL_USDS_BRIDGE_RELAYER_WALLET").ok().as_deref().and_then(sigil_api::hex32),
        ));
        // Read-only GHOSTDAG snapshot for the DagKnight visualization — see
        // sigil_api::dagknight module docs. `braid` (below, once dag_mode is
        // on) is never locked; only the periodic copy written here is.
        // Always constructed, inert until the dag-snapshot tick starts
        // writing (dag_mode off ⇒ stays at its zero-value default forever).
        let dag_snapshot_bridge = Arc::new(sigil_api::dagknight::DagSnapshotBridge::new());
        // The SIGIL Nation Supreme Court. Its block archive is fed from the produce arm below
        // (`court_bridge.record_block`) — from the produce arm when this node MINTS, and from all
        // three follower apply paths when it RECEIVES. Both matter: a follower that never recorded
        // would answer /v1/court/roots with "I hold nothing", and the cross-check between two
        // independently-operated nodes — the entire reason the endpoint exists — would only ever
        // work on the single node that produces. Request handlers never write; same "producer
        // publishes, handlers only read" contract as dag_snapshot_bridge. A court with no blocks
        // can order nothing, and says so, rather than exporting an empty packet that looks like
        // innocence.
        let court_bridge = Arc::new(sigil_api::court::CourtBridge::new());
        // Durable hashrate/miner-count time series for the wallet's Network
        // Power modal (24h/7d/30d/1y/all) — see
        // sigil_api::mining_history module docs. Lives in its own subdir of
        // the same snapshot directory search_index already uses; opening it
        // is cheap (flux-db, same as sigil-block-store) and always
        // succeeds/creates-on-first-run, so this is unconditional (not
        // gated on SIGIL_MONEY_API) the same way mining_bridge is — the
        // sampler itself only ever runs once the money API is up, below.
        let mining_history_store =
            Arc::new(open_mining_history_or_ephemeral(snap_dir.join("mining-history")));
        // Phase 3 (2026-09-08): the newest adopted certificate, published on /v1/finality.
        let finality_view: Arc<std::sync::RwLock<Option<serde_json::Value>>> = Arc::new(std::sync::RwLock::new(None));
        let tip_proof_view: Arc<std::sync::RwLock<Option<serde_json::Value>>> = Arc::new(std::sync::RwLock::new(None));
        // 2026-09-12: the key lives on a dedicated signer thread; the produce loop
        // only ever offers it a job (see tip_proof_signer's module doc).
        let tip_signer: Option<tip_proof_signer::TipProofSigner> = match load_sqisign_key() {
            Some((sk, pk)) => Some(tip_proof_signer::TipProofSigner::spawn(sk, pk, Arc::clone(&tip_proof_view))),
            None => {
                eprintln!("tip-proof: no SQIsign key (SIGIL_TIP_PROOF_KEY / ~/.flux-agent-key.json) — /v1/finality/tip-proof stays empty");
                None
            }
        };
        let money_state: Option<Arc<std::sync::RwLock<SigilState>>> =
            std::env::var("SIGIL_MONEY_API").ok().filter(|s| !s.is_empty()).map(|addr| {
                let shared = Arc::new(std::sync::RwLock::new(chain.state_snapshot()));
                // v7 (2026-10-12): the door reads anchor generations and the v7 flag from the
                // settled pool, so its proof precheck runs the matching verifier.
                shielded_bridge.set_pool_view(Arc::clone(&shared));
                let app = sigil_api::AppState {
                    mempool: Arc::clone(&mempool),
                    state: Arc::clone(&shared),
                    finality: Arc::clone(&finality_view),
                    tip_proof: Arc::clone(&tip_proof_view),
                    events: Arc::clone(&events_bus),
                    webhooks: Arc::new(sigil_api::events::WebhookRegistry::from_env()),
                    mining: Arc::clone(&mining_bridge),
                    send: Arc::clone(&send_bridge),
                    shielded: Arc::clone(&shielded_bridge),
                    bridge: Arc::clone(&bridge_bridge),
                    dex: Arc::clone(&dex_bridge),
                    usds: Arc::clone(&usds_bridge),
                    usds_bridge: Arc::clone(&usds_polygon_bridge),
                    search: Arc::clone(&search_engine),
                    dagknight: Arc::clone(&dag_snapshot_bridge),
                    history: Arc::clone(&mining_history_store),
                    network: Some(Arc::clone(&mgr)),
                    nation: Arc::clone(&nation_bridge),
                    court: Arc::clone(&court_bridge),
                    // The user-writable aether store (SIGIL OS terminal).
                    // `open_from_env` puts it at `$SIGIL_DB_PATH/aether-user`,
                    // deliberately BESIDE the chain snapshot dir (`.../aether`)
                    // and never inside it — see sigil_api::aether module docs.
                    aether: Arc::new(sigil_api::aether::AetherStore::open_from_env()),
                };
                // Samples the live mining aggregate once/minute into the
                // durable store above. Same "reader of already-published
                // state, never touches consensus" shape as search_index's
                // indexer — see sigil_api::mining_history::spawn_sampler doc.
                sigil_api::mining_history::spawn_sampler(
                    Arc::clone(&mining_bridge),
                    Arc::clone(&mining_history_store),
                    std::time::Duration::from_secs(60),
                );
                // Webhook delivery: one subscriber on the bus, POSTs on blocking threads.
                tokio::spawn(sigil_api::events::run_dispatcher(
                    Arc::clone(&app.events),
                    Arc::clone(&app.webhooks),
                ));
                tokio::spawn(async move {
                    if let Err(e) = sigil_api::serve(&addr, app).await {
                        eprintln!("\u{26a0} sigil-api serve failed: {e}");
                    }
                });
                eprintln!("\u{1f4b0} sigil-api money API on {} — /v1/{{balance,supply,transactions,mining/*,bridge/*,pools,swap,add_liquidity,remove_liquidity,usds/*,usds_bridge/*}}", std::env::var("SIGIL_MONEY_API").unwrap_or_default());
                eprintln!("\u{1f309} usds bridge: admin={} relayer={}",
                    usds_polygon_bridge.admin_hex().unwrap_or_else(|| "UNSET".into()),
                    usds_polygon_bridge.relayer_hex().unwrap_or_else(|| "UNSET (locks will be rejected)".into()));
                eprintln!("\u{1f309} bridge: admin={} relayer={}",
                    bridge_bridge.admin_hex().unwrap_or_else(|| "UNSET".into()),
                    bridge_bridge.relayer_hex().unwrap_or_else(|| "UNSET (locks will be rejected)".into()));
                shared
            });
        // Keep the money API's SigilState (`shared`, read by /v1/integrity, /v1/balance and the
        // court/nation bridges) in step with the applied chain on EVERY apply path — not just the
        // producer self-apply at the mint site. Before 2026-09-12 only the producer path
        // re-snapshotted `shared`, so a caught-up FOLLOWER advanced its internal `chain` to the tip
        // while its money API stayed frozen at the boot snapshot: /v1/integrity served stale roots
        // and a stale height forever, and two nodes could never be shown to agree on balances.
        // `chain.state_snapshot()` is the same call the producer path already makes; guarded on
        // `a > 0` so it fires once per drain that actually applied something, never per idle tick.
        macro_rules! publish_money { () => {{
            if let Some(ms) = money_state.as_ref() {
                // 2026-10-23: the one hand-over, which also pushes `balance` / `note` events to listening wallets.
                sigil_api::events::publish_state_change(&events_bus, ms, chain.state_snapshot(), chain.height());
            }
            sigil_api::height::set(chain.height());
        }}; }
        // When gated, a braid block is minted ONLY for a verified dual-lane solve —
        // the braid stops being a free-running dyno and starts costing power+time.
        let mining_gated = std::env::var("SIGIL_MINING_GATED")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
        if mining_gated {
            eprintln!("\u{26cf} MINING-GATED production — blocks mint only on a verified \
                dual-lane solve (\u{03a6} BLAKE4 {} bits + \u{03a9} VDF t={})",
                sigil_api::mining::blake4_bits(), sigil_api::mining::vdf_t());
        }
        // ── adaptive block-rate governor (demand-responsive; SIGIL_RATE_ADAPTIVE=1) ──
        // Idle -> SIGIL_RATE_MIN (heartbeat, no wasted empty blocks); mempool backlog
        // raises the rate to bound tx-inclusion latency, clamped to SIGIL_RATE_MAX.
        let mut rate_gov: Option<rate_governor::RateGovernor> = if produce
            && std::env::var("SIGIL_RATE_ADAPTIVE").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false)
        {
            let cap = if txgen > 0 { txgen as f64 } else { 256.0 };
            let depth = sigil_dagknight::BraidConfig::from_env().final_depth;
            let f_star = std::env::var("SIGIL_RATE_TARGET_FINALITY_MS").ok().and_then(|v| v.parse::<f64>().ok());
            let g = rate_governor::RateGovernor::from_env(cap).with_settlement(depth, f_star);
            eprintln!("\u{1f39a} ADAPTIVE RATE governor ON — floor {:.0}/s · ceiling {:.0}/s · target latency {:.1}s · cap {:.0} tx/blk",
                g.rate_min, g.rate_max, g.target_latency_s, g.tx_capacity);
            match g.settle.as_ref() {
                Some(b) => eprintln!("\u{23f1} SETTLEMENT BOOST ON — a new payment runs the chain at {:.1} blk/s for up to {} blocks, \
                    so it is buried {depth} deep in ~{:.1} s instead of {:.0} s at the floor",
                    b.rate, b.budget_blocks, depth as f64 / b.rate, depth as f64 / g.rate_min),
                None => eprintln!("\u{23f1} settlement boost OFF (SIGIL_RATE_TARGET_FINALITY_MS unset) — a payment settles in ~{:.0} s at the floor",
                    depth as f64 / g.rate_min),
            }
            Some(g)
        } else { None };
        if txgen > 0 {
            eprintln!("💳 TXGEN — packing up to {txgen} verify-once ed25519 txs/block");
            let mp = Arc::clone(&mempool);
            // a fixed pool of hot-path keypairs; vary the amount so each tx hash
            // is distinct (no dedup collisions) while signing stays cheap.
            let keys: Vec<([u8; 32], [u8; 32], [u8; 32])> =
                (0..256).map(|_| ed25519_keygen()).collect();
            // Dedicated OS thread (not tokio) so the parallel signing burst never
            // blocks the async runtime / producer loop. SIGIL_TXGEN_THREADS caps
            // the sign fan-out (leave headroom for Quillon on shared boxes).
            let sign_threads: usize = std::env::var("SIGIL_TXGEN_THREADS")
                .ok().and_then(|v| v.parse().ok())
                .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1));
            eprintln!("💳 TXGEN signer threads: {sign_threads}");
            std::thread::spawn(move || {
                let mut amount: u128 = 1;
                let target = txgen * 3; // keep ~3 blocks buffered, bound memory
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    let need = {
                        let len = mp.len();
                        if len >= target { 0 } else { target - len }
                    };
                    if need == 0 { continue; }
                    // SIGN in parallel across cores — disjoint amount ranges keep
                    // every tx hash unique (no dedup collisions). This was the
                    // load-gen bottleneck; verify-once has far more headroom.
                    let base = amount;
                    let chunk = need.div_ceil(sign_threads);
                    let batch: Vec<SignedTx> = std::thread::scope(|s| {
                        let mut hs = Vec::new();
                        for c in 0..sign_threads {
                            let lo = c * chunk; let hi = (lo + chunk).min(need);
                            if lo >= hi { continue; }
                            let keys = &keys;
                            hs.push(s.spawn(move || {
                                let mut out = Vec::with_capacity(hi - lo);
                                for i in lo..hi {
                                    let amt = base + i as u128;
                                    let (sk, pk, from) = &keys[(amt as usize) % keys.len()];
                                    let tx = SigilTx::Send { from: *from, to: [0u8; 32], amount: amt, token: [0u8; 32], fee: 1 };
                                    out.push(ed25519_sign_tx(tx, sk, pk));
                                }
                                out
                            }));
                        }
                        let mut all = Vec::with_capacity(need);
                        for h in hs { all.extend(h.join().unwrap()); }
                        all
                    });
                    amount += need as u128;
                    // ingest VERIFIES once, batch×parallel (the wall we are measuring)
                    mp.ingest(batch);
                }
            });
        }

        // DagKnight v0: in DAG mode, both nodes produce, and each block
        // references the peer's latest tips as MERGE PARENTS (parallel, not
        // linear). The receiver records peer block hashes as tips instead of
        // strict-linear-applying them (two producers would otherwise fork).
        let dag_mode = std::env::var("SIGIL_DAG")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
        let mut peer_tips: std::collections::VecDeque<BlockHash> = std::collections::VecDeque::new();
        // SIGIL_DAG=1 REAL ordering: the braid is only constructed in dag_mode —
        // None ⇒ SIGIL_DAG=0 behavior-identical (design §3.1). Seeded from the
        // local chain's in-RAM window so the producer's own spine is known.
        let mut braid: Option<Braid> = dag_mode.then(|| dag_seed_braid(&chain));
        // 2026-09-08: follower fork-recovery ring (SIGIL_FOLLOWER_REORG=1, else
        // None → inert). A producer restart rewinds+re-mints and orphans a
        // follower whose tip can no longer chain onto canonical; this rolls the
        // chain back to a checkpoint below the fork so ordinary catch-up rejoins.
        // See follower_reorg's module doc.
        let mut reorg_ring = follower_reorg::ReorgRing::from_env();
        // QTFT-2: receipt-side topology-commitment verification. Default is
        // OBSERVE ONLY (recompute + count + loudly log a genuine mismatch,
        // never refuse the block) — this is deliberately NOT gated by
        // sigil-header::TOPOLOGY_COMMITMENT_ACTIVATION_HEIGHT, which its own
        // doc comment reserves for a LATER, more formal multi-validator-
        // committee enforcement mechanism this does not presume to be. An
        // operator opts a SPECIFIC node into actually refusing mismatching
        // blocks with SIGIL_TOPOLOGY_ENFORCE=1 — e.g. once >1 real producer
        // makes the invariant non-degenerate and the operator wants to prove
        // rejection works before considering fleet-wide enforcement.
        let topology_enforce = std::env::var("SIGIL_TOPOLOGY_ENFORCE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
        if dag_mode {
            eprintln!("🧶 QTFT topology verification: {} (SIGIL_TOPOLOGY_ENFORCE={})",
                if topology_enforce { "ENFORCING (rejects mismatches)" } else { "observe-only (logs mismatches, never rejects)" },
                if topology_enforce { "1" } else { "0" });
        }
        let mut topology_stats = TopologyStats::default();
        // Blocks admitted live via THIS gossipsub path since boot — the
        // verifier requires a full window's worth of these before ever
        // comparing, so a fresh boot / recent snapshot restore can never look
        // like a peer mismatch just because OUR own window isn't populated
        // yet (see verify_topology_on_receipt's doc comment).
        let mut live_blocks_witnessed: u64 = 0;
        // QTFT Path C (SIGIL_QTFT_TOPOLOGY_v0.md's "knot-routing in p2p" idea,
        // scoped to what's real today): backfill requests currently pick an
        // arbitrary connected peer. This tracks which peer has actually been
        // relaying which producer's strand, so a gap for a SPECIFIC producer
        // can prefer a peer topologically close to it. See PeerProducerAffinity.
        let mut peer_affinity = PeerProducerAffinity::default();
        if dag_mode {
            // Honest, ACTUAL-state log line (was a hardcoded "v1, NOT GHOSTDAG"
            // string regardless of config — fixed so it reports what the
            // constructed braid is really running, per the crate's own
            // honest-naming discipline).
            if braid.as_ref().is_some_and(|b| b.is_ghostdag_active()) {
                eprintln!("🕸 DAG mode — v2 GHOSTDAG-style k-cluster blue/red coloring ACTIVE \
                    (SIGIL_DAG_GHOSTDAG_K set; still NOT DagKnight-the-paper — see \
                    sigil-dagknight's ghostdag module doc for exact scope)");
            } else {
                eprintln!("🕸 DAG mode — real braid ordering: deterministic braid linearization v1 \
                    (NOT GHOSTDAG, NOT DagKnight-the-paper — docs/SIGIL_DAGKNIGHT_LANE_v0.md §1)");
            }
        }
        // Full bodies awaiting/holding braid order, RAM-only + bounded (design
        // §3.1): evicted below finalized height after each drain, hard-capped.
        let dag_max_bodies: usize = std::env::var("SIGIL_DAG_MAX_BODIES").ok()
            .and_then(|v| v.trim().parse().ok()).unwrap_or(32_768);
        let mut dag_bodies: std::collections::HashMap<BlockHash, crate::block::Block> =
            std::collections::HashMap::new();
        // 2026-08-26 (frontier-memo adoption): the previous tick's built frontier,
        // carried forward so `dag_build_frontier_memo` can extend it instead of
        // `dag_build_frontier`'s full O(window) rebuild every tick (the measured
        // live bottleneck — see `frontier.rs`'s module doc). None until the first
        // tick builds one. Deliberately NOT reset on a braid reseed (`dag_seed_braid`
        // below): the memo function's own `cached.height() >= chain.height()`
        // usability check plus its two reorg fallbacks already force a correct
        // full rebuild the first time it's called against a reseeded braid (a
        // reseed only re-inserts already-settled blocks, so the post-reseed
        // selected tip sits at/below the settled height while a stale cache built
        // ahead of it does not — the empty-path fallback's
        // `frontier.parent_hash() != tip` check catches exactly this), so an
        // explicit reset here would be redundant, not a safety requirement.
        let mut frontier_cache: Option<ChainTip> = None;
        // 2026-10-17: the last full frontier build — (selected tip height, path walked,
        // applied, why it stopped, frontier height) — reported every 30 s, and whether the
        // producer may mint on a path that does not reach its selected tip (default: no).
        let mut frontier_status: Option<(u64, usize, usize, &'static str, u64)> = None;
        let mint_on_broken_spine = std::env::var("SIGIL_MINT_ON_BROKEN_SPINE").ok().as_deref() == Some("1");
        // v7.1.29: which SendBridge-pending tx hashes each of OUR OWN minted
        // candidates carries, keyed by that candidate's own block hash — lets
        // `dag_drain_apply` retire a pending send the instant its containing
        // candidate is confirmed on the settled spine, and leave it untouched
        // (still pending, still retried next tick) if that candidate orphans.
        // Bounded the same way `dag_bodies` is; see `prune_mint_hash_tracking`.
        let mut mint_hash_to_tx_hashes: std::collections::HashMap<BlockHash, Vec<[u8; 32]>> =
            std::collections::HashMap::new();
        // v0 metrics: ordered-but-not-state-applied (off-spine / non-extending /
        // already-applied), refused-below-final, structural rejects, apply fails.
        let (mut dag_ord_skipped, mut dag_below_final, mut dag_rejected, mut dag_apply_failed) =
            (0u64, 0u64, 0u64, 0u64);
        // 2026-08-19 (deep-catchup freeze fix): counts "missing parents" gossip
        // rejections so the request-log print below can be rate-limited by count,
        // not just by the 15ms request-throttle — see the print site for why.
        let mut dag_missing_parents_logged: u64 = 0;
        // Wedge self-heal markers (see the Rejected arms): reject count and tip
        // height at the last reseed — reseeds are progress-gated on the height.
        let mut dag_last_reseed_rejects: u64 = 0;
        let mut dag_last_reseed_height: u64 = 0;
        // 2026-10-22 (speed stage 2): set while catch-up skips the braid (far below the network tip); cleared by the
        // one re-seed when the node gets near the tip.
        let mut braid_skipped_deep = false;
        // Adaptive governor (if on) starts at its floor; else the fixed produce_us.
        let initial_produce_us = rate_gov.as_ref()
            .map(|g| (1_000_000.0 / g.rate_min) as u64)
            .unwrap_or(produce_us);
        let mut produce_tick =
            tokio::time::interval(std::time::Duration::from_micros(initial_produce_us.max(50)));
        // 2026-09-12 (rocky-bps100-0912): Skip → Burst. With Skip, every tick whose
        // processing overran the period forfeited a WHOLE period (the next fire snaps to
        // the following boundary), so a 10 ms target with ~8 ms average work and normal
        // jitter delivered 78 blk/s at 61% CPU — the loop was idle 39% of the time and
        // still short. Burst fires the missed ticks back-to-back until the schedule is
        // caught up, so the AVERAGE rate is the governor's rate whenever average work
        // fits the period. `SIGIL_TICK_MISSED=skip` restores the old behaviour.
        let missed = if std::env::var("SIGIL_TICK_MISSED").map(|v| v.eq_ignore_ascii_case("skip")).unwrap_or(false) {
            tokio::time::MissedTickBehavior::Skip
        } else {
            tokio::time::MissedTickBehavior::Burst
        };
        produce_tick.set_missed_tick_behavior(missed);
        // DagKnight visualization: copy the last 200 finalized blocks + their
        // GHOSTDAG coloring out of `braid` every 5s. Cheap in-memory copy on
        // this same single-threaded loop — never a lock on `braid` itself,
        // see sigil_api::dagknight module docs.
        let mut dag_snapshot_tick = tokio::time::interval(std::time::Duration::from_secs(5));
        dag_snapshot_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // ── 2026-09-09 GRACEFUL SHUTDOWN ─────────────────────────────────────────────
        // systemd stops this unit with SIGTERM (KillSignal=15) and until today the process
        // simply died. The braid frontier — every block above the settled line, ~30 blocks
        // with certificates, up to 512 on the depth rule — lives only in RAM, so the
        // producer came back at its SETTLED tip and re-minted DIFFERENT blocks for those
        // heights. A follower that had already applied (and, as a validator, CERTIFIED)
        // the original blocks was left on an orphaned fork with no way back — verified
        // live 2026-09-08 15:59: happysrv wedged at 5,128,373, every n=2 certificate
        // stopped, and settlement fell back to the 512-block wait for 18 hours.
        //
        // Now SIGTERM/SIGINT means: stop minting, keep ingesting the committee's votes so
        // the last blocks get certified, drain everything settled to chain.log, write a
        // fresh state snapshot, then exit. The next boot resumes at the exact tip: nothing
        // to re-mint, nothing to orphan. Bounded by SIGIL_SHUTDOWN_GRACE_MS (default
        // 15000) so a silent committee cannot hold the stop open past TimeoutStopSec.
        #[cfg(unix)]
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        // 2026-10-20: Windows has no SIGTERM; Ctrl-Break is its stop request (sigil-top sends it to its node
        // child). Same Option + recv() shape, so the select arm below is shared.
        #[cfg(windows)]
        let mut sigterm = tokio::signal::windows::ctrl_break().ok();
        let mut shutting_down: Option<std::time::Instant> = None;
        let shutdown_grace_ms: u64 = std::env::var("SIGIL_SHUTDOWN_GRACE_MS")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(15_000);
        let mut produced: u64 = 0;
        let mut received: u64 = 0;
        let mut applied: u64 = 0;
        let mut tx_total: u64 = 0;   // verify-once txs seen in received blocks (TPS meter)
        let mut produced_tx: u64 = 0; // verify-once txs this node packed into its own blocks
        let t_start = std::time::Instant::now();
        // ── genesis backfill (closes the Phase-0 "joins mid-stream, gaps forever" gap) ──
        // Out-of-order / future blocks are buffered by height and applied contiguously
        // as the tip advances; on a gap we ask ONE connected peer over the flux-p2p
        // request-response channel (point-to-point, no flood) for the missing range.
        // The peer answers from its chain with a BackfillResp; we feed the blocks
        // back into `pending` via `bf_rx` (the request is awaited off the select loop
        // in a spawned task so it never blocks production/drain).
        let mut pending: std::collections::BTreeMap<u64, crate::block::Block> = std::collections::BTreeMap::new();
        let (bf_tx, mut bf_rx) = tokio::sync::mpsc::channel::<CheckedBlocks>(64);
        // 2026-10-07 (roadmap step 1): answers to by-hash DAG-parent asks (`parent_fetch`)
        // land HERE, never in the linear `pending` buffer: a side block from the other
        // producer has no slot on our settled chain, it belongs only in the braid.
        let (bh_tx, mut bh_rx) = tokio::sync::mpsc::channel::<Vec<crate::block::Block>>(64);
        let mut parents_in_flight = crate::parent_fetch::InFlight::new();
        // Throttle gap requests so a sustained gap doesn't spawn a request task on
        // every received future block (fire at most every ~300ms).
        let mut last_req = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(10)).unwrap_or_else(std::time::Instant::now);
        // 2026-08-20 (happysrv OOM investigation, part 2): the 15ms request-RATE
        // throttle alone still let up to ~66 gap-backfill fetches/sec spawn
        // concurrently — each one fetches its full (now-bounded, FETCH_CHUNK-size)
        // response into memory BEFORE the bounded `bf_tx` channel's backpressure
        // can apply (that only throttles the .send() into the channel, which
        // happens AFTER the network fetch + deserialize already cost real
        // memory). A deeply-behind node kept climbing straight to the 8G cgroup
        // cap and OOM-killing within ~40s even with each individual request
        // capped — confirmed live (memory graph: ~2G→8.19G in 40s). This
        // semaphore hard-caps how many gap-backfill fetches can be truly
        // in-flight at once, regardless of how fast new "missing parents"
        // events arrive; a permit is held for the lifetime of the spawned
        // task and released automatically (RAII) whether it succeeds, errors,
        // or times out — no separate reset path to get stuck.
        let gap_fetch_permits = std::sync::Arc::new(tokio::sync::Semaphore::new(3));
        let mut backfilled: u64 = 0;
        if produce {
            eprintln!("🏭 PRODUCER mode — target {:.0} blocks/s ({}µs tick, feed every {}) on {}",
                1_000_000.0 / produce_us as f64, produce_us, feed_every, sigil_net::TOPIC_BLOCKS);
        }

        // Drain every 250ms (chronos-tuned) so request-response serving + apply stay
        // responsive and spread out. Safe now that backfill is point-to-point (no
        // gossip re-broadcast flood); heartbeat is gated to 5s below.
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
        let mut last_heartbeat = std::time::Instant::now();
        // Phase 2 of SIGIL True Instant Finality — OBSERVATIONAL ONLY.
        // Inert unless SIGIL_FINALITY_COMMITTEE is set; nothing it returns is
        // read by production, validation, or fork choice. See finality_wire.rs.
        let mut finality = finality_wire::FinalityWire::from_env().with_guard_dir(&snap_dir);
        eprintln!("{}", finality.gate_mode().banner());
        // 2026-10-08 (roadmap step 1, M2.2): GRANDPA finality, rehearsal only. Its base is
        // the settled tip (settled = final). See grandpa_node.rs.
        let (grandpa, mut grandpa_fin_rx, mut grandpa_want_rx) = if grandpa_node::enabled() && braid.is_some() {
            let tip_h = chain.height().saturating_sub(1);
            let base = chain.get(tip_h).map(|b| (b.hash(), tip_h));
            let genesis = build_genesis().ok().map(|g| g.hash());
            match (base, genesis) {
                (Some(base), Some(genesis)) => match grandpa_node::GrandpaNode::start(mgr.clone(), genesis, base, &snap_dir) {
                    Some((g, rx, want)) => (Some(g), Some(rx), Some(want)),
                    None => (None, None, None),
                },
                _ => {
                    eprintln!("🏁 grandpa: NOT started — no settled tip or genesis to anchor on");
                    (None, None, None)
                }
            }
        } else {
            (None, None, None)
        };
        let mut grandpa_pending_final: Option<(u64, BlockHash)> = None;
        // Fail-loud finality monitoring (2026-08-15, the P=6 k=1 investigation):
        // `below_final` was already tracked in BraidStats but nothing ever
        // surfaced it to an operator — a node could be silently orphaning
        // legitimate blocks (reordering exceeding final_depth) with zero
        // visible signal beyond a quietly-incrementing counter. Checked on the
        // same 5s heartbeat cadence as everything else in this loop.
        let mut last_below_final: u64 = 0;
        // Rate-limit EXPENSIVE full-block serves (≤1 per 120ms) so catch-up backfill
        // to behind followers can't saturate the single-threaded loop and starve block
        // production. Headers-only serves (cheap, for the monitor) are NOT throttled.
        let mut last_full_serve = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1)).unwrap_or_else(std::time::Instant::now);
        // v0.33.6 AETHER CACHE-SERVE: epsilon is the sole deep-history server and is overloaded
        // (produce ~151 blk/s + serve 3 catching-up followers + light clients), re-reading disk +
        // re-serializing + re-zstd'ing the SAME finalized ranges over and over (the journal shows
        // identical [from..to] served to multiple peers seconds apart). Cache the exact response
        // bytes for IMMUTABLE ranges (hi < window_base, finalized → never change) keyed by the
        // request shape; a hit is a pure memcpy that bypasses the 120ms throttle. FIFO-capped so
        // memory stays bounded (~CAP chunks of recent finalized history).
        let mut serve_cache: std::collections::HashMap<(u64, u64, bool, u32), std::sync::Arc<Vec<u8>>> =
            std::collections::HashMap::new();
        let mut serve_cache_order: std::collections::VecDeque<(u64, u64, bool, u32)> =
            std::collections::VecDeque::new();
        // 2026-08-23 — WHY THIS IS BYTES AND NOT A COUNT, and why it is derived
        // rather than configured.
        //
        // These caches were capped by ENTRY COUNT (2048 / 256). An entry is a
        // whole serialized+compressed serve response, and those are NOT small:
        // measured over 482 real responses on this producer, mean 0.9 MB,
        // median 0.3 MB, max 3.3 MB. So "2048 chunks" was really ~1.8 GB
        // typical and ~6.8 GB worst case — two constants that LOOK like a
        // memory bound while bounding nothing.
        //
        // What that cost, live: an archive-syncing peer requests big 32k-header
        // chunks, every one is cached at max size, the process crossed its
        // cgroup MemoryHigh (11 GiB), and the kernel parked it in
        // uninterruptible sleep (`mem_cgroup_handle_over_high`). Result: block
        // production stopped dead, 174 inbound connections sat unaccepted, and
        // every client saw `peers 0`. It looked like a sync bug for hours; it
        // was the cache.
        //
        // OUT OF THE BOX: the budget is derived from THIS process's actual
        // memory ceiling (cgroup v2/v1 limit, else system RAM), so a small VPS
        // and a 64 GB box both get something sane with no operator action and
        // no env var. 8% of the ceiling, clamped to [64 MiB, 2 GiB] — big
        // enough to serve a real archive sync, far too small to threaten the
        // limit. SIGIL_SERVE_CACHE_BYTES overrides it for anyone who wants to.
        let serve_cache_budget: usize = std::env::var("SIGIL_SERVE_CACHE_BYTES")
            .ok().and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or_else(|| {
                let ceiling = detect_memory_ceiling_bytes();
                ((ceiling / 100) * 8).clamp(64 * 1024 * 1024, 2 * 1024 * 1024 * 1024)
            });
        // The hot cache holds near-tip retries; it needs far less room.
        let hot_cache_budget: usize = (serve_cache_budget / 8).max(16 * 1024 * 1024);
        eprintln!("\u{1f9e0} serve caches: {} MiB finalized + {} MiB hot (auto-sized from a {} MiB memory ceiling; override SIGIL_SERVE_CACHE_BYTES)",
            serve_cache_budget / 1048576, hot_cache_budget / 1048576, detect_memory_ceiling_bytes() / 1048576);
        let mut serve_cache_bytes: usize = 0;
        let mut hot_cache_bytes: usize = 0;
        let (mut cache_hits, mut cache_miss): (u64, u64) = (0, 0);
        let mut last_cache_log = std::time::Instant::now();
        // 2026-08-22 (root cause of the multi-hour production stall, found live):
        // the cache above only covers IMMUTABLE ranges (hi < window_base) — a
        // request whose `hi` sits near the live tip is NEVER cacheable, so a
        // peer re-requesting the exact same near-tip range (proven live: the
        // same peer, ~2×/s, identical [lo..=hi] with hi six blocks behind the
        // real tip) forces a full disk read + zstd compress EVERY time, INLINE
        // in the same synchronous loop that drives block production — measured
        // live via the 5s heartbeat firing every 43-69s instead of on schedule.
        // This is safe to cache too, just with a short TTL instead of forever:
        // `hi` is always clamped to `chain.height()-1` (see below), so every
        // height in a served range is already durably committed on THIS node
        // by the time it's served — its content can never retroactively change
        // — the only thing that goes stale is whether a NEWER, wider range has
        // since become available, and a genuinely newer request has a
        // different `hi` and therefore a different key, so it always falls
        // through to a fresh read regardless of this cache. An identical
        // repeat within the TTL — the exact retry-storm pattern that caused
        // the live stall — now gets a cheap hit instead of redoing the work.
        let mut hot_cache: std::collections::HashMap<(u64, u64, bool, u32), (std::sync::Arc<Vec<u8>>, std::time::Instant)> =
            std::collections::HashMap::new();
        let mut hot_cache_order: std::collections::VecDeque<(u64, u64, bool, u32)> =
            std::collections::VecDeque::new();
        let hot_cache_ttl = std::time::Duration::from_millis(
            std::env::var("SIGIL_SERVE_HOT_TTL_MS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(750),
        );
        let (mut hot_hits, mut hot_miss): (u64, u64) = (0, 0);
        let mut last_hot_cache_log = std::time::Instant::now();
        // Memo for the codec=4 M1 fold trailer's archive_root, keyed by the anchor
        // height it was computed at. See the codec==4 arm for why this exists: that
        // root is a hash over the WHOLE chain's skeleton records, recomputed inline
        // on the produce loop for every single request before 2026-08-26.
        let mut fold_root_memo: Option<(u64, [u8; 32])> = None;
        // Completed off-thread serves, handed back so the loop can cache their
        // bytes. Payload = (cache key, immutable?, hot-eligible?, blob). See the
        // OFF-THREAD SERVE block in the rr-backfill arm for why this exists.
        // Bounded + drained with try_recv: a full channel drops a cache FILL, never
        // a response (the response is sent from the worker, before this).
        #[allow(clippy::type_complexity)]
        let (serve_done_tx, mut serve_done_rx) = tokio::sync::mpsc::channel::<(
            (u64, u64, bool, u32),
            bool,
            bool,
            std::sync::Arc<Vec<u8>>,
        )>(256);
        // Hard ceiling on expensive (cache-miss) backfill compute — see the
        // throttle's own doc comment at its check site below.
        let mut last_expensive_serve = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1)).unwrap_or_else(std::time::Instant::now);
        let mut expensive_throttled: u64 = 0;
        // BATTERIES-INCLUDED SELF-PROFILE (2026-08-23). The producer was minting
        // ~5 blocks/MINUTE against an 8 blocks/SECOND floor and NOTHING in the
        // node could say why. `perf` on the live process returned bare addresses
        // (the release profile stripped the symbol table), so five candidate
        // causes had to be eliminated one at a time by inferring from log rates
        // over hours — memory, the frontier walk, peer starvation, backfill
        // serving — and the real hot path stayed invisible.
        //
        // A node should not need an external profiler, a symbol table, or an SSH
        // session to say where its own tick went. These accumulate real
        // per-phase wall-clock inside the mint loop and print a breakdown every
        // few seconds, always on, no configuration. If minting is slow, the node
        // now TELLS you which phase owns the time.
        // OPT-IN, DEFAULT OFF (2026-08-23). This instrumentation produced the
        // finding that finally explained the producer's collapse — measured
        // 9.8s of a 10s window, 13.1s of 13s, 12.2s of 12s spent in INLINE
        // BACKFILL SERVING, with ZERO mint ticks executed. That is the root
        // cause of ~5 blocks/min against a 37 blocks/s target.
        //
        // But the always-on version STOPPED BLOCK PRODUCTION when deployed
        // (0 blk/60s vs 17 before; rolled back). The ServeTimer guard runs its
        // Drop on every request path including the throttled early-`continue`
        // ones, and on a loop already saturated by serving that made the
        // contention worse. So it is gated: the diagnostic stays available and
        // costs nothing unless explicitly asked for.
        //
        //   SIGIL_MINT_PROFILE=1   → per-phase mint-tick breakdown every 10s
        //
        // Do NOT flip this on a healthy production producer without watching
        // block rate; it is a diagnostic for a node that is ALREADY sick.
        let mint_profile: bool =
            std::env::var("SIGIL_MINT_PROFILE").ok().as_deref() == Some("1");
        let mut ph_frontier_us: u64 = 0;
        // 2026-09-13 — frontier fast path (see the mint tick): reuse the previous tick's
        // frontier when the braid's selected tip IS the block we minted on it last tick.
        // `SIGIL_FRONTIER_FAST=0` disables; `SIGIL_FRONTIER_VERIFY_EVERY` (default 256) is
        // how often the reused frontier is checked against a full rebuild (height,
        // parent hash, all four O(1) state roots). One mismatch disables the fast path
        // for the life of the process and says so.
        let mut ff_enabled: bool = std::env::var("SIGIL_FRONTIER_FAST").map(|v| v != "0").unwrap_or(true);
        let ff_verify_every: u64 = std::env::var("SIGIL_FRONTIER_VERIFY_EVERY").ok()
            .and_then(|v| v.parse().ok()).filter(|n: &u64| *n > 0).unwrap_or(256);
        let (mut ff_hits, mut ff_rebuilds, mut ff_verified, mut ff_mismatch): (u64, u64, u64, u64) = (0, 0, 0, 0);
        let mut ph_mint_us: u64 = 0;
        let mut ph_drain_us: u64 = 0;
        let ph_serve_us = std::sync::atomic::AtomicU64::new(0);
        let mut ph_ticks: u64 = 0;
        let mut last_phase_log = std::time::Instant::now();
        // PER-PEER expensive-serve clock. See the throttle's doc comment at its
        // check site: a single GLOBAL slot let one runaway peer starve every
        // other node's backfill. Bounded: pruned to the most recent peers so a
        // churn of peer ids can't grow this without limit.
        let mut last_expensive_by_peer: std::collections::HashMap<String, std::time::Instant> =
            std::collections::HashMap::new();
        // In-flight cap for OFF-THREAD FULL-BLOCK serves (2026-08-31). Deep-history
        // full-block backfill used to be the one serve class with no off-thread
        // path: it ran get_range_by_height + zstd/MessagePack decode of whole
        // bodies INLINE, so the expensive throttle above had to drop most of a
        // syncing peer's requests to protect production — measured live as a
        // producer-mode sigil-top burning 6 retry attempts per range
        // ("decode BackfillResp failed: unexpected end of file"). Now those
        // serves run on spawn_blocking readers with their OWN file handle
        // (serve_read::read_blocks_range), so the produce loop never pays for
        // them and they bypass the per-peer throttle entirely — bounded by this
        // counter instead: at most N disk readers at once, requests beyond the
        // cap are dropped exactly like the throttle drops them (caller retries).
        let serve_full_inflight = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let serve_full_inflight_cap: usize = std::env::var("SIGIL_SERVE_FULL_INFLIGHT")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        // 2026-09-10 — BACKFILL GETS ITS OWN FAIR BUDGET.
        //
        // The global cap above protects the box from unbounded disk readers and does that job
        // well. What it does NOT do is share. It is one counter for every peer, and the deep
        // full-block path deliberately BYPASSES the per-peer expensive throttle (see the comment
        // at the serve site), so a peer that keeps N requests in flight holds every slot and every
        // other peer's request hits the cap and is dropped. The per-peer fix of 2026-08-23 covered
        // the INLINE path and left this one — the one a syncing node actually needs — unshared.
        //
        // Measured on Epsilon 2026-09-10: a fresh happysrv resync stalled DEAD at height 7,183
        // (not slow — zero blocks in 100 s) while one peer accounted for 453 of 453 served ranges
        // in ten minutes and Epsilon's own counter showed 8,679 requests discarded, climbing ~0.8/s.
        // A node that cannot fetch history cannot join, which is a harder limit on decentralisation
        // than the validator count.
        //
        // The budget: at most `SIGIL_SERVE_FULL_PER_PEER` (default 1) concurrent full-block serves
        // per peer, under the same global ceiling. One greedy peer now occupies exactly one slot
        // and the remaining slots stay available, so up to `SIGIL_SERVE_FULL_INFLIGHT` distinct
        // peers sync at once. The protection is unchanged; only the sharing is fixed.
        let serve_full_by_peer: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let serve_full_per_peer_cap: usize = std::env::var("SIGIL_SERVE_FULL_PER_PEER")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        // === request-ahead fetch pipeline (windowed backfill — overlaps fetch with apply) ===
        let mut req_frontier: u64 = chain.height();
        let mut net_tip: u64 = 0;
        // 2026-09-11 — WHY THIS IS ADAPTIVE, AND WHY THE FRONTIER REWINDS.
        //
        // A fixed 8192-block request is a bet that the peer can read, serialize and ship that many
        // blocks inside libp2p's request timeout (8 s, flux-p2p swarm.rs). Early in the chain that
        // is trivially true — genesis-era blocks are tiny. It stops being true the moment the
        // average block grows, and then it is false FOREVER at that height, because the request is
        // identical every retry.
        //
        // Measured on happysrv 2026-09-10/11: a fresh resync froze at EXACTLY height 7,183, twice,
        // reproducibly. Epsilon served the range — `served 8193 BLOCKS [7183..=15375]
        // (11956486 B)` — and took ~9 s to do it. The client timed out at 8 s, closed the stream,
        // logged `decode failed … unexpected end of file`, threw away all 11.4 MB, and asked for
        // the identical range again. 7,183 is not a magic number; it is the first height where
        // 8,192 blocks stopped fitting in the timeout.
        //
        // Raising the timeout only moves the cliff to a larger block size later. Two changes make
        // it self-correcting instead, and BOTH are needed — either alone is a half-fix:
        //   (a) shrink the chunk when a range fails and grow it back when ranges succeed, so the
        //       node finds a size that fits whatever the link and the block sizes currently are;
        //   (b) REWIND the frontier over a failed range. `req_frontier += FETCH_CHUNK` advanced
        //       unconditionally, so a range that failed was never re-requested by this path at
        //       all — the windowed fetcher walked straight past the hole it had just made. That
        //       is why the tip did not merely slow down, it stopped dead.
        // 2026-09-13: 8192 → 1024. Every request here is FULL BLOCKS (node-to-node), and
        // MEASURED on the live link 8,193 blocks is a 29.8 MB reply that the 8 s
        // request-response timeout cannot carry once a second one is in flight; the
        // server now caps at 1,024 anyway (`SIGIL_SERVE_FULL_CAP`), so asking for more
        // only made the adaptive sizing oscillate. 1,024 zstd'd is ~0.7 MB: sub-second.
        const FETCH_CHUNK: u64 = 1024;
        const FETCH_CHUNK_MIN: u64 = 256;
        // 10.7.3: most budget-cut replies one range may take before the rest goes back to the window
        // (1,024 heavy 0.92 MB blocks at the 16 MiB default ≈ 60; a tiny test budget needs more).
        const CONTINUE_MAX_ROUNDS: u32 = 512;
        let fetch_chunk = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
            std::env::var("SIGIL_FETCH_CHUNK").ok().and_then(|v| v.parse().ok()).unwrap_or(FETCH_CHUNK).clamp(FETCH_CHUNK_MIN, FETCH_CHUNK),
        ));
        // Lowest `from` whose request failed; u64::MAX means "nothing to redo".
        let refetch_from = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
        // 2026-09-11 — WHICH PEER WE ASK.
        //
        // This fetcher used to take `connected_peers().into_iter().next()` — always the FIRST
        // peer, for every request, forever. If that peer cannot serve backfill, nothing else is
        // ever tried and the node never syncs no matter how correct the rest of the loop is.
        // Measured on happysrv 2026-09-11 with the adaptive chunk already working: the chunk had
        // correctly collapsed to the 256 floor and the frontier was sweeping the whole chain, yet
        // the tip sat at 7,183 because every single request went to one peer that answered
        // "Connection was closed before ..." every time — while Epsilon, connected and serving
        // other nodes happily, was never asked once.
        //
        // Two changes: rotate across connected peers so no single peer owns the fetch, and score
        // them so one that keeps failing is tried last rather than first. A peer is never
        // permanently banned — scores decay toward zero on success — because "this peer is bad"
        // is usually "this peer was busy".
        let peer_scores: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, i32>>> =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut peer_rr: usize = 0;
        // 2026-09-11 — CONCURRENCY MUST BE COUNTED IN REQUESTS, NOT IN BLOCKS.
        //
        // The window was bounded only by FETCH_MAX_AHEAD (131,072 blocks), so the number of
        // simultaneous requests was `FETCH_MAX_AHEAD / chunk` — an accident that happened to equal
        // 16 while the chunk was fixed at 8,192. The moment the adaptive chunk did its job and
        // collapsed to the 256 floor, that same window became FIVE HUNDRED AND TWELVE concurrent
        // requests. happysrv promptly flooded Epsilon (21,418 requests in three minutes), the
        // connection was closed under the load, and the node ended up with no peers at all —
        // a worse failure than the stall the adaptive chunk had just fixed.
        //
        // A fix that makes its own new bug is not finished. Bound the thing that actually costs:
        // requests in flight.
        let inflight_reqs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // 2026-09-11 — ONE REQUEST PER RANGE, AND BACK OFF WHEN IT FAILS.
        //
        // `inflight_reqs` bounds how many requests are open; it says nothing about WHICH. When a
        // range failed, `refetch_from` rewound the frontier to it and the loop re-issued it on the
        // very next pass, so every open slot piled onto the SAME range and each failure produced
        // an immediate retry. Measured on happysrv: `decode failed for [7504..=7760)` roughly ten
        // times a SECOND, against a server that answers that range from cache in microseconds —
        // 2,174 cache hits to 28 misses. The payload was never the problem: Epsilon serves it as a
        // healthy 257 blocks / 375,216 B, and the same node was concurrently pulling [17360..],
        // [21360..], [26360..] and [32610..] just fine.
        //
        // What it was, was a hammer. A stall that retries without backoff turns one failure into a
        // storm, and the storm is then indistinguishable from the fault that started it — which is
        // exactly why four correct fixes to sizing and peer choice never moved this number.
        let inflight_ranges: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<(u64, u64)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
        let range_fails: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<(u64, u64), (u32, std::time::Instant)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let inflight_cap: usize = std::env::var("SIGIL_FETCH_INFLIGHT")
            .ok().and_then(|v| v.parse().ok()).unwrap_or(16);
        // 2026-10-22 (sync speed): never further ahead than `pending` keeps. This was 131,072 — "~16
        // ranges" while a range was 8,192 blocks — but `pending_insert` drops anything more than
        // PENDING_MAX_AHEAD (32,768) above the tip, so ~3/4 of every window was downloaded and thrown
        // away, and the node then crawled through those heights on the 1–2-request gap-recovery path.
        // Measured on a syncing node: asking 131 k ahead, applying ~1,000 blk/s while ~2,000 arrived.
        // Concurrency is bounded by `inflight_cap` (requests), not by this.
        const FETCH_MAX_AHEAD: u64 = crate::dag::PENDING_MAX_AHEAD - FETCH_CHUNK;
        loop {
            // Slide the window: fire consecutive range-requests until req_frontier is
            // FETCH_MAX_AHEAD past the applied tip. Height-bounded => apply backpressures fetch.
            // The existing `expected`-based requests below stay as gap-recovery; pending dedups.
            if !produce && !diverged {
                let tip = chain.height();
                if tip > req_frontier { req_frontier = tip; }
                // Redo anything that failed before opening new ground — otherwise the window
                // marches past the gap and the chain can never become contiguous.
                {
                    use std::sync::atomic::Ordering;
                    let redo = refetch_from.swap(u64::MAX, Ordering::Relaxed);
                    if redo != u64::MAX && redo < req_frontier && redo >= tip {
                        req_frontier = redo;
                    }
                }
                while req_frontier < net_tip
                    && req_frontier < tip + FETCH_MAX_AHEAD
                    && inflight_reqs.load(std::sync::atomic::Ordering::Relaxed) < inflight_cap
                {
                    // WHICH RANGE, decided before WHICH PEER — because the peer has to be one
                    // that actually holds it.
                    let from = req_frontier;
                    let chunk = fetch_chunk.load(std::sync::atomic::Ordering::Relaxed).max(FETCH_CHUNK_MIN);
                    let to = (from + chunk).min(net_tip);

                    // A peer can only serve a range it HAS, and until 2026-09-11 this loop never
                    // asked. It sorted every connected peer by score and rotated among the top
                    // three, so a peer we had never heard a height from ranked exactly like one
                    // we had measured serving 400 KB chunks a second ago.
                    //
                    // Measured live on happysrv, which is the whole redundancy story of this
                    // chain: it knew exactly ONE peer's height — Epsilon, 6M blocks ahead and
                    // demonstrably serving — and spent its requests on two OTHER peers whose
                    // heights it had never heard. Those answered with timeouts and short frames
                    // that the decoder reported as "io error: unexpected end of file", which
                    // reads like a transport fault and is nothing of the kind: it is the shape of
                    // asking someone a question they cannot answer. Meanwhile the same node was
                    // serving `0 HEADERS [6010000..=7503]` many times a second to a peer asking
                    // IT for history 6M blocks above its tip — the identical mistake, inbound.
                    //
                    // A node that cannot fetch history cannot join, and a chain whose second node
                    // cannot join has no redundancy however many nodes are listed in it.
                    let chosen = {
                        let ps: Vec<String> = mgr.connected_peers().iter().map(|p| p.to_string()).collect();
                        // Advertised heights arrive on the peer-heights gossip topic, keyed by
                        // real peer id. See `peer_pick` for why capability, not score, comes first.
                        let heights = mgr
                            .summary()
                            .mesh_health
                            .map(|h| h.peer_heights)
                            .unwrap_or_default();
                        let scores = match peer_scores.lock() { Ok(g) => g.clone(), Err(e) => e.into_inner().clone() };
                        peer_rr = peer_rr.wrapping_add(1);
                        crate::peer_pick::choose_capable_peer(&ps, &heights, &scores, to, peer_rr)
                            .and_then(|want| mgr.connected_peers().into_iter().find(|p| p.to_string() == want))
                    };
                    // No peer can serve this range right now. Stop the pass rather than spin:
                    // nothing in the loop condition changes on its own, so continuing here is a
                    // busy-wait that also floods the mesh.
                    if chosen.is_none() {
                        break;
                    }
                    // Already asking for exactly this range? Then asking again is not redundancy,
                    // it is a hammer. And a range that just failed gets a widening pause before it
                    // is tried again, so one stall cannot turn into a request storm.
                    {
                        let key = (from, to);
                        let mut infl = match inflight_ranges.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                        if infl.contains(&key) {
                            break;
                        }
                        let hold = {
                            let f = match range_fails.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                            match f.get(&key) {
                                // 250 ms, 500 ms, 1 s, 2 s … capped at 8 s. Long enough that a
                                // failing range stops drowning the link, short enough that a
                                // genuinely transient fault costs almost nothing.
                                Some((n, at)) => at.elapsed() < crate::peer_pick::retry_hold(*n),
                                None => false,
                            }
                        };
                        if hold {
                            break;
                        }
                        infl.insert(key);
                    }
                    if let Some(peer) = chosen {
                        // 2026-10-23: noted for sigil-top's Queues tab (`/v1/sync/queue`); bookkeeping only.
                        sigil_api::sync_queue::started(from, to, &peer.to_string(), chunk);
                        let req = BackfillReq { from, to, headers_only: false, codec: 0, handshake: Some((*sync_hs).clone()), zstd: true, by_hash: None, raw: want_raw(), max_bytes: want_max_bytes() };
                        let mgr2 = std::sync::Arc::clone(&mgr);
                        let bf_tx2 = bf_tx.clone();
                        let chunk_ad = std::sync::Arc::clone(&fetch_chunk);
                        let redo_ad = std::sync::Arc::clone(&refetch_from);
                        let scores_ad = std::sync::Arc::clone(&peer_scores);
                        let peer_key_ad = peer.to_string();
                        let inflight_ad = std::sync::Arc::clone(&inflight_reqs);
                        let infl_ranges_ad = std::sync::Arc::clone(&inflight_ranges);
                        let range_fails_ad = std::sync::Arc::clone(&range_fails);
                        inflight_reqs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        tokio::spawn(async move {
                            use std::sync::atomic::Ordering as AOrd;
                            // Called on every branch that did NOT return usable blocks: halve the
                            // request size and mark this range for a redo. Halving is what makes
                            // the node converge on a size that fits, instead of retrying a size
                            // that has already been proven not to.
                            let fail = |why: &str, at: u64| {
                                let cur = chunk_ad.load(AOrd::Relaxed);
                                let next = (cur / 2).max(FETCH_CHUNK_MIN);
                                if next != cur {
                                    chunk_ad.store(next, AOrd::Relaxed);
                                    eprintln!("⇩ rr-backfill: {why} for [{at}..={to}) — fetch chunk {cur} → {next}");
                                }
                                redo_ad.fetch_min(at, AOrd::Relaxed);
                                // Count this range's consecutive failures so the next attempt at it
                                // waits longer. Without this the rewind below re-issues instantly.
                                {
                                    let mut f = match range_fails_ad.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                    let e = f.entry((from, to)).or_insert((0, std::time::Instant::now()));
                                    e.0 = e.0.saturating_add(1);
                                    e.1 = std::time::Instant::now();
                                }
                                // Penalise the peer that failed, bounded so it can recover.
                                let mut g = match scores_ad.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                let e = g.entry(peer_key_ad.clone()).or_insert(0);
                                *e = (*e + 1).min(64);
                            };
                            // Reward the peer that delivered, so a temporary stumble decays away.
                            let win = || {
                                let mut g = match scores_ad.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                let e = g.entry(peer_key_ad.clone()).or_insert(0);
                                *e = (*e - 1).max(0);
                                drop(g);
                                // The range worked — forget its history so a later, unrelated
                                // failure starts from a short pause rather than a long one.
                                let mut f = match range_fails_ad.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                f.remove(&(from, to));
                            };
                            // 2026-08-19 (deep-catchup stall investigation): every failure
                            // branch here used to be silent (`unwrap_or_default()` /
                            // `Err(_) => Vec::new()`), so a genuinely stuck request-ahead
                            // slot (send_request timeout/error, a malformed response, or an
                            // honestly-empty response body) was indistinguishable from "no
                            // work yet" — this is exactly what made a real, reproducible
                            // permanent sync stall look silent for hours. Log every branch
                            // that isn't a clean non-empty success.
                            // 10.7.3: ONE range may take several replies. A reply the server cut at our byte
                            // budget (`max_bytes`, see serve_read::clamp_budget) is followed at once by a request
                            // for the rest, from the next height, until the range's last height arrives. The range
                            // stays in flight meanwhile, so neither the window nor the gap path asks for it twice,
                            // and a short reply is never taken for the whole range (Quillon's chunk-shaped holes).
                            let mut req = req;
                            let mut cur_from = from;
                            let mut total: u64 = 0;
                            let mut rounds: u32 = 0;
                            loop {
                                req.from = cur_from;
                                let mut reply_cut = false;
                                let blocks = match serde_json::to_vec(&req) {
                                    Ok(payload) => { let mut busy_tries: u32 = 0; loop { break match mgr2.send_request(peer, payload.clone()).await {
                                        Ok(bytes) => { reply_cut = crate::serve_read::reply_cut_by_budget(&bytes); match crate::serve_read::decode_backfill_resp(&bytes) {
                                            Ok(r) => {
                                                if r.blocks.is_empty() {
                                                    eprintln!("⚠ rr-backfill(windowed): peer {peer} returned an EMPTY response for [{from}..={to}) — request-ahead slot stuck");
                                                    fail("empty response", cur_from);
                                                } else {
                                                    // Success: creep the chunk back up so a transient
                                                    // stall does not pin the node at the floor forever.
                                                    // Growth is slower than the halving on failure,
                                                    // which is what keeps it stable rather than
                                                    // oscillating between two bad sizes.
                                                    let cur = chunk_ad.load(AOrd::Relaxed);
                                                    let next = (cur + cur / 4).min(FETCH_CHUNK);
                                                    if next != cur { chunk_ad.store(next, AOrd::Relaxed); }
                                                    win();
                                                }
                                                r.blocks
                                            }
                                            Err(e) if e == crate::serve_read::BUSY_ERR => {
                                                // "not now" — same size, no penalty. 2026-10-23: and ask AGAIN, from here.
                                                // Returning empty left a HOLE: the window was already past this range and
                                                // nothing marked it for a redo, so the chain waited at this height for the
                                                // peer-heights gap path (~1 s per hole). Measured on fresh syncs: 88 / 149 /
                                                // 202 / 224 holes ↔ 79 / 136 / 203 / 193 s. The range stays in flight while we
                                                // wait, so neither the window nor the gap path asks for it twice.
                                                busy_tries += 1;
                                                sigil_api::sync_queue::busy(from, to);
                                                if busy_tries <= 20 {
                                                    tokio::time::sleep(std::time::Duration::from_millis((25u64 << busy_tries.min(4)).min(400))).await;
                                                    continue;
                                                }
                                                eprintln!("⚠ rr-backfill(windowed): {peer} still busy after {} asks for [{from}..={to})", busy_tries);
                                                fail("still busy", cur_from);
                                                Vec::new()
                                            }
                                            Err(e) => {
                                                // SAY WHAT ARRIVED. "decode failed" alone cannot tell
                                                // an empty response from a truncated one from a
                                                // well-formed message in the wrong format, and those
                                                // three have completely different causes. Epsilon logs
                                                // this exact range as 257 blocks / 375,216 B, so the
                                                // byte count here is the one number that settles it.
                                                let head: String = bytes.iter().take(8)
                                                    .map(|b| format!("{b:02x}")).collect();
                                                eprintln!("⚠ rr-backfill(windowed): decode failed for [{from}..={to}) from {peer}: {e} · received {} B, first bytes {}",
                                                    bytes.len(), if head.is_empty() { "(none)".into() } else { head });
                                                fail("decode failed", cur_from);
                                                Vec::new()
                                            }
                                        } },
                                        Err(e) => {
                                            eprintln!("⚠ rr-backfill(windowed): send_request failed for [{from}..={to}) to {peer}: {e}");
                                            fail("send failed", cur_from);
                                            Vec::new()
                                        }
                                    }; } }
                                    Err(e) => {
                                        eprintln!("⚠ rr-backfill(windowed): request serialize failed: {e}");
                                        fail("serialize failed", cur_from);
                                        Vec::new()
                                    }
                                };
                                let last = blocks.iter().map(|b| b.header.height).max();
                                let more = match (req.max_bytes, last) {
                                    (Some(_), Some(l)) => l >= cur_from && l < to && reply_cut,
                                    _ => false,
                                };
                                total += blocks.len() as u64;
                                let _ = bf_tx2.send(checked_blocks(blocks)).await;
                                if !more {
                                    break;
                                }
                                let next = last.map_or(cur_from, |l| l + 1);
                                rounds += 1;
                                if rounds >= CONTINUE_MAX_ROUNDS {
                                    eprintln!("⚠ rr-backfill(windowed): [{from}..={to}] from {peer} still short after {rounds} budget-cut replies — the rest, from {next}, goes back to the window");
                                    redo_ad.fetch_min(next, AOrd::Relaxed);
                                    break;
                                }
                                cur_from = next;
                            }
                            sigil_api::sync_queue::finished(from, to, total);
                            inflight_ad.fetch_sub(1, AOrd::Relaxed);
                            // Release the range so it can be retried (after its backoff) or
                            // advanced past. Held for the life of the request, never longer.
                            {
                                let mut infl = match infl_ranges_ad.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                infl.remove(&(from, to));
                            }
                        });
                        req_frontier += chunk;
                    } else { break; }
                }
            }
            tokio::select! {
                _ = produce_tick.tick(), if produce => {
                    if let Some(t0) = shutting_down {
                        // Settle whatever the committee has certified since the last tick;
                        // the votes arm below keeps raising the line while we wait.
                        let mut settled_to_tip = true;
                        if let Some(br) = braid.as_mut() {
                            let (a, s, f) = dag_drain_apply(br, &mut dag_bodies, &mut chain,
                                &mut |braw| { let _ = chain_log.append_bytes(braw); },
                                &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                                &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
                            applied += a; dag_ord_skipped += s; dag_apply_failed += f;
                            if a > 0 { publish_money!(); }
                            let tip_h = br.selected_tip().and_then(|h| dag_bodies.get(&h)).map(|b| b.header.height);
                            // chain.height() is the NEXT height (tip + 1).
                            settled_to_tip = tip_h.map(|t| chain.height() > t).unwrap_or(true);
                        }
                        if settled_to_tip || t0.elapsed().as_millis() as u64 >= shutdown_grace_ms {
                            let settled_tip = chain.height().saturating_sub(1);
                            let unsettled = braid.as_ref()
                                .and_then(|br| br.selected_tip().and_then(|h| dag_bodies.get(&h)).map(|b| b.header.height))
                                .map(|t| t.saturating_add(1).saturating_sub(chain.height()))
                                .unwrap_or(0);
                            if unsettled > 0 {
                                eprintln!("⏹ graceful shutdown: {} frontier block(s) above H={} were NOT certified within {} ms — \
                                           they will be re-minted on restart; a follower that applied them needs SIGIL_FOLLOWER_REORG=1 to rejoin",
                                    unsettled, settled_tip, shutdown_grace_ms);
                            } else {
                                eprintln!("⏹ graceful shutdown: frontier fully settled at H={} ({:.1}s)",
                                    settled_tip, t0.elapsed().as_secs_f64());
                            }
                            shutdown_snapshot(&chain, &snap_dir, &snap_inflight);
                            let _ = mgr.stop().await;
                            return Ok::<(), anyhow::Error>(());
                        }
                        continue;
                    }
                    // Gate production on (a) having a peer and (b) a grace
                    // period after the first peer so the gossipsub mesh grafts
                    // — otherwise the receiver joins mid-stream and gaps
                    // forever (Phase 0 has no backfill). Once grace elapses,
                    // both advance from H=1 in lockstep.
                    let sum_now = mgr.summary();
                    let peers = sum_now.peer_count;
                    // 2026-10-17 (issue 7): the highest SETTLED height another node advertises
                    // (peer-heights heartbeat, every 5 s); None until one has been heard.
                    let net_settled: Option<u64> =
                        sum_now.mesh_health.as_ref().and_then(|h| h.peer_heights.values().copied().max());
                    // DEV: SIGIL_SOLO_MINT=1 lets a single node mint with no peer
                    // (self-contained coinbase/chronos proofs). Off by default —
                    // the peer+grace gate below is unchanged for real meshes.
                    let solo = std::env::var("SIGIL_SOLO_MINT").map(|v| v == "1").unwrap_or(false);
                    if solo && !producing {
                        producing = true;
                        eprintln!("🏭 SOLO_MINT — dev proof, minting without a peer");
                    } else if peers == 0 && !solo {
                        first_peer_at = None;
                        producing = false;
                    } else if first_peer_at.is_none() && !solo {
                        first_peer_at = Some(std::time::Instant::now());
                        eprintln!("🤝 peer connected — minting block 1 in {}ms (mesh-graft grace)", grace_ms);
                    } else if !producing
                        && first_peer_at.map(|t| t.elapsed().as_millis() as u64 >= grace_ms).unwrap_or(false)
                    {
                        producing = true;
                        eprintln!("🏭 grace elapsed — streaming blocks now");
                    }
                    // 2026-10-17 (issue 7): CATCH UP BEFORE PRODUCING. A producer that restarted
                    // with a settled chain BEHIND the network's (r1: 3,158 while the others had
                    // 3,199 final) minted its own strand from its stale tip, under blocks the others
                    // had already finalized. So: no minting while another node advertises a settled
                    // height more than SIGIL_PRODUCE_SYNC_MARGIN (8) above ours — the range backfill
                    // closes the gap meanwhile — nor in the first SIGIL_PRODUCE_SYNC_WAIT_S (20) s
                    // before any height has been heard. Advertised heights are unauthenticated: a
                    // lying peer can delay a producer, never make it mint on a wrong tip.
                    if producing && !solo && dag_mode {
                        let behind_by = net_settled.map(|n| n.saturating_sub(chain.height()));
                        let unheard = behind_by.is_none() && produce_boot_at.elapsed() < produce_sync_wait;
                        if unheard || behind_by.is_some_and(|d| d > produce_sync_margin) {
                            static SYNC_WAIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                            let n = SYNC_WAIT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if n % 256 == 0 {
                                match behind_by {
                                    Some(d) => eprintln!("⏳ not minting: our settled H={} is {d} behind the network's {} — catching up first ({} ticks)",
                                        chain.height().saturating_sub(1), net_settled.unwrap_or(0).saturating_sub(1), n + 1),
                                    None => eprintln!("⏳ not minting yet: no peer has told us its height ({} ticks)", n + 1),
                                }
                            }
                            continue;
                        }
                    }
                    if producing {
                    // DAGKnight: mint on the FRONTIER (settled chain + pending selected
                    // spine), not the settled chain — the settled chain advances only via
                    // the finalized drain, so all nodes converge. Linear mode mints on chain.
                    // Build the frontier FIRST: its tip (`frontier.parent_hash()`) is the
                    // block's real spine parent, which is what merge_tips must exclude.
                    //
                    // 2026-08-26 REVERTED (production stall, this session): this call site
                    // ran `dag_build_frontier_memo` for a few hours today; it stalled the
                    // live producer solid within ~2 minutes of every restart (0 blocks
                    // minted, high sustained CPU, mining/challenge 503ing) — the exact
                    // failure shape the 2026-08-23 attempt at this same optimization
                    // already produced once (see frontier.rs's module doc). The chronos
                    // soak that cleared it for adoption evidently didn't cover whatever
                    // broke tonight. Back on the plain, O(window) `dag_build_frontier` —
                    // slower (re-walks + re-applies the pending spine from the settled tip
                    // every tick, ~final_depth=512 re-applies/tick steady state) but proven
                    // stable; `frontier_cache` is no longer read, left declared for the next
                    // deliberate, chronos-first re-adoption attempt.
                    let _t_frontier = std::time::Instant::now(); // cheap; only READ when profiling
                    // 2026-09-13 — THE FRONTIER FAST PATH (V10 block production).
                    //
                    // MEASURED on Epsilon this afternoon: with certificates flowing the
                    // pending spine is 20–60 blocks and the rebuild costs 1.9 ms/tick; when
                    // the follower stalled and settlement fell back to the 512-block depth
                    // rule, the same rebuild re-applied 512 blocks every tick — 55 ms — and
                    // production fell from 110 to 11 blk/s. The cost is O(pending spine)
                    // because every tick starts over from the settled state.
                    //
                    // This is NOT the memoised partial-extension walk that stalled the
                    // producer on 08-23 and 08-26 (`frontier::dag_build_frontier_memo`).
                    // It reuses last tick's frontier in exactly ONE case, and it is the case
                    // that holds on ~every tick of a healthy producer: the braid's selected
                    // tip is the block WE minted on that frontier last tick. Then the
                    // frontier we already hold IS "settled state + the selected spine" —
                    // the same block sequence a rebuild would apply, through the same
                    // `ChainTip::apply`, so the same state. Anything else (a reorg, a
                    // reseed, our own block refused by the braid, a settled line that
                    // overtook the cache) rebuilds from the settled tip as before.
                    //
                    // Trust, then verify: every `ff_verify_every` ticks the reused frontier
                    // is compared with a full rebuild on height, parent hash and all four
                    // state roots (O(1) accumulators). A mismatch is logged 🔴, drops the
                    // cache and turns the fast path off for good in this process — the
                    // failure mode is bounded to at most that many blocks, and the follower
                    // would refuse them at the first divergent root.
                    let mut frontier_broken: Option<Option<BlockHash>> = None;
                    let ff_can_reuse = ff_enabled
                        && braid.as_ref().is_some_and(|br| crate::frontier::frontier_reusable(frontier_cache.as_ref(), &chain, br));
                    let frontier_opt: Option<ChainTip> = if ff_can_reuse {
                        ff_hits += 1;
                        let reused = frontier_cache.take();
                        if ff_hits % ff_verify_every == 0 {
                            if let (Some(br), Some(c)) = (braid.as_ref(), reused.as_ref()) {
                                let full = dag_build_frontier(&chain, br, &dag_bodies).frontier;
                                ff_verified += 1;
                                if full.height() != c.height() || full.parent_hash() != c.parent_hash() || full.roots() != c.roots() {
                                    ff_mismatch += 1;
                                    ff_enabled = false;
                                    eprintln!("🔴 frontier fast path: reused frontier DISAGREES with a full rebuild (reused H={} parent {} vs full H={} parent {}) — fast path DISABLED for this process; minting on the rebuilt frontier",
                                        c.height(), hex::encode(&c.parent_hash()[..8]), full.height(), hex::encode(&full.parent_hash()[..8]));
                                    Some(full)
                                } else { reused }
                            } else { reused }
                        } else { reused }
                    } else {
                        if braid.is_some() { ff_rebuilds += 1; }
                        frontier_cache = None;
                        braid.as_ref().map(|br| {
                            let fb = dag_build_frontier(&chain, br, &dag_bodies);
                            frontier_status = Some((fb.tip_height, fb.path_len, fb.applied, fb.fail_reason, fb.frontier.height()));
                            if !fb.fail_reason.is_empty() {
                                frontier_broken = Some(fb.gap);
                            }
                            fb.frontier
                        })
                    };
                    // 2026-10-17: NEVER MINT ON A BROKEN PATH. The frontier stopped below the
                    // braid's selected tip (a body is missing, or a block does not chain on), so
                    // a block minted here can never become the tip: on r1 one producer minted 378
                    // blocks at a single height that way, each one more for its peers to chase.
                    // Ask a peer for the missing body instead and try again next tick.
                    // SIGIL_MINT_ON_BROKEN_SPINE=1 restores the old behaviour.
                    if let (Some(gap), false) = (frontier_broken, mint_on_broken_spine) {
                        if let Some(g) = gap {
                            let want = parents_in_flight.take_new(&[g], std::time::Instant::now());
                            if !want.is_empty() {
                                let connected = mgr.connected_peers();
                                if let Some(peer) = peer_affinity.for_parent_fetch(&connected, None, PARENT_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                                    spawn_parent_fetch(&mgr, peer, &want, &sync_hs, &bh_tx);
                                }
                            }
                        }
                        static BROKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                        let n = BROKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if n % 256 == 0 {
                            let (tip_h, walked, applied, why, fh) = frontier_status.unwrap_or((0, 0, 0, "", 0));
                            eprintln!("⛔ not minting: our path to the selected tip H={tip_h} is broken ({why}; walked {walked}, applied {applied}, frontier H={fh}){} — {} ticks skipped",
                                gap.map(|g| format!(", fetching {}", hex::encode(&g[..8]))).unwrap_or_default(), n + 1);
                        }
                        continue;
                    }
                    ph_frontier_us += _t_frontier.elapsed().as_micros() as u64;
                    ph_ticks += 1;
                    let mint_ref: &ChainTip = frontier_opt.as_ref().unwrap_or(&chain);
                    // SIGIL_DAG=1: merge parents = real DAG tips from the braid, EXCLUDING
                    // the spine parent (= the frontier tip we're building on). Excluding the
                    // settled tip instead lets the frontier tip land in BOTH parent_hash and
                    // merge_parents → braid rejects "merge parent duplicates spine parent",
                    // the block never enters recs, the spine can't deepen, nothing finalizes.
                    // (deterministic height-desc/hash-asc, capped 4 — design §3.3.)
                    let mp: Vec<BlockHash> = match braid.as_ref() {
                        Some(b) => b.merge_tips(&mint_ref.parent_hash(), 4),
                        None if dag_mode => peer_tips.iter().cloned().collect(),
                        None => Vec::new(),
                    };
                    // P1: publish the frontier miners must bind their work to.
                    // This is the parent THIS block will carry, so a solve issued
                    // now is valid for exactly this block and no other.
                    mining_bridge.publish_tip(mint_ref.height(), mint_ref.parent_hash());
                    if last_tip_event != mint_ref.height() {
                        last_tip_event = mint_ref.height();
                        events_bus.publish(sigil_api::events::Event::Tip {
                            height: last_tip_event,
                            ts_ms: sigil_api::events::now_ms(),
                        });
                    }
                    // Gated production: mint only when a verified solve is waiting.
                    // An EXACT match (this frontier) embeds real PoW into the header,
                    // same as always. A NEAR-MISS (already verified by
                    // MiningBridge::submit() against the historical challenge it was
                    // actually solved for, within its credit window) still credits
                    // the real miner's wallet — but its nonce/blake4_hash/vdf are NOT
                    // embedded, because they were computed against a DIFFERENT parent
                    // than the one this block actually carries; embedding them would
                    // make the header's claimed PoW fail re-verification for every
                    // follower. Zeroed exactly like the "no solve" path — this block's
                    // PoW fields end up identical either way, only WHO gets paid
                    // changes. See sigil_api::mining::credit_window() for why this
                    // widening exists: measured live, 93.8% of supply had gone to the
                    // producer-wallet fallback because almost no real submission could
                    // win the EXACT-height race at this braid's block cadence.
                    // v7.1.41 (grogu-sync-perf, 2026-08-19, operator-directed — "all mining
                    // rewards should go to miners"): take_solve() pops exactly ONE FIFO
                    // entry. Under real multi-miner load, valid solves arrive faster than
                    // one-per-tick can examine them, so a single stale pop discarded the
                    // WHOLE tick's chance to credit anyone — fresher solves sitting right
                    // behind it in the queue just kept aging while they waited their turn,
                    // and by the time their turn came they'd often gone stale too. Measured
                    // live, this session: a fresh wallet mined 2 dual-lane-verified,
                    // API-"ACCEPTED" solves from a real remote miner; `queued_solves` grew
                    // steadily (5→7→8+) over the following minute while total network
                    // supply kept climbing (proving other mints WERE happening) and the
                    // wallet's own balance stayed at exactly 0 the whole time — the classic
                    // symptom this exact comment thread already diagnosed once before (see
                    // `credit_window`'s doc: "93.8% of supply had gone to the producer-
                    // wallet fallback"). Widening `credit_window` alone doesn't fix this
                    // half of the problem: with arrival-rate > one-per-tick drain-rate and a
                    // strict FIFO, sufncient backlog age-out happens regardless of how wide
                    // the window is. Fix: scan up to SOLVE_SCAN_MAX entries in ONE tick
                    // instead of giving up after the first stale pop — lets a tick catch up
                    // through a backlog instead of decaying it one entry at a time. Bounded
                    // (not unbounded) so a pathological backlog still can't stall block
                    // production indefinitely; anything scanned past and found stale is
                    // discarded exactly as before (no requeue — same accepted tradeoff,
                    // just now applied to up to SOLVE_SCAN_MAX candidates instead of 1).
                    let solve: Option<sigil_api::mining::AcceptedSolve> = if mining_gated {
                        match take_creditable_solve(&mining_bridge, mint_ref.parent_hash(), mint_ref.height()) {
                            Some(s) => Some(s),
                            // 2026-12-04: at a post-quantum checkpoint the rule requires, no solve is ever taken (the
                            // picker defers it to the next height), so idling here would stop the chain for good:
                            // make the block-maker's own signed checkpoint instead. Dormant: never true today.
                            None if sigil_header::hybrid_checkpoint_required(mint_ref.height()) => None,
                            None => continue, // no creditable work this tick — the braid idles, as PoW should
                        }
                    } else {
                        // Free-running (unchanged cadence, unchanged GHOSTDAG throughput):
                        // opportunistically credit a solve that's ALREADY queued —
                        // exact match or a near-miss within the credit window — but
                        // never wait for one. Anything that doesn't qualify after scanning
                        // falls through to the producer-wallet default.
                        take_creditable_solve(&mining_bridge, mint_ref.parent_hash(), mint_ref.height())
                    };
                    // pull verify-once txs (already verified at mempool ingest),
                    // plus every wallet-authenticated send queued since the last
                    // tick (verified in `SendBridge::submit`, not here — see its
                    // docs). Unlike the mempool pull, this drain is unconditional:
                    // a real send must never depend on the SIGIL_TXGEN load-gen
                    // flag being set.
                    // v7.1.29: SNAPSHOT, not drain. This braid mints several competing
                    // candidate blocks at the SAME height before settlement picks a
                    // winner (measured live: 3 candidates at h=1109490 racing off the
                    // same parent) — a destructive drain hands a pending send to
                    // whichever candidate happens to be minting at that instant, and
                    // if THAT candidate is the one that gets orphaned, the send is
                    // gone forever with no retry, even though it was never rejected.
                    // `snapshot_for_mint` instead re-embeds every still-pending send
                    // into EVERY candidate until `SendBridge::confirm_applied` (called
                    // only once a candidate is confirmed on the SETTLED spine, see
                    // below) retires it — so it doesn't matter which candidate wins,
                    // the send rides along on all of them until one actually lands.
                    let block_txs: Vec<SignedTx> = {
                        let mut v: Vec<SignedTx> =
                            if txgen > 0 { mempool.pull(txgen) } else { Vec::new() };
                        v.extend(send_bridge.snapshot_for_mint());
                        v.extend(nation_bridge.snapshot_for_mint());
                        // 2026-09-08 — the shielded family is NOT re-offered blindly.
                        // (1) Anything whose effects are already in the SETTLED pool
                        // is retired as applied here (a peer's block carried it, so
                        // `confirm_applied` below would never see its hash).
                        // (2) Anything already carried by the unsettled spine this
                        // candidate extends is skipped — offering it again only
                        // produces "nullifier already spent" against ITSELF, three of
                        // which used to evict the tx and report a landed payment as
                        // rejected. See `ShieldedBridge::snapshot_for_mint_excluding`.
                        let settled_pool = chain.state().shielded();
                        let n_settled = shielded_bridge
                            .retire_settled(|tx| sigil_api::shielded::already_in_pool(settled_pool, tx));
                        if n_settled > 0 {
                            eprintln!("✓ shielded: {n_settled} pending tx(s) found settled on chain, retired as applied");
                        }
                        let frontier_pool = mint_ref.state().shielded();
                        v.extend(shielded_bridge.snapshot_for_mint_excluding(|tx| {
                            sigil_api::shielded::already_in_pool(frontier_pool, tx)
                        }));
                        v.extend(bridge_bridge.snapshot_for_mint());
                        v.extend(dex_bridge.snapshot_for_mint());
                        v.extend(usds_bridge.snapshot_for_mint());
                        v.extend(usds_polygon_bridge.snapshot_for_mint());
                        // 2026-11-25: one signed action executes once — never offer what the chain
                        // this candidate extends already carries (see `dag_carried_counts`).
                        if let Some(br) = braid.as_ref() {
                            drop_carried(&mut v, dag_carried_counts(&chain, br, &dag_bodies, &mint_hash_to_tx_hashes));
                        }
                        v
                    };
                    // ONE-CHAIN: when the adaptive emission controller is live, IT
                    // computes the reward (time-based + PID + rate) and we bake the
                    // exact amount into the coinbase; else the pure height schedule.
                    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    // S18 fix (2026-11-14): the controller's rate is the CHAIN's settled block rate — one sample per
                    // height this node settled since the last tick, whoever made the block and whichever path applied
                    // it — not this maker's own mint rate. Fed by its own mints (10.7.8), two makers each saw half the
                    // rate and each paid ~2x per block (sim: 2.0x issuance for hours, 1.8x over a week). One rewarded
                    // block per settled height, so this is exactly the paying-block rate. The tip's timestamp marks a
                    // deep catch-up as not live (add_block's 120 s rule), so a sync does not spike the rate.
                    if let (true, Some(c)) = (rate_from_settled, emission.as_mut()) {
                        let tip_ts = chain.tip_block().map(|b| b.header.timestamp_ms / 1000).unwrap_or(now_secs);
                        c.feed_settled_height(&mut rate_fed_height, chain.height(), tip_ts, now_secs);
                    }
                    // 2026-10-24 roadmap 4b: under SIGIL_EMISSION_CHAINWIDE the reward servos on the chain's
                    // committed supply (not this controller's local tally), so several block-makers don't over-issue.
                    let chainwide_emission = std::env::var("SIGIL_EMISSION_CHAINWIDE").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
                    let reward_override: Option<u128> = emission.as_mut().map(|c| {
                        if chainwide_emission {
                            // servo on the CAP-GOVERNED total (public + shielded value_locked), so a deposit moving
                            // value into the pool is not re-minted (sigil-field, 2026-10-24).
                            let cap_supply = mint_ref.state().cap_supply();
                            // S18: no record_emission here — the settle path below books it once (it was twice).
                            c.chainwide_reward(now_secs, cap_supply, c.smoothed_rate())
                        } else {
                            let supply = mint_ref.state().native_supply(); // borrow — was a full state clone per tick
                            c.calculate_block_reward(now_secs, supply)
                        }
                    });
                    let topology_commitment = compute_topology_commitment(braid.as_ref(), mint_ref.height());
                    // Drain the partial-share pool ONLY for a self-minted block.
                    // With a real solve the winner's own `shares` map already
                    // carries the pool (submit() folds and clears it), so draining
                    // here too would pay the same work twice.
                    let share_pool = if solve.is_none() { mining_bridge.take_share_pool() } else { None };
                    // 2026-08-26 (rocky-lead) — decide the ATTRIBUTION before the pool
                    // is moved into the mint. This mirrors mint.rs's own choice; it
                    // does not make it. Keeping it here rather than threading a return
                    // value back out of mint_next_block leaves that file (another
                    // agent's live Option C work) untouched.
                    //
                    // Why this is worth a few lines: the "producer wallet takes ~94%
                    // while real miners take ~0%" failure has now happened TWICE and
                    // was invisible both times — shares accepted, blocks produced,
                    // supply climbing, hashrate up, every metric green. Finding it took
                    // a bespoke off-box experiment. See sigil_api::attribution.
                    let pay_pool = std::env::var("SIGIL_PAY_SHARE_POOL")
                        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false);
                    let (payout_source, weights): (
                        sigil_api::attribution::PayoutSource,
                        Option<&std::collections::HashMap<WalletId, u64>>,
                    ) = if let Some(s) = solve.as_ref() {
                        (sigil_api::attribution::PayoutSource::RealSolve, Some(&s.shares))
                    } else if pay_pool && share_pool.as_ref().is_some_and(|p| !p.is_empty()) {
                        (sigil_api::attribution::PayoutSource::SharePool, share_pool.as_ref())
                    } else {
                        (sigil_api::attribution::PayoutSource::ProducerFallback, None)
                    };
                    // 2026-08-26 (rocky) — how much of this block's miner slice lands as a
                    // PRIVATE note rather than a transparent balance.
                    //
                    // Without this the ledger lies by omission, and it very nearly did:
                    // a miner holding 33.1% of network hashrate showed a transparent-balance
                    // delta of exactly 0 over 150 s, which reads as "unpaid" and was about to
                    // be reported as a broken payout split. It was registered for shielded
                    // rewards — the money went into the pool as notes (2 → 2,890 notes) and
                    // `shielded_hps_pct` matched its hashrate almost exactly. An attribution
                    // ledger that can only see transparent balances reproduces the exact
                    // blind spot it exists to remove.
                    //
                    // Weight share is the right proxy for value share because the coinbase
                    // splits proportionally to these same weights. Costs one registry lookup
                    // per payee, and payees average <2.
                    // 2026-09-25 (rocky): this counts REGISTRATION. Whether a cut actually mints
                    // as a note is decided by the coinbase rule at the minted height
                    // (`shielded_split` below), and on g2 the coinbase is transparent, so
                    // recording the registry count as "shielded payees" reported 77 % of value
                    // as hidden while every glyph landed in /v1/balance.
                    let (payees, registered_payees, registered_pct) = match weights {
                        None => (1u32, 0u32, 0.0f32),
                        Some(w) if w.is_empty() => (1u32, 0u32, 0.0f32),
                        Some(w) => {
                            let pool = mint_ref.state().shielded(); // borrow — was a full state clone per tick
                            let total: u128 = w.values().map(|v| *v as u128).sum();
                            let mut sh_n = 0u32;
                            let mut sh_w: u128 = 0;
                            for (wallet, weight) in w.iter() {
                                if pool.shielded_address(wallet).is_some() {
                                    sh_n += 1;
                                    sh_w += *weight as u128;
                                }
                            }
                            let pct = if total == 0 { 0.0 } else { (sh_w as f64 * 100.0 / total as f64) as f32 };
                            (w.len().max(1) as u32, sh_n, pct)
                        }
                    };
                    let minted = mint_next_block(mint_ref, mp, &block_txs, reward_override, solve.as_ref(), topology_commitment, share_pool);
                    // The builder's verdicts on the txs it could not apply. Permanent ones go
                    // to the bridge, which evicts after REJECT_AFTER candidates and answers
                    // `/v1/transactions/:hash` with the reason. Drained every candidate so the
                    // sink cannot grow.
                    for r in coinbase::take_rejections() {
                        if r.permanent { shielded_bridge.note_rejection(r.hash, &r.reason); }
                    }
                    match minted {
                        Ok((block, minted_tx_hashes)) => {
                            let h = block.header.height;
                            // Feed the court's evidence archive. We hand it the HEADER's root and
                            // the block's own events; `record_block` recomputes the root from those
                            // events and REFUSES a mismatch, so a divergence between the header
                            // rule and the court's Merkle rule shows up as an empty archive and a
                            // loud log line, never as a packet built on unverified evidence.
                            // The height whose roots this node now holds — what /v1/integrity
                            // reports, and the only number a cross-node comparison may use.
                            sigil_api::height::set(h);
                            if !court_bridge.record_block(
                                h,
                                block.header.event_log_root,
                                block.events.clone(),
                            ) {
                                eprintln!(
                                    "⚠ court archive REFUSED block H={} — its events do not hash to header.event_log_root; disclosure coverage will not advance",
                                    h
                                );
                            }
                            let (shielded_payees, shielded_pct) =
                                sigil_api::attribution::shielded_split(h, registered_payees, registered_pct);
                            sigil_api::attribution::record(
                                h,
                                payout_source,
                                payees,
                                reward_override.unwrap_or(0),
                                shielded_payees,
                                shielded_pct,
                                registered_payees,
                            );
                            // Fire ONLY on a real, sustained fairness failure. An alarm
                            // that shouts during normal operation is worse than no
                            // alarm — it trains everyone to scroll past the real one.
                            if h % 512 == 0 {
                                let att = sigil_api::attribution::summary(0);
                                if att.alarm {
                                    eprintln!("{}", sigil_api::attribution::verdict(&att));
                                }
                            }
                            let bhash = block.hash();
                            let parent = block.header.parent_hash;
                            let mps = block.header.merge_parents.clone();
                            // Real tip-proof material: the block's HEADER roots (what the
                            // producer attests) + full hash, captured BEFORE apply moves the
                            // block. Using header roots — not chain.roots() post-apply, which
                            // zeroes event_log_root. Lets the light client verify the REAL tip.
                            let header_roots = sigil_state::StateRoots {
                                wallet_state_root:   block.header.wallet_state_root,
                                dex_state_root:      block.header.dex_state_root,
                                event_log_root:      block.header.event_log_root,
                                contract_state_root: block.header.contract_state_root,
                            };
                            let roots_json = serde_json::to_string(&header_roots).unwrap_or_else(|_| "null".into());
                            let tiphash = hex_full(&bhash);
                            let bytes = chain_log::encode_record(&block).unwrap_or_default();
                            chain_log::remember_raw(bhash, bytes.clone()); // settle reuses these bytes
                            // SIGIL_DAG=1: capture view + body BEFORE apply moves
                            // the block, so our own blocks enter the braid (§3.3).
                            let dag_own: Option<(BlockView, crate::block::Block)> =
                                braid.is_some().then(|| (BlockView::from(&block.header), block.clone()));
                            // Frontier fast path: the block we just minted on `frontier_opt`
                            // extends it; keep the result for next tick. (Dropped again below
                            // if the braid refuses the block — the reuse test would fail
                            // anyway since the selected tip won't be it, but be explicit.)
                            if ff_enabled {
                                if let Some(mut f) = frontier_opt {
                                    frontier_cache = f.apply(block.clone()).ok().map(|_| f);
                                }
                            }
                            // Settle: DAGKnight uses ONLY the finalized drain (so nodes
                            // converge); linear mode self-applies. In DAG mode our own block
                            // enters the braid like a peer's — it is NOT self-applied — and
                            // the shared chain advances solely from `drain_ordered()`.
                            let settled_ok: bool = if let Some(br) = braid.as_mut() {
                                if let Some((view, body)) = dag_own {
                                    let vh = view.hash;
                                    if matches!(br.insert(view), InsertOutcome::Rejected(_)) { // own block joins the DAG
                                        frontier_cache = None;
                                    }
                                    dag_store_body_ranked(&mut dag_bodies, dag_max_bodies, vh, body, &|h| body_use(br, h));
                                    // Remember what THIS specific candidate carries, keyed by
                                    // its own hash — dag_drain_apply looks this up ONLY for the
                                    // candidate(s) that actually land on the settled spine, so
                                    // an orphaned sibling's entry just goes stale (pruned below)
                                    // and its sends stay pending for the next mint attempt.
                                    if !minted_tx_hashes.is_empty() {
                                        mint_hash_to_tx_hashes.insert(vh, minted_tx_hashes);
                                    }
                                    if mint_hash_to_tx_hashes.len() > MINT_HASH_TRACKING_CAP {
                                        prune_mint_hash_tracking(&mut mint_hash_to_tx_hashes, &dag_bodies);
                                    }
                                }
                                // the ONE settlement path — identical finalized order on every node
                                let _t_drain = std::time::Instant::now();
                                let (a, s, f) = dag_drain_apply(br, &mut dag_bodies, &mut chain,
                                    &mut |braw| { let _ = chain_log.append_bytes(braw); },
                                    &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                                    &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
                                applied += a; dag_ord_skipped += s; dag_apply_failed += f;
                                if a > 0 { publish_money!(); }
                                // Tip proof on the DEPTH-RULE line (2026-09-26). The signer used to be
                                // fed only by a certificate raise, so with the committee dark it never
                                // signed and light clients had no attested final tip at all. The settled
                                // tip IS final under the depth rule; attest it, labelled as such. The
                                // signer rate-limits (5 s), coalesces to the newest job and refuses to go
                                // backwards, so a certified tip always wins when certificates return.
                                if a > 0 {
                                    if let (Some(signer), Some(tb)) = (tip_signer.as_ref(), chain.tip_block()) {
                                        signer.offer(tip_proof_signer::TipJob {
                                            height: tb.header.height,
                                            hash: tb.hash(),
                                            roots: sigil_state::StateRoots {
                                                wallet_state_root: tb.header.wallet_state_root,
                                                dex_state_root: tb.header.dex_state_root,
                                                event_log_root: tb.header.event_log_root,
                                                contract_state_root: tb.header.contract_state_root,
                                            },
                                            basis: "depth_rule",
                                        });
                                    }
                                }
                                // THE LIVE FOLLOW PATH. Instrumenting the backfill apply sites
                                // alone left a follower's reported height frozen at the last
                                // BACKFILLED block: happysrv caught up, tracked the tip at 17 ms
                                // with zero equivocations, and still reported 6,052,793 forever,
                                // so nothing could ever be compared at a matched height. Read it
                                // from `chain.height()` rather than from whatever local variable
                                // is nearby — the chain's own answer cannot drift from the chain.
                                sigil_api::height::set(chain.height());
                                ph_drain_us += _t_drain.elapsed().as_micros() as u64;
                                true
                            } else {
                                match chain.apply(block) {
                                    Ok(_) => {
                                        sigil_api::height::set(chain.height());
                                        let _ = chain_log.append_bytes(&bytes);
                                        // Linear mode applies its own block synchronously, right
                                        // here — no candidate-racing, so no lookup needed: these
                                        // ARE the hashes that just landed.
                                        if !minted_tx_hashes.is_empty() {
                                            send_bridge.confirm_applied(&minted_tx_hashes);
                                            nation_bridge.confirm_applied(&minted_tx_hashes);
                                            shielded_bridge.confirm_applied(&minted_tx_hashes);
                                            bridge_bridge.confirm_applied(&minted_tx_hashes);
                                            dex_bridge.confirm_applied(&minted_tx_hashes);
                                            usds_bridge.confirm_applied(&minted_tx_hashes);
                                            usds_polygon_bridge.confirm_applied(&minted_tx_hashes);
                                        }
                                        true
                                    }
                                    Err(e) => { eprintln!("⚠ producer self-apply H={} failed: {}", h, e); false }
                                }
                            };
                            if settled_ok {
                                {
                                    // publish the fresh SETTLED state so the money API serves
                                    // current balances (converges across nodes via the drain).
                                    // 2026-10-23: + the `balance` / `note` events for listening wallets.
                                    if let Some(ms) = money_state.as_ref() {
                                        sigil_api::events::publish_state_change(&events_bus, ms, chain.state_snapshot(), chain.height());
                                    }
                                    // emission watermark: producer-local reward tracking (the
                                    // SETTLED supply is chain.native_supply(), converged via the
                                    // drain — this only feeds THIS node's future reward math).
                                    if let (Some(c), Some(r)) = (emission.as_mut(), reward_override) {
                                        c.record_emission(r);
                                        // S18/S19: under SIGIL_EMISSION_CHAINWIDE the rate window is fed from the
                                        // settled height at each tick (above); otherwise from this maker's own mints,
                                        // as before (one maker: the same blocks).
                                        if !rate_from_settled { c.add_block(h, now_secs, now_secs); }
                                        if h % 32 == 0 { coinbase::save_controller(&snap_dir, c); }
                                    }
                                    produced += 1;
                                    // adaptive rate: retune the tick from mempool backlog every 16 blocks
                                    if let Some(g) = rate_gov.as_mut() {
                                        // Settlement boost (2026-09-26): checked EVERY block, because a
                                        // payment's 5 s budget cannot wait for the 16-block cadence
                                        // (2 s of it at the 8 blk/s floor). `pending_len` counts what is
                                        // submitted and not yet settled — exactly "in flight".
                                        if g.settle.is_some() {
                                            let inflight = shielded_bridge.pending_len()
                                                + send_bridge.pending_len()
                                                + dex_bridge.pending_len()
                                                + usds_bridge.pending_len();
                                            if let Some(iv) = g.on_block(inflight) {
                                                if iv != produce_tick.period() {
                                                    produce_tick = tokio::time::interval_at(tokio::time::Instant::now() + iv, iv);
                                                    produce_tick.set_missed_tick_behavior(missed);
                                                }
                                            }
                                        }
                                        if produced % 16 == 0 {
                                            // 2026-09-13: the governor was fed `mempool.len()` alone —
                                            // the TRANSPARENT mempool, retired since g2 (SHIELDED_ONLY_HEIGHT
                                            // = 0), so it read 0 forever and the "demand-responsive" rate
                                            // could never respond to a real payment. Real demand lives in
                                            // the bridges: shielded sends, transparent-path sends, DEX,
                                            // USDS. MEASURED cost of ignoring this: 110 empty blk/s pinned
                                            // = 1,109 B/blk × 9.5M blk/day = 10.5 GB/day of nothing.
                                            let backlog = mempool.len()
                                                + shielded_bridge.pending_len()
                                                + send_bridge.pending_len()
                                                + dex_bridge.pending_len()
                                                + usds_bridge.pending_len();
                                            let iv = g.update(backlog);
                                            // Re-arm only when the governor actually moved: re-creating
                                            // the interval from `now` (the END of this tick's work) stretched
                                            // every 16th period by the tick's processing time for nothing.
                                            if iv != produce_tick.period() {
                                                produce_tick = tokio::time::interval_at(tokio::time::Instant::now() + iv, iv);
                                                produce_tick.set_missed_tick_behavior(missed);
                                            }
                                        }
                                    }
                                    produced_tx += block_txs.len() as u64;
                                    // per-block feed line for dag.html (stdout; the
                                    // dag-feed sidecar tails these into dag-blocks.json).
                                    // parents[0] = selected parent, rest = DAG merge parents.
                                    let mut ps = vec![format!("\"{}\"", hex_short_block(&parent))];
                                    for m in &mps { ps.push(format!("\"{}\"", hex_short_block(m))); }
                                    if produced == 1 || produced % feed_every == 0 {

                                        println!("📦{{\"h\":{},\"hash\":\"{}\",\"parents\":[{}],\"prod\":\"{}\",\"tiphash\":\"{}\",\"roots\":{}}}",

                                            h, hex_short_block(&bhash), ps.join(","), prod_tag, tiphash, roots_json);

                                    }
                                    // Selective-egress policy governs the real
                                    // send path: block gossip is HotMesh → stays
                                    // on the fast WireGuard mesh, never Tor.
                                    if produced == 1 {
                                        eprintln!("📋 egress policy: block gossip = HotMesh → {:?} (bulk never rides Tor)",
                                            sigil_net::route_egress(sigil_net::EgressClass::HotMesh, bytes.len()));
                                    }
                                    if let Err(e) = mgr.publish(sigil_net::TOPIC_BLOCKS, bytes) {
                                        eprintln!("⚠ publish block H={} failed: {}", h, e);
                                    }
                                    // Phase 2 finality vote. Discarding this value
                                    // has no effect on the chain — see the safety
                                    // posture in finality_wire.rs.
                                    // 2026-10-07 (step 1): no vote while our own view of `h` is
                                    // incomplete — see `vote_held`.
                                    let held = vote_held(braid.as_ref(), h);
                                    // 2026-10-08: with SIGIL_FINALITY_VOTE_DEPTH > 0 the vote is
                                    // one per height on our own spine — see `spine_vote`.
                                    if let (Some(g), Some(br)) = (grandpa.as_ref(), braid.as_mut()) {
                                        g.set_preferred(br);
                                        grandpa_node::apply_final(br, &mut grandpa_pending_final);
                                    }
                                    let vb = if grandpa.is_some() {
                                        None // GRANDPA votes instead (grandpa_node.rs)
                                    } else if finality.vote_depth() > 0 {
                                        braid.as_ref().and_then(|br| spine_vote(&mut finality, br, &chain, &dag_bodies))
                                    } else {
                                        (!held).then(|| finality.on_block(
                                            h, bhash, topology_commitment, finality_wire::now_ms()
                                        )).flatten()
                                    };
                                    if let Some(vb) = vb {
                                        if let Err(e) = mgr.publish(sigil_net::TOPIC_FINALITY_VOTES, vb) {
                                            eprintln!("⚠ publish finality vote H={} failed: {}", h, e);
                                        }
                                    }
                                    // Phase 3 (2026-09-08): a certificate (with n=1, our own vote
                                    // just completed it) raises the braid's finality line — gated.
                                    apply_finality_gate(&finality, braid.as_mut(), &finality_view, &dag_bodies, tip_signer.as_ref(), &events_bus);
                                    if produced % 100 == 0 {
                                        let secs = t_start.elapsed().as_secs_f64().max(1e-6);
                                        eprintln!("🏭 produced {} blocks ({:.1}/s) · {} txs ({:.0} TPS verify-once) — tip H={}",
                                            produced, produced as f64 / secs,
                                            produced_tx, produced_tx as f64 / secs, chain.height());
                                    }
                                    // Persistence is now per-block via chain_log.append_bytes
                                    // above (O(1), bounded RAM) — no periodic full-chain
                                    // snapshot (that was O(N²) + the OOM source).
                                    // 📸 v0.36.1: periodic STATE snapshot (bounded — window +
                                    // accumulated state, NOT the chain) so the next boot is
                                    // restore + tail replay instead of a 35-min full replay.
                                    if snapshot_every > 0 && chain.height() % snapshot_every == 0
                                        && !snap_inflight.swap(true, std::sync::atomic::Ordering::SeqCst)
                                    {
                                        match snapshot::StateSnapshot::capture(&chain) {
                                            Some(snap) => {
                                                let dir = snap_dir.clone();
                                                let flag = std::sync::Arc::clone(&snap_inflight);
                                                std::thread::spawn(move || {
                                                    let t0 = std::time::Instant::now();
                                                    match snapshot::save_state(&snap, &dir) {
                                                        Ok(bytes) => eprintln!(
                                                            "📸 state snapshot @ H={} ({} B, {:.2}s write, off hot path)",
                                                            snap.snapshot_height, bytes, t0.elapsed().as_secs_f64()),
                                                        Err(e) => eprintln!(
                                                            "⚠ state snapshot @ H={} failed: {} (boot will full-replay)",
                                                            snap.snapshot_height, e),
                                                    }
                                                    flag.store(false, std::sync::atomic::Ordering::SeqCst);
                                                });
                                            }
                                            None => { snap_inflight.store(false, std::sync::atomic::Ordering::SeqCst); }
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => eprintln!("⚠ mint_next_block failed: {}", e),
                    }
                    }
                }
                _ = dag_snapshot_tick.tick() => {
                    if let Some(br) = braid.as_ref() {
                        dag_snapshot_bridge.update(br.recent_summary(200), br.ghostdag_k());
                    }
                }
                _ = early_stop_tick.tick() => {
                    // 2026-10-24: Windows' window-close (CTRL_CLOSE) has no tokio listener here; `early_stop` holds the
                    // window open ≤ 4.5 s while this saves.
                    if !produce && early_stop::requested() {
                        eprintln!("⏹ sigil-node — the window is closing: writing a state snapshot and shutting down");
                        shutdown_snapshot(&chain, &snap_dir, &snap_inflight);
                        early_stop::mark_saved();
                        let _ = mgr.stop().await;
                        return Ok::<(), anyhow::Error>(());
                    }
                }
                _ = state_snap_tick.tick() => {
                    // 📸 2026-10-24: the periodic snapshot of a node that does not make blocks (see above).
                    let h = chain.height();
                    let due = !produce && h > follower_snap_last_h
                        && follower_snap_last_at.elapsed() >= follower_snap_min_gap
                        && ((snapshot_every > 0 && h >= follower_snap_last_h + snapshot_every)
                            || (follower_snap_secs > 0 && follower_snap_last_at.elapsed() >= std::time::Duration::from_secs(follower_snap_secs)));
                    if due && !snap_inflight.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        match snapshot::StateSnapshot::capture(&chain) {
                            Some(snap) => {
                                follower_snap_last_h = h;
                                follower_snap_last_at = std::time::Instant::now();
                                let dir = snap_dir.clone();
                                let flag = std::sync::Arc::clone(&snap_inflight);
                                std::thread::spawn(move || {
                                    let t0 = std::time::Instant::now();
                                    match snapshot::save_state(&snap, &dir) {
                                        Ok(bytes) => eprintln!("📸 state snapshot @ H={} ({} B, {:.2}s write, periodic)",
                                            snap.snapshot_height, bytes, t0.elapsed().as_secs_f64()),
                                        Err(e) => eprintln!("⚠ periodic state snapshot @ H={} failed: {}", snap.snapshot_height, e),
                                    }
                                    flag.store(false, std::sync::atomic::Ordering::SeqCst);
                                });
                            }
                            None => snap_inflight.store(false, std::sync::atomic::Ordering::SeqCst),
                        }
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    if produce && shutting_down.is_none() {
                        eprintln!("⏹ sigil-node — SIGINT: minting stopped, settling the frontier before exit (≤{} ms)", shutdown_grace_ms);
                        shutting_down = Some(std::time::Instant::now());
                        producing = false;
                    } else if !produce {
                        eprintln!("⏹ sigil-node — SIGINT received, writing a state snapshot and shutting down");
                        shutdown_snapshot(&chain, &snap_dir, &snap_inflight);
                        let _ = mgr.stop().await;
                        return Ok::<(), anyhow::Error>(());
                    } else {
                        eprintln!("⏹ sigil-node — second signal, exiting now");
                        let _ = mgr.stop().await;
                        return Ok::<(), anyhow::Error>(());
                    }
                }
                _ = async { match sigterm.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending::<()>().await } } => {
                    if produce && shutting_down.is_none() {
                        eprintln!("⏹ sigil-node — SIGTERM: minting stopped, settling the frontier before exit (≤{} ms)", shutdown_grace_ms);
                        shutting_down = Some(std::time::Instant::now());
                        producing = false;
                    } else if !produce {
                        eprintln!("⏹ sigil-node — SIGTERM received, writing a state snapshot and shutting down");
                        shutdown_snapshot(&chain, &snap_dir, &snap_inflight);
                        let _ = mgr.stop().await;
                        return Ok::<(), anyhow::Error>(());
                    } else {
                        eprintln!("⏹ sigil-node — second signal, exiting now");
                        let _ = mgr.stop().await;
                        return Ok::<(), anyhow::Error>(());
                    }
                }
                _ = tick.tick() => {
                    // Heartbeat + peer-height publish stays on a 5s cadence.
                    if last_heartbeat.elapsed() >= std::time::Duration::from_secs(5) {
                        last_heartbeat = std::time::Instant::now();
                        let sum = mgr.summary();
                        let ts = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        // 2026-09-07 (K-gauge v2): the heartbeat now also says WHICH chain
                        // we are on — tip hash, the wallet state root that tip committed,
                        // and our finalized height — so peers can record agreement, not
                        // just height. Older receivers keep reading `height` unchanged.
                        let hb = peer_view::Heartbeat {
                            node: node_id.to_string(),
                            network: NETWORK_ID_STR.to_string(),
                            ts_ms: ts as u64,
                            peers: sum.peer_count as u64,
                            started: sum.started,
                            height: chain.height(),
                            tip_hash: chain.tip_header().map(|_| chain.parent_hash()),
                            wallet_state_root: chain.tip_header().map(|h| h.wallet_state_root),
                            finalized: braid.as_ref().map(|b| b.finalized_height()),
                        };
                        mgr.set_local_view(peer_view::to_view(&hb, ts as u64, None, None));
                        // 2026-09-08: capture a state checkpoint for follower fork-recovery
                        // on this periodic pulse. `maybe_capture` triggers on DISTANCE
                        // advanced (>= cadence), so a coarse heartbeat never misses a
                        // checkpoint. Inert unless SIGIL_FOLLOWER_REORG=1.
                        if let Some(r) = reorg_ring.as_mut() { r.maybe_capture(&chain); }
                        let bytes = hb.encode();
                        if let Err(e) = mgr.publish(TOPIC_PEER_HEIGHTS, bytes) {
                            eprintln!("⚠ publish peer-heights failed: {}", e);
                        }
                        eprintln!("⚡ heartbeat — peers={} started={}", sum.peer_count, sum.started);
                        // 2026-10-17: every 6th heartbeat, name what the parked set waits for:
                        // each missing parent, how many parked blocks wait on it directly, and the
                        // lowest of them. A stall that says only "N still missing" cannot be traced.
                        {
                            static HB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                            let n = HB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if let Some(br) = braid.as_ref().filter(|_| n % 6 == 0) {
                                let rep = br.missing_parent_report(6);
                                if !rep.is_empty() {
                                    let parts: Vec<String> = rep.iter().map(|(p, kids)| {
                                        let low = kids.first()
                                            .map(|(k, h)| format!("h={h} {}", hex::encode(&k[..8])))
                                            .unwrap_or_else(|| "-".into());
                                        format!("{} ← {} waiting, lowest {low}", hex::encode(&p[..8]), kids.len())
                                    }).collect();
                                    let st = br.stats();
                                    eprintln!("🧩 parked {} · final H={} · dropped-to-make-room {} · missing parents: {}",
                                        st.pending, st.finalized_height, st.overflow_evicted, parts.join(" | "));
                                }
                            }
                            if let Some(g) = grandpa.as_ref().filter(|_| n % 6 == 0) {
                                eprintln!("🏁 grandpa status: {}", g.status_line());
                            }
                            if let Some((tip_h, walked, applied, why, fh)) = frontier_status.filter(|_| n % 6 == 0) {
                                eprintln!("🧭 frontier: selected tip H={tip_h} · walked {walked} · applied {applied} · {} · next block H={fh}",
                                    if why.is_empty() { "path complete" } else { why });
                            }
                        }
                        // Phase 2's whole deliverable: the measured comparison
                        // between a certificate and today's 512-block depth rule.
                        // Silent unless finality is configured.
                        if let Some(line) = finality.heartbeat_line(chain.height()) {
                            eprintln!("🔗 {}", line);
                        }

                        // Fail-loud finality monitoring — see `last_below_final`'s
                        // doc comment above. `below_final` counts blocks the
                        // finality clamp has PERMANENTLY refused (real, already
                        // happened); `finality_margin` is the early-warning
                        // signal for blocks already pending that are close to
                        // suffering the same fate. Neither indicates active
                        // danger on today's real, single-producer chain (there
                        // is no second producer to reorder against), but this
                        // is exactly the signal that needs to be loud the day
                        // that stops being true.
                        if let Some(br) = braid.as_ref() {
                            let s = br.stats();
                            // 2026-08-26: alarm on blocks we ACTUALLY LOST, not on the
                            // guard doing its job. This previously watched `below_final`,
                            // which also counts stale blocks refused at the door — the
                            // routine consequence of serving backfill to a syncing peer,
                            // which re-offers history we long since finalized. Measured
                            // live on Epsilon that day: bursts of 60-70 every couple of
                            // minutes, every one of them announced as a PERMANENT ORPHAN
                            // and none of them a loss at all. An alarm that fires on
                            // normal traffic is worse than no alarm, because it trains
                            // everyone to scroll past the real one.
                            if s.below_final_dropped > last_below_final {
                                let newly_lost = s.below_final_dropped - last_below_final;
                                eprintln!(
                                    "🚨 FINALITY VIOLATION: {} block(s) the braid was holding have been PERMANENTLY \
                                     dropped (parent never arrived, or finality advanced past them) — \
                                     total dropped={} refused_at_door={} finalized_height={}",
                                    newly_lost, s.below_final_dropped, s.below_final_refused, s.finalized_height
                                );
                            }
                            last_below_final = s.below_final_dropped;
                            if let Some(margin) = s.finality_margin {
                                if margin == 0 {
                                    eprintln!(
                                        "🚨 finality margin EXHAUSTED — the next finality advance will orphan a pending block \
                                         (pending={} finalized_height={})",
                                        s.pending, s.finalized_height
                                    );
                                } else if margin < FINALITY_MARGIN_WARN_THRESHOLD {
                                    eprintln!(
                                        "⚠ finality margin low: {} heights of safety remain before a pending block is orphaned \
                                         (pending={})",
                                        margin, s.pending
                                    );
                                }
                            }
                        }
                    }

                    // Drain incoming events from peers (every 250ms): live block gossip on
                    // TOPIC_BLOCKS + point-to-point backfill requests (InboundRequest).
                    //
                    // BOUNDED (2026-08-15): drain_events() returns the FULL backlog already
                    // popped from the manager's queue, and this loop is fully synchronous —
                    // it never yields back to tokio::select! until every drained event is
                    // processed. Discovered live: after any stall long enough for peers to
                    // pile up retries (a stalled/slow-starting node, or just a few peers each
                    // running their own request-ahead pipeline), this single arm can end up
                    // processing thousands of events back-to-back, some individually expensive
                    // (full-block/skeleton serves: disk read + zstd + send). While that runs,
                    // NO other select! arm — including produce_tick and the 5s heartbeat — ever
                    // gets polled, so the node looks completely dead (no new blocks, no
                    // heartbeat, /v1/mining/challenge stuck 503) even though it's actually busy
                    // and making progress. Peers are already retry-tolerant (proven live: the
                    // same peer re-requests the same range repeatedly rather than hanging), so
                    // truncating the batch and picking up the remainder on a LATER pass is a
                    // safe degradation, not data loss — and it lets production/heartbeat get a
                    // fair turn every ~250ms instead of being starved for as long as the
                    // backlog takes to fully drain (observed: 10+ minutes and still growing).
                    let mut drained = mgr.drain_events();
                    const MAX_EVENTS_PER_DRAIN: usize = 200;
                    drained.truncate(MAX_EVENTS_PER_DRAIN);
                    for ev in drained {
                        match ev {
                        flux_p2p::SwarmAppEvent::InboundRequest { peer, request_id, payload } => {
                            // Serving runs INLINE in this loop, so its cost is
                            // stolen directly from block production. Measured here
                            // so the breakdown below can prove or refute that,
                            // instead of it being argued from log rates.
                            let _serve_guard = if mint_profile {
                                Some(ServeTimer { start: std::time::Instant::now(), acc: &ph_serve_us })
                            } else {
                                None
                            };
                            // Point-to-point backfill serve: answer ONE requester with
                            // the requested block range straight from our chain. No
                            // gossipsub re-broadcast — the response goes only to `peer`.
                            //
                            // A Dandelion++ stem hop (dandelion_relay::StemWireMsg) rides
                            // this SAME point-to-point channel — never gossipsub, or the
                            // whole reason for stem phase (no broadcast until fluff) would
                            // be defeated. It's bincode, BackfillReq is JSON, so trying
                            // BackfillReq first and falling through on failure cleanly
                            // disambiguates the two without a wire-format tag byte.
                            let req: BackfillReq = match serde_json::from_slice(&payload) {
                                Ok(r) => r,
                                Err(_) => {
                                    if let Ok(stem) = bincode::deserialize::<crate::dandelion_relay::StemWireMsg>(&payload) {
                                        let _ = dandelion_tx.send(crate::dandelion_relay::Cmd::StemIncoming {
                                            id: stem.id,
                                            hops: stem.hops,
                                            bytes: stem.tx_bytes,
                                        });
                                        // Ack only — the actual stem/fluff decision happens
                                        // asynchronously in the Dandelion actor and the sender
                                        // doesn't need to know the outcome, only that this hop
                                        // received it (send_request needs SOME response).
                                        mgr.respond(request_id, vec![1u8]);
                                    } else if let Ok(hello) = bincode::deserialize::<crate::wg_relay::WgHelloMsg>(&payload) {
                                        // wg_relay's key-exchange (see its module docs): a peer
                                        // offering their WG identity, expecting ours back in
                                        // the SAME response (one round trip, bidirectional).
                                        if let Some(wg) = wg_state.as_ref() {
                                            crate::wg_relay::handle_hello(wg, peer, &hello);
                                            let ours = crate::wg_relay::our_hello(wg);
                                            if let Ok(payload) = bincode::serialize(&ours) {
                                                mgr.respond(request_id, payload);
                                            }
                                        }
                                    }
                                    continue;
                                }
                            };
                            // H2: authenticate the requester BEFORE serving chain data.
                            // Log-only by default (served + counted); SIGIL_HANDSHAKE_REQUIRE=1
                            // refuses. A verified session is cached until handshake expiry.
                            if let Err(refusal) = sync_auth_gate.admit(&peer.to_string(), req.handshake.as_ref(), now_ms()) {
                                eprintln!("⛔ sync-auth: refused rr-backfill [{}..={}] from {} ({:?}) · authed={} anon={} refused={}",
                                    req.from, req.to, peer, refusal,
                                    sync_auth_gate.served_authed, sync_auth_gate.served_anon, sync_auth_gate.refused);
                                continue;
                            }
                            // 2026-10-07 (roadmap step 1): a by-hash ask for DAG parents. Answered
                            // from the DAG body store, which holds the OTHER producer's side blocks;
                            // no height range on our settled chain can return those. See `parent_fetch`.
                            if let Some(hexes) = req.by_hash.as_ref() {
                                let want = crate::parent_fetch::parse_hashes(hexes);
                                // 2026-10-08: ancestors too (oldest first) — see `collect_with_ancestors`.
                                let blocks = crate::parent_fetch::collect_with_ancestors(
                                    &want,
                                    |h| dag_bodies.get(h).cloned(),
                                    |b: &Block| {
                                        let mut p = vec![b.header.parent_hash];
                                        p.extend(b.header.merge_parents.iter().copied());
                                        p
                                    },
                                    |b: &Block| b.header.height,
                                    crate::parent_fetch::BY_HASH_MAX,
                                );
                                static BY_HASH_SERVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                                let n = BY_HASH_SERVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if n % 64 == 0 {
                                    eprintln!("↩ by-hash: served {}/{} DAG parents to {} ({} by-hash requests so far)",
                                        blocks.len(), want.len(), peer, n + 1);
                                }
                                let resp = BackfillResp { blocks };
                                mgr.respond(request_id, crate::serve_read::encode_backfill_resp_opts(&resp, req.zstd));
                                continue;
                            }
                            let top = chain.height().saturating_sub(1);
                            let lo = req.from;
                            // point-to-point ⇒ a bigger chunk is fine.
                            // v0.56 (sync throughput): headers are ~70 B, so a headers_only chunk
                            // can be FAR larger than the full-block cap (32768 headers ≈ 2.3 MB raw,
                            // ~160 KB zstd) and cut round-trips on a thin/lossy mesh — the
                            // ~200 headers/s bottleneck was the round-trip-bound 8192 cap. Full-block
                            // serves stay at 8192 (≈8 MB — the WAN-burst-stall limit). Env-tunable.
                            // 2026-09-13 (bps100 stall): full-block replies are capped by WHAT THE
                            // TIMEOUT CAN CARRY, not by what fits in RAM. MEASURED: 8,193 blocks =
                            // 29.8 MB raw MessagePack; flux-p2p's request-response timeout is 8 s
                            // and bounds the send as well as the wait, and it fires per request
                            // while N of them share one yamux connection — so the follower asking
                            // for 8,192 every 5 s got every reply truncated ("unexpected end of
                            // file") for 45 minutes. 1,024 blocks = 3.5 MB raw / ~0.7 MB zstd —
                            // 0.6 s on the WireGuard link with headroom for four in flight.
                            // The client grows its ask on success; this is the ceiling it meets.
                            let serve_cap: u64 = if req.headers_only {
                                std::env::var("SIGIL_SERVE_HEADERS_CAP").ok()
                                    .and_then(|v| v.parse::<u64>().ok())
                                    .map(|n| n.clamp(8192, 262_144)).unwrap_or(32_768)
                            } else {
                                std::env::var("SIGIL_SERVE_FULL_CAP").ok()
                                    .and_then(|v| v.parse::<u64>().ok())
                                    .map(|n| n.clamp(256, 8192)).unwrap_or(1024)
                            };
                            let hi = req.to.min(top).min(lo.saturating_add(serve_cap));

                            // WE DO NOT HAVE IT — say so at once instead of doing the work to
                            // answer "nothing". When `req.from` is above our tip the clamp above
                            // leaves the range INVERTED (lo > hi) and the reader below dutifully
                            // produces an empty body. Live on 2026-09-11 that was
                            // `served 0 HEADERS [6010000..=7503]`, several times a second, from a
                            // node 6M blocks behind being asked for blocks near the tip.
                            //
                            // Each of those costs a request-response slot on both sides, and the
                            // same node's OWN catch-up requests were timing out behind exactly
                            // this traffic — the stall was partly self-inflicted, inbound. The
                            // requester-side fix (ask only peers whose advertised height covers
                            // the range) is the real cure; this is the other half, so that a peer
                            // running older code cannot do it to us either.
                            if lo > top {
                                static ABOVE_TIP: std::sync::atomic::AtomicU64 =
                                    std::sync::atomic::AtomicU64::new(0);
                                let n = ABOVE_TIP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if n % 256 == 0 {
                                    eprintln!(
                                        "↩ rr-backfill: REFUSED [{}..={}] from {} — starts above our tip {} (we do not have it; {} such requests so far)",
                                        req.from, req.to, peer, top, n + 1
                                    );
                                }
                                // 2026-10-09 (r1 17-h soak): refusing by SILENCE left the
                                // asker waiting out libp2p's 8 s timeout and then reading an
                                // empty stream — r4 logged 1,409 "decode (0 B)" + Timeout
                                // failures in 17 h, all for a few blocks just above the
                                // answering node's tip (a braid race, not missing data). The
                                // unanswered ResponseChannel also stayed in flux-p2p's
                                // `inbound_channels` forever. BUSY is the right word: "not
                                // yet, ask again, same size" — every client path (and g2
                                // peers since 09-13) already handles it with no penalty.
                                mgr.respond(request_id, crate::serve_read::busy_reply());
                                continue;
                            }
                            let wbase = chain.window_base();
                            // v0.33.6: a range entirely BELOW the live window is FINALIZED — its
                            // bytes never change, so cache + replay them. The tip/window chunk is
                            // excluded (it still mutates).
                            // codec>=3 ('P' header / 'F' trailer) are TIP-dependent — never
                            // cache them as immutable (a stale 'P' would serve a stale anchor).
                            // codec=2 ('S') of a finalized range IS immutable (skeletons of
                            // finalized blocks never change) → cacheable like 'H'/'Z'.
                            let immutable = hi >= lo && hi < wbase && sigil_header::is_header_page_codec(req.codec);
                            // The zstd flag lives in the key: a compressed body replayed to a peer
                            // that asked for raw would be undecodable to it (and vice versa).
                            let ckey = (lo, hi, req.headers_only, req.codec as u32 | if req.zstd { 0x100 } else { 0 } | if req.raw { 0x200 } else { 0 });

                            // ── Drain off-thread serves that finished since the last request,
                            // so their bytes populate the caches checked immediately below.
                            // Non-blocking; an empty channel costs one atomic load. Deliberately
                            // here rather than as a select! arm — this loop drives block
                            // production and is not somewhere to add wakeup sources lightly,
                            // and requests arrive constantly so the fill is never far behind.
                            while let Ok((k, imm, hot, blob)) = serve_done_rx.try_recv() {
                                let sz = blob.len();
                                if imm {
                                    if let Some(prev) = serve_cache.insert(k, blob) {
                                        serve_cache_bytes = serve_cache_bytes.saturating_sub(prev.len());
                                    }
                                    serve_cache_order.push_back(k);
                                    serve_cache_bytes = serve_cache_bytes.saturating_add(sz);
                                    while serve_cache_bytes > serve_cache_budget {
                                        match serve_cache_order.pop_front() {
                                            Some(kk) => {
                                                if let Some(v) = serve_cache.remove(&kk) {
                                                    serve_cache_bytes = serve_cache_bytes.saturating_sub(v.len());
                                                }
                                            }
                                            None => break,
                                        }
                                    }
                                } else if hot {
                                    if let Some((prev, _)) = hot_cache.insert(k, (blob, std::time::Instant::now())) {
                                        hot_cache_bytes = hot_cache_bytes.saturating_sub(prev.len());
                                    }
                                    hot_cache_order.push_back(k);
                                    hot_cache_bytes = hot_cache_bytes.saturating_add(sz);
                                    while hot_cache_bytes > hot_cache_budget {
                                        match hot_cache_order.pop_front() {
                                            Some(kk) => {
                                                if let Some((v, _)) = hot_cache.remove(&kk) {
                                                    hot_cache_bytes = hot_cache_bytes.saturating_sub(v.len());
                                                }
                                            }
                                            None => break,
                                        }
                                    }
                                }
                            }

                            // ── CACHE HIT: pure memcpy, bypasses the throttle entirely ──
                            if immutable {
                                if let Some(blob) = serve_cache.get(&ckey) {
                                    cache_hits += 1;
                                    mgr.respond(request_id, blob.as_ref().clone());
                                    if last_cache_log.elapsed() >= std::time::Duration::from_secs(5) {
                                        let tot = (cache_hits + cache_miss).max(1);
                                        eprintln!("⚡ serve-cache: {} hits / {} miss ({:.0}% hit) · {} chunks RAM",
                                            cache_hits, cache_miss, cache_hits as f64 * 100.0 / tot as f64, serve_cache.len());
                                        last_cache_log = std::time::Instant::now();
                                    }
                                    continue;
                                }
                            }
                            // ── HOT CACHE HIT: same idea, short-TTL, covers near-tip ranges
                            // the long-lived cache above deliberately excludes. codec>=3 ('P'
                            // snapshot header / 'F' fold trailer) stays excluded — those encode
                            // the CURRENT anchor/tip, not just [lo,hi], so a stale copy would
                            // lie about the anchor. Everything else in [lo,hi] is already
                            // durably committed on this node (hi is clamped to chain.height()-1
                            // above) so a short-lived exact-range replay is always correct, not
                            // just fast.
                            let hot_eligible = !immutable && hi >= lo && sigil_header::is_header_page_codec(req.codec);
                            if hot_eligible {
                                if let Some((blob, at)) = hot_cache.get(&ckey) {
                                    if at.elapsed() < hot_cache_ttl {
                                        hot_hits += 1;
                                        mgr.respond(request_id, blob.as_ref().clone());
                                        continue;
                                    }
                                }
                                hot_miss += 1;
                            }

                            // Throttle costly full-block MISSES so catch-up backfill can't starve
                            // production; the requester re-asks on its own cadence. (Hits already
                            // returned above — they're free.)
                            if !req.headers_only {
                                // serve throttle removed: client request-ahead window bounds
                                // concurrent serves; finalized ranges are cache-served (memcpy).
                                last_full_serve = std::time::Instant::now();
                            }
                            if immutable { cache_miss += 1; }

                            // 2026-08-22 (root cause of the multi-hour production stall, found
                            // live): a headers-only serve was assumed cheap enough to never need
                            // throttling — true for a genuinely cached range, but this point in
                            // the code is reached ONLY on a cache MISS from both caches above, and
                            // a miss here means a real disk read (`get_range_by_height`) plus
                            // serialize plus zstd compress of up to `serve_cap` headers (~32k),
                            // running INLINE in the same synchronous loop that drives block
                            // production. Proven live: a single peer retrying an uncacheable
                            // near-tip range ~2×/s alone stalled the 5s heartbeat out to 43-69s.
                            // The hot cache above cuts most of that traffic, but under sustained
                            // pressure from one or more aggressive/retrying peers, misses still
                            // pile up faster than they can safely be serviced inline. Cap the
                            // worst case directly, the same way the (now-vestigial) full-block
                            // throttle above was originally meant to: at most one expensive
                            // compute per `throttle` interval, GLOBALLY, across every peer and
                            // every codec. A request that arrives inside the window is dropped,
                            // not queued or blocked — safe, because every caller here already
                            // retries on its own cadence (documented at the top of this arm), so
                            // dropping is a bounded delay, never data loss. This is a hard ceiling
                            // on how much wall-clock time backfill-serving can ever take from
                            // block production, independent of how many peers are asking or how
                            // often they retry.
                            let expensive_throttle = std::time::Duration::from_millis(
                                std::env::var("SIGIL_SERVE_EXPENSIVE_THROTTLE_MS").ok()
                                    .and_then(|v| v.parse::<u64>().ok()).unwrap_or(120),
                            );
                            // 2026-08-23 — ROOT CAUSE OF "NODES DON'T SYNC ANY MORE", found
                            // live on the production producer: the throttle above was GLOBAL
                            // (one slot per interval shared by every peer). Measured on
                            // Epsilon: ONE peer retrying the same uncacheable near-tip range
                            // accounted for 102 of 116 requests in 3 minutes and consumed the
                            // budget, so a genuinely-syncing archive node got ~1 served range
                            // per minute and its remaining requests were DROPPED (159
                            // expensive-throttled in one window) — reported by the client as
                            // "STALLED, rate 0 blk/s, fetched 0" against a 1.77M-block gap.
                            // The mitigation was punishing the innocent: a runaway peer and a
                            // healthy syncing node competed for the same single slot, and the
                            // runaway (asking ~2x/s) won essentially every time.
                            //
                            // Fix: throttle PER PEER. A peer that hammers now throttles only
                            // ITSELF, at exactly the same rate as before, while every other
                            // peer keeps its own independent budget. The protection this
                            // throttle exists for is preserved — the guarded work is still
                            // bounded per peer per interval — but it is no longer a
                            // single point of contention that one bad actor can monopolize.
                            // A global backstop remains below so N peers can't sum to an
                            // unbounded inline cost.
                            // ── OFF-THREAD FULL-BLOCK SERVE (2026-08-31) ────────────────
                            //
                            // The deep-history full-block request — exactly what a
                            // producer-mode sigil-top sends while catching up — was the
                            // last serve class still running INLINE (decompress +
                            // MessagePack-decode of every body on the produce loop), which
                            // is why the expensive throttle had to drop most of them and a
                            // syncing client saw "decode BackfillResp failed: unexpected
                            // end of file" six retries per range. Serve it the same way the
                            // header path has been served off-thread since 2026-08-26: a
                            // spawn_blocking reader with its OWN file handle
                            // (serve_read::read_blocks_range — never chain_log's append
                            // handle), the RAM-window tail cloned here while we hold
                            // `chain`, byte-identical BackfillResp encoding, respond-first,
                            // then cache-fill through the same done channel. These serves
                            // BYPASS the per-peer expensive throttle — the produce loop no
                            // longer pays for them — and are bounded by the in-flight cap
                            // declared with `serve_full_inflight` instead; at the cap the
                            // request is dropped exactly as the throttle would (the client
                            // already retries on its own cadence).
                            if !req.headers_only && req.codec < 3 && lo < wbase {
                                use std::sync::atomic::Ordering;
                                if serve_full_inflight.load(Ordering::Relaxed) >= serve_full_inflight_cap {
                                    expensive_throttled += 1;
                                    mgr.respond(request_id, crate::serve_read::busy_reply()); // BUSY — see the throttle note below
                                    continue;
                                }
                                // Fair share: this peer may hold only its own slot, so it cannot
                                // sit on the whole global budget and starve everyone else out.
                                let full_peer_key = peer.to_string();
                                {
                                    let mut m = match serve_full_by_peer.lock() {
                                        Ok(m) => m,
                                        Err(e) => e.into_inner(),
                                    };
                                    let slot = m.entry(full_peer_key.clone()).or_insert(0);
                                    if *slot >= serve_full_per_peer_cap {
                                        drop(m);
                                        expensive_throttled += 1;
                                        mgr.respond(request_id, crate::serve_read::busy_reply()); // BUSY
                                        continue;
                                    }
                                    *slot += 1;
                                }
                                serve_full_inflight.fetch_add(1, Ordering::Relaxed);
                                let window_blocks: Vec<crate::block::Block> =
                                    (lo.max(wbase)..=hi).filter_map(|h| chain.get(h).cloned()).collect();
                                let disk_hi = hi.min(wbase.saturating_sub(1));
                                let dir = snap_dir.clone();
                                let mgr2 = std::sync::Arc::clone(&mgr);
                                let done = serve_done_tx.clone();
                                let inflight = std::sync::Arc::clone(&serve_full_inflight);
                                let by_peer = std::sync::Arc::clone(&serve_full_by_peer);
                                let release_key = full_peer_key;
                                let peer2 = peer;
                                let want_zstd = req.zstd;
                                let want_raw_records = req.raw;
                                // 10.7.3: the client's byte budget (raw replies only; see serve_read::clamp_budget).
                                let budget = req.max_bytes.filter(|_| req.raw).map(crate::serve_read::clamp_budget);
                                tokio::task::spawn_blocking(move || {
                                    // 2026-10-23 (option 1): stored records, copied — no decode, no re-encode — when
                                    // the client asked for them; the in-RAM window tail is encoded as chain.log would.
                                    let (n, blob, cut) = if want_raw_records {
                                        let (mut recs, mut cut) = crate::serve_read::read_records_range_budget(&dir, lo, disk_hi, budget);
                                        if !cut {
                                            let mut used: u64 = recs.iter().map(|r| 4 + r.len() as u64).sum();
                                            for rec in window_blocks.iter().filter_map(|b| crate::chain_log::encode_record(b).ok()) {
                                                if !crate::serve_read::push_within_budget(&mut recs, &mut used, budget, rec) {
                                                    cut = true;
                                                    break;
                                                }
                                            }
                                        }
                                        (recs.len(), std::sync::Arc::new(crate::serve_read::encode_raw_records_resp_cut(&recs, cut)), cut)
                                    } else {
                                        let mut blocks = crate::serve_read::read_blocks_range(&dir, lo, disk_hi);
                                        blocks.extend(window_blocks);
                                        let n = blocks.len();
                                        let resp = BackfillResp { blocks };
                                        (n, std::sync::Arc::new(crate::serve_read::encode_backfill_resp_opts(&resp, want_zstd)), false)
                                    };
                                    // Respond FIRST — the peer must not wait on our caching.
                                    mgr2.respond(request_id, blob.as_ref().clone());
                                    eprintln!("↩ rr-backfill(off-thread): served {} BLOCKS [{}..={}] to {} ({} B{})",
                                        n, lo, hi, peer2, blob.len(), if cut { ", byte budget reached" } else { "" });
                                    let _ = done.try_send((ckey, immutable, hot_eligible, blob));
                                    inflight.fetch_sub(1, Ordering::Relaxed);
                                    // Release the peer's slot. Removing the entry at zero keeps the
                                    // map bounded by CONCURRENT servers, not by lifetime peer churn.
                                    let mut m = match by_peer.lock() { Ok(m) => m, Err(e) => e.into_inner() };
                                    if let Some(slot) = m.get_mut(&release_key) {
                                        *slot = slot.saturating_sub(1);
                                        if *slot == 0 { m.remove(&release_key); }
                                    }
                                });
                                continue;
                            }

                            // 2026-09-13 — two corrections to the throttle, both MEASURED on the
                            // build-14 producer with RUST_LOG=warn finally on:
                            //
                            // (1) A dropped request was never ANSWERED. libp2p then held the
                            //     inbound stream until its own 8 s timer ("Timeout while receiving
                            //     request or sending response" — 363 of them from happysrv in
                            //     20 min) and the requester read 0 bytes eight seconds later.
                            //     Eight seconds of a held stream, a held gap-fill permit and a
                            //     held client slot, to say "not now". Say it at once instead: an
                            //     EMPTY body. Every client already treats an empty response as a
                            //     failed request and retries on its own cadence; the difference
                            //     is that the retry can happen 20 ms later instead of 8 s later.
                            //
                            // (2) A follower filling a gossip gap asks for FOUR blocks that are
                            //     in this node's RAM window — microseconds of work — and was
                            //     throttled like a 32k-header disk read (97 of the last 114
                            //     served full-block ranges were exactly 4 blocks). The throttle
                            //     is for disk + big encodes; a small in-RAM range bypasses it.
                            let cheap_in_ram = lo >= wbase && hi >= lo && hi - lo < 64 && req.codec < 2;
                            let peer_key = peer.to_string();
                            if !cheap_in_ram && last_expensive_by_peer
                                .get(&peer_key)
                                .is_some_and(|t| t.elapsed() < expensive_throttle)
                            {
                                expensive_throttled += 1;
                                mgr.respond(request_id, crate::serve_read::busy_reply()); // BUSY
                                continue;
                            }
                            // Global backstop: far looser than the per-peer interval, so many
                            // honest peers are all served promptly, but the total inline cost
                            // per unit time still has a hard ceiling.
                            let global_floor = expensive_throttle / 8;
                            if !cheap_in_ram && last_expensive_serve.elapsed() < global_floor {
                                expensive_throttled += 1;
                                mgr.respond(request_id, crate::serve_read::busy_reply()); // BUSY
                                continue;
                            }
                            if !cheap_in_ram {
                                let now_inst = std::time::Instant::now();
                                last_expensive_serve = now_inst;
                                last_expensive_by_peer.insert(peer_key, now_inst);
                            }
                            // Keep the per-peer map bounded regardless of peer churn.
                            if last_expensive_by_peer.len() > 512 {
                                last_expensive_by_peer
                                    .retain(|_, t| t.elapsed() < std::time::Duration::from_secs(300));
                            }

                            // ── OFF-THREAD SERVE (2026-08-26, rocky-lead) — THE actual fix ──
                            //
                            // Measured on the REAL chain log (serve_read's
                            // `bench_header_only_vs_full_block_on_the_real_log`): decoding one
                            // 8,193-record serve range costs SECONDS, and header-only decoding
                            // is only ~1.18× cheaper than full-block decoding — serde_json still
                            // tokenises every byte of every record even when it throws the
                            // fields away. So making the decode cheaper was never going to be
                            // enough on its own. The work has to leave the loop that produces
                            // blocks, which is what this does.
                            //
                            // Offloaded exactly when the request needs a DISK read
                            // (`lo < wbase`) and is headers-only with a range-local codec —
                            // those are the requests whose every input is owned and `Send`: a
                            // directory path, the range, and the in-RAM window headers (copied
                            // here, cheaply, while we still hold `chain`).
                            //
                            // Deliberately NOT offloaded:
                            //   · codec 3 ('P') / 4 ('F') — they encode the CURRENT anchor/tip,
                            //     not just [lo,hi], so they must read live chain state;
                            //   · full-block serves — they need `chain_log`, which owns an
                            //     append handle and is not shareable;
                            //   · anything already served from cache above (free, stays inline).
                            //
                            // Spawn rate is bounded by the per-peer expensive throttle right
                            // above, so this cannot become a task storm.
                            if req.headers_only && sigil_header::is_header_page_codec(req.codec) && lo < wbase {
                                let window_headers: Vec<sigil_header::SigilBlockHeaderV0> =
                                    (lo.max(wbase)..=hi)
                                        .filter_map(|h| chain.get(h).map(|b| b.header.clone()))
                                        .collect();
                                let disk_hi = hi.min(wbase.saturating_sub(1));
                                let dir = snap_dir.clone();
                                let mgr2 = std::sync::Arc::clone(&mgr);
                                let done = serve_done_tx.clone();
                                let codec = req.codec;
                                let peer2 = peer;
                                tokio::task::spawn_blocking(move || {
                                    let mut hs = crate::serve_read::read_headers_range(&dir, lo, disk_hi);
                                    hs.extend(window_headers);
                                    let blob = std::sync::Arc::new(
                                        crate::serve_read::encode_headers(&hs, codec),
                                    );
                                    // Respond FIRST — the peer must not wait on our caching.
                                    mgr2.respond(request_id, blob.as_ref().clone());
                                    eprintln!("↩ rr-backfill(off-thread): served {} HEADERS [{}..={}] to {} ({} B, codec {})",
                                        hs.len(), lo, hi, peer2, blob.len(), codec);
                                    // Hand the bytes back for caching. try_send, never send: a
                                    // full channel drops a cache FILL, never a response.
                                    let _ = done.try_send((ckey, immutable, hot_eligible, blob));
                                });
                                continue;
                            }

                            // Gather the range: disk portion via ONE sequential read,
                            // recent portion from the in-RAM window.
                            //
                            // 2026-08-26 (serve-path LIVENESS fix — rocky-lead): a
                            // headers_only request now takes a HEADER-ONLY disk read and
                            // never materialises a block body. Every headers_only codec
                            // (0/1 'H'/'Z', 2 'S' skeletons, 4 'F' trailer) consumes only
                            // `b.header`, yet this call site used to decode whole blocks —
                            // bodies, transactions, state mutations — and drop them. A
                            // header is ~70 B, so serving 8,193 of them (≈573 KB) was
                            // JSON-decoding megabytes of bodies to produce it, INLINE on
                            // the loop that also produces blocks.
                            //
                            // That is not a throughput nicety. On 2026-08-26 it stalled the
                            // producer outright: three independent perf profiles of the live
                            // node (three agents, three sample windows) all converged on
                            // get_range_by_height + serde_json parse_number/parse_integer +
                            // malloc/_int_free. The 27 ms produce tick never got the loop
                            // back, publish_tip() never ran, /v1/mining/challenge answered
                            // 503, and five live miners at ~54 MH/s earned nothing while the
                            // chain sat frozen. See serve_read.rs's module doc.
                            //
                            // Full-block serves (headers_only == false) are UNCHANGED and
                            // still go through get_range_by_height — including its
                            // 2026-08-21 fix (NOT the raw offsets-indexed get_range, which
                            // silently returns zero blocks once a node's offsets array has
                            // drifted from real height; confirmed live answering a real
                            // peer with 0 headers for a range the node had on disk).
                            let mut blocks: Vec<crate::block::Block> = Vec::new();
                            let mut headers: Vec<sigil_header::SigilBlockHeaderV0> = Vec::new();
                            // 10.7.3: a full-block request with a byte budget is answered as stored records,
                            // encoded straight from the RAM window and stopped at the budget — never a clone of
                            // every requested block first (1,024 heavy blocks ≈ 943 MB, on the produce loop).
                            let inline_budget = if req.headers_only { None } else {
                                req.max_bytes.filter(|_| req.raw).map(crate::serve_read::clamp_budget)
                            };
                            let mut inline_recs: Option<(Vec<Vec<u8>>, bool)> = None;
                            if let Some(budget) = inline_budget {
                                let (mut recs, mut cut) = if lo < wbase {
                                    crate::serve_read::read_records_range_budget(&snap_dir, lo, hi.min(wbase.saturating_sub(1)), Some(budget))
                                } else {
                                    (Vec::new(), false)
                                };
                                let mut used: u64 = recs.iter().map(|r| 4 + r.len() as u64).sum();
                                if !cut {
                                    for h in lo.max(wbase)..=hi {
                                        let Some(rec) = chain.get(h).and_then(|b| crate::chain_log::encode_record(b).ok()) else { continue };
                                        if !crate::serve_read::push_within_budget(&mut recs, &mut used, Some(budget), rec) {
                                            cut = true;
                                            break;
                                        }
                                    }
                                }
                                inline_recs = Some((recs, cut));
                            } else if req.headers_only {
                                if lo < wbase {
                                    let disk_hi = hi.min(wbase.saturating_sub(1));
                                    headers.extend(crate::serve_read::read_headers_range(&snap_dir, lo, disk_hi));
                                }
                                for h in lo.max(wbase)..=hi {
                                    if let Some(b) = chain.get(h) { headers.push(b.header.clone()); }
                                }
                            } else {
                                if lo < wbase {
                                    let disk_hi = hi.min(wbase.saturating_sub(1));
                                    blocks.extend(chain_log.get_range_by_height(lo, disk_hi));
                                }
                                for h in lo.max(wbase)..=hi {
                                    if let Some(b) = chain.get(h) { blocks.push(b.clone()); }
                                }
                            }
                            let out: Vec<u8> = if req.headers_only {
                                if req.codec == 3 {
                                    // 'P' SnapshotHeader (codec=2 snapshot DISCOVERY). Tip-dependent:
                                    // base = genesis (0), anchor = our last finalized height, count =
                                    // the whole prefix. The client pages 'S' over [base..anchor].
                                    let top = chain.height().saturating_sub(1);
                                    let anchor_hash =
                                        chain.get(top).map(|b| b.header.hash()).unwrap_or([0u8; 32]);
                                    let hdr = SnapshotHeader {
                                        magic: SNAPSHOT_MAGIC,
                                        version: SNAPSHOT_VERSION,
                                        base_height: 0,
                                        anchor_height: top,
                                        anchor_hash,
                                        count: top.saturating_add(1),
                                    };
                                    let mut o = vec![b'P'];
                                    o.extend(bincode::serialize(&hdr).unwrap_or_default());
                                    eprintln!("↩ rr-backfill: served snapshot 'P' (base=0 anchor={} count={}) to {} ({} B)",
                                        top, top.saturating_add(1), peer, o.len());
                                    o
                                } else if req.codec == 2 {
                                    // 'S' skeleton page for [lo..=hi] — A's frozen 72 B/record wire
                                    // (height + block_hash + parent_hash; NO state roots, NO proofs).
                                    // ONE encoder, shared with the off-thread serve path
                                    // below — see serve_read::encode_headers.
                                    let o = crate::serve_read::encode_headers(&headers, 2);
                                    eprintln!("↩ rr-backfill: served {} SKELETONS 'S' [{}..={}] to {} ({} B)",
                                        headers.len(), lo, hi, peer, o.len());
                                    o
                                } else if req.codec == 4 {
                                    // M1 fold-trailer: archive_root = BLAKE3 over bincode of each SkeletonRecord in order
                                    // (matches the client SnapshotVerifier::push). anchor_sig/fold_blob empty = the
                                    // structural pull the client finalize accepts on root-match; M2 adds SQIsign+flux_fold.
                                    // 2026-08-26 (rocky-lead) — this arm was the single most
                                    // dangerous thing in the serve path. `archive_root` is a
                                    // BLAKE3 over EVERY SkeletonRecord in the chain, and it was
                                    // computed by reading and JSON-decoding every block from
                                    // height 0 to window_base — ~2.18 M FULL blocks, bodies and
                                    // all, collected into one `Vec<Block>` in RAM — inline on
                                    // the produce loop, with no cache, on EVERY request. One
                                    // peer sending codec=4 could stall block production for
                                    // minutes and add gigabytes of RSS. Three changes, none of
                                    // which alter the computed root:
                                    //   1. header-only read — the root only ever consumed
                                    //      headers, so no body is decoded any more;
                                    //   2. streamed in chunks — bounded RAM instead of holding
                                    //      the whole chain at once;
                                    //   3. memoised on the anchor height — repeated requests at
                                    //      the same tip are a compare, not a rescan.
                                    // ⚠️ HONEST LIMIT: this is still O(chain) on the first
                                    // request at each new anchor, and the anchor advances every
                                    // block. It is a large constant-factor improvement, NOT a
                                    // fix. A rolling/incremental archive root is an open lane.
                                    const FOLD_CHUNK: u64 = 8192;
                                    let ga = chain.height().saturating_sub(1);
                                    let archive_root = match fold_root_memo {
                                        Some((h, r)) if h == ga => r,
                                        _ => {
                                            let gw = chain.window_base();
                                            let mut hh = blake3::Hasher::new();
                                            let mut at = 0u64;
                                            while at < gw {
                                                let end = at.saturating_add(FOLD_CHUNK - 1).min(gw.saturating_sub(1));
                                                for hd in crate::serve_read::read_headers_range(&snap_dir, at, end) {
                                                    SkeletonRecord::from_header(&hd).hash_into(&mut hh);
                                                }
                                                at = end.saturating_add(1);
                                            }
                                            for h2 in gw..=ga {
                                                if let Some(b2) = chain.get(h2) {
                                                    SkeletonRecord::from_header(&b2.header).hash_into(&mut hh);
                                                }
                                            }
                                            let r = *hh.finalize().as_bytes();
                                            fold_root_memo = Some((ga, r));
                                            r
                                        }
                                    };
                                    let trailer = sigil_header::SnapshotTrailer { archive_root, anchor_sig: Vec::new(), fold_blob: Vec::new() };
                                    let mut o = vec![b'F'];
                                    o.extend(bincode::serialize(&trailer).unwrap_or_default());
                                    eprintln!("served 'F' trailer M1 (root) [{}..={}] to {} ({} B)", lo, hi, peer, o.len());
                                    o
                                } else {
                                    // codec 0/1: monitor path — bincode Vec<header>, ~20× smaller,
                                    // no JSON. `headers` came straight off the header-only read
                                    // above — no block body was ever decoded to build it. ONE
                                    // encoder, shared with the off-thread serve path below.
                                    let out = crate::serve_read::encode_headers(&headers, req.codec);
                                    eprintln!("↩ rr-backfill: served {} HEADERS [{}..={}] to {} ({} B, codec {})",
                                        headers.len(), lo, hi, peer, out.len(),
                                        if out.first() == Some(&b'Z') { "zstd" } else { "raw" });
                                    out
                                }
                            } else if let Some((recs, cut)) = inline_recs {
                                let out = crate::serve_read::encode_raw_records_resp_cut(&recs, cut);
                                eprintln!("↩ rr-backfill: served {} blocks [{}..={}] to {} ({} B, stored records{})",
                                    recs.len(), lo, hi, peer, out.len(), if cut { ", byte budget reached" } else { "" });
                                out
                            } else {
                                let resp = BackfillResp {
                                    blocks,
                                };
                                let out = crate::serve_read::encode_backfill_resp_opts(&resp, req.zstd);
                                eprintln!("↩ rr-backfill: served {} blocks [{}..={}] to {} ({} B{})",
                                    resp.blocks.len(), lo, hi, peer, out.len(), if req.zstd { ", zstd" } else { "" });
                                out
                            };
                            // ── CACHE FILL (finalized ranges only), FIFO-capped ──
                            if immutable && !out.is_empty() {
                                // Evict by BYTES, not by entry count — the entries are
                                // 0.3-3.3 MB each, so a count cap bounds nothing.
                                let sz = out.len();
                                if let Some(prev) = serve_cache.insert(ckey, std::sync::Arc::new(out.clone())) {
                                    serve_cache_bytes = serve_cache_bytes.saturating_sub(prev.len());
                                }
                                serve_cache_order.push_back(ckey);
                                serve_cache_bytes = serve_cache_bytes.saturating_add(sz);
                                while serve_cache_bytes > serve_cache_budget {
                                    match serve_cache_order.pop_front() {
                                        Some(k) => {
                                            if let Some(v) = serve_cache.remove(&k) {
                                                serve_cache_bytes = serve_cache_bytes.saturating_sub(v.len());
                                            }
                                        }
                                        None => break, // nothing left to evict
                                    }
                                }
                            }
                            // ── HOT CACHE FILL (near-tip ranges), short-TTL + FIFO-capped ──
                            if hot_eligible && !out.is_empty() {
                                let sz = out.len();
                                if let Some((prev, _)) = hot_cache.insert(ckey, (std::sync::Arc::new(out.clone()), std::time::Instant::now())) {
                                    hot_cache_bytes = hot_cache_bytes.saturating_sub(prev.len());
                                }
                                hot_cache_order.push_back(ckey);
                                hot_cache_bytes = hot_cache_bytes.saturating_add(sz);
                                while hot_cache_bytes > hot_cache_budget {
                                    match hot_cache_order.pop_front() {
                                        Some(k) => {
                                            if let Some((v, _)) = hot_cache.remove(&k) {
                                                hot_cache_bytes = hot_cache_bytes.saturating_sub(v.len());
                                            }
                                        }
                                        None => break,
                                    }
                                }
                                if last_hot_cache_log.elapsed() >= std::time::Duration::from_secs(5) {
                                    let hot_tot = (hot_hits + hot_miss).max(1);
                                    if mint_profile && last_phase_log.elapsed() >= std::time::Duration::from_secs(10) {
                                        let secs = last_phase_log.elapsed().as_secs_f64().max(0.001);
                                        let t = ph_ticks.max(1);
                                        let serve_us_now = ph_serve_us.load(std::sync::atomic::Ordering::Relaxed);
                                        eprintln!("⏱ mint-tick self-profile (per tick avg over {} ticks / {:.0}s): frontier {:.1}ms · settle-drain {:.1}ms · inline-serve {:.1}ms — serve is {:.0}% of this loop's measured time",
                                            ph_ticks, secs,
                                            ph_frontier_us as f64 / t as f64 / 1000.0,
                                            ph_drain_us as f64 / t as f64 / 1000.0,
                                            serve_us_now as f64 / t as f64 / 1000.0,
                                            serve_us_now as f64 * 100.0 / (ph_frontier_us + ph_drain_us + serve_us_now).max(1) as f64);
                                        eprintln!("⏱ frontier fast path: {} · reused {} · rebuilt {} · verified {} · mismatches {}",
                                            if ff_enabled { "ON" } else { "OFF" }, ff_hits, ff_rebuilds, ff_verified, ff_mismatch);
                                        ph_frontier_us = 0; ph_drain_us = 0; ph_ticks = 0;
                                        ph_serve_us.store(0, std::sync::atomic::Ordering::Relaxed);
                                        last_phase_log = std::time::Instant::now();
                                    }
                                    eprintln!("⚡ hot-cache: {} hits / {} miss ({:.0}% hit) · {} chunks RAM · ttl={}ms · {} expensive-throttled",
                                        hot_hits, hot_miss, hot_hits as f64 * 100.0 / hot_tot as f64, hot_cache.len(), hot_cache_ttl.as_millis(), expensive_throttled);
                                    last_hot_cache_log = std::time::Instant::now();
                                }
                            }
                            mgr.respond(request_id, out);
                        }
                        flux_p2p::SwarmAppEvent::GossipsubMessage {
                            topic, from, data, ..
                        } => {
                            if topic == sigil_net::TOPIC_BLOCKS {
                                // Receiver: COUNT every block that arrives (the
                                // cross-host throughput number), then apply in
                                // order. Gossipsub is unordered + at-most-once
                                // in P0, so a height GAP under load is expected
                                // — count + skip those (don't apply, don't
                                // halt). We ONLY halt on a TRUE root-divergence
                                // at the CORRECT height.
                                if diverged { continue; }
                                // TOPIC_BLOCKS now carries ONLY live blocks; backfill
                                // moved to the point-to-point request-response channel
                                // (see the InboundRequest arm + the gap-request task).
                                // Anything that isn't a block is ignored here.
                                // WIRE v1 (2026-08-27): blocks are gossiped in the same
                                // versioned record encoding the chain log uses — msgpack+zstd,
                                // measured 5.13x smaller than the JSON this used to carry, on
                                // what is by far the highest-volume topic on the network.
                                //
                                // `decode_record` accepts BOTH the new form and legacy JSON, so
                                // this stays readable from any peer that has not updated yet.
                                // The tolerance is the whole compatibility story: publish new,
                                // accept old.
                                let block: crate::block::Block = match chain_log::decode_record(&data) {
                                    Some(b) => b,
                                    None => continue,
                                };
                                received += 1;
                                if let Some(br) = braid.as_mut() {
                                    // SIGIL_DAG=1 REAL path (design §3.2): precheck →
                                    // braid.insert → park+backfill on missing parents →
                                    // drain the finalized order and state-apply exactly
                                    // the spine blocks that extend the local tip through
                                    // the UNMODIFIED ChainTip::apply chokepoint.
                                    tx_total += block.header.tx_count as u64;
                                    // 2026-08-20: verify_at_height — real Ed25519Hot
                                    // signature check once activated, no-op otherwise.
                                    // Early/cheap reject only (ChainTip::apply below
                                    // remains the authoritative chokepoint either way) —
                                    // just avoids wasting braid/DAG bookkeeping on a
                                    // block that would be rejected downstream anyway.
                                    if let Err(e) = block.header.verify_at_height(block.header.height) {
                                        eprintln!("⚠ braid: precheck reject from {}: {}", from, e);
                                        continue;
                                    }
                                    let bhash = block.hash();
                                    let bheight = block.header.height;
                                    chain_log::remember_raw(bhash, data.clone()); // arrived encoded — settle reuses it
                                    let block_producer = block.header.producer;
                                    if bheight > net_tip { net_tip = bheight; }
                                    // QTFT Path C (SIGIL-level v1): note which peer relayed which
                                    // producer's strand, so a later gap for THAT producer can
                                    // prefer a peer topologically close to it (has actually been
                                    // carrying that strand) over an arbitrary connected peer.
                                    peer_affinity.record(from.clone(), block_producer, bheight);
                                    // 2026-10-22 (sync speed): a block far above our tip (deep catch-up) cannot join
                                    // the braid until the range catch-up reaches it — its parents are thousands of
                                    // blocks above us. Parking it and walking its parents back by hash, 64 at a time,
                                    // filled the park pool (4,096) within seconds of a sync, after which every parked
                                    // arrival paid a full eviction scan: measured 31 % of a syncing node's main thread.
                                    // The windowed range catch-up brings these heights in order; `net_tip` is noted
                                    // above. A node at the tip never meets this (its gossip is one block ahead).
                                    if bheight > chain.height().saturating_add(crate::dag::PENDING_MAX_AHEAD) {
                                        continue;
                                    }
                                    // QTFT-2: verify BEFORE insert — the window this block's
                                    // topology_commitment covers is `[height-32, height-1]`,
                                    // strictly ancestors, so it never includes `block` itself;
                                    // checking pre-insert vs post-insert is equivalent, and
                                    // pre-insert lets a genuine mismatch still gate admission
                                    // in enforce mode (the braid has no "undo" once inserted).
                                    let topo_verdict = verify_topology_on_receipt(
                                        br,
                                        bheight,
                                        block.header.topology_commitment,
                                        live_blocks_witnessed,
                                    );
                                    live_blocks_witnessed = live_blocks_witnessed.saturating_add(1);
                                    topology_stats.record(topo_verdict);
                                    match topo_verdict {
                                        TopoVerdict::Mismatch => {
                                            eprintln!(
                                                "🧶⚠ QTFT topology MISMATCH at height {bheight} from {from} — \
                                                 producer's committed window doesn't match what we recompute \
                                                 over the same window (totals: {}/{}/{}/{}/{} match/mismatch/insufficient/nowindow/incomplete)",
                                                topology_stats.matched, topology_stats.mismatched,
                                                topology_stats.insufficient_history, topology_stats.no_window_yet,
                                                topology_stats.window_incomplete,
                                            );
                                            if topology_enforce {
                                                eprintln!("🧶🚫 QTFT: REJECTING block {bheight} from {from} (SIGIL_TOPOLOGY_ENFORCE=1)");
                                                continue;
                                            }
                                        }
                                        TopoVerdict::InsufficientHistory if !topology_stats.logged_insufficient_once => {
                                            topology_stats.logged_insufficient_once = true;
                                            eprintln!(
                                                "🧶 QTFT topology check: not yet verifying (need {} live blocks witnessed \
                                                 locally before comparing; have {live_blocks_witnessed}) — one-time notice, \
                                                 will start comparing once history fills in",
                                                TOPOLOGY_COMMITMENT_WINDOW + TOPOLOGY_VERIFY_HISTORY_MARGIN,
                                            );
                                        }
                                        TopoVerdict::WindowIncomplete if !topology_stats.logged_incomplete_once => {
                                            topology_stats.logged_incomplete_once = true;
                                            eprintln!(
                                                "🧶 QTFT topology check: window has a residency gap at height {bheight} \
                                                 (likely bulk-backfill catch-up racing eviction) — skipping comparison for \
                                                 this block rather than risking a false accusation; one-time notice",
                                            );
                                        }
                                        _ => {}
                                    }
                                    match br.insert(BlockView::from(&block.header)) {
                                        InsertOutcome::Inserted { .. } => {
                                            let topo = block.header.topology_commitment;
                                            dag_store_body_ranked(&mut dag_bodies, dag_max_bodies, bhash, block, &|h| body_use(br, h));
                                            // legacy tips deque stays fed for one release
                                            // (harmless; unused when braid is Some).
                                            peer_tips.push_back(bhash);
                                            while peer_tips.len() > 4 { peer_tips.pop_front(); }
                                            // Phase 3 (2026-09-08): a KEYED validator votes for every
                                            // block it accepts into its braid, with the block's own
                                            // order hash, so a committee larger than the producer can
                                            // form certificates. Until now only the mint path voted, so
                                            // a follower could never be a committee member. A pure
                                            // observer (no seed) gets None here and nothing changes.
                                            // 2026-10-07 (step 1): no vote while our own view of
                                            // `bheight` is incomplete — see `vote_held`.
                                            let held = vote_held(Some(&*br), bheight);
                                            if let Some(g) = grandpa.as_ref() {
                                                g.set_preferred(br);
                                                grandpa_node::apply_final(br, &mut grandpa_pending_final);
                                            }
                                            let vb = if grandpa.is_some() {
                                                None // GRANDPA votes instead (grandpa_node.rs)
                                            } else if finality.vote_depth() > 0 {
                                                spine_vote(&mut finality, br, &chain, &dag_bodies)
                                            } else {
                                                (!held).then(|| finality.on_block(bheight, bhash, topo, finality_wire::now_ms())).flatten()
                                            };
                                            if let Some(vb) = vb {
                                                if let Err(e) = mgr.publish(sigil_net::TOPIC_FINALITY_VOTES, vb) {
                                                    eprintln!("⚠ publish finality vote H={} failed: {}", bheight, e);
                                                }
                                            }
                                            apply_finality_gate(&finality, Some(&mut *br), &finality_view, &dag_bodies, tip_signer.as_ref(), &events_bus);
                                        }
                                        InsertOutcome::MissingParents(missing) => {
                                            // Park the body for the braid. Pull the ancestry gap with
                                            // the EXISTING throttled rr-backfill shape — responses land
                                            // in bf_rx.
                                            //
                                            // 2026-10-08 (roadmap step 1): this block is NOT buffered for
                                            // the linear applier any more. A gossiped block is not final:
                                            // with two producers it can be the side block that loses its
                                            // height, and the linear applier would settle it anyway the
                                            // next time any backfill reply drains `pending`. Measured on
                                            // r1: both followers settled producer 2's a9c73c0e at H=16,
                                            // the final spine took producer 1's 67c864f3, and every
                                            // range reply after that failed `parent_hash mismatch` for
                                            // 15 hours. The settled chain advances only from final
                                            // blocks: the braid's own finalized drain, or a peer's
                                            // range reply (served from ITS settled chain only).
                                            dag_store_body_ranked(&mut dag_bodies, dag_max_bodies, bhash, block, &|h| body_use(br, h));
                                            // 2026-10-07 (roadmap step 1): ALSO ask for the exact
                                            // missing parents BY HASH. The height-range ask below can
                                            // only return the server's own settled spine; the other
                                            // producer's side blocks are reachable only by hash. One gap
                                            // reported by many children is one ask (`InFlight`).
                                            // Parents we already hold parked are not worth asking for.
                                            let mut missing: Vec<BlockHash> = missing.into_iter().filter(|h| !br.is_parked(h)).collect();
                                            // 2026-10-08: everything this block waits on is itself parked
                                            // (a long branch missed during a split): ask for the ROOTS of
                                            // the parked runs instead, or nothing is ever asked again.
                                            if missing.is_empty() {
                                                missing = br.missing_parents();
                                            }
                                            let want = parents_in_flight.take_new(&missing, std::time::Instant::now());
                                            if !want.is_empty() {
                                                let connected = mgr.connected_peers();
                                                if let Some(peer) = peer_affinity.for_parent_fetch(&connected, Some(block_producer), PARENT_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                                                    spawn_parent_fetch(&mgr, peer, &want, &sync_hs, &bh_tx);
                                                }
                                            }
                                            if last_req.elapsed() >= std::time::Duration::from_millis(15) {
                                                last_req = std::time::Instant::now();
                                                // QTFT Path C: prefer a peer we've actually seen relay
                                                // THIS block's producer strand recently, over an
                                                // arbitrary connected peer — that peer is more likely to
                                                // hold the missing ancestry we're gapped on. Falls back to
                                                // "first connected" (today's behavior) when we have no
                                                // affinity signal for anyone yet.
                                                let connected = mgr.connected_peers();
                                                if let Some(peer) = peer_affinity.best_for(&connected, Some(block_producer)) {
                                                    // 2026-08-20 (happysrv OOM investigation): this used
                                                    // to request [chain.height()..=bheight+1] UNCAPPED —
                                                    // when a fresh/reconnecting node is deeply behind (a
                                                    // 334,460-block gap was observed live), that's ONE
                                                    // request for a third of a million FULL blocks
                                                    // (headers_only: false), which OOM-killed a node
                                                    // capped at 8G. Cap the range to the same chunk size
                                                    // the windowed fetch pipeline already uses
                                                    // (`FETCH_CHUNK`, defined above in this fn) — a deep
                                                    // gap now closes incrementally over many requests
                                                    // instead of one unbounded one.
                                                    // 2026-09-08 (n=2 finality committee lost after a producer
                                                    // restart): FETCH_CHUNK (8192) bounds MEMORY, not TIME. The
                                                    // request-response timeout is 8 s (flux-p2p swarm.rs), and a
                                                    // FULL-block serve of a ~2,000-block gap (disk read + serialize
                                                    // + zstd + WireGuard transfer, ~1.6 KB/block raw) does not fit
                                                    // in it. Measured live: happysrv asked for [5128373..=tip]
                                                    // 833 times, Epsilon served 2,076–2,564 blocks per answer,
                                                    // EVERY answer timed out on the requester, and because the
                                                    // request always restarts at chain.height() nothing was ever
                                                    // applied — the gap only grew (+6.6 blk/s). Certificates need
                                                    // both validators at the tip, so finality silently fell back
                                                    // to the 512-deep depth rule. Bound the request to what fits
                                                    // in one timeout: 512 full blocks ≈ 0.8 MB raw, sub-second to
                                                    // serve. The gap then closes at ≥512 blocks per round trip
                                                    // instead of never. SIGIL_BRAID_GAP_CHUNK overrides.
                                                    let gap_chunk: u64 = std::env::var("SIGIL_BRAID_GAP_CHUNK").ok()
                                                        .and_then(|v| v.trim().parse::<u64>().ok())
                                                        .map(|n| n.clamp(16, FETCH_CHUNK))
                                                        .unwrap_or(512);
                                                    let req_to = chain.height()
                                                        .saturating_add(gap_chunk)
                                                        .min(bheight.saturating_add(1));
                                                    let req = BackfillReq {
                                                        from: chain.height(),
                                                        to: req_to,
                                                        headers_only: false,
                                                        codec: 0,
                                                        handshake: Some((*sync_hs).clone()),
                                                        zstd: true,
                                                        by_hash: None,
                                                        raw: want_raw(),
                                                        max_bytes: want_max_bytes(),
                                                    };
                                                    // 2026-08-19 (deep-catchup freeze investigation): this used to fire
                                                    // unconditionally every time the 15ms request-throttle allowed a
                                                    // new request through — up to ~66/s, continuously, for the ENTIRE
                                                    // duration of a deep catch-up (which can be minutes). strace on a
                                                    // frozen node showed 74% of all syscall time in futex (lock
                                                     // contention) and 5,069 write() calls in 8 seconds — Rust's
                                                    // stdout is internally mutex-protected, so many threads each
                                                    // hitting eprintln! at a high combined rate is a real livelock
                                                    // mechanism, not just noisy logs. Gate this one to roughly 1/sec
                                                    // (same spirit as the `dag_rejected % 1000` throttle just below
                                                    // for the sibling reject-path print) — still enough to see catch-up
                                                    // is progressing, far too little to contend a lock.
                                                    dag_missing_parents_logged += 1;
                                                    if dag_missing_parents_logged % 64 == 1 {
                                                        eprintln!("⇪ rr-backfill(braid): missing parents at H={} — requesting [{}..={}] from {} ({} such requests so far)",
                                                            bheight, req.from, req.to, peer, dag_missing_parents_logged);
                                                    }
                                                    // Bounded concurrency (see gap_fetch_permits' doc
                                                    // above): if all permits are held, skip firing this
                                                    // tick rather than pile on another in-flight fetch —
                                                    // the 15ms rate-throttle above will let us try again
                                                    // shortly, and a permit frees up as soon as any
                                                    // in-flight fetch completes.
                                                    // 2026-10-22: not while a range in flight already covers our next
                                                    // height — during catch-up the windowed fetcher holds it, and every
                                                    // parked gossip block re-asked it (see the peer-heights path).
                                                    let gap_covered = range_in_flight(&inflight_ranges, chain.height());
                                                    if gap_covered {
                                                    } else if let Ok(permit) = std::sync::Arc::clone(&gap_fetch_permits).try_acquire_owned() {
                                                        let mgr2 = std::sync::Arc::clone(&mgr);
                                                        let bf_tx2 = bf_tx.clone();
                                                        let (gf_from, gf_to) = (req.from, req.to);
                                                        tokio::spawn(async move {
                                                            let _permit = permit; // held until this task ends
                                                            // 2026-09-13: every failure here used to be silent
                                                            // (`if let Ok`), and the permit was held for as long
                                                            // as the request future lived. MEASURED on happysrv:
                                                            // 105,345 "requesting" lines, ~0.2 requests/s
                                                            // actually reaching the producer's cache — this lane
                                                            // was dead for hours and nothing said so. Bound the
                                                            // wait above flux-p2p's own 8 s (so a permit can never
                                                            // outlive a lost request) and say what failed, sampled.
                                                            static GAP_FAILS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                                                            let fail = |why: String| {
                                                                let n = GAP_FAILS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                                                if n % 32 == 0 {
                                                                    eprintln!("⚠ rr-backfill(braid): gap fill [{gf_from}..={gf_to}] from {peer} failed: {why} ({} failures so far)", n + 1);
                                                                }
                                                            };
                                                            let payload = match serde_json::to_vec(&req) {
                                                                Ok(p) => p,
                                                                Err(e) => { fail(format!("serialize: {e}")); return; }
                                                            };
                                                            match tokio::time::timeout(std::time::Duration::from_secs(12), mgr2.send_request(peer, payload)).await {
                                                                Err(_) => fail("no answer in 12s (flux-p2p never resolved the request)".into()),
                                                                Ok(Err(e)) => fail(format!("send_request: {e}")),
                                                                Ok(Ok(bytes)) => match crate::serve_read::decode_backfill_resp(&bytes) {
                                                                    Ok(resp) if resp.blocks.is_empty() => fail(format!("empty response ({} B)", bytes.len())),
                                                                    Ok(resp) => { let _ = bf_tx2.send(checked_blocks(resp.blocks)).await; }
                                                                    Err(e) if e == crate::serve_read::BUSY_ERR => {
                                                                        // the producer said "not now" at once; the next
                                                                        // missing-parent event re-asks (gossip usually
                                                                        // fills the hole first)
                                                                    }
                                                                    Err(e) => fail(format!("decode ({} B): {e}", bytes.len())),
                                                                },
                                                            }
                                                        });
                                                    }
                                                }
                                            }
                                            continue;
                                        }
                                        InsertOutcome::Duplicate => {
                                            // 2026-10-09 (M0): a copy of a header whose earlier body was
                                            // refused at settlement — the hash covers only the header, so
                                            // this copy may carry the honest body. Stored only if wanted.
                                            crate::dag::restore_body(&mut dag_bodies, dag_max_bodies, bhash, block);
                                            continue;
                                        }
                                        InsertOutcome::BelowFinal { .. } => {
                                            dag_below_final += 1; // reorg-window guard held
                                            continue;
                                        }
                                        InsertOutcome::Rejected(r) => {
                                            dag_rejected += 1;
                                            if dag_rejected % 1000 == 1 {
                                                eprintln!("⚠ braid: reject from {} at H={}: {} ({} total)", from, bheight, r, dag_rejected);
                                            }
                                            // Wedge self-heal: sustained rejects (e.g. pending
                                            // overflow after a deep late-join) mean the braid
                                            // lost the frontier — rebuild it base-anchored from
                                            // the CURRENT window. Progress-gated: only after the
                                            // linear catch-up has actually advanced the tip.
                                            if dag_rejected.saturating_sub(dag_last_reseed_rejects) >= 5000
                                                && chain.height() > dag_last_reseed_height
                                            {
                                                dag_last_reseed_rejects = dag_rejected;
                                                dag_last_reseed_height = chain.height();
                                                eprintln!("🕸 braid re-anchor after catch-up progress ({} rejects, tip H={})",
                                                    dag_rejected, chain.height());
                                                *br = dag_seed_braid(&chain);
                                            }
                                            continue;
                                        }
                                    }
                                    let (a, s, f) = dag_drain_apply(
                                        br, &mut dag_bodies, &mut chain,
                                        &mut |braw| { let _ = chain_log.append_bytes(braw); },
                                        &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                                        &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
                                    applied += a;
                                    dag_ord_skipped += s;
                                    dag_apply_failed += f;
                                    if a > 0 { publish_money!(); }
                                    if received % 200 == 0 {
                                        let secs = t_start.elapsed().as_secs_f64().max(1e-6);
                                        let st = br.stats();
                                        let oh = br.order_hash();
                                        eprintln!("🕸 braid: recv {} ({:.1}/s) · applied {} · ord-skipped {} · below-final {} · rejected {} · apply-fail {} · window {} pending {} final H={} tip H={} · order_hash {} · {} txs ({:.0} TPS)",
                                            received, received as f64 / secs, applied,
                                            dag_ord_skipped, dag_below_final, dag_rejected, dag_apply_failed,
                                            st.window, st.pending, st.finalized_height, chain.height(),
                                            hex::encode(&oh[..8]),
                                            tx_total, tx_total as f64 / secs);
                                    }
                                    continue;
                                }
                                let h = block.header.height;
                                let expected = chain.height();
                                if h < expected {
                                    continue; // already applied
                                }
                                if h > expected {
                                    // Future block: buffer it, then ask ONE connected
                                    // peer point-to-point (request-response) for the
                                    // missing range. send_request is async + awaits, so
                                    // we spawn it off the select loop and feed the answer
                                    // back through bf_rx — never blocking production/drain.
                                    if h > net_tip { net_tip = h; }
                                    pending_insert(&mut pending, chain.height(), h, block);
                                    if last_req.elapsed() >= std::time::Duration::from_millis(15) {
                                        last_req = std::time::Instant::now();
                                        if let Some(peer) = mgr.connected_peers().into_iter().next() {
                                            let req = BackfillReq { from: expected, to: expected.saturating_add(FETCH_CHUNK), headers_only: false, codec: 0, handshake: Some((*sync_hs).clone()), zstd: true, by_hash: None, raw: want_raw(), max_bytes: want_max_bytes() };
                                            eprintln!("⇪ rr-backfill: gap (have {}, saw {}) — requesting [{}..={}] from {}",
                                                expected, h, req.from, req.to, peer);
                                            let mgr2 = std::sync::Arc::clone(&mgr);
                                            let bf_tx2 = bf_tx.clone();
                                            tokio::spawn(async move {
                                                let payload = match serde_json::to_vec(&req) {
                                                    Ok(p) => p,
                                                    Err(_) => return,
                                                };
                                                if let Ok(bytes) = mgr2.send_request(peer, payload).await {
                                                    if let Ok(resp) = crate::serve_read::decode_backfill_resp(&bytes) {
                                                        let _ = bf_tx2.send(checked_blocks(resp.blocks)).await;
                                                    }
                                                }
                                            });
                                        }
                                    }
                                    continue;
                                }
                                // h == expected: apply, then drain contiguous buffered blocks.
                                let mut next = Some(block);
                                while let Some(b) = next.take() {
                                    let bh = b.header.height;
                                    let braw = chain_log::encode_record(&b).unwrap_or_default();
                                    let witness = (b.header.height, b.header.event_log_root, b.events.clone());
                                    match chain.apply(b) {
                                        Ok(_) => {
                                            let _ = chain_log.append_bytes(&braw);
                                    // The court's witness archive. A FOLLOWER never mints, so the
                                    // hook in the produce arm never fires here — without this line a
                                    // follower's /v1/court/roots would answer "I hold nothing" and the
                                    // whole cross-check idea would only ever work on the one node that
                                    // produces, which is the opposite of the point.
                                            sigil_api::height::set(witness.0);
                                            court_bridge.record_block(witness.0, witness.1, witness.2);
                                            applied += 1;
                                            if bh != h { backfilled += 1; }
                                            if applied % 100 == 0 {
                                                let secs = t_start.elapsed().as_secs_f64().max(1e-6);
                                                eprintln!("✓ applied {} blocks ({:.1}/s) — recv {} — backfilled {} — tip H={} — buffered {}",
                                                    applied, applied as f64 / secs, received, backfilled, chain.height(), pending.len());
                                            }
                                            next = pending.remove(&chain.height());
                                        }
                                        Err(e) => {
                                            eprintln!("🔴 STATE DIVERGENCE at H={} from {} — {}", bh, from, e);
                                            diverged = true;
                                            fire_chain_event(
                                                "divergence",
                                                &serde_json::json!({
                                                    "node": node_id,
                                                    "height": bh,
                                                    "from": from.to_string(),
                                                    "error": format!("{e}"),
                                                    "exit_code": 78,
                                                }),
                                            );
                                            break;
                                        }
                                    }
                                }
                            } else if topic == TOPIC_RELEASE {
                                // Hand bytes to sigil-updater. transport::handle_release_message
                                // parses + verifies + fetches + applies in one call. We pass
                                // env!("CARGO_PKG_VERSION") as current_version so the version
                                // gate only swaps strictly-newer binaries, and current_exe()
                                // as target so the swap lands on this binary's path.
                                //
                                // Phase 0 limitation: this fires the swap immediately on
                                // verify; activation_height gating against the chain's tip
                                // lands once sigil-node has a real chain-height source. For
                                // now the producer's activation_height is checked for
                                // freshness by verify_announcement (>= current_height-style
                                // checks belong to P1).
                                use sigil_updater::{handle_release_message, CurlFetcher, HandledRelease};
                                let from_str = format!("{}", from);
                                let target = match std::env::current_exe() {
                                    Ok(p) => p,
                                    Err(e) => {
                                        eprintln!("⚠ RELEASE from {}: cannot resolve current_exe — {}", from, e);
                                        continue;
                                    }
                                };
                                let fetcher = CurlFetcher::default();
                                let trusted = trusted_release_keys();
                                if trusted.is_empty() {
                                    eprintln!(
                                        "🔒 RELEASE from {}: auto-update is OFF (no pinned release keys); set TRUSTED_RELEASE_KEYS_HEX or SIGIL_TRUSTED_RELEASE_KEYS to enable. Ignoring.",
                                        from
                                    );
                                    continue;
                                }
                                let outcome = handle_release_message(
                                    &data,
                                    Some(&from_str),
                                    &trusted,
                                    env!("CARGO_PKG_VERSION"),
                                    &target,
                                    &fetcher,
                                );
                                match outcome {
                                    Ok(HandledRelease::Applied { verify, outcome }) => {
                                        eprintln!(
                                            "🚀 RELEASE from {} APPLIED — {} v{} bytes={} → {} (previous backed up: {})",
                                            from, verify.product, verify.version,
                                            verify.binary_size_bytes,
                                            outcome.target.display(),
                                            outcome.previous_existed,
                                        );
                                        eprintln!(
                                            "   activation_height={}, min_consensus_version={}",
                                            verify.activation_height, verify.min_consensus_version,
                                        );
                                        eprintln!(
                                            "   ⚠ binary swapped on disk; respawn deferred to P1 (activation_height enforcement)"
                                        );
                                    }
                                    Ok(HandledRelease::NotAnAnnouncement { reason }) => {
                                        eprintln!("⚠ RELEASE from {}: not a parseable announcement — {}", from, reason);
                                    }
                                    Ok(HandledRelease::VerifyFailed { error, .. }) => {
                                        eprintln!("🔴 RELEASE from {} FAILED VERIFY: {}", from, error);
                                    }
                                    Ok(HandledRelease::NotNewer { announcement_version, current_version }) => {
                                        eprintln!(
                                            "✓ RELEASE from {}: v{} not newer than v{} (skipped)",
                                            from, announcement_version, current_version,
                                        );
                                    }
                                    Ok(HandledRelease::FetchFailed { url, error }) => {
                                        eprintln!("🔴 RELEASE from {} fetch failed ({}): {}", from, url, error);
                                    }
                                    Ok(HandledRelease::BinaryHashMismatch { url, error }) => {
                                        eprintln!("🔴 RELEASE from {} hash mismatch ({}): {}", from, url, error);
                                    }
                                    Err(e) => {
                                        eprintln!("🔴 RELEASE from {} apply error: {}", from, e);
                                    }
                                }
                            } else if topic == TOPIC_PEER_HEIGHTS {
                                // Self-healing backfill trigger: a peer announces its chain
                                // height here. If it's ahead of us we proactively pull the
                                // gap — even if we receive NO live blocks (e.g. not grafted
                                // into the block-gossip mesh after a restart/rejoin). This is
                                // what makes a connected-but-idle node recover on its own.
                                //
                                // 2026-09-07 (K-gauge v2): first, keep what the peer said about
                                // ITS chain and compare it with OUR block at that height, so
                                // /v1/network/topology exposes real cross-node agreement
                                // (state root + tip) instead of an empty map. A peer ahead of
                                // us, or a height already pruned from RAM, records `None`.
                                if let Some(hb) = peer_view::Heartbeat::decode(&data) {
                                    let local = hb.height.checked_sub(1)
                                        .and_then(|h| chain.get(h))
                                        .map(|b| (b.hash(), b.header.wallet_state_root));
                                    let (tip_ok, root_ok) = peer_view::compare(&hb, local);
                                    let seen_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                                    mgr.record_peer_view(&from.to_string(), peer_view::to_view(&hb, seen_ms, tip_ok, root_ok));
                                }
                                if diverged { continue; }
                                let peer_h = serde_json::from_slice::<serde_json::Value>(&data)
                                    .ok()
                                    .and_then(|v| v.get("height").and_then(|x| x.as_u64()))
                                    .unwrap_or(0);
                                let expected = chain.height();
                                if peer_h > net_tip { net_tip = peer_h; }
                                if peer_h > expected
                                    && last_req.elapsed() >= std::time::Duration::from_millis(15)
                                {
                                    last_req = std::time::Instant::now();
                                    // 2026-09-11 — THE SECOND BACKFILL LOOP.
                                    //
                                    // The windowed fetcher above was made adaptive and
                                    // peer-rotating on 2026-09-11 and it still did not unstick
                                    // happysrv, because THIS path — the peer-heights catch-up — is
                                    // a separate loop with its own hardcoded 8192 and its own
                                    // `connected_peers().next()`. It is the one that was actually
                                    // driving the stall: 11 hours of `requesting [7504..=15696]`
                                    // and `decode failed … unexpected end of file`, 321 blocks of
                                    // progress overnight. Fixing one fetcher and not the other is
                                    // why the symptom survived four correct fixes.
                                    //
                                    // Same two corrections, same reasoning as above: ask for a
                                    // size that has not already been proven too large for the
                                    // request timeout, and do not hand every request to whichever
                                    // peer happens to sort first.
                                    // 2026-09-11, THE THIRD CORRECTION TO THIS LOOP — and the one
                                    // that was actually load-bearing. Adaptive sizing and peer
                                    // rotation both landed here and happysrv still did not move,
                                    // because neither asked the only question that matters: does
                                    // this peer HAVE the blocks? It knew Epsilon's height (6M, and
                                    // serving) and sent these requests to two peers whose heights
                                    // it had never heard. Range first, then a peer that holds it.
                                    let ph_chunk = fetch_chunk
                                        .load(std::sync::atomic::Ordering::Relaxed)
                                        .max(FETCH_CHUNK_MIN);
                                    let ph_to = expected.saturating_add(ph_chunk);
                                    let ph_peer = {
                                        let ps: Vec<String> = mgr.connected_peers().iter().map(|p| p.to_string()).collect();
                                        let heights = mgr
                                            .summary()
                                            .mesh_health
                                            .map(|h| h.peer_heights)
                                            .unwrap_or_default();
                                        let scores = match peer_scores.lock() { Ok(g) => g.clone(), Err(e) => e.into_inner().clone() };
                                        peer_rr = peer_rr.wrapping_add(1);
                                        crate::peer_pick::choose_capable_peer(&ps, &heights, &scores, ph_to, peer_rr)
                                            .and_then(|want| mgr.connected_peers().into_iter().find(|p| p.to_string() == want))
                                    };
                                    // 2026-09-13: at most two of these in flight. This path fired
                                    // every 5 s (each peer-heights heartbeat) with no idea whether the
                                    // previous ask had been answered — MEASURED: five 29.8 MB replies
                                    // sharing one connection, every one of them timing out at 8 s.
                                    static PH_INFLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                                    // 2026-10-22: and never the range the windowed fetcher is already
                                    // pulling, nor the same start twice. `expected` only moves once a reply
                                    // is APPLIED, so every heartbeat re-asked the range in flight —
                                    // measured: 40 of 126 requests in a minute were exact repeats, each
                                    // block arrived 1.46 times. Gap recovery still fires when nothing
                                    // covers `expected` (a failed or released range).
                                    static PH_LAST_FROM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
                                    let ph_busy = range_in_flight(&inflight_ranges, expected)
                                        || (PH_INFLIGHT.load(std::sync::atomic::Ordering::Relaxed) > 0
                                            && PH_LAST_FROM.load(std::sync::atomic::Ordering::Relaxed) == expected);
                                    let ph_peer = ph_peer.filter(|_| PH_INFLIGHT.load(std::sync::atomic::Ordering::Relaxed) < 2 && !ph_busy);
                                    if let Some(peer) = ph_peer {
                                        PH_INFLIGHT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        PH_LAST_FROM.store(expected, std::sync::atomic::Ordering::Relaxed);
                                        let req = BackfillReq {
                                            from: expected,
                                            to: ph_to,
                                            headers_only: false,
                                            codec: 0, // node-to-node needs full blocks; raw JSON path
                                            handshake: Some((*sync_hs).clone()),
                                            zstd: true,
                                            by_hash: None,
                                            raw: want_raw(),
                                            max_bytes: want_max_bytes(),
                                        };
                                        eprintln!("⇪ rr-backfill: behind via peer-heights (have {}, net {}) — requesting [{}..={}]",
                                            expected, peer_h, req.from, req.to);
                                        let mgr2 = std::sync::Arc::clone(&mgr);
                                        let bf_tx2 = bf_tx.clone();
                                        let (req_from, req_to) = (req.from, req.to);
                                        let ph_chunk_ad = std::sync::Arc::clone(&fetch_chunk);
                                        let ph_scores = std::sync::Arc::clone(&peer_scores);
                                        let ph_peer_key = peer.to_string();
                                        tokio::spawn(async move {
                                            use std::sync::atomic::Ordering as AOrd2;
                                            let ph_fail = |why: &str| {
                                                let cur = ph_chunk_ad.load(AOrd2::Relaxed);
                                                let next = (cur / 2).max(FETCH_CHUNK_MIN);
                                                if next != cur {
                                                    ph_chunk_ad.store(next, AOrd2::Relaxed);
                                                    eprintln!("⇩ rr-backfill(peer-heights): {why} for [{req_from}..={req_to}) — fetch chunk {cur} → {next}");
                                                }
                                                let mut g = match ph_scores.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                                let e = g.entry(ph_peer_key.clone()).or_insert(0);
                                                *e = (*e + 1).min(64);
                                            };
                                            let ph_win = || {
                                                let cur = ph_chunk_ad.load(AOrd2::Relaxed);
                                                let next = (cur + cur / 4).min(FETCH_CHUNK);
                                                if next != cur { ph_chunk_ad.store(next, AOrd2::Relaxed); }
                                                let mut g = match ph_scores.lock() { Ok(g) => g, Err(e) => e.into_inner() };
                                                let e = g.entry(ph_peer_key.clone()).or_insert(0);
                                                *e = (*e - 1).max(0);
                                            };
                                            // 2026-08-19 (deep-catchup stall investigation): same
                                            // silent-failure gap as the windowed pipeline above —
                                            // every `if let Ok(...)` here dropped the request on
                                            // the floor with zero trace on any failure, which is
                                            // why a permanently-repeating, permanently-unanswered
                                            // request for the same range was invisible until read
                                            // by hand from the source.
                                            match serde_json::to_vec(&req) {
                                                Ok(payload) => match tokio::time::timeout(std::time::Duration::from_secs(12), mgr2.send_request(peer, payload)).await {
                                                    Ok(Ok(bytes)) => match crate::serve_read::decode_backfill_resp(&bytes) {
                                                        Ok(resp) => {
                                                            if resp.blocks.is_empty() {
                                                                eprintln!("⚠ rr-backfill(peer-heights): peer {peer} returned an EMPTY response for [{req_from}..={req_to}) — the repeating-request-no-progress symptom");
                                                                ph_fail("empty response");
                                                            } else {
                                                                ph_win();
                                                            }
                                                            let _ = bf_tx2.send(checked_blocks(resp.blocks)).await;
                                                        }
                                                        Err(e) if e == crate::serve_read::BUSY_ERR => {
                                                            // "too soon", not "too big": keep the size, ask again next heartbeat
                                                        }
                                                        Err(e) => {
                                                            eprintln!("⚠ rr-backfill(peer-heights): decode failed for [{req_from}..={req_to}) from {peer}: {e} ({} B received)", bytes.len());
                                                            ph_fail("decode failed");
                                                        }
                                                    },
                                                    Ok(Err(e)) => {
                                                        eprintln!("⚠ rr-backfill(peer-heights): send_request failed for [{req_from}..={req_to}) to {peer}: {e}");
                                                        ph_fail("send failed");
                                                    }
                                                    Err(_) => {
                                                        eprintln!("⚠ rr-backfill(peer-heights): no answer in 12s for [{req_from}..={req_to}) from {peer} (flux-p2p never resolved the request)");
                                                        ph_fail("no answer in 12s");
                                                    }
                                                },
                                                Err(e) => {
                                                    eprintln!("⚠ rr-backfill(peer-heights): request serialize failed: {e}");
                                                    ph_fail("serialize failed");
                                                }
                                            }
                                            PH_INFLIGHT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                                        });
                                    }
                                }
                            } else if topic == sigil_net::TOPIC_TXS {
                                // A transaction arriving already fluffed (either a Dandelion
                                // stem hop chose to fluff it, or the 30s failsafe did). Hand
                                // it to the Dandelion actor for dedup + local apply — do NOT
                                // re-publish; gossipsub's own mesh already fans this out to
                                // our peers (see dandelion_relay.rs's Cmd::FluffIncoming
                                // handling for why re-publishing here would be redundant).
                                //
                                // `data` is a bincode-encoded RelayedTx (Legacy SignedTx JSON
                                // OR a shielded op) — self-describing, so parse-then-forward
                                // rather than assuming SignedTx, matching TOPIC_BLOCKS's own
                                // "reject what doesn't parse" pattern above.
                                if diverged { continue; }
                                if bincode::deserialize::<crate::dandelion_relay::RelayedTx>(&data).is_ok() {
                                    let id = crate::dandelion_relay::id_of(&data);
                                    let _ = dandelion_tx.send(crate::dandelion_relay::Cmd::FluffIncoming { id, bytes: data });
                                }
                            } else if topic == sigil_net::TOPIC_FINALITY_VOTES {
                                // GRANDPA messages share this topic (JSON tagged "grandpa").
                                if let Some(g) = grandpa.as_ref() {
                                    g.on_gossip(&data);
                                }
                                // Phase 2: tally only. `on_gossip` returns a log line
                                // for a certificate or an equivocation and `None` for
                                // everything else — including rejected votes, which on
                                // a public topic are the system working, not an
                                // incident. Nothing here reaches Braid::insert().
                                if let Some(line) = finality.on_gossip(&data, finality_wire::now_ms()) {
                                    eprintln!("{}", line);
                                }
                                // Phase 3: a certificate assembled from peers' votes gates
                                // settlement when SIGIL_FINALITY_GATE says so.
                                apply_finality_gate(&finality, braid.as_mut(), &finality_view, &dag_bodies, tip_signer.as_ref(), &events_bus);
                                // 2026-09-13 (rocky-bps100-0912, asked by rocky-instant-confirm-0912):
                                // settle NOW, not on the next produce tick. The certificate is what
                                // moves the line; draining here delivers `applied` (and the money
                                // API's fresh state) the moment the certificate exists rather than
                                // up to a tick later — and with the Burst tick, ticks can run
                                // back-to-back, so "the next tick" is not a bounded wait. Same
                                // drain, same order, same chokepoint as the tick's own call.
                                if produce {
                                    if let Some(br) = braid.as_mut() {
                                        let (a, s, f) = dag_drain_apply(br, &mut dag_bodies, &mut chain,
                                            &mut |braw| { let _ = chain_log.append_bytes(braw); },
                                            &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                                            &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
                                        applied += a; dag_ord_skipped += s; dag_apply_failed += f;
                                        if a > 0 { publish_money!(); sigil_api::height::set(chain.height()); }
                                    }
                                }
                            } else {
                                let preview = std::str::from_utf8(&data)
                                    .map(|s| s.chars().take(120).collect::<String>())
                                    .unwrap_or_else(|_| format!("<{} bytes>", data.len()));
                                eprintln!("📨 {} from {} — {}", topic, from, preview);
                            }
                        }
                        // Named peer identity on connect/disconnect — previously only the
                        // aggregate `peer_count` was ever logged, so there was no way to
                        // tell a real distinct mesh peer apart from a stale/duplicate count
                        // without reading someone else's logs. addr lets an operator map a
                        // peer_id to a known box (e.g. an IP matching Gamma/Beta) at a glance.
                        flux_p2p::SwarmAppEvent::PeerConnected { peer_id, addr } => {
                            eprintln!("🔗 peer connected  {peer_id}  {addr}");
                            // Zero-config WireGuard mesh (wg_relay.rs): record their IP
                            // (needed later to build their WG endpoint) and offer them our
                            // Hello — best-effort, additive, never touches the direct
                            // connection this event itself is reporting on.
                            if let Some(wg) = wg_state.as_ref() {
                                crate::wg_relay::note_peer_ip(wg, peer_id, &addr);
                                let wg2 = Arc::clone(wg);
                                let mgr2 = std::sync::Arc::clone(&mgr);
                                tokio::spawn(async move {
                                    let hello = crate::wg_relay::our_hello(&wg2);
                                    let Ok(payload) = bincode::serialize(&hello) else { return };
                                    if let Ok(bytes) = mgr2.send_request(peer_id, payload).await {
                                        if let Ok(their_hello) = bincode::deserialize::<crate::wg_relay::WgHelloMsg>(&bytes) {
                                            crate::wg_relay::handle_hello(&wg2, peer_id, &their_hello);
                                        }
                                    }
                                });
                            }
                        }
                        flux_p2p::SwarmAppEvent::PeerDisconnected { peer_id } => {
                            eprintln!("🔌 peer disconnected  {peer_id}");
                        }
                        _ => {}
                        }
                    }
                }
                Some((fh, fnum, fround)) = async {
                    match grandpa_fin_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    // 2026-10-08 (M2.2): GRANDPA finalized `fh` at `fnum`. Raise the braid's line
                    // (fork choice follows it with SIGIL_DAG_CERT_FORK_CHOICE=1) and settle.
                    if grandpa_pending_final.is_none_or(|(n, _)| fnum > n) {
                        grandpa_pending_final = Some((fnum, fh));
                    }
                    if let Some(br) = braid.as_mut() {
                        grandpa_node::apply_final(br, &mut grandpa_pending_final);
                        let (a, s, f) = dag_drain_apply(br, &mut dag_bodies, &mut chain,
                            &mut |braw| { let _ = chain_log.append_bytes(braw); },
                            &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                            &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
                        applied += a; dag_ord_skipped += s; dag_apply_failed += f;
                        if a > 0 { publish_money!(); }
                    }
                    static LAST_GRANDPA_LOG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                    let now = finality_wire::now_ms();
                    if now.saturating_sub(LAST_GRANDPA_LOG.load(std::sync::atomic::Ordering::Relaxed)) >= 1000 {
                        LAST_GRANDPA_LOG.store(now, std::sync::atomic::Ordering::Relaxed);
                        eprintln!("🏁 grandpa: finalized H={fnum} (round {fround}) · settled H={} · pending {:?}",
                            chain.height().saturating_sub(1), grandpa_pending_final.map(|(n, _)| n));
                    }
                }
                Some(want) = async {
                    match grandpa_want_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    // 2026-10-20 (restart-liveness D3): the GRANDPA voter holds a vote, commit or
                    // catch-up naming blocks its finality tree lacks (already reduced to the bottom
                    // of each parked run). What this node holds goes to the tree at once; the rest
                    // is asked for BY HASH like the braid's DAG parents, and lands through `bh_rx`
                    // → braid → block store → the tree. Peers rotate per ask, so a peer that lacks
                    // the block does not get every retry. Before D3 nothing asked: the 10-17 r1 freeze.
                    let mut ask: Vec<BlockHash> = Vec::new();
                    let mut had = 0usize;
                    for h in want {
                        match (dag_bodies.get(&h), grandpa.as_ref()) {
                            (Some(b), Some(g)) => {
                                g.note_block(h, b.header.parent_hash, b.header.height);
                                had += 1;
                            }
                            _ => ask.push(h),
                        }
                    }
                    let ask = parents_in_flight.take_new(&ask, std::time::Instant::now());
                    static GRANDPA_ASKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                    let n = GRANDPA_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if !ask.is_empty() {
                        let connected = mgr.connected_peers();
                        if !connected.is_empty() {
                            let peer = connected[(n as usize) % connected.len()];
                            spawn_parent_fetch(&mgr, peer, &ask, &sync_hs, &bh_tx);
                        }
                    }
                    if n % 32 == 0 {
                        eprintln!("🏁 grandpa: needs blocks — {had} handed over from our store, {} asked by hash ({} asks so far)",
                            ask.len(), n + 1);
                    }
                }
                Some(vals) = bh_rx.recv() => {
                    // 2026-10-07 (roadmap step 1): DAG parents fetched BY HASH. They go into the
                    // BRAID and the body store, never into the linear `pending` buffer — a side
                    // block from the other producer has no slot on our settled chain. The braid
                    // unparks waiting children itself (`cascade_unpark`). A fetched block that is
                    // itself missing parents triggers the next ask, so a side strand is walked
                    // back one ≤64-block hop at a time.
                    if let Some(br) = braid.as_mut() {
                        let mut still_missing: Vec<BlockHash> = Vec::new();
                        let mut producer_hint = None;
                        // `other` = Duplicate / BelowFinal / Rejected: the answer moved nothing.
                        let (got, mut ins, mut parked, mut other) = (vals.len(), 0u64, 0u64, 0u64);
                        for block in vals {
                            if block.header.verify_at_height(block.header.height).is_err() { other += 1; continue; }
                            let bhash = block.hash();
                            parents_in_flight.arrived(&bhash);
                            producer_hint = Some(block.header.producer);
                            match br.insert(BlockView::from(&block.header)) {
                                InsertOutcome::Inserted { .. } => {
                                    ins += 1;
                                    dag_store_body_ranked(&mut dag_bodies, dag_max_bodies, bhash, block, &|h| body_use(br, h));
                                }
                                InsertOutcome::MissingParents(m) => {
                                    parked += 1;
                                    dag_store_body_ranked(&mut dag_bodies, dag_max_bodies, bhash, block, &|h| body_use(br, h));
                                    still_missing.extend(m);
                                }
                                InsertOutcome::Duplicate => {
                                    // 2026-10-20 (D3): the braid already had it, so it is not stored
                                    // again and the block-store hook stays silent — but the GRANDPA
                                    // voter may have asked for exactly this block. Hand it over.
                                    other += 1;
                                    if let Some(g) = grandpa.as_ref() {
                                        g.note_block(bhash, block.header.parent_hash, block.header.height);
                                    }
                                }
                                _ => other += 1,
                            }
                        }
                        // 2026-10-08: a MissingParents list names parked parents too; asking for
                        // those again only returns Duplicate (measured: 1,345 answers, 0 inserted).
                        still_missing.retain(|h| !br.is_parked(h));
                        // 2026-10-08: an answer of blocks we already hold parked moves nothing; ask
                        // for the roots of the parked runs (measured after a 40 s split: 64 no-ops
                        // per answer and 518 blocks parked behind a root nobody asked for).
                        if still_missing.is_empty() && br.pending_floor_height().is_some() {
                            still_missing = br.missing_parents();
                        }
                        static BH_RECV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                        let n = BH_RECV.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if n % 64 == 0 {
                            // 2026-10-17: name them (r1 stalled for hours on "1 still missing").
                            let names: Vec<String> = still_missing.iter().take(4)
                                .map(|h| hex::encode(&h[..8])).collect();
                            eprintln!("⇩ by-hash: got {got} → {ins} inserted, {parked} parked, {other} no-op, {} still missing [{}] ({} answers so far)",
                                still_missing.len(), names.join(" "), n + 1);
                        }
                        let want = parents_in_flight.take_new(&still_missing, std::time::Instant::now());
                        if !want.is_empty() {
                            let connected = mgr.connected_peers();
                            if let Some(peer) = peer_affinity.for_parent_fetch(&connected, producer_hint, PARENT_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                                spawn_parent_fetch(&mgr, peer, &want, &sync_hs, &bh_tx);
                            }
                        }
                    }
                }
                Some(CheckedBlocks(vals)) = bf_rx.recv() => {
                    // Point-to-point backfill response arrived: buffer each block by
                    // height, then drain `pending` contiguously into the chain via the
                    // same apply path the live-block branch uses.
                    if let Some(br) = braid.as_mut() {
                        // SIGIL_DAG=1 catch-up is LINEAR, exactly like the proven
                        // non-dag arm: buffer by height, contiguously apply through
                        // the UNMODIFIED ChainTip::apply chokepoint. The braid is a
                        // FRONTIER structure — it is fed opportunistically as blocks
                        // apply, and the wedge self-heal re-anchors it at the new
                        // window once catch-up makes progress. Pushing a deep gap
                        // through the braid (pending cap 4096) is what wedged the
                        // first braid-c smoke test — never again.
                        // 2026-08-20: verify_at_height — same early/cheap upgrade as the braid-arm
                        // precheck above. 2026-10-22 (Viktor: "fix it so sync is as fast as 10.5.0"):
                        // measured, these checks were 40 % of this thread — one at a time, and ~1/3 on
                        // copies pending_insert drops anyway. Drop those first, check the rest on all
                        // cores; the same blocks reach `pending` in the same order.
                        // 2026-10-23 (option 2): the signatures were checked on the network task that decoded the
                        // answer (`CheckedBlocks`), so this thread no longer waits for them.
                        let vals = crate::dag::backfill_candidates(vals, &pending, chain.height());
                        for block in vals {
                            let h = block.header.height;
                            pending_insert(&mut pending, chain.height(), h, block);
                        }
                        let mut fork_at_tip = false;
                        // 2026-10-22 (speed stage 1, Viktor: "i want at least 10x that"): the contiguous run waiting
                        // in `pending` is applied on ONE state copy (`ChainTip::apply_run`), its disk records packed
                        // and its header hashes computed on all cores first. The same blocks, the same checks, the
                        // same order and the same per-block bookkeeping as the one-at-a-time loop this replaces; a
                        // failure is handled exactly as before, and the blocks after it stay waiting in `pending`.
                        const APPLY_RUN_MAX: usize = 512;
                        loop {
                            let mut run: Vec<crate::block::Block> = Vec::new();
                            while run.len() < APPLY_RUN_MAX {
                                match pending.remove(&(chain.height() + run.len() as u64)) {
                                    Some(b) => run.push(b),
                                    None => break,
                                }
                            }
                            if run.is_empty() { break; }
                            // 2026-10-22 (speed stage 2): far below the network tip these blocks are settled history —
                            // feeding each into the braid (a FRONTIER structure) filled its 16,384 window, parked
                            // every block after a refused one and paid a full eviction scan per insert (measured: ~80 %
                            // of the main thread at 5,500 blk/s), plus a re-seed per batch. Skip it here; one re-seed
                            // from the chain's window happens when the node comes near the tip (below).
                            let deep = net_tip.saturating_sub(chain.height()) > crate::dag::PENDING_MAX_AHEAD;
                            if deep { braid_skipped_deep = true; }
                            let raws: Vec<Vec<u8>> = {
                                use rayon::prelude::*;
                                run.par_iter().map(|b| chain_log::encode_record(b).unwrap_or_default()).collect()
                            };
                            let out = chain.apply_run(&run);
                            let mut rest = run.into_iter();
                            for (k, b) in rest.by_ref().take(out.applied).enumerate() {
                                let bhash = out.hashes[k];
                                let view = BlockView {
                                    hash: bhash,
                                    parent: b.header.parent_hash,
                                    merge_parents: b.header.merge_parents.clone(),
                                    height: b.header.height,
                                    producer: b.header.producer,
                                    difficulty: b.header.difficulty,
                                };
                                    let _ = chain_log.append_bytes(&raws[k]);
                                    sigil_api::height::set(b.header.height);
                                            court_bridge.record_block(b.header.height, b.header.event_log_root, b.events.clone());
                                    applied += 1;
                                    backfilled += 1;
                                    if let Some(r) = reorg_ring.as_mut() { r.clear_fork_hits(); }
                                    if deep { continue; }
                                    // 2026-10-08 (step 1): this block came from a peer's SETTLED
                                    // chain and just passed the state chokepoint, so its merge
                                    // parents are committed history — the other producer's side
                                    // blocks, which that peer has long since evicted and no
                                    // by-hash ask can return. Anchor them as trusted, exactly as
                                    // `dag_seed_braid` does for the window, so the braid follows
                                    // catch-up instead of parking every caught-up block.
                                    for mp in &view.merge_parents {
                                        if !br.is_parked(mp) {
                                            br.anchor_trusted(*mp, view.height.saturating_sub(1));
                                        }
                                    }
                                    if matches!(br.insert(view), InsertOutcome::Inserted { .. }) {
                                        dag_store_body_ranked(&mut dag_bodies, dag_max_bodies, bhash, b, &|h| body_use(br, h));
                                    }
                            }
                            match out.error {
                                None => continue,
                                Some((_, e)) => {
                                    // The failed block is the one right after the applied prefix.
                                    let Some(b) = rest.next() else { break };
                                    for later in rest {
                                        pending.insert(later.header.height, later);
                                    }
                                    dag_apply_failed += 1;
                                    // 2026-09-08: this arm used to swallow the error and
                                    // break silently. A single follower that cannot extend
                                    // its tip (parent/height/roots mismatch after a producer
                                    // rewind) then wedges forever, re-requesting the same
                                    // range — and because n=2 certificates need BOTH nodes at
                                    // the tip, ALL finality freezes with no operator signal.
                                    // Surface the real cause, rate-limited.
                                    let is_fork = e.to_string().contains("parent_hash mismatch");
                                    dag_missing_parents_logged += 1;
                                    if dag_missing_parents_logged % 64 == 1 {
                                        eprintln!("🔴 rr-backfill(braid): cannot extend tip at H={} (chain.height={}) — {}",
                                            b.header.height, chain.height(), e);
                                    }
                                    // A parent-hash mismatch at our next height is the fork
                                    // signal: the peer's canonical block for our slot does not
                                    // chain onto our tip. Handle recovery AFTER the loop so the
                                    // `chain`/`br` borrows here are clean.
                                    if is_fork { fork_at_tip = true; }
                                    break;
                                }
                            }
                        }
                        // Follower fork-recovery (SIGIL_FOLLOWER_REORG=1). On a persistent
                        // parent-hash mismatch, roll back to the newest checkpoint below the
                        // fork; ordinary catch-up then pulls the canonical suffix forward. A
                        // repeat fork at the restored tip walks to a strictly older checkpoint
                        // (the rollback self-corrects). Ring exhausted ⇒ needs a peer re-sync.
                        if fork_at_tip {
                            if let Some(ring) = reorg_ring.as_mut() {
                                if ring.note_fork_hit() {
                                    let was = chain.height().saturating_sub(1);
                                    match ring.reorg(&mut chain) {
                                        Some(h) => {
                                            eprintln!("🧊 follower reorg: forked at tip H={} — rolled back to checkpoint H={}; resuming canonical catch-up", was, h);
                                            pending.clear();
                                            *br = dag_seed_braid(&chain);
                                        }
                                        None => {
                                            eprintln!("🧊 follower reorg: forked at tip H={} but ring is exhausted (fork deeper than ~{} blocks) — needs a peer re-sync", was, ring.span());
                                        }
                                    }
                                }
                            }
                        }
                        // 2026-10-08 (fast finality): the node's own SETTLED chain has passed
                        // the braid's tip — linear catch-up from final blocks got ahead of a
                        // braid stuck on parked blocks (measured: braid 5,259, settled 6,443).
                        // The braid is then behind its own node: re-seed it from the chain.
                        let deep_now = net_tip.saturating_sub(chain.height()) > crate::dag::PENDING_MAX_AHEAD;
                        if braid_skipped_deep && !deep_now {
                            // 2026-10-22 (speed stage 2): catch-up skipped the braid; near the tip now — rebuild it from
                            // the chain's window once, exactly as a start-up near the tip does.
                            braid_skipped_deep = false;
                            eprintln!("🕸 braid re-seeded after deep catch-up: H={}, network tip {}", chain.height(), net_tip);
                            *br = dag_seed_braid(&chain);
                        }
                        if br.follows_certificates() && !deep_now {
                            let braid_tip = br.selected_tip().and_then(|t| br.height_of(&t)).unwrap_or(0);
                            if chain.height() > braid_tip.saturating_add(8) {
                                eprintln!("🕸 braid re-seeded: settled H={} is past the braid tip H={braid_tip}",
                                    chain.height().saturating_sub(1));
                                *br = dag_seed_braid(&chain);
                            }
                        }
                        // Wedge self-heal: after sustained rejects AND real catch-up
                        // progress, rebuild the braid base-anchored at the current
                        // window so it re-acquires the frontier. Progress-gated so a
                        // stalled node cannot churn reseeds.
                        if dag_rejected.saturating_sub(dag_last_reseed_rejects) >= 5000
                            && chain.height() > dag_last_reseed_height
                        {
                            dag_last_reseed_rejects = dag_rejected;
                            dag_last_reseed_height = chain.height();
                            eprintln!("🕸 braid re-anchor after catch-up progress ({} rejects, tip H={})",
                                dag_rejected, chain.height());
                            *br = dag_seed_braid(&chain);
                        }
                        let (a, s, f) = dag_drain_apply(
                            br, &mut dag_bodies, &mut chain,
                            &mut |braw| { let _ = chain_log.append_bytes(braw); },
                            &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                            &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
                        applied += a;
                        backfilled += a;
                        dag_ord_skipped += s;
                        dag_apply_failed += f;
                        if a > 0 { publish_money!(); }
                    } else if !diverged {
                        for v in vals {
                            if let Ok(block) = Ok::<crate::block::Block, ()>(v) {
                                let h = block.header.height;
                                pending_insert(&mut pending, chain.height(), h, block);
                            }
                        }
                        // Apply every contiguous block we now have, starting at the tip.
                        while let Some(b) = pending.remove(&chain.height()) {
                            let bh = b.header.height;
                            let braw = chain_log::encode_record(&b).unwrap_or_default();
                            let witness = (b.header.height, b.header.event_log_root, b.events.clone());
                            match chain.apply(b) {
                                Ok(_) => {
                                    let _ = chain_log.append_bytes(&braw);
                                    sigil_api::height::set(witness.0);
                                            court_bridge.record_block(witness.0, witness.1, witness.2);
                                    applied += 1;
                                    backfilled += 1;
                                    if applied % 100 == 0 {
                                        let secs = t_start.elapsed().as_secs_f64().max(1e-6);
                                        eprintln!("✓ applied {} blocks ({:.1}/s) — recv {} — backfilled {} — tip H={} — buffered {}",
                                            applied, applied as f64 / secs, received, backfilled, chain.height(), pending.len());
                                    }
                                }
                                Err(e) => {
                                    eprintln!("🔴 STATE DIVERGENCE at H={} (rr-backfill) — {}", bh, e);
                                    diverged = true;
                                    fire_chain_event(
                                        "divergence",
                                        &serde_json::json!({
                                            "node": node_id,
                                            "height": bh,
                                            "from": "rr-backfill",
                                            "error": format!("{e}"),
                                            "exit_code": 78,
                                        }),
                                    );
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    })?;

    Ok(())
}

/// `sigil-node snapshot-create` — rebuild state by FULL chain.log replay (the
/// state only exists by applying blocks, so creating a snapshot out-of-band
/// costs one full replay — same as the boot this snapshot will save), then
/// write `<dir>/state-snapshot.bin` atomically. Run it once on a stopped
/// producer to convert the NEXT boot from ~35 min to seconds; after that the
/// running producer keeps the snapshot fresh every SIGIL_SNAPSHOT_EVERY blocks.
mod snapshot_cli;
pub(crate) use snapshot_cli::{run_snapshot_create, run_snapshot_info};

fn run_show_tip() -> Result<()> {
    // Phase 0: in-memory chain is empty unless this process produced it. Real
    // tip lookup goes through flux-db when storage lands.
    let chain = ChainTip::new();
    println!("height:      {}", chain.height());
    println!("parent_hash: {}", hex_full(&chain.parent_hash()));
    let r = chain.roots();
    println!("wallet_root: {}", hex_full(&r.wallet_state_root));
    println!("dex_root:    {}", hex_full(&r.dex_state_root));
    println!("event_root:  {}", hex_full(&r.event_log_root));
    println!("contract_root: {}", hex_full(&r.contract_state_root));
    Ok(())
}

fn run_mint_genesis() -> Result<()> {
    let mut chain = ChainTip::new();
    let block = build_genesis()?;
    let hash = block.hash();
    chain.apply(block)?;
    println!("✓ minted + applied genesis block");
    println!("  height: 0");
    println!("  hash:   {}", hex_full(&hash));
    println!("  tip:    height={}, parent={}", chain.height(), hex_full(&chain.parent_hash()));
    Ok(())
}

/// Demo pipeline: genesis → apply N signed txs → block 1 → apply → print tip.
/// With `broadcast=true` the block is also published on the /sigil/g0/blocks
/// gossipsub topic before exit. Phase 0 only; real producer loop comes with
/// mempool + consensus crates.
fn run_produce_block(tx_file: &str, broadcast: bool, dry_run: bool) -> Result<()> {
    // 1. Genesis.
    let mut chain = ChainTip::new();
    let genesis = build_genesis()?;
    let genesis_hash = genesis.hash();
    chain.apply(genesis).context("applying genesis")?;

    // 2. Load the signed-tx batch.
    let bytes = std::fs::read(tx_file)
        .with_context(|| format!("reading tx file {}", tx_file))?;
    let signed_txs: Vec<SignedTx> = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing JSON Vec<SignedTx> from {}", tx_file))?;

    // 3. Dry-run pass: apply each tx against a forward-progressing snapshot so
    //    that later txs see the effects of earlier ones (the chokepoint
    //    clears block_events between commits, which is fine — we track them
    //    separately for the eventual block commit).
    let mut staging = chain.state_snapshot();
    let mut all_mutations: Vec<StateMutation> = Vec::new();
    let mut all_events:    Vec<SigilEvent>    = Vec::new();
    let mut applied  = 0usize;
    let mut rejected = 0usize;

    for (i, signed) in signed_txs.iter().enumerate() {
        match apply_tx(&staging, signed) {
            Ok(result) => {
                let mini = StateTransition {
                    at_height: 1,
                    mutations: result.mutations.clone(),
                };
                sigil_state::commit_state_transition(&mut staging, &mini, 1)
                    .map_err(|e| anyhow!("staging commit on tx #{}: {}", i, e))?;
                all_mutations.extend(result.mutations);
                all_events.extend(result.events);
                applied += 1;
            }
            Err(e) => {
                eprintln!("⚠ tx #{} rejected: {}", i, e);
                rejected += 1;
            }
        }
    }

    if applied == 0 {
        return Err(anyhow!(
            "no applicable txs in batch ({} rejected, 0 applied) — refusing to mint empty block 1",
            rejected
        ));
    }

    // 4. Canonical commit on a fresh-from-tip clone to get the block's roots:
    //    a single commit replays all mutations together, so all PushEventHash
    //    mutations land in the same block_events vec before the event_log_root
    //    is computed.
    let mut canonical = chain.state_snapshot();
    let final_transition = StateTransition {
        at_height: 1,
        mutations: all_mutations,
    };
    let roots = sigil_state::commit_state_transition(&mut canonical, &final_transition, 1)
        .map_err(|e| anyhow!("canonical commit: {}", e))?;

    // 5. Build + apply the block.
    let block = build_block_at(1, chain.parent_hash(), roots, final_transition, all_events.clone())?;
    let block1_hash = block.hash();

    // Build the P4-A tip-proof from the block's HEADER roots + height BEFORE
    // applying. `chain.apply` runs through `commit_state_transition`, which
    // clears block_events — so `chain.roots().event_log_root` would be zero
    // afterwards. The header values are what the producer actually attests
    // and what a joining node compares against.
    let header_roots = sigil_state::StateRoots {
        wallet_state_root:   block.header.wallet_state_root,
        dex_state_root:      block.header.dex_state_root,
        event_log_root:      block.header.event_log_root,
        contract_state_root: block.header.contract_state_root,
    };
    let tip_proof = sigil_tip_proof::TipProof::new_blake3(block.header.height, header_roots);

    // Keep a clone before move so we can broadcast it after the chain takes ownership.
    let broadcast_copy = if broadcast { Some(block.clone()) } else { None };
    chain.apply(block).context("applying block 1")?;

    println!("✓ produced + applied block 1");
    println!("  txs_in_batch:    {}", signed_txs.len());
    println!("  txs_applied:     {}", applied);
    println!("  txs_rejected:    {}", rejected);
    println!("  events_emitted:  {}", all_events.len());
    println!("  genesis_hash:    {}", hex_full(&genesis_hash));
    println!("  block1_hash:     {}", hex_full(&block1_hash));
    println!("  tip:             height={}, parent={}", chain.height(), hex_full(&chain.parent_hash()));
    let r = chain.roots();
    println!("  wallet_root:     {}", hex_full(&r.wallet_state_root));
    println!("  dex_root:        {}", hex_full(&r.dex_state_root));
    println!("  event_root:      {}", hex_full(&r.event_log_root));
    println!("  contract_root:   {}", hex_full(&r.contract_state_root));
    println!(
        "  tip_proof:       flavor={:?} fingerprint={}",
        tip_proof.flavor, hex_full(&tip_proof.fingerprint())
    );

    if let Some(b) = broadcast_copy {
        // broadcast_block builds its own tip-proof from block.header (same
        // canonical bytes the `tip_proof` above used) and publishes both on
        // TOPIC_BLOCKS + TOPIC_TIP_PROOFS in one swarm cycle.
        broadcast_block(&b, dry_run)?;
    }
    Ok(())
}

/// Spin up a short-lived flux-p2p NetworkManager, publish `block` on
/// `/sigil/g0/blocks`, wait briefly for gossip propagation, shut down.
///
/// Discovery window (5 s) gives bootstrap peers time to dial in; publish
/// window (3 s) gives gossipsub heartbeat ticks time to fan the block out
/// across the mesh. The whole thing is bounded — `produce-block --broadcast`
/// always exits within ~10 s.
fn broadcast_block(block: &Block, dry_run: bool) -> Result<()> {
    use sigil_net::{SigilNetConfig, ALL_TOPICS, NETWORK_ID_STR, TOPIC_BLOCKS, TOPIC_TIP_PROOFS};

    // Serialize FIRST — even in dry-run we want to catch wire-format bugs
    // (silent BTreeMap-tuple-key failures, u128 / arbitrary_precision drift,
    // etc.) before any network involvement. Same encoding the live publish
    // uses, so a green dry-run proves the bytes will deserialize on the
    // receiver side.
    let block_bytes = serde_json::to_vec(block).context("serializing block")?;
    let block_hash_hex = hex_full(&block.hash());

    // P4-A: also build a tip-proof and publish alongside the block on
    // `/sigil/g0/tip-proofs`. v0 uses the Blake3Fingerprint flavor — a
    // signed-shape claim of (height, network_id, 4 state roots) with BLAKE3
    // as the integrity tag. NOT adversary-resistant on its own; joining
    // nodes (P4-B `sigil-node join`) get a typo-prevention guarantee in v0,
    // upgrade to real SQIsign / STARK flavors in P4.1 / P4.2 without
    // changing the wire shape. See sigil-tip-proof::TipProof + flavor docs.
    let roots = sigil_state::StateRoots {
        wallet_state_root:   block.header.wallet_state_root,
        dex_state_root:      block.header.dex_state_root,
        event_log_root:      block.header.event_log_root,
        contract_state_root: block.header.contract_state_root,
    };
    let tip_proof = sigil_tip_proof::TipProof::new_blake3(block.header.height, roots);
    let tip_proof_bytes = tip_proof.encode_json();

    if dry_run {
        eprintln!("📡 broadcast --dry-run — wire-format pre-flight, no network");
        eprintln!(
            "   block:      height={}, hash={}, size={} bytes",
            block.header.height, block_hash_hex, block_bytes.len()
        );
        eprintln!(
            "   tip-proof:  flavor={:?}, height={}, size={} bytes",
            tip_proof.flavor, tip_proof.height, tip_proof_bytes.len()
        );
        // Roundtrip-hash assertion: if the wire encoding is lossy, the re-parsed
        // block's header will hash to a different value than the local block —
        // which would silently drop blocks on the receiver side. Catch it here.
        // Uses the same tolerant decoder the real receive path does, so this
        // check exercises exactly what a peer would run.
        let parsed: Block = chain_log::decode_record(&block_bytes)
            .context("dry-run: parsing serialized block back off the wire")?;
        let parsed_hash_hex = hex_full(&parsed.hash());
        if parsed_hash_hex != block_hash_hex {
            return Err(anyhow!(
                "dry-run wire-format check FAILED — local hash {} ≠ roundtrip hash {} (the JSON encoding is lossy)",
                block_hash_hex, parsed_hash_hex
            ));
        }
        // Same roundtrip catcher applied to the tip-proof — silent wire
        // drift here would mean joining nodes can't decode the proof,
        // defeating P4-A's purpose without any visible error. Also run the
        // producer-side verify so we catch a producer that misencodes its
        // own fingerprint before the broadcast happens.
        let parsed_tp = sigil_tip_proof::TipProof::decode_json(&tip_proof_bytes)
            .context("dry-run: parsing serialized tip-proof back from JSON")?;
        if parsed_tp.fingerprint() != tip_proof.fingerprint() {
            return Err(anyhow!(
                "dry-run tip-proof wire-format check FAILED — local fingerprint ≠ roundtrip fingerprint"
            ));
        }
        parsed_tp.verify(sigil_net::NETWORK_ID)
            .context("dry-run: producer-side verify of own tip-proof")?;
        eprintln!("✓ wire roundtrip OK — block hash + tip-proof both match (verify clean)");
        eprintln!("✓ exiting (no flux-p2p, no publish)");
        return Ok(());
    }

    let cfg = SigilNetConfig::default();
    cfg.validate()?;

    let node_id = format!(
        "sigil-{}-{}-broadcast",
        NETWORK_ID_STR,
        std::env::var("HOSTNAME").unwrap_or_else(|_| "node".into())
    );
    // Bind to an OS-picked ephemeral port — the broadcast cycle is outbound
    // only (dial bootstrap peers, publish, drop). Using the default 9501
    // would EADDRINUSE-conflict with a `sigil-node start` daemon running on
    // the same host. The override is local to this call and doesn't change
    // the default for `start`.
    let p2p_listen_port: u16 = 0;
    eprintln!("📡 broadcast — starting flux-p2p");
    eprintln!("   node_id:    {}", node_id);
    eprintln!("   p2p_port:   {} (ephemeral — outbound only)", p2p_listen_port);
    eprintln!("   peers_seed: {}", cfg.bootstrap_peers.len());

    // JSON in P0 — wire format swaps to bincode when flux-db / mempool land.
    // Keep `Block` as the published unit so a receiver can validate without
    // re-fetching the transition + events separately. (Already serialized
    // above; reusing block_bytes for the publish.)
    eprintln!(
        "   block:      height={}, hash={}, size={} bytes",
        block.header.height, block_hash_hex, block_bytes.len()
    );

    let net_config = flux_p2p::NetworkConfig {
        node_id: node_id.clone(),
        listen_addr: format!("/ip4/0.0.0.0/tcp/{}", p2p_listen_port),
        bootstrap_peers: cfg.bootstrap_peers.clone(),
        dagknight_enabled: false,
        sap_enabled: true,
        x_algo_enabled: true,
        entanglement_enabled: false,
        gossipsub_topics: ALL_TOPICS.iter().map(|s| s.to_string()).collect(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("tokio runtime build")?;

    rt.block_on(async move {
        let mut mgr = flux_p2p::NetworkManager::new(net_config);
        mgr.start()
            .await
            .map_err(|e| anyhow!("flux-p2p start: {}", e))?;
        eprintln!("✓ flux-p2p started (ephemeral port)");

        // Peer-discovery window — gossipsub needs at least one mesh peer for
        // a publish to escape. Bounded — even a single peer is enough.
        let discovery = std::time::Duration::from_secs(5);
        let started = std::time::Instant::now();
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
        loop {
            tick.tick().await;
            let sum = mgr.summary();
            if sum.peer_count > 0 {
                eprintln!("✓ peer mesh up — peers={}", sum.peer_count);
                break;
            }
            if started.elapsed() > discovery {
                eprintln!(
                    "⚠ no peers after {}s — publishing anyway (will reach the mesh once peers dial in)",
                    discovery.as_secs()
                );
                break;
            }
        }

        if let Err(e) = mgr.publish(TOPIC_BLOCKS, block_bytes) {
            return Err(anyhow!("publish on {}: {}", TOPIC_BLOCKS, e));
        }
        eprintln!("📤 published on {} — block hash {}", TOPIC_BLOCKS, block_hash_hex);

        // P4-A: tip-proof publish — concurrent with the block on the same
        // network cycle. Receivers on /sigil/g0/tip-proofs see the proof
        // before / alongside the block; joining nodes (P4-B `sigil-node
        // join`) can decide to trust the tip without ever subscribing to
        // /sigil/g0/blocks.
        if let Err(e) = mgr.publish(TOPIC_TIP_PROOFS, tip_proof_bytes) {
            return Err(anyhow!("publish on {}: {}", TOPIC_TIP_PROOFS, e));
        }
        eprintln!(
            "📤 published on {} — flavor={:?}, height={}",
            TOPIC_TIP_PROOFS, tip_proof.flavor, tip_proof.height
        );

        // Propagation window — let the gossipsub heartbeat (default 1 s) fan
        // the messages out to mesh neighbors before we drop the swarm.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;

        let _ = mgr.stop().await;
        eprintln!("⏹ flux-p2p stopped — broadcast cycle complete");
        Ok::<(), anyhow::Error>(())
    })?;

    Ok(())
}

/// Build a non-genesis block at the given height with declared roots and a
/// pre-batched transition. Producer/crypto fields still stubbed in P0.
fn build_block_at(
    height: u64,
    parent_hash: BlockHash,
    roots: StateRoots,
    transition: StateTransition,
    events: Vec<SigilEvent>,
) -> Result<Block> {
    let producer = [0u8; 32];
    let nonce = SqiSignature::from_array([0u8; SQISIGN_L5_LEN]);

    let mut h = blake3::Hasher::new();
    h.update(&parent_hash);
    h.update(nonce.as_bytes());
    let vdf_input = *h.finalize().as_bytes();

    let header = SigilBlockHeaderV0 {
        version: HEADER_VERSION,
        network_id: NETWORK_ID,
        height,
        parent_hash,
        merge_parents: vec![],
        timestamp_ms: now_ms(),

        nonce_sqisign: nonce,
        vdf_input,
        vdf_proof: WesolowskiProof { y: vec![], pi: vec![], t: 0 },
        difficulty: 0,

        wallet_state_root: roots.wallet_state_root,
        dex_state_root: roots.dex_state_root,
        event_log_root: roots.event_log_root,
        contract_state_root: roots.contract_state_root,

        state_transition_proof: StarkProof {
            bytes: vec![],
            public_inputs_hash: [0u8; 32],
        },
        txs_merkle_root: [0u8; 32],
        tx_count: 0,

        fluxc_artifact_proof: ProofBundle {
            artifact_blake3: [0u8; 32],
            sqisign_sig: vec![],
            sqisign_pubkey: vec![],
            settle_tx: None,
        },

        sig_scheme: SigScheme::SqiSign5,
        producer,
        producer_sig: SignatureBytes(vec![0u8; SQISIGN_L5_LEN]),
        // build_block_at has no live Braid/DAG context — informational field.
        topology_commitment: None,
        // P0 helper (declared roots, stubbed crypto): never used at/after the fifth-root gate —
        // `precheck` refuses a gated header without the root, so this stays honest.
        shielded_pool_root: None,
        extensions: Vec::new(),
    };

    Ok(Block { header, transition, events, txs: vec![] })
}

// 2026-08-23: DEMO_WALLET / DEMO_INITIAL_BALANCE / GENESIS_AI_ENDOWMENT /
// GENESIS_AI_WALLETS / MASTER_WALLET_GENESIS / GENESIS_TIMESTAMP_MS / build_genesis()
// moved to `genesis.rs` so sigil-top's `producer` feature can share the REAL genesis
// construction instead of a hand-ported duplicate. Re-exported here so every existing
// main.rs call site keeps compiling unchanged.
use genesis::{
    build_genesis, DEMO_INITIAL_BALANCE, DEMO_WALLET, GENESIS_AI_ENDOWMENT, GENESIS_AI_WALLETS,
    GENESIS_TIMESTAMP_MS, MASTER_WALLET_GENESIS,
};
// 2026-08-23: dag_seed_braid / dag_build_frontier / dag_drain_apply / pending_insert /
// dag_store_body / prune_mint_hash_tracking / compute_topology_commitment /
// window_is_complete / topology_commit_hash + their consts moved to `dag.rs`;
// mint_next_block moved to `mint.rs`. Re-exported here so every existing main.rs
// call site keeps compiling unchanged — see `producer/dag.rs` and `producer/mint.rs`
// in sigil-top for the shared consumer this move exists for.
use dag::{
    dag_carried_counts, drop_carried,
    compute_topology_commitment, dag_drain_apply, dag_seed_braid,
    body_use, dag_store_body, dag_store_body_ranked, pending_insert, prune_mint_hash_tracking, topology_commit_hash,
    window_is_complete, MINT_HASH_TRACKING_CAP, PENDING_MAX_AHEAD, PENDING_MAX_ENTRIES,
    TOPOLOGY_COMMITMENT_WINDOW,
};
use mint::mint_next_block;
#[cfg(test)]
use mint::mint_next_block_with_schedule;
// 2026-08-26 REVERTED (production stall, this session): the frontier-memo
// adoption above this comment stalled the live producer within ~2 minutes of
// boot — zero blocks minted, sustained high CPU, `/mining/challenge` 503ing —
// the EXACT symptom `frontier.rs`'s own module doc records for the 2026-08-23
// attempt at this same optimization ("stopped block production dead... rolled
// back"). Confirmed by reverting this one call site back to the plain,
// O(window) `dag_build_frontier` with no other change: production resumed.
// `dag_build_frontier_memo` is NOT deleted — it stays chronos-validated and
// available in `frontier.rs` for a slower, deliberate re-adoption once
// whatever broke it this time (very possibly its interaction with the
// separate, uncommitted `evict_stale_pending` braid.rs work sitting in this
// same tree today) is understood. Re-adopting it live without that
// understanding would just reproduce tonight's outage a third time.
use frontier::dag_build_frontier;

// near_miss_credit / SOLVE_SCAN_MAX / take_creditable_solve now live ONLY in
// solve_credit.rs (shared with sigil-top's producer) — see that module.
// Declared once, `pub mod solve_credit;` at the top of this file (2026-10-20).
pub(crate) use solve_credit::take_creditable_solve;

/// Build (or REBUILD — the wedge self-heal) a braid seeded from the local
/// chain's in-RAM window. A pruned window (base > 0) anchors the braid at the
/// oldest in-RAM block via `Braid::new_with_base` — trusted because this node
/// applied it through the state chokepoint — so seeds chain cleanly instead
/// of parking against unknown pre-window ancestry.
// dag_seed_braid / dag_build_frontier / dag_drain_apply moved to dag.rs (2026-08-23) —
// see the `use dag::{...}` re-export near their old call sites.

/// This process's real memory ceiling, in bytes — cgroup v2, then v1, then
/// total system RAM as the fallback.
///
/// Exists so the serve caches size themselves OUT OF THE BOX. The producer runs
/// under a systemd cgroup with `MemoryHigh`/`MemoryMax`, and exceeding
/// `MemoryHigh` does not merely slow it down: the kernel parks the process in
/// UNINTERRUPTIBLE SLEEP (`mem_cgroup_handle_over_high`). Observed live
/// 2026-08-23 — block production stopped, 174 inbound connections went
/// unaccepted, every client reported `peers 0`, and nothing was logged for
/// minutes, all while the host still had 25 GiB free. A cache budget derived
/// from the ceiling the kernel will actually enforce is the difference between
/// "sized for this machine" and "sized for the machine the developer had".
/// Accumulates elapsed time into a counter when dropped — so a phase that has
/// many early-`continue` exit paths (like the serve arm) is still measured
/// correctly on every path, including the throttled ones.
struct ServeTimer<'a> {
    start: std::time::Instant,
    acc: &'a std::sync::atomic::AtomicU64,
}
impl Drop for ServeTimer<'_> {
    fn drop(&mut self) {
        self.acc.fetch_add(
            self.start.elapsed().as_micros() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

mod mem_ceiling;
pub(crate) use mem_ceiling::detect_memory_ceiling_bytes;

/// Extra live blocks (beyond the raw `TOPOLOGY_COMMITMENT_WINDOW`) this node
/// must have personally witnessed via the gossipsub live-block path before
/// `verify_topology_on_receipt` will compare anything. Pure slack against
/// off-by-one boundary effects right at the window edge; not load-bearing.
// QTFT topology verification + peer-producer affinity extracted to topology.rs
// (god-file split). Re-exported so run_start's calls stay unqualified.
mod topology;
pub(crate) use topology::{
    verify_topology_on_receipt, PeerProducerAffinity, TopoVerdict, TopologyStats,
    TOPOLOGY_VERIFY_HISTORY_MARGIN,
};

// mint_next_block() moved to mint.rs (2026-08-23) — see the `use mint::mint_next_block`
// near DEMO_WALLET's old site above.

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Choose the libp2p listen multiaddr based on the active transport.
///
/// - `Direct`: `/ip4/0.0.0.0/tcp/<port>` — open to all interfaces.
/// - `WireGuard{iface}` / `WireGuardThenTor{iface}`: prefer
///   `$SIGIL_WG_LISTEN_ADDR` if the operator set it (e.g. the WG-side
///   address); otherwise fall back to `/ip4/127.0.0.1/tcp/<port>` so the
///   misconfiguration is loud rather than silently re-exposing to 0.0.0.0.
/// - `Tor`: bind only on loopback — outbound dials should go through Arti.
fn resolve_listen_addr(t: &sigil_net::SigilTransport, port: u16) -> String {
    use sigil_net::{SigilTransport, WG_LISTEN_ADDR_ENV};
    match t {
        SigilTransport::Direct => format!("/ip4/0.0.0.0/tcp/{port}"),
        SigilTransport::WireGuard { .. } | SigilTransport::WireGuardThenTor { .. } => {
            std::env::var(WG_LISTEN_ADDR_ENV)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("/ip4/127.0.0.1/tcp/{port}"))
        }
        SigilTransport::Tor => format!("/ip4/127.0.0.1/tcp/{port}"),
    }
}

#[cfg(test)]
mod listen_addr_tests {
    use super::resolve_listen_addr;
    use sigil_net::SigilTransport;
    #[test]
    fn only_direct_binds_public() {
        // SECURITY invariant: Direct exposes 0.0.0.0 (the node is meant to be dialed);
        // Tor stays on 127.0.0.1. A regression that bound a private transport to 0.0.0.0
        // would silently expose a node meant to be reachable only over its tunnel.
        assert_eq!(resolve_listen_addr(&SigilTransport::Direct, 9501), "/ip4/0.0.0.0/tcp/9501");
        assert_eq!(resolve_listen_addr(&SigilTransport::Tor, 9501), "/ip4/127.0.0.1/tcp/9501");
    }
}

/// Env var overrides for `wg-up`. The defaults work for single-machine
/// dev mode; multi-node operators MUST set SIGIL_WG_ADDRESS per node or
/// the mesh will silently overlap on `10.42.0.1/16`.
const WG_LISTEN_PORT_ENV: &str = "SIGIL_WG_LISTEN_PORT";
const WG_ADDRESS_ENV: &str     = "SIGIL_WG_ADDRESS";

mod wg_cli;
pub(crate) use wg_cli::{run_wg_add_peer, run_wg_down, run_wg_list_peers, run_wg_up};

// hex_full + hex_short_block extracted to hex_fmt.rs (god-file split, 2026-09-01),
// re-exported so all call sites are unchanged.
mod hex_fmt;
pub(crate) use hex_fmt::{hex_full, hex_short_block};
mod wg_manifest;
pub(crate) use wg_manifest::{
    load_or_generate_wg_key, load_peers_manifest, peers_manifest_path, save_peers_manifest,
};

/// Fire-and-forget chain event to `SIGIL_WEBHOOK_URL` so observers (the flux
/// MCP webhook collector, a dashboard, an agent) get block-accept /
/// divergence events PUSHED instead of grepping logs. No-op when the env var
/// is unset. Uses `curl` (same dep-free pattern as sigil-updater's
/// CurlFetcher) and spawns without waiting — chain progress never blocks on a
/// slow webhook endpoint.
fn fire_chain_event(event: &str, payload: &serde_json::Value) {
    let url = match std::env::var("SIGIL_WEBHOOK_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => return,
    };
    let body = serde_json::json!({
        "event": event,
        // Derive from the real network id, never a hardcoded literal — this
        // field said "sigil-g0" for the whole g2 lifetime, so every webhook
        // observer (the flux MCP collector, dashboards) was told the wrong
        // chain generation. 2026-09-08.
        "network": sigil_net::NETWORK_ID_STR,
        "ts_ms": now_ms(),
        "data": payload,
    });
    let body_str = body.to_string();
    // Spawn detached; ignore the handle. A failed POST must never stall or
    // crash the node — chain safety doesn't depend on observability delivery.
    let _ = std::process::Command::new("curl")
        .args([
            "-s", "-m", "5", "-X", "POST",
            "-H", "Content-Type: application/json",
            "-d", &body_str,
            &url,
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

// hex_short_block moved to hex_fmt.rs (see the `mod hex_fmt` re-export above).

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genesis_passes_precheck() {
        let g = build_genesis().unwrap();
        assert_eq!(g.header.height, 0);
        g.header.precheck().expect("genesis must precheck-clean");
    }

    #[test]
    fn genesis_roots_match_after_apply() {
        let mut chain = ChainTip::new();
        let g = build_genesis().unwrap();
        let block_hash = g.hash();
        chain.apply(g).expect("genesis applies cleanly");
        assert_eq!(chain.height(), 1);
        assert_eq!(chain.parent_hash(), block_hash);
    }

    /// P5-MW: genesis transition must emit `SetMasterWallet`. After
    /// `mint-genesis`, `state.master_wallet()` is `Some(MASTER_WALLET_GENESIS)` —
    /// sigil-bank has operator-authority context from height 0 with no
    /// post-genesis tx needed. This locks the wiring; if a future refactor
    /// drops the `SetMasterWallet` mutation from `build_genesis`, this test
    /// fails loudly.
    #[test]
    fn genesis_sets_master_wallet() {
        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).expect("genesis applies");
        let mw = chain.state_snapshot().master_wallet();
        assert_eq!(
            mw,
            Some(MASTER_WALLET_GENESIS),
            "build_genesis must emit StateMutation::SetMasterWallet(MASTER_WALLET_GENESIS)"
        );
    }

    /// END-TO-END: a real `mint_next_block()` call with a verified multi-wallet
    /// solve actually credits the pool-share split, not just the isolated
    /// `coinbase::split_coinbase_mutations` unit — proves the WIRING (the part
    /// unique to this integration, since the math itself is unit-tested in
    /// coinbase.rs) is correct: solve.shares reaches the minted block's coinbase,
    /// and every credited wallet's balance is visible after `chain.apply()`.
    #[test]
    /// The property that unsticks a frozen resync, as arithmetic. Models the windowed fetcher:
    /// a peer can only deliver a range if it fits inside the request timeout, i.e. if the chunk is
    /// at or below `max_ok`. Anything larger fails.
    ///
    /// The OLD loop used a fixed chunk and advanced the frontier unconditionally, so once the
    /// chunk exceeded what fits, every request failed AND the gap was never revisited — the tip
    /// froze at exactly the height where that first happened. Live: happysrv stopped dead at
    /// 7,183, twice, asking for [7183..=15375] (8,193 blocks, 11.4 MB, ~9 s) against an 8 s
    /// timeout, forever.
    #[test]
    fn adaptive_fetch_unsticks_a_frozen_resync() {
        const CHUNK_MIN: u64 = 256;
        const CHUNK_MAX: u64 = 8192;

        /// Returns the tip reached after `rounds`. `max_ok` = the largest chunk the link can
        /// deliver in time.
        fn run(adaptive: bool, rewind: bool, max_ok: u64, rounds: usize, target: u64) -> u64 {
            let (mut tip, mut frontier, mut chunk) = (0u64, 0u64, CHUNK_MAX);
            for _ in 0..rounds {
                if tip >= target { break; }
                if frontier < tip { frontier = tip; }
                let from = frontier;
                let use_chunk = if adaptive { chunk.max(CHUNK_MIN) } else { CHUNK_MAX };
                let ok = use_chunk <= max_ok;
                if ok {
                    // A chain applies CONTIGUOUSLY. A range fetched beyond the tip lands in the
                    // pending buffer and moves the tip nowhere until the hole before it is
                    // filled. Modelling `tip = from + chunk` regardless (my first attempt) lets
                    // the tip teleport over gaps and hides the entire bug.
                    if from <= tip {
                        tip = (from + use_chunk).min(target);
                    }
                    if adaptive { chunk = (chunk + chunk / 4).min(CHUNK_MAX); }
                } else if adaptive {
                    chunk = (chunk / 2).max(CHUNK_MIN);
                }
                // The frontier always advanced in the old code, failure or not.
                frontier = from + use_chunk;
                if !ok && rewind { frontier = from; }
            }
            tip
        }

        // A link that can carry 2,000 blocks per request but not 8,192 — the live shape.
        let target = 100_000;

        // OLD: fixed chunk, frontier always advances. Frozen at zero progress, forever.
        assert_eq!(run(false, false, 2_000, 500, target), 0, "the old loop must freeze — it did, live");

        // Adaptive size alone, still no rewind: it finds a workable size but walks past the holes
        // it made, so the contiguous tip still cannot reach the target. Half a fix is not a fix.
        let half = run(true, false, 2_000, 500, target);
        assert!(half < target, "adaptive alone still leaves gaps ({half})");

        // BOTH: converges on a size the link can carry and re-requests what failed.
        assert_eq!(run(true, true, 2_000, 500, target), target, "both halves must reach the tip");

        // And it works on a link that is far worse than expected, down to the floor.
        assert_eq!(run(true, true, CHUNK_MIN, 2_000, 50_000), 50_000, "must survive a slow link");
    }

    /// The fairness property the backfill budget exists for, as arithmetic rather than as a
    /// hope. Models the exact admission rule at the full-block serve site: a request is served
    /// only if the GLOBAL in-flight count is under its cap AND this peer is under its own.
    ///
    /// Without the per-peer half (cap = usize::MAX) a single greedy peer takes every slot and a
    /// second peer is served ZERO times — which is precisely what stalled a fresh happysrv resync
    /// dead at height 7,183 on 2026-09-10 while Epsilon discarded 8,679 requests.
    #[test]
    fn backfill_budget_keeps_one_peer_from_starving_another() {
        use std::collections::HashMap;

        /// Returns (served_greedy, served_victim). Models the admission rule at the serve site.
        /// The greedy peer issues `burst` requests per tick and the victim one — that asymmetry
        /// IS what makes a peer greedy, and modelling both as one-per-tick (my first attempt)
        /// hides the bug entirely: with free slots available, everyone gets served and the test
        /// passes while production starves. Measured shape on 2026-09-10: one peer 453 served
        /// ranges in ten minutes, happysrv 0.
        fn simulate(global_cap: usize, per_peer_cap: usize, ticks: usize, hold: usize, burst: usize) -> (u32, u32) {
            let mut inflight: Vec<(&str, usize)> = Vec::new(); // (peer, ticks remaining)
            let (mut greedy, mut victim) = (0u32, 0u32);
            let mut admit = |inflight: &mut Vec<(&'static str, usize)>, who: &'static str| -> bool {
                let held = inflight.iter().filter(|(p, _)| *p == who).count();
                if inflight.len() >= global_cap || held >= per_peer_cap {
                    return false;
                }
                inflight.push((who, hold));
                true
            };
            for _ in 0..ticks {
                for e in inflight.iter_mut() { e.1 = e.1.saturating_sub(1); }
                inflight.retain(|e| e.1 > 0);
                // The greedy peer gets its whole burst in before the victim is heard at all.
                for _ in 0..burst {
                    if admit(&mut inflight, "greedy") { greedy += 1; }
                }
                if admit(&mut inflight, "victim") { victim += 1; }
            }
            (greedy, victim)
        }

        // The OLD behaviour: global cap only. The greedy burst takes every slot, every tick.
        let (g_old, v_old) = simulate(3, usize::MAX, 200, 3, 5);
        assert_eq!(v_old, 0, "without a per-peer budget the victim must starve — it did, live");
        assert!(g_old > 0);

        // The FIX: same global ceiling, one slot per peer. The burst buys the greedy peer nothing.
        let (g_new, v_new) = simulate(3, 1, 200, 3, 5);
        assert!(v_new > 0, "the victim must now get served");
        assert_eq!(g_new, v_new, "and a burst must not out-compete a single polite request");

        // The global ceiling is still a real ceiling — that protection must not have been traded away.
        let (g_cap, v_cap) = simulate(1, 1, 60, 3, 5);
        assert!(g_cap + v_cap <= 60 / 3 + 1, "total serves stay bounded by the global cap");
    }

    fn mint_next_block_credits_a_real_pool_share_solve() {
        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).expect("genesis applies");
        let winner: WalletId = [0x11; 32];
        let other: WalletId = [0x22; 32];
        let shares = std::collections::HashMap::from([(winner, 3u64), (other, 1u64)]);
        let solve = sigil_api::mining::AcceptedSolve {
            wallet: winner,
            height: chain.height(),
            parent_hash: chain.parent_hash(),
            nonce: 0,
            blake4_hash: 0,
            vdf: flux_vdf::VdfProof { y: vec![], pi: vec![], t: 0 },
            bits: 16,
            shares,
        };
        let reward = sigil_emission::block_reward(chain.height());
        let (block, _included_tx_hashes) = mint_next_block(&chain, Vec::new(), &[], None, Some(&solve), None, None)
            .expect("mint with a solve must succeed");
        chain.apply(block).expect("minted block applies cleanly");

        let state = chain.state_snapshot();
        let winner_bal = state.balance_of(&winner, &sigil_state::NATIVE);
        let other_bal = state.balance_of(&other, &sigil_state::NATIVE);
        let master_bal = state.balance_of(&MASTER_WALLET_GENESIS, &sigil_state::NATIVE);
        let commons_bal = state.balance_of(&sigil_bank::COMMONS_WALLET, &sigil_state::NATIVE);
        assert!(other_bal > 0, "the minority contributor must be credited");
        assert!(winner_bal > other_bal, "winner's 3x weight must pay more than other's 1x");
        assert!(master_bal > 0, "genesis already commits a master wallet — the dev fee must apply");
        assert!(commons_bal > 0, "the commons tithe must apply");
        assert_eq!(
            winner_bal + other_bal + master_bal + commons_bal,
            reward,
            "every unit of the block reward must land in exactly one of these four wallets"
        );
    }

    // ── v9: master-wallet rotation, driven through the REAL minter and the REAL follower ──

    const V9_NEW_MASTER: WalletId = [0x78u8; 32];

    fn pool_solve(chain: &ChainTip, winner: WalletId) -> sigil_api::mining::AcceptedSolve {
        sigil_api::mining::AcceptedSolve {
            wallet: winner,
            height: chain.height(),
            parent_hash: chain.parent_hash(),
            nonce: 0,
            blake4_hash: 0,
            vdf: flux_vdf::VdfProof { y: vec![], pi: vec![], t: 0 },
            bits: 16,
            shares: std::collections::HashMap::from([(winner, 1u64)]),
        }
    }

    /// The whole v9 property in one run: at the scheduled height the producer opens the block
    /// with the rotation, the SAME block's dev-fee cut already lands on the new master and
    /// nothing on the old one, and a follower applying the block agrees on all four roots.
    /// Before the height the old master is still paid — the schedule is exact, not "from now".
    #[test]
    fn scheduled_rotation_moves_the_dev_fee_in_its_own_block_and_the_follower_agrees() {
        let schedule: &[(u64, WalletId)] = &[(2, V9_NEW_MASTER)];
        let winner: WalletId = [0x11; 32];

        let mut producer = ChainTip::new();
        producer.apply(build_genesis().unwrap()).unwrap();
        let mut follower = ChainTip::new();
        follower.apply(build_genesis().unwrap()).unwrap();

        // h=1: no rotation yet — the genesis master takes the cut.
        let solve1 = pool_solve(&producer, winner);
        let (b1, _) = mint_next_block_with_schedule(&producer, Vec::new(), &[], None, Some(&solve1), None, None, schedule).unwrap();
        assert!(!matches!(b1.transition.mutations.first(), Some(StateMutation::RotateMasterWallet { .. })), "no rotation before the height");
        producer.apply_with_schedule(b1.clone(), schedule).unwrap();
        follower.apply_with_schedule(b1, schedule).unwrap();
        let old_after_1 = producer.state().balance_of(&MASTER_WALLET_GENESIS, &sigil_state::NATIVE);
        assert!(old_after_1 > 0, "genesis master is paid at h=1");
        assert_eq!(producer.state().balance_of(&V9_NEW_MASTER, &sigil_state::NATIVE), 0);

        // h=2: the scheduled height.
        let solve2 = pool_solve(&producer, winner);
        let (b2, _) = mint_next_block_with_schedule(&producer, Vec::new(), &[], None, Some(&solve2), None, None, schedule).unwrap();
        assert_eq!(
            b2.transition.mutations.first(),
            Some(&StateMutation::RotateMasterWallet { wallet: V9_NEW_MASTER }),
            "the block at the scheduled height must OPEN with the rotation"
        );
        producer.apply_with_schedule(b2.clone(), schedule).expect("producer applies its own rotation block");
        follower.apply_with_schedule(b2, schedule).expect("a follower on the same schedule agrees on all four roots");
        for (who, tip) in [("producer", &producer), ("follower", &follower)] {
            let st = tip.state();
            assert_eq!(st.master_wallet(), Some(V9_NEW_MASTER), "{who}: master rotated");
            assert_eq!(
                st.balance_of(&MASTER_WALLET_GENESIS, &sigil_state::NATIVE), old_after_1,
                "{who}: the old master must receive NOTHING from the rotation block itself"
            );
            assert!(st.balance_of(&V9_NEW_MASTER, &sigil_state::NATIVE) > 0, "{who}: the new master takes this block's cut");
        }
        assert_eq!(producer.parent_hash(), follower.parent_hash(), "same chain");

        // h=3: the rotation is durable — the next block pays the new master again, no rotation mutation.
        let solve3 = pool_solve(&producer, winner);
        let (b3, _) = mint_next_block_with_schedule(&producer, Vec::new(), &[], None, Some(&solve3), None, None, schedule).unwrap();
        assert!(!matches!(b3.transition.mutations.first(), Some(StateMutation::RotateMasterWallet { .. })));
        let new_before = producer.state().balance_of(&V9_NEW_MASTER, &sigil_state::NATIVE);
        producer.apply_with_schedule(b3.clone(), schedule).unwrap();
        follower.apply_with_schedule(b3, schedule).unwrap();
        assert!(producer.state().balance_of(&V9_NEW_MASTER, &sigil_state::NATIVE) > new_before);
        assert_eq!(producer.state().balance_of(&MASTER_WALLET_GENESIS, &sigil_state::NATIVE), old_after_1);
    }

    /// The two ways a node can be on the wrong side of a rotation, and both must be LOUD:
    /// (a) a follower whose binary has no such rotation scheduled refuses the block that
    ///     carries one (it will not pay a wallet its own code does not name);
    /// (b) a follower whose binary DOES schedule it refuses a block at that height that skipped
    ///     it (a producer cannot quietly keep paying the old master).
    #[test]
    fn rotation_mismatch_between_producer_and_follower_is_refused_not_absorbed() {
        let scheduled: &[(u64, WalletId)] = &[(1, V9_NEW_MASTER)];
        let none: &[(u64, WalletId)] = &[];
        let winner: WalletId = [0x11; 32];

        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).unwrap();
        let solve = pool_solve(&chain, winner);

        // (a) producer rotates, follower has no schedule.
        let (with_rot, _) = mint_next_block_with_schedule(&chain, Vec::new(), &[], None, Some(&solve), None, None, scheduled).unwrap();
        let mut unscheduled_follower = ChainTip::new();
        unscheduled_follower.apply(build_genesis().unwrap()).unwrap();
        let err = unscheduled_follower.apply_with_schedule(with_rot, none).unwrap_err();
        assert!(format!("{err}").contains("unscheduled master-wallet rotation"), "{err}");
        assert_eq!(unscheduled_follower.height(), 1, "the block is dropped, the tip does not move");
        assert_eq!(unscheduled_follower.state().master_wallet(), Some(MASTER_WALLET_GENESIS));

        // (b) producer skipped it, follower expects it.
        let (without_rot, _) = mint_next_block_with_schedule(&chain, Vec::new(), &[], None, Some(&solve), None, None, none).unwrap();
        let mut scheduled_follower = ChainTip::new();
        scheduled_follower.apply(build_genesis().unwrap()).unwrap();
        let err = scheduled_follower.apply_with_schedule(without_rot, scheduled).unwrap_err();
        assert!(format!("{err}").contains("must open with the scheduled master-wallet rotation"), "{err}");
        assert_eq!(scheduled_follower.height(), 1);
    }

    /// 2026-10-09 (Viktor: "undersøg hullet på g2"). The block hash covers only the header, so a
    /// body altered in transit keeps the producer's hash. The follower must refuse it WITHOUT
    /// touching its state, and the honest copy of the same block must still apply afterwards.
    /// Before the fix this measured: refused, but the fake 1e15-glyph balance stayed in the
    /// follower's state and the honest copy then failed with STATE DIVERGENCE (follower stuck).
    #[test]
    fn tampered_body_is_refused_without_touching_state() {
        let winner: WalletId = [0x11; 32];
        let attacker: WalletId = [0xEE; 32];
        let none: &[(u64, WalletId)] = &[];
        let mut producer = ChainTip::new();
        producer.apply(build_genesis().unwrap()).unwrap();
        let solve = pool_solve(&producer, winner);
        let (honest, _) = mint_next_block_with_schedule(&producer, Vec::new(), &[], None, Some(&solve), None, None, none).unwrap();

        let mut tampered = honest.clone();
        tampered.transition.mutations.push(StateMutation::SetBalance {
            wallet: attacker, token: sigil_state::NATIVE, amount: 1_000_000_000_000_000,
        });
        assert_eq!(tampered.hash(), honest.hash(), "the block hash covers the header only");

        let mut follower = ChainTip::new();
        follower.apply(build_genesis().unwrap()).unwrap();
        let before = follower.state().roots();
        let err = follower.apply(tampered.clone()).unwrap_err();
        assert!(format!("{err}").contains("STATE DIVERGENCE"), "{err}");
        assert_eq!(follower.height(), 1, "the refused block does not move the tip");
        assert_eq!(follower.state().roots(), before, "a refused block leaves no trace in the state");
        assert_eq!(follower.state().balance_of(&attacker, &sigil_state::NATIVE), 0);

        // The same tampered body again (a retry on the next settle pass) changes nothing either.
        assert!(follower.apply(tampered).is_err());
        assert_eq!(follower.state().roots(), before);

        // And the honest copy of the very same block applies cleanly afterwards.
        follower.apply(honest.clone()).expect("honest copy applies after a refused tampered copy");
        let mut clean = ChainTip::new();
        clean.apply(build_genesis().unwrap()).unwrap();
        clean.apply(honest).unwrap();
        assert_eq!(follower.state().roots(), clean.state().roots(), "same state as a node that only saw the honest copy");
        assert_eq!(follower.height(), 2);
    }

    /// A transition that fails HALFWAY (an earlier mutation applied, a later one refused by the
    /// chokepoint) must not leak the earlier one into the follower's state either.
    #[test]
    fn half_applied_body_leaves_no_trace() {
        let winner: WalletId = [0x11; 32];
        let none: &[(u64, WalletId)] = &[];
        let mut producer = ChainTip::new();
        producer.apply(build_genesis().unwrap()).unwrap();
        let solve = pool_solve(&producer, winner);
        let (honest, _) = mint_next_block_with_schedule(&producer, Vec::new(), &[], None, Some(&solve), None, None, none).unwrap();
        let mut broken = honest.clone();
        // a valid first mutation, then one the chokepoint refuses (the master wallet is already set)
        broken.transition.mutations.insert(0, StateMutation::SetBalance { wallet: [0xAB; 32], token: sigil_state::NATIVE, amount: 7 });
        broken.transition.mutations.push(StateMutation::SetMasterWallet { wallet: [0xCD; 32] });

        let mut follower = ChainTip::new();
        follower.apply(build_genesis().unwrap()).unwrap();
        let before = follower.state().roots();
        let err = follower.apply(broken).unwrap_err();
        assert!(format!("{err}").contains("state commit failed"), "{err}");
        assert_eq!(follower.state().roots(), before);
        assert_eq!(follower.state().balance_of(&[0xAB; 32], &sigil_state::NATIVE), 0);
        follower.apply(honest).expect("honest copy still applies");
    }

    #[test]
    fn tampered_block_fails_to_apply() {
        let mut chain = ChainTip::new();
        let mut g = build_genesis().unwrap();
        // Pretend the producer claimed a different wallet root than reality.
        g.header.wallet_state_root = [42u8; 32];
        let err = chain.apply(g).unwrap_err();
        assert!(format!("{}", err).contains("STATE DIVERGENCE"));
    }

    #[test]
    fn cant_apply_two_genesis_blocks() {
        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).unwrap();
        let err = chain.apply(build_genesis().unwrap()).unwrap_err();
        assert!(format!("{}", err).contains("height mismatch"));
    }

    #[test]
    fn produce_block_with_real_signed_tx_advances_tip() {
        use sigil_header::{SqiSignature, SQISIGN_L5_LEN};
        use sigil_tx::{apply_tx, SigilTx, SignedTx};
        use sigil_state::StateTransition;

        // Genesis: seeds DEMO_WALLET with DEMO_INITIAL_BALANCE.
        let mut chain = ChainTip::new();
        let g = build_genesis().unwrap();
        chain.apply(g).unwrap();
        let pre_root = chain.roots().wallet_state_root;

        // One Send from DEMO_WALLET to a fresh recipient.
        let bob = [0x07u8; 32];
        let signed = SignedTx {
            tx: SigilTx::Send {
                from: DEMO_WALLET,
                to: bob,
                amount: 500,
                token: [0u8; 32],
                fee: 1,
            },
            from_pubkey: DEMO_WALLET,
            nonce: 0,
            sig_scheme: SigScheme::SqiSign5,
            sig: SignatureBytes(vec![0u8; SQISIGN_L5_LEN]),
            // apply_tx prechecks only; this test never calls verify_signature.
            pubkey: sigil_header::PubKeyBytes(Vec::new()),
        };

        // g2 genesis carries NO premine (supply at H=0 is 0 — see genesis.rs), so
        // DEMO_WALLET starts empty and nothing could be spent. Credit it in the
        // staging state, standing in for the coinbase that funds a spender on the
        // real chain, so the Send has balance to move. This is a pipeline test
        // (does producing a block with a real signed tx advance the tip), not a
        // conservation test — that lives in sigil-tx / the coinbase suite.
        let mut staging = chain.state_snapshot();
        let seed = StateTransition {
            at_height: 1,
            mutations: vec![sigil_state::StateMutation::SetBalance {
                wallet: DEMO_WALLET,
                token: [0u8; 32],
                amount: DEMO_INITIAL_BALANCE,
            }],
        };
        sigil_state::commit_state_transition(&mut staging, &seed, 1).unwrap();
        let r = apply_tx(&staging, &signed).expect("Send should apply");
        let final_t = StateTransition { at_height: 1, mutations: r.mutations };

        // Canonical commit on a fresh clone to get the block's roots.
        let mut canonical = chain.state_snapshot();
        let roots = sigil_state::commit_state_transition(&mut canonical, &final_t, 1).unwrap();

        let block = build_block_at(1, chain.parent_hash(), roots, final_t, r.events.clone()).unwrap();
        chain.apply(block).expect("block 1 should apply");

        assert_eq!(chain.height(), 2, "tip should advance to height 2");
        assert_ne!(
            chain.roots().wallet_state_root, pre_root,
            "Send must mutate the wallet root"
        );
    }

    #[test]
    fn self_mined_block_is_really_signed_and_verifies_at_activation() {
        // The full, REAL path Epsilon runs once SIGIL_PRODUCER_SIGNING_SEED_HEX
        // is configured: mint_next_block (production code, solve=None — the
        // self-mined/no-external-miner path) → the resulting header must
        // carry a genuine Ed25519 signature that verify_at_height() accepts
        // AT the real activation height (H1_PRODUCER_SIG_ACTIVATION_HEIGHT).
        // Not a unit test of the crypto in isolation — this exercises the
        // exact function the live node calls.
        let _guard = crate::producer_signing::locked();
        let seed = [42u8; 32];
        std::env::set_var("SIGIL_PRODUCER_SIGNING_SEED_HEX", hex::encode(seed));

        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).unwrap();

        let (block, _included) = mint_next_block(&chain, vec![], &[], None, None, None, None)
            .expect("self-mined block should mint");

        assert_eq!(block.header.sig_scheme, SigScheme::Ed25519Hot, "self-mined + configured key => real scheme");
        assert_ne!(block.header.producer, [0u8; 32], "producer must be the configured wallet, not the old placeholder");
        block.header.verify_producer_sig().expect("mint_next_block's signature must actually verify");
        block
            .header
            .verify_at_height(sigil_header::H1_PRODUCER_SIG_ACTIVATION_HEIGHT)
            .expect("must pass verify_at_height at the real, configured activation height");

        // And it applies cleanly through the real chain, same as any block.
        chain.apply(block).expect("signed self-mined block applies normally");
        assert_eq!(chain.height(), 2);

        std::env::remove_var("SIGIL_PRODUCER_SIGNING_SEED_HEX");
    }

    #[test]
    fn build_block_at_rejects_at_wrong_parent() {
        // Building a block 1 over a parent_hash that doesn't match the chain's
        // genesis tip → chain.apply rejects (parent_hash mismatch).
        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).unwrap();
        let bogus_parent = [0xABu8; 32];

        let mut staging = chain.state_snapshot();
        let empty_t = sigil_state::StateTransition { at_height: 1, mutations: vec![] };
        let roots = sigil_state::commit_state_transition(&mut staging, &empty_t, 1).unwrap();
        let block = build_block_at(1, bogus_parent, roots, empty_t, vec![]).unwrap();
        let err = chain.apply(block).unwrap_err();
        assert!(format!("{}", err).contains("parent_hash mismatch"));
    }

    /// End-to-end RAM-window pruning: applying past `chain::WINDOW` blocks must
    /// drop the oldest from RAM (advancing `window_base`) WITHOUT corrupting
    /// `height()` — the memory bound that lets the chain grow without OOM while
    /// the tip stays accurate. Old heights vanish from RAM (served from the
    /// on-disk chain-log instead); the tip stays resident.
    #[test]
    fn window_prunes_old_blocks_but_height_stays_correct() {
        let mut chain = ChainTip::new();
        chain.apply(build_genesis().unwrap()).unwrap(); // genesis at height 0
        let extra = crate::chain::WINDOW as u64 + 5; // overflow the window
        for h in 1..=extra {
            let mut staging = chain.state_snapshot();
            let t = sigil_state::StateTransition { at_height: h, mutations: vec![] };
            let roots = sigil_state::commit_state_transition(&mut staging, &t, h).unwrap();
            let block = build_block_at(h, chain.parent_hash(), roots, t, vec![]).unwrap();
            chain.apply(block).unwrap();
        }
        let total = extra + 1; // genesis + extra blocks
        assert_eq!(chain.height(), total, "height must still count pruned blocks");
        assert!(chain.window_base() > 0, "oldest blocks must have been pruned from RAM");
        assert_eq!(chain.window_base(), total - crate::chain::WINDOW as u64, "window holds exactly WINDOW blocks");
        assert!(chain.get(0).is_none(), "pruned genesis is gone from RAM");
        let tip_height = chain.height() - 1;
        assert!(chain.get(tip_height).is_some(), "the tip block stays resident in RAM");
    }
}

#[cfg(test)]
mod dag_wiring_tests {
    //! S5b-lite (design §4): the SIGIL_DAG=1 spine-apply eligibility logic —
    //! three consensus-valid blocks driven through a REAL `Braid` and the REAL
    //! `ChainTip::apply` chokepoint, delivered in worst-case (children-first)
    //! order. No node boot, no networking, no new dev-deps.
    use super::*;

    /// 2026-10-17: a vote hold ends after the limit on the SAME pending floor; a new floor
    /// restarts the clock; a zero limit never expires.
    #[test]
    fn a_vote_hold_expires_on_a_stuck_floor_and_restarts_on_a_new_one() {
        use std::time::Duration;
        let t0 = std::time::Instant::now();
        let lim = Duration::from_secs(60);
        assert!(!hold_clock_expired(Some(5), t0, lim));
        assert!(!hold_clock_expired(Some(5), t0 + Duration::from_secs(59), lim));
        assert!(hold_clock_expired(Some(5), t0 + Duration::from_secs(61), lim));
        assert!(!hold_clock_expired(Some(6), t0 + Duration::from_secs(62), lim), "new floor, new clock");
        assert!(hold_clock_expired(Some(6), t0 + Duration::from_secs(123), lim));
        assert!(!hold_clock_expired(Some(6), t0 + Duration::from_secs(999), Duration::ZERO), "0 = never");
    }

    /// 2026-10-17: a full body store drops a block the braid does not know, then one still
    /// waiting for parents (newest first), and only then the LOWEST held block. The old rule
    /// (always lowest) threw away the unsettled blocks settlement needs next during a stall.
    #[test]
    fn a_full_body_store_keeps_the_lowest_held_blocks() {
        let mut builder = ChainTip::new();
        let g = build_genesis().expect("genesis");
        let mut blocks = vec![g.clone()];
        builder.apply(g).expect("apply genesis");
        for _ in 0..3 {
            let (b, _) = mint_next_block(&builder, vec![], &[], None, None, None, None).expect("mint");
            blocks.push(b.clone());
            builder.apply(b).expect("apply");
        }
        let [b0, b1, b2, b3] = [0, 1, 2, 3].map(|i| blocks[i].hash());
        let mut bodies = std::collections::HashMap::new();
        for b in &blocks {
            bodies.insert(b.hash(), b.clone());
        }
        // b3 unknown to the braid, b2 parked, b0/b1 held → b3 goes first.
        let uses = |u3: dag::BodyUse| move |h: &BlockHash| {
            if *h == b3 { u3 } else if *h == b2 { dag::BodyUse::Parked } else { dag::BodyUse::Held }
        };
        assert_eq!(dag::body_to_evict(&bodies, &uses(dag::BodyUse::Unknown)), Some(b3));
        // b3 and b2 both parked → the newest of them, b3.
        assert_eq!(dag::body_to_evict(&bodies, &uses(dag::BodyUse::Parked)), Some(b3));
        // Everything held → the old rule, lowest first.
        assert_eq!(dag::body_to_evict(&bodies, &|_: &BlockHash| dag::BodyUse::Held), Some(b0));
        // Through the store: cap 4, a fifth block arrives while b2 is parked → b2 is dropped.
        let (extra, _) = mint_next_block(&builder, vec![], &[], None, None, None, None).expect("mint");
        let eh = extra.hash();
        dag_store_body_ranked(&mut bodies, 4, eh, extra, &|h: &BlockHash| {
            if *h == b2 { dag::BodyUse::Parked } else { dag::BodyUse::Held }
        });
        assert!(bodies.contains_key(&b0) && bodies.contains_key(&b1) && bodies.contains_key(&eh));
        assert!(!bodies.contains_key(&b2), "the parked block went, not the lowest held one");
    }

    /// 2026-10-09: the gossip path caches a block's received bytes (`chain_log::remember_raw`)
    /// BEFORE the braid's duplicate check, and settlement used to persist the cached bytes for the
    /// body it applied. Measured before the fix: a tampered copy arriving AFTER the honest one was
    /// what chain.log got, while the honest body was applied — and a replay (restart) stopped at
    /// that height with STATE DIVERGENCE. chain.log must hold exactly what was applied.
    #[test]
    fn tampered_copy_never_reaches_chain_log() {
        let mut builder = ChainTip::new();
        let g = build_genesis().expect("genesis");
        builder.apply(g.clone()).expect("apply genesis");
        let (b1, _) = mint_next_block(&builder, vec![], &[], None, None, None, None).expect("mint");
        let mut tampered = b1.clone();
        tampered.transition.mutations.push(StateMutation::SetBalance {
            wallet: [0xEE; 32], token: sigil_state::NATIVE, amount: 1_000_000_000_000_000,
        });
        assert_eq!(tampered.hash(), b1.hash());

        let mut chain = ChainTip::new();
        let mut braid = Braid::new(BraidConfig { final_depth: 0, ..BraidConfig::default() });
        let mut dag_bodies = std::collections::HashMap::new();
        let mut mint_hash_to_tx_hashes = std::collections::HashMap::new();
        let send_bridge = sigil_api::send::SendBridge::new();
        let bridge_bridge = sigil_api::bridge::BridgeBridge::new(None, None);
        let dex_bridge = sigil_api::dex::DexBridge::new();
        let usds_bridge = sigil_api::usds::UsdsBridge::new();
        let usds_polygon_bridge = sigil_api::usds_bridge::UsdsBridgeBridge::new(None, None);
        let shielded_bridge = sigil_api::shielded::ShieldedBridge::new();
        let nation_bridge = sigil_api::nation::NationBridge::new();
        let mut persisted: Vec<Vec<u8>> = Vec::new();

        // genesis
        braid.insert(BlockView::from(&g.header));
        dag_store_body(&mut dag_bodies, 32, g.hash(), g.clone());
        // b1, exactly as the gossip arm does it: remember the bytes, then insert + store.
        chain_log::remember_raw(b1.hash(), chain_log::encode_record(&b1).unwrap());
        assert!(matches!(braid.insert(BlockView::from(&b1.header)), InsertOutcome::Inserted { .. }));
        dag_store_body(&mut dag_bodies, 32, b1.hash(), b1.clone());
        // the tampered copy arrives LATER: bytes remembered first, then the insert is a duplicate.
        chain_log::remember_raw(tampered.hash(), chain_log::encode_record(&tampered).unwrap());
        assert!(matches!(braid.insert(BlockView::from(&tampered.header)), InsertOutcome::Duplicate));

        let (a, _s, f) = dag_drain_apply(&mut braid, &mut dag_bodies, &mut chain, &mut |braw| {
            persisted.push(braw.to_vec());
        }, &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
           &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
        assert_eq!((a, f), (2, 0), "genesis + the honest b1 applied");
        assert_eq!(persisted.len(), 2);
        let rec1 = chain_log::decode_record(&persisted[1]).unwrap();
        assert_eq!(rec1, b1, "chain.log holds the body that was applied, not the later copy");
        // a restart replays the log to the same tip
        let mut replay = ChainTip::new();
        for r in &persisted {
            replay.apply(chain_log::decode_record(r).unwrap()).expect("replay applies every persisted record");
        }
        assert_eq!(replay.height(), chain.height());
        assert_eq!(replay.state().roots(), chain.state().roots());
    }

    /// 2026-10-09 (M0b): a tampered body that arrives FIRST used to leave the follower stuck — it
    /// failed to apply on every pass and every later copy of the same header was a braid
    /// "duplicate" and dropped. Now it is evicted, its header is wanted again, the honest copy of
    /// the same header is accepted, and the block settles. The tampered bytes are never stored again.
    #[test]
    fn refused_body_is_evicted_and_the_honest_copy_settles() {
        let mut builder = ChainTip::new();
        let g = build_genesis().expect("genesis");
        builder.apply(g.clone()).expect("apply genesis");
        let (b1, _) = mint_next_block(&builder, vec![], &[], None, None, None, None).expect("mint");
        let mut tampered = b1.clone();
        tampered.transition.mutations.push(StateMutation::SetBalance {
            wallet: [0xEF; 32], token: sigil_state::NATIVE, amount: 1_000_000_000_000_000,
        });
        let h1 = b1.hash();
        assert_eq!(tampered.hash(), h1);

        let mut chain = ChainTip::new();
        let mut braid = Braid::new(BraidConfig { final_depth: 0, ..BraidConfig::default() });
        let mut dag_bodies = std::collections::HashMap::new();
        let mut mint_hash_to_tx_hashes = std::collections::HashMap::new();
        let send_bridge = sigil_api::send::SendBridge::new();
        let bridge_bridge = sigil_api::bridge::BridgeBridge::new(None, None);
        let dex_bridge = sigil_api::dex::DexBridge::new();
        let usds_bridge = sigil_api::usds::UsdsBridge::new();
        let usds_polygon_bridge = sigil_api::usds_bridge::UsdsBridgeBridge::new(None, None);
        let shielded_bridge = sigil_api::shielded::ShieldedBridge::new();
        let nation_bridge = sigil_api::nation::NationBridge::new();
        let mut persisted: Vec<Vec<u8>> = Vec::new();
        let mut drain = |braid: &mut Braid, bodies: &mut std::collections::HashMap<_, _>, chain: &mut ChainTip, persisted: &mut Vec<Vec<u8>>| {
            dag_drain_apply(braid, bodies, chain, &mut |braw| persisted.push(braw.to_vec()),
                &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
                &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes)
        };

        braid.insert(BlockView::from(&g.header));
        dag_store_body(&mut dag_bodies, 32, g.hash(), g.clone());
        // the TAMPERED copy arrives first and is the one stored
        assert!(matches!(braid.insert(BlockView::from(&tampered.header)), InsertOutcome::Inserted { .. }));
        dag_store_body(&mut dag_bodies, 32, h1, tampered.clone());
        let (a, _, f) = drain(&mut braid, &mut dag_bodies, &mut chain, &mut persisted);
        assert_eq!((a, f), (1, 1), "genesis applied, the tampered b1 refused");
        assert_eq!(chain.height(), 1);
        assert!(!dag_bodies.contains_key(&h1), "the refused body is evicted");
        assert!(crate::dag::wanted_bodies().contains(&h1), "its header is wanted again");

        // the same tampered bytes again: not stored
        assert!(matches!(braid.insert(BlockView::from(&tampered.header)), InsertOutcome::Duplicate));
        assert!(!crate::dag::restore_body(&mut dag_bodies, 32, h1, tampered.clone()));
        // the honest copy of the same header: stored, and no longer wanted
        assert!(crate::dag::restore_body(&mut dag_bodies, 32, h1, b1.clone()));
        assert!(!crate::dag::wanted_bodies().contains(&h1));

        let (a, _, f) = drain(&mut braid, &mut dag_bodies, &mut chain, &mut persisted);
        assert_eq!((a, f), (1, 0), "the honest b1 settles");
        assert_eq!(chain.height(), 2);
        assert_eq!(chain_log::decode_record(persisted.last().unwrap()).unwrap(), b1);
        let mut clean = ChainTip::new();
        clean.apply(g).unwrap();
        clean.apply(b1).unwrap();
        assert_eq!(chain.state().roots(), clean.state().roots());
        assert_eq!(chain.state().balance_of(&[0xEF; 32], &sigil_state::NATIVE), 0);
    }

    #[test]
    fn braid_drain_applies_spine_blocks_in_order() {
        // Build genesis + 2 successors on a scratch chain (the producer path).
        let mut builder = ChainTip::new();
        let g = build_genesis().expect("genesis");
        let mut blocks = vec![g.clone()];
        builder.apply(g).expect("apply genesis");
        for _ in 0..2 {
            let (b, _included_tx_hashes) = mint_next_block(&builder, vec![], &[], None, None, None, None).expect("mint");
            blocks.push(b.clone());
            builder.apply(b).expect("apply");
        }

        // Follower: fresh chain + braid with final_depth 0 so every ordered
        // block finalizes at the tip (the wiring under test, not finality lag).
        let mut chain = ChainTip::new();
        let mut braid = Braid::new(BraidConfig { final_depth: 0, ..BraidConfig::default() });
        let mut dag_bodies = std::collections::HashMap::new();
        let mut mint_hash_to_tx_hashes = std::collections::HashMap::new();
        let send_bridge = sigil_api::send::SendBridge::new();
        let bridge_bridge = sigil_api::bridge::BridgeBridge::new(None, None);
        let dex_bridge = sigil_api::dex::DexBridge::new();
        let usds_bridge = sigil_api::usds::UsdsBridge::new();
        let usds_polygon_bridge = sigil_api::usds_bridge::UsdsBridgeBridge::new(None, None);
        let shielded_bridge = sigil_api::shielded::ShieldedBridge::new();
        let nation_bridge = sigil_api::nation::NationBridge::new();
        let mut persisted: Vec<Vec<u8>> = Vec::new();
        let (mut applied, mut skipped) = (0u64, 0u64);
        // Worst-case arrival: children before parents (park → cascade unpark).
        for b in blocks.iter().rev() {
            let outcome = braid.insert(BlockView::from(&b.header));
            assert!(
                !matches!(outcome, InsertOutcome::Rejected(_)),
                "unexpected reject: {outcome:?}"
            );
            dag_store_body(&mut dag_bodies, 32, b.hash(), b.clone());
            let (a, s, f) = dag_drain_apply(&mut braid, &mut dag_bodies, &mut chain, &mut |braw| {
                persisted.push(braw.to_vec());
            }, &send_bridge, &bridge_bridge, &dex_bridge, &usds_bridge, &usds_polygon_bridge,
               &shielded_bridge, &nation_bridge, &mut mint_hash_to_tx_hashes);
            applied += a;
            skipped += s;
            assert_eq!(f, 0, "no apply failures through the real chokepoint");
        }

        // All three landed IN SPINE ORDER through the unmodified apply path.
        assert_eq!(applied, 3);
        assert_eq!(skipped, 0, "every ordered block extended the tip");
        assert_eq!(chain.height(), 3);
        assert_eq!(chain.parent_hash(), blocks[2].hash(), "tip = last minted block");
        assert_eq!(persisted.len(), 3, "each applied block hit the persist hook");
        let persisted_heights: Vec<u64> = persisted
            .iter()
            .map(|raw| chain_log::decode_record(raw).unwrap().header.height)
            .collect();
        assert_eq!(persisted_heights, vec![0, 1, 2], "persisted in linearized order");

        // Re-feeding an old block is refused (Duplicate or BelowFinal) and the
        // chain is untouched — the reorg-window guard end-to-end.
        let refeed = braid.insert(BlockView::from(&blocks[1].header));
        assert!(
            matches!(refeed, InsertOutcome::Duplicate | InsertOutcome::BelowFinal { .. }),
            "old block must be refused: {refeed:?}"
        );
        assert_eq!(chain.height(), 3);
    }

    // ── QTFT-2: receipt-side topology verification ──────────────────────────

    /// Synthetic deterministic hash for a test height (offset by 1 so height
    /// 0's hash never collides with the all-zero genesis parent).
    fn qtft_test_hash(n: u64) -> BlockHash {
        let mut b = [0u8; 32];
        b[0..8].copy_from_slice(&(n + 1).to_le_bytes());
        b
    }

    const QTFT_PA: [u8; 32] = [0xAA; 32];
    const QTFT_PB: [u8; 32] = [0xBB; 32];
    const QTFT_PC: [u8; 32] = [0xCC; 32];

    /// A 3-producer synthetic braid — deliberately 3, not 2: with only 2
    /// strands the arrangement is always already-adjacent (see
    /// `sigil_dagknight::present`'s own `adjacent_strand_merge_yields_no_crossing`
    /// test), so a 2-producer braid word is ALWAYS empty no matter how many
    /// blocks merge — the invariant only ever varies with ≥3 real producers.
    /// Round-robins PA/PB/PC as producer and merges 2-back (a different
    /// strand two-thirds of the time) to generate real crossings throughout.
    fn qtft_test_views(n: u64) -> Vec<BlockView> {
        (0..n)
            .map(|height| {
                let producer = match height % 3 {
                    0 => QTFT_PA,
                    1 => QTFT_PB,
                    _ => QTFT_PC,
                };
                let parent = if height == 0 { [0u8; 32] } else { qtft_test_hash(height - 1) };
                let merge_parents = if height >= 2 { vec![qtft_test_hash(height - 2)] } else { vec![] };
                BlockView {
                    hash: qtft_test_hash(height),
                    parent,
                    merge_parents,
                    height,
                    producer,
                    // Free-run mint: no PoW solve behind these synthetic blocks,
                    // which is what `difficulty = 0` means on this chain (see BlockView::difficulty).
                    difficulty: 0,
                }
            })
            .collect()
    }

    #[test]
    fn topology_verify_matches_honest_producer_once_history_is_sufficient() {
        let n = TOPOLOGY_COMMITMENT_WINDOW + TOPOLOGY_VERIFY_HISTORY_MARGIN + 10;
        let views = qtft_test_views(n);

        // "Sender": mirrors real mint-time order exactly — compute the
        // commitment for height h over ancestors ONLY, THEN insert h's own
        // view (so later heights' windows can see it as an ancestor).
        let mut sender = Braid::new(BraidConfig::default());
        let mut claimed: Vec<Option<[u8; 32]>> = Vec::with_capacity(n as usize);
        for (h, view) in views.iter().enumerate() {
            claimed.push(compute_topology_commitment(Some(&sender), h as u64));
            assert!(!matches!(sender.insert(view.clone()), InsertOutcome::Rejected(_)));
        }

        // "Receiver": a completely independent Braid, fed the identical
        // views in the identical order, exercising the exact call sequence
        // production code uses (verify BEFORE insert).
        let mut receiver = Braid::new(BraidConfig::default());
        let mut witnessed = 0u64;
        let threshold = TOPOLOGY_COMMITMENT_WINDOW + TOPOLOGY_VERIFY_HISTORY_MARGIN;
        let mut saw_a_real_crossing = false;
        for (h, view) in views.iter().enumerate() {
            let verdict = verify_topology_on_receipt(&receiver, h as u64, claimed[h], witnessed);
            match h as u64 {
                0 => assert_eq!(verdict, TopoVerdict::NoWindowYet, "genesis has no window"),
                h if h < threshold => assert_eq!(
                    verdict, TopoVerdict::InsufficientHistory,
                    "height {h}: receiver hasn't witnessed a full window yet"
                ),
                h => assert_eq!(
                    verdict, TopoVerdict::Match,
                    "height {h}: identical append order must recompute identically"
                ),
            }
            witnessed += 1;
            assert!(!matches!(receiver.insert(view.clone()), InsertOutcome::Rejected(_)));
        }
        // Sanity: with 3 real producers merging across strands, at least one
        // window's commitment must differ from height 1's (i.e. the field
        // genuinely varies — not silently degenerate the way a 2-producer
        // braid always is).
        for h in (threshold as usize)..(n as usize) {
            if claimed[h] != claimed[threshold as usize] {
                saw_a_real_crossing = true;
                break;
            }
        }
        assert!(saw_a_real_crossing, "3-producer braid must produce a non-constant topology commitment somewhere in the window");
    }

    #[test]
    fn topology_verify_catches_a_genuinely_tampered_commitment() {
        let n = TOPOLOGY_COMMITMENT_WINDOW + TOPOLOGY_VERIFY_HISTORY_MARGIN + 5;
        let views = qtft_test_views(n);

        let mut sender = Braid::new(BraidConfig::default());
        let mut claimed: Vec<Option<[u8; 32]>> = Vec::with_capacity(n as usize);
        for (h, view) in views.iter().enumerate() {
            claimed.push(compute_topology_commitment(Some(&sender), h as u64));
            assert!(!matches!(sender.insert(view.clone()), InsertOutcome::Rejected(_)));
        }

        // Tamper with the LAST block's claimed commitment — simulating a
        // dishonest or buggy peer whose header doesn't match its own braid.
        let tamper_height = (n - 1) as usize;
        let tampered = match claimed[tamper_height] {
            Some(mut bytes) => { bytes[0] ^= 0xFF; Some(bytes) }
            None => Some([0x99u8; 32]),
        };
        claimed[tamper_height] = tampered;

        let mut receiver = Braid::new(BraidConfig::default());
        let mut witnessed = 0u64;
        let mut last_verdict = TopoVerdict::NoWindowYet;
        for (h, view) in views.iter().enumerate() {
            last_verdict = verify_topology_on_receipt(&receiver, h as u64, claimed[h], witnessed);
            witnessed += 1;
            assert!(!matches!(receiver.insert(view.clone()), InsertOutcome::Rejected(_)));
        }
        assert_eq!(last_verdict, TopoVerdict::Mismatch, "a genuinely tampered commitment must be caught");
    }

    #[test]
    fn topology_commit_hash_distinguishes_braids_that_share_an_alexander_polynomial() {
        // Both windows below have Alexander polynomial Δ=1 — the unknot's
        // value. `flux_topology`'s own KAT tests already establish this for
        // BOTH cases independently: `kat_unknot_sigma1_n2_delta_is_1` proves
        // a single crossing on 2 strands closes to the unknot, and
        // `kat_sigma1_sigma2_unknot_closure` proves σ1σ2 on 3 strands ALSO
        // closes to the unknot — same Δ, different strand count AND word.
        // (NOTE: the truly EMPTY word on 2 strands is NOT a third example of
        // this — it closes to a 2-component UNLINK, Δ=0, not the unknot; an
        // earlier version of this test wrongly assumed otherwise and the
        // premise assertion below caught it immediately.) A commitment over
        // the polynomial alone could not tell the two real examples below
        // apart — which is exactly the collision gap this hash construction
        // exists to close. Prove it actually does.
        let two_strand = flux_topology::BraidWord::new(2, vec![1]);
        let delta_two_strand = flux_topology::alexander_poly(&two_strand);
        let non_trivial = flux_topology::BraidWord::new(3, vec![1, 2]);
        let delta_non_trivial = flux_topology::alexander_poly(&non_trivial);
        assert_eq!(delta_two_strand, delta_non_trivial, "test premise: both must share Δ=1");

        let producers_2 = [[0xAAu8; 32], [0xBBu8; 32]];
        let producers_3 = [[0xAAu8; 32], [0xBBu8; 32], [0xCCu8; 32]];
        let c1 = topology_commit_hash(&delta_two_strand, two_strand.strands, &two_strand.gens, &producers_2);
        let c2 = topology_commit_hash(&delta_non_trivial, non_trivial.strands, &non_trivial.gens, &producers_3);
        assert_ne!(
            c1, c2,
            "two distinct braid presentations sharing an Alexander polynomial must still commit differently"
        );

        // Sanity: the SAME presentation must still commit identically
        // (determinism, not just difference-sensitivity).
        let c1_again = topology_commit_hash(&delta_two_strand, two_strand.strands, &two_strand.gens, &producers_2);
        assert_eq!(c1, c1_again, "identical input must hash identically");
    }

    #[test]
    fn topology_verify_never_flags_insufficient_history_as_a_mismatch() {
        // Below the witnessed-history threshold, verify_topology_on_receipt
        // must NEVER return Mismatch even when handed a wildly wrong claim —
        // an honest peer must never be accused because OUR local history is
        // thin (fresh boot / recent snapshot restore).
        let braid = Braid::new(BraidConfig::default());
        let verdict = verify_topology_on_receipt(&braid, 5, Some([0xEEu8; 32]), 0);
        assert_eq!(verdict, TopoVerdict::InsufficientHistory);
    }

    #[test]
    fn topology_verify_never_flags_a_gappy_window_as_a_mismatch() {
        // Real incident (2026-08-20, happysrv): a node that caught up via
        // bulk backfill crossed the InsufficientHistory threshold while its
        // window for the checked heights was NOT fully resident (a gap from
        // eviction racing the catch-up) — and every single check came back
        // Mismatch, on a chain independently confirmed healthy. Reproduce
        // the gap directly: seed a braid anchored at height 100 (so heights
        // below 100 are simply never resident — no view, no data), insert
        // views only from height 101 onward, then check at a height whose
        // 32-block window reaches back into the un-seeded range.
        let base_height = 100u64;
        let base_hash = qtft_test_hash(base_height);
        let mut braid = Braid::new_with_base(BraidConfig::default(), base_hash, base_height);

        // 3 producers so the word isn't trivially degenerate (see the other
        // QTFT tests' note on why 2 strands can't test this meaningfully).
        for height in (base_height + 1)..=(base_height + 20) {
            let producer = match height % 3 {
                0 => QTFT_PA,
                1 => QTFT_PB,
                _ => QTFT_PC,
            };
            let parent = qtft_test_hash(height - 1);
            let view = BlockView {
                hash: qtft_test_hash(height),
                parent,
                merge_parents: vec![],
                height,
                producer,
                // Free-run mint: no PoW solve behind these synthetic blocks,
                // which is what `difficulty = 0` means on this chain (see BlockView::difficulty).
                difficulty: 0,
            };
            assert!(!matches!(braid.insert(view), InsertOutcome::Rejected(_)));
        }

        // Check at height 110: window = [110-32, 109] = [78, 109]. Heights
        // 78..=100 were never seeded — a real, unavoidable gap. Plenty of
        // "live blocks witnessed" so InsufficientHistory doesn't mask it —
        // this must be caught by the completeness check specifically.
        let witnessed = TOPOLOGY_COMMITMENT_WINDOW + TOPOLOGY_VERIFY_HISTORY_MARGIN + 100;
        let verdict = verify_topology_on_receipt(&braid, 110, Some([0xEEu8; 32]), witnessed);
        assert_eq!(
            verdict, TopoVerdict::WindowIncomplete,
            "a gappy window must never be reported as Match or Mismatch — only as incomplete"
        );

        // Sanity: a height whose FULL window is inside the seeded range
        // (e.g. height 120: window [88,119]... still touches the gap since
        // base is 100). Use a height deep enough that the whole 32-block
        // window is past the seed point.
        let deep_height = base_height + TOPOLOGY_COMMITMENT_WINDOW + 5;
        for height in (base_height + 21)..=deep_height {
            let producer = match height % 3 {
                0 => QTFT_PA,
                1 => QTFT_PB,
                _ => QTFT_PC,
            };
            let view = BlockView {
                hash: qtft_test_hash(height),
                parent: qtft_test_hash(height - 1),
                merge_parents: vec![],
                height,
                producer,
                // Free-run mint: no PoW solve behind these synthetic blocks,
                // which is what `difficulty = 0` means on this chain (see BlockView::difficulty).
                difficulty: 0,
            };
            assert!(!matches!(braid.insert(view), InsertOutcome::Rejected(_)));
        }
        let verdict2 = verify_topology_on_receipt(&braid, deep_height, Some([0xEEu8; 32]), witnessed);
        // This one's window is fully resident, so it CAN render a real
        // verdict now — it'll be Mismatch (claimed value is a dummy), which
        // is the correct, expected outcome once completeness is satisfied.
        assert_eq!(verdict2, TopoVerdict::Mismatch, "a complete window with a wrong claim IS a real mismatch");
    }
}

/// Phase 3 of SIGIL instant finality (2026-09-08): hand the newest quorum certificate to
/// the braid, which raises its enforced finality line to the certified spine block, so
/// `dag_drain_apply` settles it on the next tick instead of `final_depth` blocks later.
/// Off unless `SIGIL_FINALITY_GATE` is set — see `FinalityWire::gate_mode`.
/// 2026-09-09: write the state snapshot synchronously at shutdown so the next boot restores
/// at the exact tip instead of replaying the log tail — and, for a follower whose periodic
/// snapshot is millions of blocks stale (happysrv: 4,099,999 vs a 5.1M tip), instead of a
/// multi-minute full replay. Failure is logged and non-fatal: boot falls back to the log.
/// 2026-10-24: while a node rebuilds its state from blocks it already has (`chain.log` replay), its API is not up, and a
/// screen showed "height 0 · peers 0 · stalled" for minutes. `<snapshot dir>/boot-progress.json` says what is happening:
/// `{"phase":"replay"|"tail","done":N,"total":M,"ts":unix}`. Best effort — a failed write only costs the screen's text.
fn write_boot_progress(dir: &std::path::Path, phase: &str, done: u64, total: u64) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let tmp = dir.join("boot-progress.json.tmp");
    if std::fs::write(&tmp, format!("{{\"phase\":\"{phase}\",\"done\":{done},\"total\":{total},\"ts\":{now}}}")).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join("boot-progress.json"));
    }
}
fn clear_boot_progress(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join("boot-progress.json"));
}
/// "Long ago", so the first replayed block already writes the progress file (checked_sub: Windows Instants count from boot).
fn boot_progress_long_ago() -> std::time::Instant {
    std::time::Instant::now().checked_sub(std::time::Duration::from_secs(5)).unwrap_or_else(std::time::Instant::now)
}

fn shutdown_snapshot(chain: &ChainTip, dir: &std::path::Path, inflight: &std::sync::atomic::AtomicBool) {
    // A periodic write may still be running; both use state-snapshot.tmp. Let it finish (≤ 15 s) and keep the
    // flag, so no new periodic write starts behind us (2026-10-24).
    let w0 = std::time::Instant::now();
    while inflight.swap(true, std::sync::atomic::Ordering::SeqCst) && w0.elapsed() < std::time::Duration::from_secs(15) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let t0 = std::time::Instant::now();
    match snapshot::StateSnapshot::capture(chain) {
        Some(snap) => match snapshot::save_state(&snap, dir) {
            Ok(bytes) => eprintln!("📸 shutdown snapshot @ H={} ({} B, {:.2}s)",
                snap.snapshot_height, bytes, t0.elapsed().as_secs_f64()),
            Err(e) => eprintln!("⚠ shutdown snapshot @ H={} failed: {} (boot will replay the log tail)",
                snap.snapshot_height, e),
        },
        None => eprintln!("⚠ shutdown snapshot: nothing to capture (chain window empty)"),
    }
}

fn apply_finality_gate(
    finality: &finality_wire::FinalityWire,
    braid: Option<&mut sigil_dagknight::Braid>,
    view: &Arc<std::sync::RwLock<Option<serde_json::Value>>>,
    dag_bodies: &std::collections::HashMap<BlockHash, Block>,
    tip_signer: Option<&tip_proof_signer::TipProofSigner>,
    events: &sigil_api::events::EventBus,
) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST_WARNED: AtomicU64 = AtomicU64::new(0);
    let mode = finality.gate_mode();
    if !mode.active() {
        return;
    }
    let Some(br) = braid else { return };
    let Some((h, hash)) = finality.latest_certificate() else { return };
    match br.set_certified(h, hash) {
        outcome @ (sigil_dagknight::CertifyOutcome::Raised | sigil_dagknight::CertifyOutcome::Followed) => {
            if outcome == sigil_dagknight::CertifyOutcome::Followed {
                // 2026-10-08 (SIGIL_DAG_CERT_FORK_CHOICE=1): we were on another branch
                // above our finalized prefix; fork choice now descends from the
                // committee's block. Rare, and worth one line each time.
                static FOLLOWED: AtomicU64 = AtomicU64::new(0);
                let n = FOLLOWED.fetch_add(1, Ordering::Relaxed) + 1;
                eprintln!("🧭 finality gate: certificate at H={h} was off our spine — fork choice now FOLLOWS it ({n} so far)");
            }
            // Once a second is plenty for a log; the view is refreshed on every raise.
            static LAST_LOGGED: AtomicU64 = AtomicU64::new(0);
            let now = finality_wire::now_ms();
            if now.saturating_sub(LAST_LOGGED.load(Ordering::Relaxed)) >= 1000 {
                LAST_LOGGED.store(now, Ordering::Relaxed);
                eprintln!("🔒 finality gate: settlement line → H={h} by certificate (depth rule would be H={})",
                    h.saturating_sub(sigil_dagknight::BraidConfig::from_env().final_depth));
            }
            if let Some(v) = finality.certificate_view(mode) {
                // Push the certificate to every `/v1/events` reader and webhook the
                // instant the line moves — the same JSON the route serves, minus votes.
                events.publish(sigil_api::events::Event::Certificate {
                    height: v.get("height").and_then(|x| x.as_u64()).unwrap_or(h),
                    spine_block_hash: v.get("spine_block_hash").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                    votes: v.get("votes").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0),
                    committee_size: v.get("committee_size").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                    quorum: v.get("quorum").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                    ts_ms: now,
                });
                if let Ok(mut w) = view.write() { *w = Some(v); }
            }
            // P4.1 (2026-09-08) → off-loop (2026-09-12): the certified tip as a
            // SQIsign-signed tip proof. The sign (1–3 s measured) used to run HERE,
            // on the produce loop, and capped the chain at 0.33 blk/s. Now it is a
            // non-blocking hand-off; the signer thread coalesces to the newest tip.
            if let Some(signer) = tip_signer {
                if let Some(body) = dag_bodies.get(&hash) {
                    let roots = sigil_state::StateRoots {
                        wallet_state_root: body.header.wallet_state_root,
                        dex_state_root: body.header.dex_state_root,
                        event_log_root: body.header.event_log_root,
                        contract_state_root: body.header.contract_state_root,
                    };
                    signer.offer(tip_proof_signer::TipJob { height: h, hash, roots, basis: "certificate" });
                }
            }
        }
        sigil_dagknight::CertifyOutcome::ConflictsWithFinal => {
            if LAST_WARNED.swap(h, Ordering::Relaxed) != h {
                eprintln!("🚨 finality gate: certificate at H={h} CONFLICTS with this node's finalized prefix — refused. \
                           Either this node finalized a block the committee did not, or the committee is faulty.");
            }
        }
        sigil_dagknight::CertifyOutcome::NotOnSpine => {
            if LAST_WARNED.swap(h, Ordering::Relaxed) != h {
                eprintln!("⚠ finality gate: certificate at H={h} names a block NOT on this node's spine — ignored. \
                           If this repeats, this node is on a fork the committee did not finalize.");
            }
        }
        _ => {}
    }
}

/// The producer's SQIsign L5 keypair for tip proofs: `SIGIL_TIP_PROOF_KEY` (path) or
/// `~/.flux-agent-key.json` as `fluxc agent-keygen` writes it (`sk_hex`, `pk_hex`).
fn load_sqisign_key() -> Option<(Vec<u8>, Vec<u8>)> {
    let path = std::env::var("SIGIL_TIP_PROOF_KEY").ok()
        .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.flux-agent-key.json")))?;
    let raw = std::fs::read_to_string(&path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let sk = hex::decode(v.get("sk_hex")?.as_str()?).ok()?;
    let pk = hex::decode(v.get("pk_hex")?.as_str()?).ok()?;
    if sk.is_empty() || pk.is_empty() { return None; }
    eprintln!("🔏 tip-proof: SQIsign L5 producer key loaded from {path} (pk {}…)", hex::encode(&pk[..8]));
    Some((sk, pk))
}

/// 2026-10-24: a stop that arrives while the node is still BOOTING (rebuilding its state from `chain.log`, which takes
/// minutes on a PC) used to kill it with no snapshot — the tokio handlers are only installed after boot — so the next
/// start replayed from block 0 again. `install()` turns the first SIGTERM/SIGINT (Unix) or Ctrl-C/Ctrl-Break (Windows)
/// into a flag the rebuild checks after every block; a SECOND signal exits at once, as before, so a stuck boot can still
/// be killed. Windows' window-close (CTRL_CLOSE) also raises the flag and then holds the process ≤ 4.5 s (Windows allows
/// ~5) until a snapshot is saved, before or after boot.
mod early_stop {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    static STOP: AtomicBool = AtomicBool::new(false);
    static SAVED: AtomicBool = AtomicBool::new(false);
    static BOOTED: AtomicBool = AtomicBool::new(false);
    static FIRST_MS: AtomicU64 = AtomicU64::new(0);

    pub fn mark_booted() { BOOTED.store(true, Ordering::SeqCst); }
    fn now_ms() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }
    /// Record a stop request. `true` = this is a SECOND, separate request (≥ 3 s after the first) while still booting:
    /// the caller should leave at once. The screen and the node's pipe watcher both signal on `q`, milliseconds apart,
    /// and that pair must count as ONE request (measured 2026-10-24: it killed the node before its snapshot).
    fn note_stop() -> bool {
        let now = now_ms();
        if !STOP.swap(true, Ordering::SeqCst) {
            FIRST_MS.store(now, Ordering::SeqCst);
            return false;
        }
        !BOOTED.load(Ordering::SeqCst) && now.saturating_sub(FIRST_MS.load(Ordering::SeqCst)) >= 3_000
    }

    pub fn requested() -> bool { STOP.load(Ordering::SeqCst) }
    pub fn mark_saved() { SAVED.store(true, Ordering::SeqCst); }

    /// During a boot replay: every `gap`, capture `chain` and save it on a detached thread (one writer at a time).
    pub fn maybe_rebuild_snapshot(chain: &crate::chain::ChainTip, dir: &std::path::Path, last: &mut std::time::Instant,
                                  gap: std::time::Duration, inflight: &std::sync::Arc<AtomicBool>, what: &'static str) {
        if last.elapsed() < gap || inflight.swap(true, Ordering::SeqCst) {
            return;
        }
        *last = std::time::Instant::now();
        match crate::snapshot::StateSnapshot::capture(chain) {
            Some(snap) => {
                let (dir, flag) = (dir.to_path_buf(), std::sync::Arc::clone(inflight));
                std::thread::spawn(move || {
                    let t0 = std::time::Instant::now();
                    match crate::snapshot::save_state(&snap, &dir) {
                        Ok(bytes) => eprintln!("📸 state snapshot @ H={} ({} B, {:.2}s write, during {what})",
                            snap.snapshot_height, bytes, t0.elapsed().as_secs_f64()),
                        Err(e) => eprintln!("⚠ snapshot during {what} @ H={} failed: {}", snap.snapshot_height, e),
                    }
                    flag.store(false, Ordering::SeqCst);
                });
            }
            None => inflight.store(false, Ordering::SeqCst),
        }
    }

    /// Save a snapshot of `chain` as it stands and exit cleanly — the stop arrived during `what`.
    pub fn save_and_exit(chain: &crate::chain::ChainTip, dir: &std::path::Path, what: &str) -> ! {
        let t0 = std::time::Instant::now();
        match crate::snapshot::StateSnapshot::capture(chain) {
            Some(snap) => match crate::snapshot::save_state(&snap, dir) {
                Ok(bytes) => eprintln!("⏹ sigil-node — stopped during {what}: snapshot @ H={} ({} B, {:.2}s) — the next start resumes there",
                    snap.snapshot_height, bytes, t0.elapsed().as_secs_f64()),
                Err(e) => eprintln!("⏹ sigil-node — stopped during {what}; snapshot failed: {e}"),
            },
            None => eprintln!("⏹ sigil-node — stopped during {what} (nothing to capture yet)"),
        }
        mark_saved();
        std::process::exit(0)
    }

    #[cfg(unix)]
    extern "C" fn on_signal(_sig: i32) {
        extern "C" { fn _exit(code: i32) -> !; }
        if note_stop() {
            unsafe { _exit(130) } // a second, separate signal while booting: out now (async-signal-safe)
        }
    }
    #[cfg(windows)]
    unsafe extern "system" fn on_console(ev: u32) -> i32 {
        match ev {
            // Ctrl-C / Ctrl-Break: the first one is ours, a second one goes to the default handler (exit)
            0 | 1 => if note_stop() { 0 } else { 1 },
            // window closed / log off / shut down: Windows ends the process when this returns (or after ~5 s)
            2 | 5 | 6 => {
                STOP.store(true, Ordering::SeqCst);
                let t0 = std::time::Instant::now();
                while !SAVED.load(Ordering::SeqCst) && t0.elapsed() < std::time::Duration::from_millis(4500) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                1
            }
            _ => 0,
        }
    }

    pub fn install() {
        #[cfg(unix)]
        unsafe {
            extern "C" { fn signal(sig: i32, handler: usize) -> usize; }
            signal(15, on_signal as usize); // SIGTERM
            signal(2, on_signal as usize); // SIGINT
        }
        #[cfg(windows)]
        unsafe {
            extern "system" { fn SetConsoleCtrlHandler(h: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32; }
            SetConsoleCtrlHandler(Some(on_console), 1);
        }
    }
}
