//! In-memory chain tip tracker — Phase 0 substitute for `flux-db`-backed
//! persistence. Holds the current tip header + state, plus a vector of
//! historical blocks for replay.

use anyhow::{anyhow, Context, Result};

use sigil_header::{BlockHash, SigilBlockHeaderV0};
use sigil_state::{commit_state_transition_with_master_schedule, SigilState, StateMutation, StateRoots, StateTransition, WalletId};

use std::collections::VecDeque;

use crate::block::Block;

/// Recent blocks kept in RAM. Older blocks are pruned from RAM and live on disk in
/// the append-only [`crate::chain_log::ChainLog`] (served from there on backfill).
/// This is what bounds producer memory so the chain can grow without OOM.
pub const WINDOW: usize = 8192;

/// One node's view of the chain. Phase 0: linear, single-producer. RAM holds only the
/// last `WINDOW` blocks (a sliding window) + the current state; `base_height` is the
/// height of the oldest in-RAM block, so `height()` stays correct after pruning.
///
/// `Clone` (DAGKnight): the producer builds a throwaway *frontier* = clone of the
/// settled chain + the braid's pending selected-spine suffix, to mint on a tip ahead
/// of finality without mutating the settled chain. The settled chain advances ONLY
/// via the finalized `drain_ordered()` order, so every node converges.
#[derive(Clone)]
pub struct ChainTip {
    state: SigilState,
    blocks: VecDeque<Block>,
    base_height: u64,
    /// 2026-09-12 (rocky-bps100-0912): `blocks.back().hash()`, memoised. A header
    /// hash is a serde_json serialisation of the whole header (nonce carrier, proof
    /// bundle, signatures — as JSON arrays of numbers) plus BLAKE3; `parent_hash()`
    /// is asked several times per produce tick (two applies, the mint, the
    /// frontier walk) and MEASURED at 72 blk/s the re-serialisation was ~19% of the
    /// loop. Maintained by the only two writers of `blocks`: `apply_with_schedule`
    /// and the constructors. `None` == empty chain (all-zero parent, as before).
    tip_hash: Option<BlockHash>,
}

impl Default for ChainTip {
    fn default() -> Self {
        Self::new()
    }
}

impl ChainTip {
    /// Fresh chain — no genesis seeded yet.
    pub fn new() -> Self {
        Self { state: SigilState::new(), blocks: VecDeque::new(), base_height: 0, tip_hash: None }
    }

    /// v0.36.1: reconstruct a ChainTip from snapshot parts — the accumulated
    /// state at the tip, the recent-block RAM window, and the window's base
    /// height. These three fields ARE the whole ChainTip, so a restore is
    /// bitwise-identical to having replayed every block up to the snapshot
    /// height; applying blocks `snapshot_height+1..` afterwards produces the
    /// exact same state/roots as a full replay. Callers (snapshot boot) MUST
    /// verify integrity first (BLAKE3 checksum + tip-hash-vs-chain.log check
    /// in `crate::snapshot::load_state` / `run_start`) — this constructor
    /// trusts its inputs.
    pub fn from_parts(state: SigilState, blocks: VecDeque<Block>, base_height: u64) -> Self {
        let tip_hash = blocks.back().map(|b| b.hash());
        Self { state, blocks, base_height, tip_hash }
    }

    /// v0.36.1: borrow the three snapshot parts (state, RAM window, window
    /// base) for state-snapshot capture. Read-only — the caller clones what
    /// it persists.
    pub fn snapshot_parts(&self) -> (&SigilState, &VecDeque<Block>, u64) {
        (&self.state, &self.blocks, self.base_height)
    }

    /// 2026-09-12 (rocky-bps100-0912): a copy of this tip for the producer's
    /// speculative FRONTIER — the state plus a ONE-block window holding only the
    /// tip block. `height()`, `parent_hash()`, `tip_header()`, `tip_block()`,
    /// `state()` and `apply()` behave exactly as on a full clone; only `get()`
    /// of older heights differs (None), and no frontier consumer reads those.
    ///
    /// WHY: `dag_build_frontier` ran `chain.clone()` per mint tick, and a ChainTip
    /// carries `WINDOW` = 8192 recent blocks. MEASURED on Epsilon (perf, produce
    /// thread): drop_in_place<ChainTip> 42% + drop_in_place<Block> 35% + memmove
    /// 21% of the loop — ~50 ms per tick spent cloning and freeing 8191 blocks the
    /// mint path never looks at. This is NOT the memoised frontier that stalled
    /// production twice (2026-08-23, 08-26): the frontier is still rebuilt from
    /// the settled tip every tick; only the dead weight is gone.
    pub fn fork_for_frontier(&self) -> ChainTip {
        match self.blocks.back() {
            Some(tip) => {
                let mut blocks = VecDeque::with_capacity(4);
                blocks.push_back(tip.clone());
                ChainTip { state: self.state.clone(), blocks, base_height: self.height() - 1, tip_hash: self.tip_hash }
            }
            None => self.clone(),
        }
    }

    /// Read-only snapshot of the four state roots at the current tip.
    pub fn roots(&self) -> StateRoots {
        self.state.roots()
    }

    /// Current chain height. `0` when no blocks have been applied.
    pub fn height(&self) -> u64 {
        if self.blocks.is_empty() { 0 } else { self.base_height + self.blocks.len() as u64 }
    }

    /// Block at `height` IF it is still in the in-RAM window; `None` for pruned
    /// (older) heights, which the caller fetches from [`crate::chain_log::ChainLog`].
    pub fn get(&self, height: u64) -> Option<&Block> {
        if height < self.base_height { return None; }
        self.blocks.get((height - self.base_height) as usize)
    }

    /// Lowest height currently held in RAM (older blocks are on disk).
    pub fn window_base(&self) -> u64 { self.base_height }

    /// Parent hash to set on the next block. All-zero before genesis is
    /// applied (genesis itself uses this as `parent_hash`).
    pub fn parent_hash(&self) -> BlockHash {
        self.tip_hash.unwrap_or([0u8; 32])
    }

    /// Hand-back of the tip header for callers building auto-update
    /// activation windows etc.
    pub fn tip_header(&self) -> Option<&SigilBlockHeaderV0> {
        self.blocks.back().map(|b| &b.header)
    }

    /// The tip block itself (not just its header). `follower_reorg` clones this
    /// into a checkpoint so a rollback can rebuild a minimal one-block window
    /// (`from_parts(state, [tip_block], tip_height)`) whose `parent_hash()` is
    /// correct for applying the next canonical block. `None` on an empty chain.
    pub fn tip_block(&self) -> Option<&Block> {
        self.blocks.back()
    }

    /// Snapshot of the current state, for use by block builders that need to
    /// dry-run a transition before producing the block whose header will
    /// commit those roots. Cloning is fine in P0 (BTreeMap-backed state); P3
    /// will swap this for a read-locked SMT view.
    pub fn state_snapshot(&self) -> SigilState {
        self.state.clone()
    }

    /// Borrow the settled state without cloning it. `state_snapshot` copies the whole
    /// map every call — fine for a once-per-settle publish, wasteful for the per-tick
    /// "is this note already spent on the frontier" question the shielded bridge asks
    /// (2026-09-08, see `ShieldedBridge::snapshot_for_mint_excluding`).
    pub fn state(&self) -> &SigilState {
        &self.state
    }

    /// Apply a block. Runs header precheck, applies the state transition
    /// through the chokepoint, verifies the resulting roots match the
    /// header's declared roots, and appends on success.
    ///
    /// Phase 0 omits crypto verification (SQIsign nonce, producer sig, VDF,
    /// STARK). Those land in P1+ when the relevant crates port.
    pub fn apply(&mut self, block: Block) -> Result<()> {
        self.apply_with_schedule(block, sigil_state::MASTER_WALLET_ROTATIONS)
    }

    /// [`apply`] with an explicit master-wallet rotation `schedule` — the test seam that
    /// drives the REAL follower through a scheduled height before the live table carries an
    /// entry. Production goes through [`apply`].
    pub fn apply_with_schedule(&mut self, block: Block, schedule: &[(u64, WalletId)]) -> Result<()> {
        check_block(&block, self.height(), self.parent_hash(), schedule)?;
        // Commit into a COPY and swap it in only once every root matches the header.
        // 2026-10-09 (measured, `tampered_body_is_refused_without_touching_state`): committing straight
        // into `self.state` left a refused block's mutations behind. The block hash covers only the
        // header, so a body altered in transit keeps it; that body was refused with STATE DIVERGENCE but
        // its fake balance stayed, and the honest copy of the same block could never apply after it.
        // The heavy parts of the state (notes, ciphertexts, archive) are copy-on-write, so the copy is
        // cheap; the maps are the size of the chain's wallets and nullifiers.
        let mut next = self.state.clone();
        commit_checked(&mut next, &block, self.height(), schedule)?;
        // Every check passed: only now does the block's transition become this node's state.
        self.state = next;
        // Hash once, here, while the header is fresh — `parent_hash()` serves it from now on.
        let hash = block.hash();
        self.push_applied(block, hash);
        Ok(())
    }

    /// 2026-10-22 (sync speed, Viktor: "i want at least 10x that"): apply a contiguous run of blocks on ONE copy of the
    /// state instead of one copy per block. Copying and freeing the wallet + nullifier maps for every block was ~29 %
    /// of a syncing node's main thread, measured, and grows with the chain. Every block passes exactly the checks
    /// `apply` makes ([`check_block`] + [`commit_checked`]), in order, against the state the block before it left.
    /// The copy becomes this node's state only after the LAST block's roots match. If block `i` fails, the copy —
    /// which may hold block `i`'s partial mutation (the 2026-10-09 M0 lesson) — is thrown away and blocks `0..i` are
    /// applied again one by one through `apply`, so the node ends exactly where sequential application leaves it.
    /// The run's header hashes are computed on all cores; they are returned for the caller to reuse.
    pub fn apply_run(&mut self, run: &[Block]) -> RunOutcome {
        self.apply_run_with_schedule(run, sigil_state::MASTER_WALLET_ROTATIONS)
    }

    /// [`apply_run`] with an explicit rotation schedule (the test seam, as for `apply_with_schedule`).
    pub fn apply_run_with_schedule(&mut self, run: &[Block], schedule: &[(u64, WalletId)]) -> RunOutcome {
        use rayon::prelude::*;
        let hashes: Vec<BlockHash> = run.par_iter().map(|b| b.hash()).collect();
        let start = self.height();
        let mut height = start;
        let mut parent = self.parent_hash();
        let mut next: Option<SigilState> = None;
        for (i, block) in run.iter().enumerate() {
            let step = check_block(block, height, parent, schedule).and_then(|()| {
                let st = next.get_or_insert_with(|| self.state.clone());
                commit_checked(st, block, height, schedule)
            });
            if let Err(e) = step {
                drop(next);
                for b in &run[..i] {
                    if let Err(again) = self.apply_with_schedule(b.clone(), schedule) {
                        // Cannot happen (the same blocks on the same state, deterministic) — say so if it does.
                        return RunOutcome { applied: self.height().saturating_sub(start) as usize, hashes,
                            error: Some((i, again.context("re-applying a prefix that had just passed"))) };
                    }
                }
                return RunOutcome { applied: i, hashes, error: Some((i, e)) };
            }
            parent = hashes[i];
            height += 1;
        }
        if let Some(st) = next {
            self.state = st;
        }
        for (b, h) in run.iter().zip(&hashes) {
            self.push_applied(b.clone(), *h);
        }
        RunOutcome { applied: run.len(), hashes, error: None }
    }

    fn push_applied(&mut self, block: Block, hash: BlockHash) {
        self.tip_hash = Some(hash);
        self.blocks.push_back(block);
        while self.blocks.len() > WINDOW {
            self.blocks.pop_front();
            self.base_height += 1;
        }
    }
}

/// What [`ChainTip::apply_run`] did: how many blocks of the run are now applied (always a prefix), every block's
/// header hash (in run order), and the first failure, if any — `(index in the run, why)`.
pub struct RunOutcome {
    pub applied: usize,
    pub hashes: Vec<BlockHash>,
    pub error: Option<(usize, anyhow::Error)>,
}

/// The checks a block passes before its transition touches any state (moved out of `apply_with_schedule` unchanged).
fn check_block(block: &Block, expected_height: u64, parent_hash: BlockHash, schedule: &[(u64, WalletId)]) -> Result<()> {
    block.header.precheck().with_context(|| "header precheck failed")?;
    // 2026-12-04: the post-quantum checkpoint RULE (dormant until `sigil_header::HYBRID_CHECKPOINT_REQUIRED_HEIGHT`).
    // At a checkpoint height of the COMPILED network interval the block must be SQIsign-L5 + Ed25519 signed by a
    // trusted block-maker and carry no mining solve — refused otherwise, whatever SIGIL_HYBRID_ENFORCE says. Closes
    // the bypass where a block simply signed Ed25519-only was never asked. Every other height: untouched.
    crate::producer_signing::check_hybrid_checkpoint_rule(&block.header).map_err(|e| {
        anyhow!("post-quantum checkpoint rule refused the block at height {}: {}", block.header.height, e)
    })?;
    // 2026-09-15: the post-quantum leg is finally CHECKED here, at the one chokepoint every
    // block passes (gossip, backfill, self-mined). Observe-only unless SIGIL_HYBRID_ENFORCE=1;
    // trusted ids are a list so retired producer keys keep verifying their own epoch.
    crate::producer_signing::check_hybrid_on_apply(&block.header)
        .map_err(|e| anyhow!("hybrid producer signature rejected at height {}: {}", block.header.height, e))?;

    if block.header.height != expected_height {
        return Err(anyhow!(
            "block height mismatch: chain expects {}, block claims {}",
            expected_height, block.header.height
        ));
    }
    if block.header.parent_hash != parent_hash {
        return Err(anyhow!(
            "parent_hash mismatch: chain tip is {}, block parent is {}",
            hex_short(&parent_hash),
            hex_short(&block.header.parent_hash),
        ));
    }
    if block.transition.at_height != expected_height {
        return Err(anyhow!(
            "transition height mismatch with header: header={}, transition={}",
            expected_height, block.transition.at_height
        ));
    }

    // v9: at a scheduled rotation height the block MUST open with exactly the scheduled
    // rotation. The chokepoint below already refuses a rotation that is not on the
    // schedule (wrong height / wrong wallet); this is the other half — a producer cannot
    // SKIP the rotation, or bury it after a coinbase that still paid the old master.
    if let Some(wallet) = sigil_state::scheduled_master_rotation_in(schedule, expected_height) {
        match block.transition.mutations.first() {
            Some(StateMutation::RotateMasterWallet { wallet: w }) if *w == wallet => {}
            other => {
                return Err(anyhow!(
                    "block at height {} must open with the scheduled master-wallet rotation to {} — first mutation is {}",
                    expected_height,
                    hex_short(&wallet),
                    match other { Some(m) => format!("{:?}", std::mem::discriminant(m)), None => "none (empty transition)".to_string() },
                ));
            }
        }
    }
    Ok(())
}

/// Commit `block`'s transition into `next` and require every root to match the header (moved out of
/// `apply_with_schedule` unchanged). On `Err`, `next` may hold a partial mutation — the caller throws it away.
fn commit_checked(next: &mut SigilState, block: &Block, expected_height: u64, schedule: &[(u64, WalletId)]) -> Result<()> {
    // VALIDATED BLOCKS (roadmap step 4): from the gate, keep the PARENT state so we can re-execute
    // the block's signed txs and prove nothing was forged. Cloning only when the gate is on keeps
    // the dormant path (g3/g2) free of any extra cost.
    let validated = sigil_header::validated_blocks_required(expected_height);
    let parent = if validated { Some(next.clone()) } else { None };
    let computed = commit_state_transition_with_master_schedule(next, &block.transition, expected_height, schedule)
        .map_err(|e| anyhow!("state commit failed: {}", e))?;

    if !block.check_roots_match(&computed) {
        return Err(anyhow!(
            "STATE DIVERGENCE at height {} — local roots != header roots", expected_height
        ));
    }
    // The fifth root — the shielded pool — height-gated (see `Block::check_shielded_pool_root`).
    let local_pool_root = next.shielded_pool_root();
    if !block.check_shielded_pool_root(local_pool_root) {
        return Err(anyhow!(
            "STATE DIVERGENCE at height {} — shielded pool root: header {} != local {}",
            expected_height,
            block.header.shielded_pool_root.map(hex::encode).unwrap_or_else(|| "none".into()),
            hex::encode(local_pool_root)
        ));
    }
    if expected_height == sigil_header::shielded_pool_root_activation_height() {
        eprintln!(
            "🔏 shielded pool root ACTIVE from height {} — header commits {} (notes {}, nullifiers {})",
            expected_height, hex::encode(local_pool_root),
            next.shielded().len(), next.shielded().nullifier_count()
        );
    }
    // VALIDATED BLOCKS (roadmap step 4): the roots matching proves the producer computed its own
    // mutation list honestly; this proves the list is what re-running the SIGNED txs yields and that
    // the coinbase neither mints beyond the ceiling nor steals (no unexplained debit). Only from the
    // gate; `parent` is Some iff gated.
    if let Some(parent) = parent.as_ref() {
        crate::validated::verify_validated_block(parent, next, block, expected_height).map_err(|e| {
            anyhow!("STATE DIVERGENCE at height {} — {}", expected_height, e)
        })?;
    }
    Ok(())
}

fn hex_short(b: &[u8; 32]) -> String {
    let mut s = String::with_capacity(8);
    for byte in &b[..4] {
        s.push_str(&format!("{:02x}", byte));
    }
    s.push_str("…");
    s
}

#[cfg(test)]
mod window_accounting_tests {
    //! Pure window-accounting for the RAM sliding window (Tier 3 — chain.rs had
    //! zero tests). `get()`/`height()`/`window_base()` must stay correct after
    //! old blocks are pruned to disk; `from_parts`/`snapshot_parts` is the
    //! snapshot-boot equivalence contract. Uses opaque `__test_chain` blocks —
    //! `get()` indexes by window position, it never re-validates the block.
    use super::ChainTip;
    use crate::block::__test_chain;
    use sigil_state::SigilState;
    use std::collections::VecDeque;

    fn tip_with(n: u64, base: u64) -> ChainTip {
        let blocks: VecDeque<_> = __test_chain(n).into_iter().collect();
        ChainTip::from_parts(SigilState::new(), blocks, base)
    }

    #[test]
    fn height_is_base_plus_len_and_get_is_base_relative() {
        let t = tip_with(10, 100); // window holds 10 blocks based at height 100
        assert_eq!(t.height(), 110, "height = base + window len");
        assert_eq!(t.window_base(), 100);
        // pruned (below base) and beyond-tip heights are absent from RAM…
        assert!(t.get(99).is_none(), "pruned height is not in RAM");
        assert!(t.get(110).is_none(), "beyond-tip height is absent");
        // …everything inside [base, base+len) resolves.
        assert!(t.get(100).is_some(), "window base resolves");
        assert!(t.get(105).is_some());
        assert!(t.get(109).is_some(), "window tip resolves");
    }

    #[test]
    fn parent_hash_memo_matches_recomputed_tip_hash() {
        let t = tip_with(10, 100);
        assert_eq!(t.parent_hash(), t.tip_block().map(|b| b.hash()).unwrap());
        assert_eq!(ChainTip::new().parent_hash(), [0u8; 32]);
        let f = t.fork_for_frontier();
        assert_eq!(f.parent_hash(), t.parent_hash());
    }

    #[test]
    fn fork_for_frontier_keeps_tip_semantics_with_one_block_window() {
        let t = tip_with(10, 100);
        let f = t.fork_for_frontier();
        assert_eq!(f.height(), t.height(), "height preserved");
        assert_eq!(f.parent_hash(), t.parent_hash(), "next parent preserved");
        assert_eq!(f.roots(), t.roots(), "state roots preserved");
        assert_eq!(f.window_base(), t.height() - 1, "window holds exactly the tip");
        assert!(f.get(t.height() - 1).is_some(), "tip block resolves");
        assert!(f.get(t.height() - 2).is_none(), "older heights are not carried");
        assert_eq!(f.tip_header().map(|h| h.height), t.tip_header().map(|h| h.height));
        // An empty chain forks to an empty chain, not a panic.
        let e = ChainTip::new().fork_for_frontier();
        assert_eq!(e.height(), 0);
    }

    #[test]
    fn empty_window_is_height_zero_regardless_of_base() {
        let t = ChainTip::from_parts(SigilState::new(), VecDeque::new(), 50);
        assert_eq!(t.height(), 0, "empty window reports height 0 even with a nonzero base");
        assert!(t.get(0).is_none());
        assert!(t.get(50).is_none());
    }

    #[test]
    fn get_boundaries_at_zero_base() {
        let t = tip_with(5, 0);
        assert_eq!(t.height(), 5);
        for h in 0..5 {
            assert!(t.get(h).is_some(), "height {h} in window");
        }
        assert!(t.get(5).is_none(), "one past the tip is absent");
    }

    #[test]
    fn snapshot_parts_roundtrips_through_from_parts() {
        let t = tip_with(10, 100);
        let (_state, blocks, base) = t.snapshot_parts();
        assert_eq!(base, 100);
        assert_eq!(blocks.len(), 10);
        // Rebuild from the captured parts → identical window geometry, which is
        // the snapshot-boot equivalence guarantee (restore == replay-to-tip).
        let rebuilt = ChainTip::from_parts(SigilState::new(), blocks.clone(), base);
        assert_eq!(rebuilt.height(), t.height());
        assert_eq!(rebuilt.window_base(), t.window_base());
    }
}
