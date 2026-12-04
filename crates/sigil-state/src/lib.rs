//! sigil-state — the SIGIL state machine.
//!
//! See `SIGIL_GENESIS_v0.md` §3. This crate owns the four state SMTs:
//!
//! - `wallet`  — `WalletId -> u128` balances
//! - `dex`     — `PoolId -> {reserves, lp_shares, accrued_fees}`
//! - `events`  — Merkle (binary) tree over `BLAKE3(event_encoded)`
//! - `contract`— `(ContractId, SlotId) -> [u8; 32]`
//!
//! Rule #6 from the SIGIL skill: state writes ONLY through
//! [`commit_state_transition`]. Every other mutating API is `pub(crate)`.
//! `flux_ai_audit` is configured to fail the build if any cross-crate write
//! path bypasses the chokepoint.
//!
//! Phase 0: SMTs are stubbed with `BTreeMap`-backed in-memory stores and a
//! simple BLAKE3-of-sorted-leaves root. P3 swaps in a real Sparse Merkle
//! Tree with non-membership proofs against flux-db column families.

#![warn(missing_docs)]

/// Project Stargate-v1 #1 — incremental multiset-accumulator roots. Replaces
/// the O(n) whole-map rehash (73% of wall-clock per chronos) with O(1)
/// per-touched-leaf updates. Standalone + fully tested; `roots()` wiring is
/// a follow-up patch (see SIGIL_STARGATE_INCREMENTAL_ROOTS.md).
pub mod token_registry;
pub mod acc;
/// Shielded-pool consensus state: note commitments + nullifier set (PV-1).
pub mod shielded;
pub mod cow; // 2026-09-12: CowVec — clone-by-reference vectors for the per-block state clones
pub use acc::Accumulator;

/// Sparse Merkle Tree — the COMPLEMENT to `acc`. Where `acc` (LtHash multiset)
/// gives the fastest possible O(1) state root for throughput but NO per-key
/// proofs, `smt` gives inclusion + non-membership proofs (genesis §3) for the
/// tip-proof / 10ms light-client verify path — at a slightly higher (still
/// O(1)-in-n, 256-hash) per-update cost. Two structures, two jobs: accumulator
/// for the committed root, SMT for the proofs a light client checks against it.
pub mod smt;
pub use smt::{Smt, MerkleProof, verify_proof};

/// Decimal-string codec for `u128` — works around serde_json's lack of
/// u128 wire support. Apply with `#[serde(with = "u128_str")]`.
pub mod u128_str {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &u128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use sigil_header::Root;

/// 32-byte wallet address (Quillon-compatible).
pub type WalletId = [u8; 32];

/// 32-byte pool identifier.
pub type PoolId = [u8; 32];

/// 32-byte contract identifier.
pub type ContractId = [u8; 32];

/// 32-byte VM storage slot index inside a contract.
pub type SlotId = [u8; 32];

/// 32-byte token identifier. Native SIGIL token uses an all-zero ID.
pub type TokenId = [u8; 32];

/// The all-zero TokenId sentinel for the native SIGIL token. Defined at the
/// state layer so the P5-C chokepoint delta helpers can compare against it
/// without depending on sigil-tx (which would create a circular path-dep).
/// sigil-tx keeps its own local `NATIVE` const; both point at the same
/// `[0u8; 32]` value — the wire format is the canonical sentinel.
pub const NATIVE: TokenId = [0u8; 32];

/// R0 replay-protection: reserved token id that stores each account's per-author
/// batch nonce high-water. Held as a normal `(wallet, NONCE_TOKEN) -> nonce` balance
/// so it rides `wallet_state_root` (all nodes agree, replay reproduces it) AND the
/// snapshot for free, WITHOUT a struct-layout change (a map entry, not a new field —
/// keeps rpcd's positional-bincode `Snapshot` decoding). Only `check_and_bump_nonce`
/// may write it; the commit chokepoint rejects any `SetBalance` targeting it.
pub const NONCE_TOKEN: TokenId = *b"SIGIL/batch-nonce/reserved/00000";

/// Domain tag for [`derive_pool_id`] — kept distinct from `sigil_tx`'s
/// `LP_SHARE_DOMAIN` (a different derived id, over the pool id, not a token
/// pair) so the two hashes can never collide even if their raw inputs did.
const POOL_ID_DOMAIN: &[u8] = b"sigil-state/pool-id/v1";

/// Canonical, deterministic pool id for a (token, token, fee_bps) triple —
/// order-independent (the two token ids are sorted before hashing) so the
/// same trading pair always maps to the same pool regardless of which side a
/// caller happens to call "a" vs "b". This is what lets `POST
/// /v1/add_liquidity` DERIVE the pool a deposit belongs to from the token
/// pair + fee tier instead of trusting a caller-supplied id (a client with
/// no chain history could otherwise coin an id that collides with, or
/// deliberately targets the wrong entry for, an existing pool).
pub fn derive_pool_id(token_x: &TokenId, token_y: &TokenId, fee_bps: u16) -> PoolId {
    let (lo, hi) = if token_x <= token_y { (token_x, token_y) } else { (token_y, token_x) };
    let mut h = blake3::Hasher::new();
    h.update(POOL_ID_DOMAIN);
    h.update(lo);
    h.update(hi);
    h.update(&fee_bps.to_le_bytes());
    *h.finalize().as_bytes()
}

/// Native SIGIL decimals (base units per whole coin = 10^this).
pub const SIGIL_DECIMALS: u32 = 10;

/// The base unit is a **glyph**: 1 SIGIL = 10,000,000,000 glyphs.
///
/// The name is not decoration. A *glyph* is a sign with a fixed, shared meaning that anyone
/// can read; a *sigil* (from `sigillum`, "a small seal") is a unique mark whose meaning is
/// private to whoever made it and which cannot be read as ordinary text. That is exactly the
/// split this chain implements — the glyph is the public, countable accounting unit, and the
/// SIGIL it composes into is the sealed thing only its owner can open. A shielded note is
/// literally a sealed commitment.
pub const BASE_UNIT_NAME: &str = "glyph";
/// Plural of [`BASE_UNIT_NAME`], for display code that would otherwise guess.
pub const BASE_UNIT_NAME_PLURAL: &str = "glyphs";

/// Hard, protocol-level maximum supply of the native SIGIL token, in base
/// units: **21,000,000 SIGIL × 10^8 = 2.1×10^15**. This is a *compile-time
/// constant baked into every node binary* — not a runtime parameter, not a
/// genesis field that could be set wrong. [`commit_state_transition`] refuses
/// any state transition whose post-state native supply exceeds it, so no
/// emission/coinbase/mint path — present or future — can inflate past 21M.
/// (Quillon's hyperinflation/wrong-emission incidents are the reason this is a
/// hard invariant at the chokepoint rather than emission-controller bookkeeping.)
pub const MAX_SUPPLY: u128 = 21_000_000 * 10u128.pow(SIGIL_DECIMALS);

/// ── MASTER-WALLET ROTATION SCHEDULE (protocol constant, v9) ─────────────────────────────
///
/// `(activation_height, new_master)` pairs. The master wallet is the dev-fee recipient the
/// coinbase split and the DEX skim read from state (`SigilState::master_wallet`). It is
/// installed once, in block 0, by [`StateMutation::SetMasterWallet`], and the chokepoint
/// refuses a second install — so until v9 there was no way to move the fee flow short of
/// a fresh genesis.
///
/// A rotation is a CONSENSUS change: every node's coinbase for every block after the
/// activation height credits the new wallet, so a follower that has not applied it computes a
/// different `wallet_state_root` from the first post-rotation block and stops with STATE
/// DIVERGENCE. That is the intended, loud failure for a stale binary. Hence the shape:
///
/// - The schedule is COMPILED IN, not read from an env var or a file. Both the producer and
///   every follower carry the same table, the way `MASTER_WALLET_GENESIS` is carried, so no
///   node can be misconfigured into a different fee recipient.
/// - The block at `activation_height` MUST open with `RotateMasterWallet { wallet }` for
///   exactly that wallet (`ChainTip::apply` enforces presence; the chokepoint enforces the
///   pair). A producer cannot skip it, delay it, or point it anywhere else — and any
///   `RotateMasterWallet` at an unscheduled height, or for an unscheduled wallet, is rejected
///   outright. There is no signature to forge because there is no authority to exercise: the
///   binary is the authority, exactly as it is for genesis.
/// - It goes first in the block so the SAME block's coinbase already pays the new master.
///
/// Empty = nothing scheduled; `RotateMasterWallet` is then never valid. Adding an entry is a
/// v9-class release: ship it to every follower BEFORE the height arrives (≈570k blocks per
/// day at 6.6 blk/s), and never let the live producer be the first to mint it — the
/// `sigil-node` tests drive the real builder and the real follower through a scheduled
/// height first.
pub const MASTER_WALLET_ROTATIONS: &[(u64, WalletId)] = &[
    // 2026-09-11 (operator, Viktor): move the 7.5% mining dev fee off the genesis master
    // (095b0e1f…) to 78dc76f2…0870c837 at height 6_591_477 — scheduled at tip 6_021_477 +
    // 570_000 (~24 h at 6.6 blk/s) so happysrv and every sigil-top can update before it.
    // A follower on a pre-schedule binary FORKS at this height; the producer MUST be on this
    // binary by then too, or it will not emit the required opening rotation and updated
    // followers will refuse the block.
    (
        6_591_477,
        [
            0x78, 0xdc, 0x76, 0xf2, 0xe0, 0x03, 0x32, 0x82, 0x34, 0xa0, 0xa1, 0xdd, 0xec, 0x3b,
            0xe3, 0xb6, 0xe9, 0x4b, 0xda, 0xc8, 0xc6, 0x69, 0x67, 0x45, 0xa1, 0xdf, 0x9f, 0x4a,
            0x08, 0x70, 0xc8, 0x37,
        ],
    ),
];

/// The master wallet scheduled to take over at exactly `height` under `schedule`, if any.
/// Pure and total — the same answer on every node for the same height.
pub fn scheduled_master_rotation_in(schedule: &[(u64, WalletId)], height: u64) -> Option<WalletId> {
    schedule.iter().find(|(h, _)| *h == height).map(|(_, w)| *w)
}

/// [`scheduled_master_rotation_in`] against the compiled-in [`MASTER_WALLET_ROTATIONS`].
pub fn scheduled_master_rotation(height: u64) -> Option<WalletId> {
    scheduled_master_rotation_in(MASTER_WALLET_ROTATIONS, height)
}

/// ⚠️ THE DECIMAL CEILING, enforced at compile time.
///
/// Shielded note amounts are range-constrained to `2^RANGE_BITS` inside the STARK, over the
/// 64-bit Goldilocks field. So the decimal count is not a free choice: at `RANGE_BITS = 58`
/// a single note tops out at `2^58 / 10^DECIMALS` SIGIL.
///
///   8 dp -> 2,882,303,761 SIGIL per note  (137x the supply cap — the old margin)
///  10 dp ->    28,823,037 SIGIL per note  (1.37x the cap — where we are now)
///  12 dp ->       288,230 SIGIL per note  (BELOW the cap — a note could not hold the supply)
///  18 dp ->        0.2882 SIGIL per note  (cannot represent one SIGIL at all)
///
/// This is why SIGIL cannot simply adopt Quillon's 24 decimals: Quillon has no
/// range-constrained notes, so no field ceiling. Privacy and fine decimals are in direct
/// tension, and 10 is near the top of what the circuit allows.
///
/// 1.37x is thin. This assertion exists so that raising the supply, or changing
/// `RANGE_BITS`, fails the BUILD rather than silently wrapping a note amount in the field on
/// a chain that is already running.
const _: () = assert!(
    MAX_SUPPLY < (1u128 << 58),
    "a single shielded note must be able to hold the entire supply: raise RANGE_BITS, lower \
     SIGIL_DECIMALS, or lower MAX_SUPPLY"
);

// Compile-time correctness: the cap is exactly 21M coins at whatever SIGIL_DECIMALS says.
// A wrong edit to either constant fails the BUILD, before any node can run with a bad cap.
//
// This assertion used to hardcode `2_100_000_000_000_000` (21M x 10^8) and therefore broke
// the moment SIGIL_DECIMALS moved from 8 to 10 — correctly, but for the wrong reason: it was
// checking the literal, not the relationship. Derived now, so it keeps testing the property
// it was written to test rather than the value it happened to have.
const _: () = assert!(
    MAX_SUPPLY == 21_000_000 * 10u128.pow(SIGIL_DECIMALS),
    "SIGIL max supply must be exactly 21,000,000 coins at SIGIL_DECIMALS"
);

/// DEX pool state at a height. Carries the identifying pair (`token_a` /
/// `token_b`), reserves, total outstanding LP shares, and the per-pool fee in
/// basis points. The legacy `accrued_fees` counter from Phase 0 is kept as a
/// running total but its split per-side is folded into the reserves on every
/// swap (Uniswap V2 model — fees compound, no separate "withdraw fees"
/// path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolState {
    /// Token-A identifier (the side hashed first into the pool id).
    pub token_a: TokenId,
    /// Token-B identifier.
    pub token_b: TokenId,
    /// Token A reserve.
    #[serde(with = "u128_str")]
    pub reserve_a: u128,
    /// Token B reserve.
    #[serde(with = "u128_str")]
    pub reserve_b: u128,
    /// Total LP shares outstanding.
    #[serde(with = "u128_str")]
    pub lp_shares: u128,
    /// Per-swap fee in basis points. `30` = 0.30%. Locked at pool creation;
    /// post-MVP governance can lift this into a per-pool config tx.
    pub fee_bps: u16,
    /// Lifetime accrued fees in input-token units, summed across both sides.
    /// Analytics-only — actual fee money lives in the reserves.
    #[serde(with = "u128_str")]
    pub accrued_fees: u128,
}

/// Top-level state container. Internal mutation is `pub(crate)` only.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SigilState {
    /// Wallet balances. Keyed by `(wallet, token)` so multi-token is native
    /// from day one without a schema bump later.
    pub(crate) wallets: BTreeMap<(WalletId, TokenId), u128>,
    /// DEX pools.
    pub(crate) pools: BTreeMap<PoolId, PoolState>,
    /// Block-scoped event hashes — flushed into `event_log_root` and cleared
    /// at the end of each block. Persistent storage lives in flux-db column
    /// families (see genesis §4).
    pub(crate) block_events: Vec<[u8; 32]>,
    /// Contract storage.
    pub(crate) contracts: BTreeMap<(ContractId, SlotId), [u8; 32]>,
    /// Protocol-fee recipient — populated at genesis via a one-shot
    /// `StateMutation::SetMasterWallet`. Once set, cannot be changed without
    /// an explicit consensus upgrade. Mining + DEX layers consult this wallet
    /// to split a configurable share of every reward + swap output (see
    /// `sigil-bank::{MASTER_MINING_FEE_BPS, MASTER_SWAP_FEE_BPS}`).
    pub(crate) master_wallet: Option<WalletId>,
    /// Incremental additive multiset accumulator over the wallet set (Stargate
    /// #1). `wallet_acc == Σ wallet_leaf(w,t,v)` over every live `wallets`
    /// entry, maintained O(1) per `set_balance` (sub old leaf, add new). Lets
    /// [`Self::roots`] return `wallet_state_root` in O(1) instead of an
    /// O(state) rehash — the fix for the batch-auth real-pipeline plateau.
    /// Default `[0;4]` == empty-state root, so genesis stays consistent.
    pub(crate) wallet_acc: [u64; 4],
    /// Live total of the native SIGIL token across all wallets, maintained O(1)
    /// per `set_balance`. [`commit_state_transition`] asserts this never exceeds
    /// [`MAX_SUPPLY`] — the hard 21M cap. Default 0 (empty genesis).
    pub(crate) native_supply: u128,
    /// Incremental additive multiset accumulator over the DEX pool set
    /// (Stargate #1 extension). `pool_acc == Σ pool_leaf(p,s)` over every
    /// live `pools` entry, maintained O(1) per `set_pool`.
    pub(crate) pool_acc: [u64; 4],
    /// Incremental multiset accumulator over contract storage slots.
    /// O(1) per `set_contract_slot`, so `contract_state_root` is O(1).
    pub(crate) contract_acc: [u64; 4],
    /// Incremental multiset accumulator over the event log.
    /// O(1) per `push_event_hash`, reset on `clear_block_events`.
    pub(crate) events_acc: [u64; 4],

    // ── PV-1 shielded pool ──────────────────────────────────────────────────
    //
    // ⚠️ MUST STAY LAST, AND MUST KEEP `#[serde(default)]`.
    //
    // Snapshots are written with `rmp_serde::to_vec`, which encodes a struct as a
    // POSITIONAL ARRAY (verified: first byte 0x92 = fixarray). Field order is therefore
    // load-bearing across versions. Inserting this field mid-struct — as it originally
    // was — shifts every later field by one when an OLD snapshot is loaded, so
    // `wallet_acc`, `native_supply` and the accumulators would each be read from the
    // wrong slot: silent balance and supply corruption on the first restart after
    // upgrade, with no error to point at.
    //
    // Appended last plus `#[serde(default)]`, serde fills it from `Default` when the
    // stored array is one element short, so a pre-shielded snapshot loads with an empty
    // pool and every other field lands where it belongs. Any FUTURE field must also be
    // appended after this one, never inserted above it.
    /// Shielded-pool state: note commitments, spent nullifiers, and the value locked in
    /// the private domain. `native_supply + shielded.value_locked()` is the quantity the
    /// 21M cap governs — see [`shielded`] for the two-domain value model.
    #[serde(default)]
    pub(crate) shielded: shielded::ShieldedPool,
}

/// The four state roots produced at the end of a block. These go into the
/// header verbatim. See [`sigil_header::SigilBlockHeaderV0`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateRoots {
    /// Root over wallet balances.
    pub wallet_state_root: Root,
    /// Root over DEX pools.
    pub dex_state_root: Root,
    /// Root over typed event log emitted in the closing block.
    pub event_log_root: Root,
    /// Root over VM contract storage.
    pub contract_state_root: Root,
}

impl SigilState {
    /// Empty state — the genesis pre-image.
    pub fn new() -> Self {
        Self::default()
    }

    /// Compute the four roots over the current in-memory state.
    ///
    /// Phase 0 implementation: BLAKE3 of the deterministically-serialized
    /// sorted leaves. NOT a real SMT (no non-membership proofs, no
    /// position-binding). Phase 3 replaces this with a true SMT keyed by the
    /// natural identifier and produces inclusion + non-membership proofs.
    /// The shape of [`StateRoots`] stays stable across that swap.
    pub fn roots(&self) -> StateRoots {
        StateRoots {
            // O(1): the incrementally-maintained multiset accumulators,
            // instead of O(state) rehash of every entry each block.
            wallet_state_root:   acc_to_root(self.wallet_acc),
            dex_state_root:      acc_to_root(self.pool_acc),
            // The event log is an ORDERED, position-bound list, so its header
            // root must stay a balanced binary Merkle root: that is what the
            // (event, MerkleProof, header) inclusion proofs in sigil-events
            // verify against. The multiset accumulator `events_acc` is
            // order-independent and admits no position proof, so unlike the
            // wallet/pool/contract roots above (set membership, O(1)-safe) it
            // cannot back this root. `events_acc` is still maintained below so
            // the bincode `Snapshot` layout in sigil-rpcd stays byte-stable.
            event_log_root:      hash_event_log(&self.block_events),
            contract_state_root: acc_to_root(self.contract_acc),
        }
    }

    // ---- Wallet SMT: inclusion-provable balances (STAR / Phase-3 swap) ----
    //
    // `roots().wallet_state_root` is today an additive multiset accumulator
    // (`acc_to_root(wallet_acc)`): O(1), set-membership-safe, but it admits NO
    // succinct single-balance inclusion proof — the same limitation the `roots()`
    // doc calls out ("NOT a real SMT … Phase 3 replaces this with a true SMT …
    // inclusion + non-membership proofs. The shape of StateRoots stays stable").
    //
    // These methods realize that swap on the READ path: build the true SMT over
    // the live wallet map and serve proofs against ITS root. The remaining
    // consensus step — committing this SMT root in the header (so a light client
    // can trust the proof against the tip-attested root) — is a height-gated
    // change left for operator sign-off (see docs/SIGIL_HARDENING_BACKLOG.md, and
    // it is the H6-class root-structure fix). Built on demand here; production
    // maintains it incrementally in `set_balance`.

    /// Canonical SMT key for a `(wallet, token)` balance leaf: `wallet || token`.
    pub fn wallet_smt_key(wallet: &WalletId, token: &TokenId) -> Vec<u8> {
        let mut k = Vec::with_capacity(64);
        k.extend_from_slice(wallet);
        k.extend_from_slice(token);
        k
    }

    /// Canonical SMT leaf VALUE bytes for a balance: the amount, little-endian.
    /// A zero balance is represented as an ABSENT key (non-membership), matching
    /// the wallet map, which never stores a zero (see `set_balance`).
    pub fn wallet_smt_value(amount: u128) -> [u8; 16] {
        amount.to_le_bytes()
    }

    /// Build the true wallet Sparse Merkle Tree over the live balance map. Every
    /// non-zero `(wallet, token) → amount` becomes a leaf keyed by
    /// `wallet_smt_key`, valued by `wallet_smt_value`. Deterministic: identical
    /// on every node from identical state. O(state·256) — a read-path helper;
    /// production maintains it incrementally.
    pub fn wallet_smt(&self) -> Smt {
        let mut smt = Smt::new();
        for ((w, t), v) in &self.wallets {
            // wallets never holds a zero (set_balance removes on zero), so every
            // entry is a real inclusion leaf.
            smt.update(&Self::wallet_smt_key(w, t), Some(&Self::wallet_smt_value(*v)));
        }
        smt
    }

    /// Root of the true wallet SMT — the inclusion-provable counterpart to the
    /// accumulator `roots().wallet_state_root`. Committing THIS in the header is
    /// the height-gated Phase-3 swap.
    pub fn wallet_smt_root(&self) -> Root {
        self.wallet_smt().root()
    }

    /// Produce an inclusion (or non-membership) proof for a wallet's balance of a
    /// token. Returns `(balance, smt_root, proof)`. The proof verifies statelessly
    /// against `smt_root` via [`smt::verify_proof`]; a light client additionally
    /// checks `proof.leaf == blake3(amount.to_le_bytes())` for the claimed balance
    /// (or `proof.leaf == [0;32]` proving a zero balance / absence). This is the
    /// mechanism behind a proof-carrying `/balance` query.
    pub fn prove_balance(
        &self,
        wallet: &WalletId,
        token: &TokenId,
    ) -> (u128, Root, smt::MerkleProof) {
        let smt = self.wallet_smt();
        let root = smt.root();
        let proof = smt.prove(&Self::wallet_smt_key(wallet, token));
        (self.balance_of(wallet, token), root, proof)
    }

    /// Live total native SIGIL supply (base units). Always ≤ [`MAX_SUPPLY`] —
    /// `commit_state_transition` enforces the cap before sealing any block.
    pub fn native_supply(&self) -> u128 {
        self.native_supply
    }

    /// The quantity the 21M cap governs: public balances PLUS the value locked in the shielded pool
    /// (sigil-state's own invariant — a deposit moves value from `native_supply` into `value_locked`, it does not
    /// burn it). Emission must servo on THIS, or every deposit would look like a burn and be re-minted (over-issue).
    pub fn cap_supply(&self) -> u128 {
        self.native_supply.saturating_add(self.shielded.value_locked())
    }

    /// Independent O(state) recomputation of total native supply, summed
    /// directly from the wallet map. The O(1) incremental [`Self::native_supply`]
    /// must ALWAYS equal this.
    ///
    /// Companion to [`Self::wallet_root_recompute`] — identical audit shape: an
    /// O(1) incremental value cross-checked against an O(state) ground truth.
    /// It exists because the incremental counter is maintained with *saturating*
    /// arithmetic in `set_balance` (deliberately, so overflow pins it HIGH and
    /// the cap check stays conservative). Saturation means the counter can
    /// legitimately disagree with the wallets it summarizes, and once it does,
    /// `native_supply > MAX_SUPPLY` is no longer a statement about actual held
    /// balances. This is the only way to detect that drift.
    ///
    /// Reads are always free; writes still go through [`commit_state_transition`].
    pub fn native_supply_recompute(&self) -> u128 {
        self.wallets
            .iter()
            .filter(|((_, token), _)| *token == NATIVE)
            .fold(0u128, |acc, (_, v)| acc.saturating_add(*v))
    }

    /// Recompute the wallet root FROM SCRATCH — O(state). The incremental
    /// `wallet_acc` that `roots()` returns in O(1) must always equal this. A
    /// node can call it on boot/audit to detect accumulator drift, and it is
    /// the benchmark baseline that shows why the incremental path exists: at a
    /// large wallet set this is seconds/block, while `roots()` stays constant.
    pub fn wallet_root_recompute(&self) -> Root {
        let mut acc = [0u64; 4];
        for ((w, t), v) in &self.wallets {
            acc = acc_add(acc, wallet_leaf(w, t, *v));
        }
        acc_to_root(acc)
    }

    /// Number of live wallet entries (state size).
    pub fn wallet_count(&self) -> usize {
        self.wallets.len()
    }

    /// Read-only balance lookup. Reads are always free; writes go through
    /// [`commit_state_transition`].
    /// Read-only view of the shielded pool. Mutation is only possible through
    /// [`commit_state_transition`], like every other part of state.
    /// THE FIFTH ROOT: the shielded pool commitment the header carries from
    /// `sigil_header::SHIELDED_POOL_ROOT_ACTIVATION_HEIGHT` — see
    /// [`ShieldedPool::pool_root`](shielded::ShieldedPool::pool_root). Kept beside
    /// [`roots`](Self::roots) rather than inside [`StateRoots`] so the four-root tip-proof
    /// and heartbeat wire shapes stay byte-identical.
    pub fn shielded_pool_root(&self) -> Root {
        self.shielded.pool_root()
    }

    pub fn shielded(&self) -> &shielded::ShieldedPool {
        &self.shielded
    }

    pub fn balance_of(&self, wallet: &WalletId, token: &TokenId) -> u128 {
        self.wallets
            .get(&(*wallet, *token))
            .copied()
            .unwrap_or(0)
    }

    /// 2026-10-23 (SSE: balances pushed to wallets): every (wallet, token) whose balance differs between `self` (the
    /// older state) and `newer`, with its NEW balance (0 when the entry disappeared). One merge walk over the two
    /// ordered maps; internal reserved entries (the batch-nonce high-water) are not balances and are left out.
    pub fn changed_balances(&self, newer: &SigilState) -> Vec<(WalletId, TokenId, u128)> {
        use std::cmp::Ordering;
        let mut out = Vec::new();
        let mut a = self.wallets.iter().peekable();
        let mut b = newer.wallets.iter().peekable();
        loop {
            let (ka, kb) = (a.peek().map(|(k, _)| **k), b.peek().map(|(k, _)| **k));
            match (ka, kb) {
                (None, None) => break,
                (Some(k), None) => { a.next(); out.push((k.0, k.1, 0)); }
                (None, Some(k)) => { let v = *b.next().unwrap().1; out.push((k.0, k.1, v)); }
                (Some(x), Some(y)) => match x.cmp(&y) {
                    Ordering::Less => { a.next(); out.push((x.0, x.1, 0)); }
                    Ordering::Greater => { let v = *b.next().unwrap().1; out.push((y.0, y.1, v)); }
                    Ordering::Equal => {
                        let (va, vb) = (*a.next().unwrap().1, *b.next().unwrap().1);
                        if va != vb { out.push((y.0, y.1, vb)); }
                    }
                },
            }
        }
        out.retain(|(_, t, _)| *t != NONCE_TOKEN);
        out
    }

    /// R0: the author's batch replay-nonce high-water (0 if never set). Stored as a
    /// reserved-token balance (see [`NONCE_TOKEN`]).
    pub fn nonce_of(&self, author: &WalletId) -> u64 {
        self.balance_of(author, &NONCE_TOKEN) as u64
    }

    /// R0 replay guard: accept `nonce` iff it STRICTLY exceeds the author's stored
    /// high-water, then advance it. A replayed/stale/reordered batch is rejected at
    /// CONSENSUS level (committed in `wallet_state_root`), not just by the ephemeral,
    /// per-node, restart-fragile mempool seen-set. Home-shard-local under
    /// `shard(author)`, so it is a Phase-A precheck at zero cross-shard cost in PRISM.
    pub fn check_and_bump_nonce(&mut self, author: &WalletId, nonce: u64) -> Result<(), CommitError> {
        let cur = self.nonce_of(author);
        if nonce <= cur {
            return Err(CommitError::NonceReplay { got: nonce, have: cur });
        }
        self.set_balance(*author, NONCE_TOKEN, nonce as u128);
        Ok(())
    }

    /// Read-only pool lookup.
    pub fn pool(&self, pool: &PoolId) -> Option<&PoolState> {
        self.pools.get(pool)
    }

    /// Read-only listing of every pool — for a `/pools` discovery endpoint.
    /// Reads are always free; writes still go only through
    /// [`commit_state_transition`].
    pub fn pools_iter(&self) -> impl Iterator<Item = (&PoolId, &PoolState)> {
        self.pools.iter()
    }

    /// Read-only contract slot lookup.
    pub fn contract_slot(&self, contract: &ContractId, slot: &SlotId) -> [u8; 32] {
        self.contracts
            .get(&(*contract, *slot))
            .copied()
            .unwrap_or([0u8; 32])
    }

    /// Read-only master-wallet lookup. `None` means protocol-fee skim is
    /// off — block producers + DEX swaps behave as if no bank exists.
    pub fn master_wallet(&self) -> Option<WalletId> {
        self.master_wallet
    }

    // ── pub(crate) mutators — invoked ONLY by commit_state_transition ──────

    pub(crate) fn set_balance(&mut self, wallet: WalletId, token: TokenId, amount: u128) {
        // Maintain the incremental multiset accumulator: remove the old entry's
        // leaf (if any), add the new one (if non-zero). All wallet writes route
        // through here, so `wallet_acc` always equals the from-scratch multiset.
        let old = self.wallets.get(&(wallet, token)).copied().unwrap_or(0);
        if old != 0 {
            self.wallet_acc = acc_sub(self.wallet_acc, wallet_leaf(&wallet, &token, old));
        }
        if amount == 0 {
            self.wallets.remove(&(wallet, token));
        } else {
            self.wallets.insert((wallet, token), amount);
            self.wallet_acc = acc_add(self.wallet_acc, wallet_leaf(&wallet, &token, amount));
        }
        // Track native-token supply incrementally (transfers net to zero; only
        // mints/burns move it). The cap is enforced at the commit chokepoint.
        //
        // SECURITY: use SATURATING (not wrapping) arithmetic. With wrapping, a
        // crafted sequence of SetBalance mutations could push the running supply
        // past u128::MAX and wrap it back below MAX_SUPPLY, so the once-at-end
        // cap check (`native_supply > MAX_SUPPLY`) would pass while wallets hold
        // astronomically more than 21M NATIVE. Saturating arithmetic can only
        // ever pin the counter HIGH on overflow (and `old` never exceeds the
        // supply in a consistent state, so the sub never underflows), so any
        // state whose true native supply exceeds the cap leaves the counter
        // above the cap too — the chokepoint reliably rejects it.
        if token == NATIVE {
            self.native_supply = self.native_supply.saturating_sub(old).saturating_add(amount);
        }
    }

    pub(crate) fn set_pool(&mut self, pool: PoolId, state: PoolState) {
        // Maintain the incremental multiset accumulator: remove old leaf, add new.
        if let Some(old_state) = self.pools.get(&pool) {
            self.pool_acc = acc_sub(self.pool_acc, pool_leaf(&pool, old_state));
        }
        self.pools.insert(pool, state);
        if let Some(new_state) = self.pools.get(&pool) {
            self.pool_acc = acc_add(self.pool_acc, pool_leaf(&pool, new_state));
        }
    }

    pub(crate) fn push_event_hash(&mut self, h: [u8; 32]) {
        self.block_events.push(h);
        self.events_acc = acc_add(self.events_acc, event_leaf(&h));
    }

    /// Restore the block-scoped event log to `leaves`. This is the ONLY supported way for a
    /// block PRODUCER to compute a header `event_log_root` that its followers will agree with,
    /// and it exists because the producer and the follower do not commit the same way.
    ///
    /// [`commit_state_transition`] clears the block-scoped event log on every call — correctly,
    /// because one call is meant to be one block. A FOLLOWER applies a whole block in exactly
    /// one call (`ChainTip::apply`), so its event log ends up holding every event in the block.
    /// A PRODUCER builds the body by committing ONE TRANSACTION AT A TIME, so each commit wipes
    /// the previous transaction's events, and `roots()` at the end of the loop sees at most the
    /// final transaction's — in practice an empty log, which hashes to all-zero.
    ///
    /// While no transaction emitted any event, both sides computed all-zero and the asymmetry
    /// was invisible. That is the dangerous kind of dormant bug: it is not latent in a rare
    /// branch, it is latent in the *absence* of data. The moment a single event existed, the
    /// producer published all-zero and every follower computed something else, and because
    /// `Block::check_roots_match` covers `event_log_root`, the follower refused the block.
    /// Measured 2026-09-10: happysrv froze at h=5,525,905 with `STATE DIVERGENCE`, and since the
    /// producer had already minted those blocks, reinstalling the previous binary did not heal
    /// it — a producer cannot be rolled back out of its own history.
    ///
    /// Pass the `PushEventHash` leaves taken from the accumulated mutation list, in order: that
    /// is the exact list, in the exact order, the follower will apply, so the two roots agree by
    /// construction rather than by coincidence.
    pub fn restore_block_event_log(&mut self, leaves: &[[u8; 32]]) {
        self.block_events.clear();
        self.events_acc = [0u64; 4];
        for h in leaves {
            self.push_event_hash(*h);
        }
    }

    pub(crate) fn set_contract_slot(
        &mut self,
        contract: ContractId,
        slot: SlotId,
        value: [u8; 32],
    ) {
        // Maintain the incremental multiset accumulator: remove old leaf, add new.
        if let Some(old_val) = self.contracts.get(&(contract, slot)) {
            self.contract_acc = acc_sub(self.contract_acc, contract_leaf(&contract, &slot, old_val));
        }
        if value == [0u8; 32] {
            self.contracts.remove(&(contract, slot));
        } else {
            self.contracts.insert((contract, slot), value);
            self.contract_acc = acc_add(self.contract_acc, contract_leaf(&contract, &slot, &value));
        }
    }

    pub(crate) fn clear_block_events(&mut self) {
        self.block_events.clear();
        self.events_acc = [0u64; 4];
    }

    /// One-shot install of the master wallet. Subsequent calls are rejected
    /// at the [`commit_state_transition`] gate — this raw mutator silently
    /// overwrites if reached, so the policing happens one level up.
    pub(crate) fn set_master_wallet(&mut self, wallet: WalletId) {
        self.master_wallet = Some(wallet);
    }
}

/// A single mutation queued by a transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateMutation {
    /// Set a wallet balance for a specific token.
    SetBalance {
        wallet: WalletId,
        token: TokenId,
        #[serde(with = "u128_str")]
        amount: u128,
    },
    /// Replace a DEX pool's state.
    SetPool { pool: PoolId, state: PoolState },
    /// Push a typed-event hash into the current block's event log. The actual
    /// event encoding lives in `sigil-events`.
    PushEventHash([u8; 32]),
    /// Set a contract storage slot.
    SetContractSlot { contract: ContractId, slot: SlotId, value: [u8; 32] },

    /// PV-1: publish a wallet's shielded public key.
    ///
    /// One transparent transaction that redirects a wallet's future income into the pool:
    /// after it, block rewards for this wallet are minted as shielded notes instead of a
    /// transparent balance. A wallet that never registers keeps receiving transparent
    /// rewards, so this cannot break an existing miner.
    ///
    /// The key is PUBLIC by nature — `compress2` is one-way, so publishing it never
    /// exposes the spend key. What it does expose is that this wallet intends to receive
    /// privately, which is unavoidable: someone has to be told where to send.
    RegisterShieldedAddress {
        wallet: WalletId,
        pk_shield: [u8; 32],
        /// The X25519 note-delivery key (`pk_enc`), added alongside `pk_shield` so
        /// senders can seal a ciphertext this wallet can trial-decrypt. `#[serde(default)]`
        /// keeps this readable against any snapshot written before delivery existed.
        #[serde(default)]
        pk_encrypt: Option<[u8; 32]>,
        /// SQIsign L5 public key (129 bytes, `sqisign-rs 0.3`), upgrading this wallet's
        /// RAMP authorization to post-quantum. Optional and `#[serde(default)]` so every
        /// existing snapshot and every existing client keeps working unchanged.
        ///
        /// Publishing this is a one-way door: from then on `Shield`/`Unshield` from this
        /// wallet must carry a SQIsign signature IN ADDITION to Ed25519. See
        /// `shielded::ShieldedPool::sqi_keys` for why require-both, and why there is no
        /// removal path.
        #[serde(default)]
        pk_sqi: Option<Vec<u8>>,
    },

    /// PV-1: move value from a transparent wallet into the shielded pool.
    ///
    /// Debits `amount` from `(from, NATIVE)` and appends `cm` as a note commitment worth
    /// that amount. Supply is unchanged in aggregate — value crosses domains, it is not
    /// created or destroyed, and `ShieldedPool::value_locked` records the crossing.
    Shield {
        from: WalletId,
        #[serde(with = "u128_str")]
        amount: u128,
        /// `compress2(amount, blinding)` — the note the depositor can later spend.
        cm: [u8; 32],
        /// Sealed to the depositor's own delivery key (2026-09-08); see `SigilTx::Shield`.
        /// 2026-09-11 — `skip_serializing_if` REMOVED for bincode symmetry. `StateMutation`
        /// travels inside `Block.transition` on the bincode backfill wire, and bincode has no
        /// field names to skip by: a skipped `None` writes zero bytes while the decoder still
        /// reads a one-byte `Option` tag, desynchronising the stream from that record on. See
        /// `SigilTx::Shield::note_ciphertext` and `SigilBlockHeaderV0::topology_commitment` —
        /// same bug, third and fourth occurrence. Nothing here is hashed (no state root
        /// serializes mutations; the chain log is JSON/MessagePack and both are
        /// self-describing), so the attribute bought nothing and cost the second node its sync.
        #[serde(default)]
        note_ciphertext: Option<String>,
    },

    /// PV-1: mint a block reward DIRECTLY into the shielded pool.
    ///
    /// Distinct from [`Shield`](StateMutation::Shield) in two ways that matter:
    ///
    /// It has no transparent source — the value is newly emitted, so nothing is debited
    /// and `native_supply` is untouched; the reward enters the shielded domain instead of
    /// the transparent one. The 21M cap still governs, because it is checked against
    /// `native_supply + value_locked`.
    ///
    /// And it is EXEMPT from the denomination rule, deliberately. Denominations exist to
    /// stop shield/unshield value correlation across the transparent boundary, and a
    /// coinbase has no transparent side to correlate with: the reward amount is already
    /// public and already bound to its block. Forcing the ladder on it measured 11.9 notes
    /// per block instead of 1 — a twelve-fold cost in pool capacity and proving work for
    /// zero privacy gain.
    ShieldedCoinbase {
        /// Recipient's shielded key, from the registry. Recorded so a verifier can
        /// recompute the commitment.
        pk_shield: [u8; 32],
        #[serde(with = "u128_str")]
        amount: u128,
        /// `compress2(compress2(amount, blinding), pk_shield)`, with the blinding derived
        /// deterministically from `(height, pk_shield)` so the miner can recompute and
        /// spend it without any ciphertext being published.
        cm: [u8; 32],
        /// Sealed `(value, blinding)` for the recipient — the same delivery envelope
        /// `ShieldedSpend` outputs carry.
        ///
        /// WHY THIS HAD TO EXIST (live money bug, 2026-08-26): the deterministic blinding
        /// above means a miner CAN recompute their note "without any ciphertext" — but
        /// only if they already know `(height, amount)`, and the only place that pair
        /// exists is inside historical block bodies. Measured on the live chain: 15,047
        /// notes, every single one with no ciphertext, and the apply path discarding
        /// `pk_shield` so no index could answer it either. Net effect, reported by an
        /// operator: register a wallet, mine, and the balance never moves — the rewards
        /// were real and locked in the pool, but nothing could locate them short of
        /// scanning 2.24M blocks. A wallet cannot do that; trial-decrypting a ciphertext
        /// it can.
        ///
        /// Leaks nothing new: `pk_shield` and `amount` are already public in this
        /// mutation, and `coinbase_blinding`'s own doc records that a coinbase note is
        /// attributable at MINT time by design, private only at SPEND time. This makes
        /// discovery practical, not the note more visible.
        ///
        /// `Option` + `#[serde(default)]` so a `None` still reads back from every block minted
        /// before this field existed — historical bodies, and the roots computed over them, are
        /// untouched, because nothing hashes a mutation and the chain log is self-describing.
        /// 2026-09-11 — `skip_serializing_if` REMOVED for bincode symmetry. `StateMutation`
        /// travels inside `Block.transition` on the bincode backfill wire, and bincode has no
        /// field names to skip by: a skipped `None` writes zero bytes while the decoder still
        /// reads a one-byte `Option` tag, desynchronising the stream from that record on. See
        /// `SigilTx::Shield::note_ciphertext` and `SigilBlockHeaderV0::topology_commitment` —
        /// same bug, third and fourth occurrence. Nothing here is hashed (no state root
        /// serializes mutations; the chain log is JSON/MessagePack and both are
        /// self-describing), so the attribute bought nothing and cost the second node its sync.
        #[serde(default)]
        ct: Option<String>,
    },

    /// PV-1: a shielded-to-shielded spend. Amounts stay hidden.
    ///
    /// The chokepoint enforces the *state* half of the rules — the nullifier is fresh and
    /// the output commitments are appended. The *arithmetic* half (this note existed, it
    /// was worth what was spent, outputs are bound to the conserved amounts and in range)
    /// is what the STARK proof establishes, and it must be verified BEFORE this mutation
    /// is constructed. See the `ShieldedSpend` handling in
    /// [`commit_state_transition`] for why this crate does not verify it here.
    ShieldedSpend {
        /// The anonymity-set root this spend proves membership against. Must be a root
        /// the pool actually held (see `ShieldedPool::is_known_anchor`) — accepting an
        /// arbitrary root would let a prover invent a tree containing a note of any value.
        anchor: [u8; 32],
        /// Revealed spend tag; membership in the nullifier set means already-spent.
        ///
        /// ⚠️ This is the FIRST input's tag, not necessarily the only one. Read
        /// `extra_nullifiers` too — or better, do not read either directly.
        nullifier: [u8; 32],
        /// Tags for inputs beyond the first. Empty for a 1-input spend.
        ///
        /// `#[serde(default)]` so every ShieldedSpend already written into the chain log
        /// keeps deserialising into the new shape.
        #[serde(default)]
        extra_nullifiers: Vec<[u8; 32]>,
        /// New note commitments to append, in order.
        cm_outs: Vec<[u8; 32]>,
        /// The public fee, credited to the master wallet.
        #[serde(with = "u128_str")]
        fee: u128,
        /// The winterfell STARK proving value opening, conservation, membership,
        /// nullifier derivation, position binding, output↔commitment binding, and the
        /// per-output range bound. Verified by the chokepoint — never trusted.
        proof: Vec<u8>,
        /// Per-output delivery ciphertext (`sigil_shield::note_cipher::NoteCiphertext`
        /// JSON), same order as `cm_outs`. `None`/absent means the sender did not attach
        /// one for that output (e.g. their own change note, whose preimage they already
        /// hold). NOT a proof input — the STARK does not see this — purely auxiliary
        /// data riding on the transaction so the recipient's wallet can discover the
        /// payment without an out-of-band channel. `#[serde(default)]` so a
        /// pre-delivery snapshot still deserializes.
        #[serde(default)]
        note_ciphertexts: Vec<Option<String>>,
    },

    /// PV-1: move value out of the shielded pool into a transparent wallet.
    ///
    /// An unshield is a shielded spend whose PUBLIC value is credited to a transparent
    /// wallet instead of to the master fee account, so it carries the same proof and is
    /// verified the same way. It must: without a proof binding `(nullifier, amount)` to a
    /// real note in the anchored tree, anyone could name any nullifier and any amount and
    /// drain the pool — the value check alone only bounds the theft by the pool's size.
    ///
    /// `amount` occupies the circuit's public-fee slot; `cm_outs` are the change notes.
    Unshield {
        to: WalletId,
        #[serde(with = "u128_str")]
        amount: u128,
        anchor: [u8; 32],
        nullifier: [u8; 32],
        cm_outs: Vec<[u8; 32]>,
        proof: Vec<u8>,
        /// Per-change-output delivery ciphertext, same order as `cm_outs` (2026-10-19,
        /// sigil-g3). Withdrawals had none, so their change note could only be remembered
        /// by the wallet that made it — never found again from the seed. On g3 every note
        /// must carry a view-tagged envelope (the chain rule), so this is required there.
        /// `#[serde(default)]` keeps every recorded unshield deserialising.
        #[serde(default)]
        note_ciphertexts: Vec<Option<String>>,
    },

    /// P5-C: typed delta for a DEX swap. Carries enough context for the
    /// chokepoint to verify the k-invariant + balance conservation as one
    /// unit before expanding into [`SetBalance`] + [`SetPool`] primitives.
    /// Reduces the wire surface a producer has to set explicitly (no need
    /// to compute the two SetBalance calls + the SetPool — the chokepoint
    /// does it from the delta), and makes "this is a swap" legible to
    /// future audit / STARK-proof generation.
    SwapDelta {
        from: WalletId,
        pool: PoolId,
        in_token: TokenId,
        #[serde(with = "u128_str")]
        in_amt: u128,
        out_token: TokenId,
        #[serde(with = "u128_str")]
        out_amt: u128,
        #[serde(with = "u128_str")]
        fee: u128,
        /// Pool snapshot after the swap. The chokepoint verifies this
        /// against the math: reserves shifted by exactly (in_amt, -out_amt)
        /// on the right sides, and `reserve_a × reserve_b` did not shrink
        /// (the k-invariant — fees compound into reserves so k must grow
        /// or stay equal).
        pool_after: PoolState,
    },

    /// P5-C: typed delta for an LP deposit. Carries the amounts deposited
    /// plus the resulting `shares_minted` so the chokepoint can verify
    /// `pool_after.lp_shares == prev.lp_shares + shares_minted` and refuse
    /// share-creation that doesn't conserve.
    LpDelta {
        from: WalletId,
        pool: PoolId,
        #[serde(with = "u128_str")]
        amt_a: u128,
        #[serde(with = "u128_str")]
        amt_b: u128,
        #[serde(with = "u128_str")]
        shares_minted: u128,
        #[serde(with = "u128_str")]
        fee: u128,
        pool_after: PoolState,
    },

    /// P5-C: typed delta for an LP burn / withdraw. Symmetric to
    /// [`LpDelta`] — the chokepoint verifies
    /// `pool_after.lp_shares == prev.lp_shares - shares_burned`
    /// and that the withdrawn amounts come pro-rata from the reserves.
    LpBurnDelta {
        from: WalletId,
        pool: PoolId,
        #[serde(with = "u128_str")]
        shares_burned: u128,
        #[serde(with = "u128_str")]
        amt_a_out: u128,
        #[serde(with = "u128_str")]
        amt_b_out: u128,
        #[serde(with = "u128_str")]
        fee: u128,
        pool_after: PoolState,
    },

    /// One-shot install of the protocol-fee recipient (the "master wallet").
    /// Emitted ONLY in the genesis transition. The commit gate rejects any
    /// later [`SetMasterWallet`] with [`CommitError::MasterWalletAlreadySet`]
    /// — once the bank is installed it stays installed for the lifetime of
    /// the chain.
    SetMasterWallet { wallet: WalletId },

    /// v9: move the protocol-fee recipient to `wallet` — accepted ONLY when
    /// `(transition.at_height, wallet)` is an entry of the compiled-in
    /// [`MASTER_WALLET_ROTATIONS`] schedule; anything else is refused with
    /// [`CommitError::UnscheduledMasterRotation`]. Appended as the LAST variant on purpose:
    /// blocks are bincode-encoded by variant index, so every block already on disk or on
    /// the wire keeps its bytes. A pre-v9 follower cannot decode a block carrying this
    /// variant and stops there, loudly, which is the correct behaviour for a binary that
    /// would otherwise pay the wrong wallet.
    RotateMasterWallet { wallet: WalletId },
}

/// A batched, atomic state transition. Always processed by
/// [`commit_state_transition`] — never applied piecemeal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateTransition {
    /// Block height this transition seals into.
    pub at_height: u64,
    /// Mutations applied in order. Phase 0 does not enforce ordering rules;
    /// Phase 3 STARK proof attests the ordering plus arithmetic safety.
    pub mutations: Vec<StateMutation>,
}

/// Errors from the chokepoint. None are recoverable mid-block; producers must
/// drop the offending tx and re-attempt at the next height.
#[derive(Debug, thiserror::Error)]
pub enum CommitError {
    /// `transition.at_height` didn't match `expected_height`.
    #[error("height mismatch in commit: expected {expected}, got {got}")]
    WrongHeight { expected: u64, got: u64 },

    /// A shielded-pool rule was violated (double-spend, pool full, unshield overdraw).
    #[error("shielded: {0}")]
    Shielded(#[from] shielded::ShieldedError),

    /// The spend proved membership against a root this pool never had. Accepting an
    /// unknown anchor would let a prover fabricate a tree containing a note of any value.
    #[error("shielded: unknown anchor {0:02x?}", anchor)]
    UnknownAnchor { anchor: [u8; 32] },

    /// The shielded-spend STARK did not verify. The mutation is refused outright — this
    /// is the fail-closed path that PV-0 established must never be able to fall through.
    #[error("shielded: spend proof rejected: {reason}")]
    ShieldedProofRejected { reason: String },

    /// The transition's post-state native supply would exceed the hard 21M cap
    /// ([`MAX_SUPPLY`]). The whole block is rejected — no path may inflate past
    /// 21,000,000 SIGIL. This is the consensus teeth behind the compile-time cap.
    #[error("supply cap exceeded: post-state native supply {supply} > MAX_SUPPLY {cap}")]
    SupplyCapExceeded { supply: u128, cap: u128 },

    /// A future check (post-Phase 0) decided the transition violates an
    /// invariant. Carries a freeform reason.
    #[error("invariant violation: {0}")]
    Invariant(String),

    /// R0: a batch nonce did not strictly exceed the author's stored high-water — a
    /// replayed (or stale/reordered) batch. The whole transition is rejected.
    #[error("batch replay: nonce {got} <= stored high-water {have}")]
    NonceReplay { got: u64, have: u64 },

    /// R0: a mutation targeted the reserved [`NONCE_TOKEN`] slot. Only
    /// `check_and_bump_nonce` may write it; a direct `SetBalance` is a forgery attempt.
    #[error("reserved token: NONCE_TOKEN may not be written via SetBalance")]
    ReservedToken,

    /// P5-C: A typed delta (SwapDelta / LpDelta / LpBurnDelta) carried a
    /// `pool_after` shape that contradicts what the math should produce —
    /// k-invariant shrank, shares didn't conserve, balances overflow, etc.
    /// A producer that emits a typed delta MUST have run the math first
    /// (sigil-tx::apply_tx does); a divergence at the chokepoint means
    /// the producer is buggy or malicious.
    #[error("delta math invariant failed: {0}")]
    DeltaInvariant(String),

    /// P5-C: a typed delta references a pool that doesn't exist yet. Pool
    /// creation goes through LpDelta on a fresh PoolId — never SwapDelta
    /// or LpBurnDelta.
    #[error("delta against unknown pool")]
    UnknownPool,

    /// P5-C: an arithmetic overflow occurred while applying a delta. Should
    /// never happen on well-formed input but caught defensively because
    /// u128 math sits right at the edge of representability for some DEX
    /// scenarios.
    #[error("delta arithmetic overflow")]
    DeltaOverflow,

    /// Block tried to re-install the master wallet after genesis. Reject —
    /// the master wallet is set once at the chain's birth and never
    /// re-assigned without a hard fork.
    #[error("master wallet already set; cannot re-install without consensus upgrade")]
    MasterWalletAlreadySet,

    /// v9: a `RotateMasterWallet` that is not on the compiled-in schedule — wrong height,
    /// wrong wallet, or no rotation scheduled at all. A producer that emits one is buggy or
    /// trying to redirect the dev fee; the block is rejected.
    #[error("unscheduled master-wallet rotation at height {at_height} to {wallet:02x?}")]
    UnscheduledMasterRotation { at_height: u64, wallet: WalletId },
}

// ── P5-C delta application helpers ────────────────────────────────────────
//
// Each `apply_*_delta` inflates a typed delta into the low-level
// SetBalance/SetPool primitives + verifies chokepoint guards. Typed deltas
// are produced by trusted code (sigil-tx::apply_tx → sigil_dex math); the
// chokepoint isn't re-deriving the AMM curve, it's catching the case where
// a delta got MUNGED in transit — shares didn't conserve, reserves shifted
// by wrong amounts, sender's balance can't cover the in-token + fee. Those
// are the signals a malicious or buggy producer flashes.

fn apply_swap_delta(
    state: &mut SigilState,
    from: WalletId,
    pool: PoolId,
    in_token: TokenId,
    in_amt: u128,
    out_token: TokenId,
    out_amt: u128,
    fee: u128,
    pool_after: PoolState,
) -> Result<(), CommitError> {
    let prev = state.pool(&pool).ok_or(CommitError::UnknownPool)?.clone();

    let is_a_to_b = in_token == prev.token_a && out_token == prev.token_b;
    let is_b_to_a = in_token == prev.token_b && out_token == prev.token_a;
    if !(is_a_to_b || is_b_to_a) {
        return Err(CommitError::DeltaInvariant(
            "swap delta tokens don't match pool pair".into(),
        ));
    }
    if pool_after.token_a != prev.token_a
        || pool_after.token_b != prev.token_b
        || pool_after.fee_bps != prev.fee_bps
        || pool_after.lp_shares != prev.lp_shares
    {
        return Err(CommitError::DeltaInvariant(
            "swap delta mutated immutable pool fields (token_a/b, fee_bps, lp_shares)".into(),
        ));
    }

    let (expected_a, expected_b) = if is_a_to_b {
        (
            prev.reserve_a.checked_add(in_amt).ok_or(CommitError::DeltaOverflow)?,
            prev.reserve_b.checked_sub(out_amt).ok_or(CommitError::DeltaInvariant(
                "swap delta reserve_b underflow on AtoB".into(),
            ))?,
        )
    } else {
        (
            prev.reserve_a.checked_sub(out_amt).ok_or(CommitError::DeltaInvariant(
                "swap delta reserve_a underflow on BtoA".into(),
            ))?,
            prev.reserve_b.checked_add(in_amt).ok_or(CommitError::DeltaOverflow)?,
        )
    };
    if pool_after.reserve_a != expected_a || pool_after.reserve_b != expected_b {
        return Err(CommitError::DeltaInvariant(
            "swap delta pool_after reserves don't match in_amt / out_amt".into(),
        ));
    }

    // k-invariant (audit HIGH-1): the chokepoint INDEPENDENTLY enforces that the
    // constant product reserve_a·reserve_b does not SHRINK (Uniswap-V2: fees make
    // it grow). Without this, the reserve-match check above only confirms the
    // pool moved by the CALLER-claimed (+in_amt, -out_amt) — it never checks that
    // out_amt respects the curve, so a malicious/buggy producer could set
    // out_amt ≈ reserve and drain the pool while the deltas still "match". The
    // real DEX math lives in sigil_dex::swap; this is the chokepoint's own guard.
    match (
        prev.reserve_a.checked_mul(prev.reserve_b),
        pool_after.reserve_a.checked_mul(pool_after.reserve_b),
    ) {
        (Some(k_before), Some(k_after)) => {
            if k_after < k_before {
                return Err(CommitError::DeltaInvariant(
                    "swap delta shrinks the constant-product invariant k".into(),
                ));
            }
        }
        // u128 product overflow (astronomically large reserves) — reject rather
        // than skip the guard. A u256 k-check is the follow-up for such pools.
        _ => {
            return Err(CommitError::DeltaInvariant(
                "swap delta reserve product exceeds u128 (k-invariant uncheckable)".into(),
            ));
        }
    }

    let from_native = state.balance_of(&from, &NATIVE);
    if in_token == NATIVE {
        let need = fee.checked_add(in_amt).ok_or(CommitError::DeltaOverflow)?;
        if from_native < need {
            return Err(CommitError::DeltaInvariant(
                "swap delta sender NATIVE balance can't cover in_amt+fee".into(),
            ));
        }
        state.set_balance(from, NATIVE, from_native - need);
    } else {
        if from_native < fee {
            return Err(CommitError::DeltaInvariant(
                "swap delta sender NATIVE balance can't cover fee".into(),
            ));
        }
        let sender_in = state.balance_of(&from, &in_token);
        if sender_in < in_amt {
            return Err(CommitError::DeltaInvariant(
                "swap delta sender can't cover in_amt".into(),
            ));
        }
        state.set_balance(from, NATIVE, from_native - fee);
        state.set_balance(from, in_token, sender_in - in_amt);
    }
    let sender_out = state.balance_of(&from, &out_token);
    let new_out = sender_out.checked_add(out_amt).ok_or(CommitError::DeltaOverflow)?;
    state.set_balance(from, out_token, new_out);
    state.set_pool(pool, pool_after);
    Ok(())
}

fn apply_lp_delta(
    state: &mut SigilState,
    from: WalletId,
    pool: PoolId,
    amt_a: u128,
    amt_b: u128,
    shares_minted: u128,
    fee: u128,
    pool_after: PoolState,
) -> Result<(), CommitError> {
    let prev_opt = state.pool(&pool).cloned();

    match &prev_opt {
        Some(prev) => {
            if pool_after.token_a != prev.token_a
                || pool_after.token_b != prev.token_b
                || pool_after.fee_bps != prev.fee_bps
            {
                return Err(CommitError::DeltaInvariant(
                    "lp delta mutated pool token pair or fee_bps on existing pool".into(),
                ));
            }
            let expected_a = prev.reserve_a.checked_add(amt_a).ok_or(CommitError::DeltaOverflow)?;
            let expected_b = prev.reserve_b.checked_add(amt_b).ok_or(CommitError::DeltaOverflow)?;
            let expected_shares = prev.lp_shares.checked_add(shares_minted).ok_or(CommitError::DeltaOverflow)?;
            if pool_after.reserve_a != expected_a
                || pool_after.reserve_b != expected_b
                || pool_after.lp_shares != expected_shares
            {
                return Err(CommitError::DeltaInvariant(
                    "lp delta pool_after doesn't match amt_a/amt_b/shares_minted".into(),
                ));
            }
        }
        None => {
            if pool_after.reserve_a != amt_a
                || pool_after.reserve_b != amt_b
                || pool_after.lp_shares != shares_minted
            {
                return Err(CommitError::DeltaInvariant(
                    "lp delta first-deposit pool_after doesn't match amt_a/amt_b/shares_minted".into(),
                ));
            }
        }
    }

    let from_native = state.balance_of(&from, &NATIVE);
    let need_native = if pool_after.token_a == NATIVE {
        fee.checked_add(amt_a).ok_or(CommitError::DeltaOverflow)?
    } else if pool_after.token_b == NATIVE {
        fee.checked_add(amt_b).ok_or(CommitError::DeltaOverflow)?
    } else {
        fee
    };
    if from_native < need_native {
        return Err(CommitError::DeltaInvariant(
            "lp delta sender NATIVE balance can't cover deposit + fee".into(),
        ));
    }
    state.set_balance(from, NATIVE, from_native - need_native);
    if pool_after.token_a != NATIVE {
        let bal_a = state.balance_of(&from, &pool_after.token_a);
        if bal_a < amt_a {
            return Err(CommitError::DeltaInvariant(
                "lp delta sender can't cover amt_a".into(),
            ));
        }
        state.set_balance(from, pool_after.token_a, bal_a - amt_a);
    }
    if pool_after.token_b != NATIVE {
        let bal_b = state.balance_of(&from, &pool_after.token_b);
        if bal_b < amt_b {
            return Err(CommitError::DeltaInvariant(
                "lp delta sender can't cover amt_b".into(),
            ));
        }
        state.set_balance(from, pool_after.token_b, bal_b - amt_b);
    }

    state.set_pool(pool, pool_after);
    Ok(())
}

fn apply_lp_burn_delta(
    state: &mut SigilState,
    from: WalletId,
    pool: PoolId,
    shares_burned: u128,
    amt_a_out: u128,
    amt_b_out: u128,
    fee: u128,
    pool_after: PoolState,
) -> Result<(), CommitError> {
    let prev = state.pool(&pool).ok_or(CommitError::UnknownPool)?.clone();

    if pool_after.token_a != prev.token_a
        || pool_after.token_b != prev.token_b
        || pool_after.fee_bps != prev.fee_bps
    {
        return Err(CommitError::DeltaInvariant(
            "lp-burn delta mutated immutable pool fields".into(),
        ));
    }
    let expected_a = prev.reserve_a.checked_sub(amt_a_out).ok_or(CommitError::DeltaInvariant(
        "lp-burn reserve_a underflow".into(),
    ))?;
    let expected_b = prev.reserve_b.checked_sub(amt_b_out).ok_or(CommitError::DeltaInvariant(
        "lp-burn reserve_b underflow".into(),
    ))?;
    let expected_shares = prev.lp_shares.checked_sub(shares_burned).ok_or(CommitError::DeltaInvariant(
        "lp-burn shares underflow".into(),
    ))?;
    if pool_after.reserve_a != expected_a
        || pool_after.reserve_b != expected_b
        || pool_after.lp_shares != expected_shares
    {
        return Err(CommitError::DeltaInvariant(
            "lp-burn delta pool_after doesn't match amt_*_out / shares_burned".into(),
        ));
    }

    let from_native = state.balance_of(&from, &NATIVE);
    if from_native < fee {
        return Err(CommitError::DeltaInvariant(
            "lp-burn delta sender NATIVE balance can't cover fee".into(),
        ));
    }
    state.set_balance(from, NATIVE, from_native - fee);
    let bal_a = state.balance_of(&from, &prev.token_a);
    let bal_b = state.balance_of(&from, &prev.token_b);
    state.set_balance(from, prev.token_a, bal_a.checked_add(amt_a_out).ok_or(CommitError::DeltaOverflow)?);
    state.set_balance(from, prev.token_b, bal_b.checked_add(amt_b_out).ok_or(CommitError::DeltaOverflow)?);

    state.set_pool(pool, pool_after);
    Ok(())
}

/// THE chokepoint. The single function allowed to mutate `SigilState`.
///
/// Side effects:
/// 1. Apply each `StateMutation` in `transition` to `state`.
/// 2. Compute the 4 state roots over the post-transition state.
/// 3. Return [`StateRoots`] for the caller to fold into the next header.
///
/// In Phase 3+ this also:
/// - Verifies a STARK proof attesting the transition.
/// - Cross-checks the resulting roots against the header's claimed roots.
/// - Aborts (halts the node) on divergence.
pub fn commit_state_transition(
    state: &mut SigilState,
    transition: &StateTransition,
    expected_height: u64,
) -> Result<StateRoots, CommitError> {
    commit_state_transition_with_master_schedule(state, transition, expected_height, MASTER_WALLET_ROTATIONS)
}

/// [`commit_state_transition`] with an explicit master-wallet rotation `schedule` in place of
/// the compiled-in [`MASTER_WALLET_ROTATIONS`]. This exists so a test or a simulator (chronos,
/// the sigil-node producer/follower agreement tests) can drive a rotation through the REAL
/// builder and the REAL follower before any entry is added to the live table. Production
/// callers use [`commit_state_transition`]; there is nothing this can do that the schedule
/// table cannot, so there is no second authority here — only a second test seam.
pub fn commit_state_transition_with_master_schedule(
    state: &mut SigilState,
    transition: &StateTransition,
    expected_height: u64,
    schedule: &[(u64, WalletId)],
) -> Result<StateRoots, CommitError> {
    if transition.at_height != expected_height {
        return Err(CommitError::WrongHeight {
            expected: expected_height,
            got: transition.at_height,
        });
    }
    // V7 NOTE GENERATION (2026-10-12). At the activation height the pool seals its 64-bit
    // epoch and opens the 256-bit one BEFORE this block's mutations, so every node does it
    // at the same block, and a spend in this block against a now-sealed v1 anchor still
    // settles (its generation is read from the archive). Idempotent after the first block.
    if sigil_header::v7_pool_active(expected_height) && !state.shielded.v7_active() {
        // sigil-g3 family (2026-10-19): the genesis block opens v7 as the ONLY generation.
        if sigil_header::IS_G3 {
            state.shielded.activate_v7_only();
        } else {
            state.shielded.activate_v7();
        }
    }
    for m in &transition.mutations {
        match m.clone() {
            StateMutation::SetBalance { wallet, token, amount } => {
                // R0: nobody may forge a replay-nonce via a crafted balance write.
                if token == NONCE_TOKEN {
                    return Err(CommitError::ReservedToken);
                }
                state.set_balance(wallet, token, amount);
            }
            StateMutation::SetPool { pool, state: s } => {
                state.set_pool(pool, s);
            }
            StateMutation::PushEventHash(h) => {
                state.push_event_hash(h);
            }
            StateMutation::SetContractSlot { contract, slot, value } => {
                state.set_contract_slot(contract, slot, value);
            }

            // ── PV-1 shielded pool ───────────────────────────────────────────────────
            StateMutation::RegisterShieldedAddress { wallet, pk_shield, pk_encrypt, pk_sqi } => {
                state.shielded.set_address(wallet, pk_shield);
                if let Some(pk) = pk_sqi {
                    // Length-checked inside `set_sqi_key`: a wrong-sized key is ignored
                    // rather than stored, so a malformed registration can never leave a
                    // wallet holding an unusable second factor it can no longer satisfy.
                    state.shielded.set_sqi_key(wallet, pk);
                }
                if let Some(pk_enc) = pk_encrypt {
                    state.shielded.set_encrypt_key(wallet, pk_enc);
                }
            }

            StateMutation::Shield { from, amount, cm, note_ciphertext } => {
                // RAMP DENOMINATION. The transparent side of a ramp names a wallet and an
                // amount, so an unusual amount links the two sides without touching any
                // proof. Standard denominations turn an amount into a bucket.
                if !shielded::is_denomination(amount) {
                    return Err(CommitError::Shielded(
                        shielded::ShieldedError::NotADenomination { amount },
                    ));
                }
                // Debit transparent, lock the value, append the note. Aggregate supply is
                // unchanged: the value crosses domains rather than being created.
                let bal = state.balance_of(&from, &NATIVE);
                let after = bal
                    .checked_sub(amount)
                    .ok_or_else(|| CommitError::DeltaInvariant(format!(
                        "shield: wallet holds {bal} but tried to shield {amount}"
                    )))?;
                // `append_note` FIRST, deliberately, and before any mutation in this arm
                // (2026-08-25). It is the only fallible call a REPLAYED `Shield` can now
                // hit (`DuplicateCommitment` — see that error's docs), and a `Shield` has
                // no nullifier check to reject the replay earlier the way `Unshield` and
                // `ShieldedSpend` do. Ordering it last (as it was) meant `lock_value` had
                // already incremented `value_locked` — the accounting the 21M supply cap
                // is checked against — before the rejection, so every replayed attempt
                // would leave a phantom locked-value increment behind even though nothing
                // was actually debited or minted. Doing the fallible append first means a
                // rejection (duplicate commitment, or the pre-existing pool-full case)
                // leaves state completely untouched, matching every other refused
                // mutation in this function.
                // Which generation the deposit lands in (v1 before activation; by shape
                // after), so its value is counted in that generation's own epoch.
                let generation = state.shielded.generation_for_new_note(&cm)?;
                state.shielded.append_note_with_delivery(cm, note_ciphertext)?;
                state.shielded.lock_value_in(generation, amount)?;
                state.set_balance(from, NATIVE, after);
                state.shielded.remember_anchor_dirty();
            }

            StateMutation::ShieldedCoinbase { pk_shield: _, amount, cm, ct } => {
                // A coinbase commitment is a v1 (MiMC) note; minted into a v7 epoch it could
                // never be opened and the reward would be burned. Dormant on g2 (coinbase is
                // transparent), refused outright until a v7 coinbase commitment exists.
                if state.shielded.v7_active() {
                    return Err(CommitError::Shielded(shielded::ShieldedError::CoinbaseUnsupportedInV7));
                }
                // Newly emitted value: nothing is debited, and it enters the shielded
                // domain rather than the transparent one. No denomination check — see the
                // variant's docs for why that is a deliberate exemption rather than a gap.
                state.shielded.lock_value(amount)?;
                // Keep the delivery envelope alongside the commitment so a wallet can
                // find this note by trial-decryption instead of a full chain scan.
                state.shielded.append_note_with_delivery(cm, ct)?;
                state.shielded.remember_anchor_dirty();
            }

            StateMutation::ShieldedSpend { anchor, nullifier, extra_nullifiers, cm_outs, fee, proof, note_ciphertexts } => {
                // FIXED FEE. A freely-chosen fee is public and therefore a fingerprint:
                // amounts stay hidden while the fee quietly identifies the sender. One
                // mandatory value makes it carry no information.
                if fee != shielded::SHIELDED_FEE {
                    return Err(CommitError::Shielded(shielded::ShieldedError::WrongFee {
                        expected: shielded::SHIELDED_FEE,
                        got: fee,
                    }));
                }
                // 1. The anchor must be a root this pool genuinely had — in the rolling
                //    window, or as the sealed final root of an earlier epoch. It also
                //    tells us WHICH generation was proven against, which step 2 needs.
                let Some(spend_epoch) = state.shielded.epoch_of_anchor(&anchor) else {
                    return Err(CommitError::UnknownAnchor { anchor });
                };
                let Some(generation) = state.shielded.generation_of_anchor(&anchor) else {
                    return Err(CommitError::UnknownAnchor { anchor });
                };
                // 2. EVERY nullifier this spend reveals, gathered once so no step below can
                //    accidentally consider only the first. A 2-input spend that verifies
                //    while recording one tag leaves the other note spendable — a
                //    double-spend by omission, and the likeliest way this feature gets
                //    deployed wrongly.
                let nfs: Vec<[u8; 32]> = std::iter::once(nullifier)
                    .chain(extra_nullifiers.iter().copied())
                    .collect();

                //    DISTINCTNESS, before anything else touches them. The circuit accepts
                //    one note fed in as both inputs: both blocks are independently valid and
                //    the conservation lane simply sums twice the value. The only tell is the
                //    repeated tag, and a set makes the duplicate insert a no-op — one note
                //    burned, double the value out. This check is the whole defence.
                for i in 0..nfs.len() {
                    for j in (i + 1)..nfs.len() {
                        if nfs[i] == nfs[j] {
                            return Err(CommitError::Shielded(
                                shielded::ShieldedError::NullifierAlreadySpent(nfs[i]),
                            ));
                        }
                    }
                }

                //    Freshness BEFORE proof work — a replay is cheap to reject. Scoped to
                //    the anchor's epoch: the circuit binds `nf` to an in-tree position, so
                //    the same raw nullifier can belong to two different notes in two
                //    different generations, and judging them the same would freeze one.
                //    ALL of them are checked here, so step 4 cannot fail halfway.
                for nf in &nfs {
                    if state.shielded.is_spent_in_epoch(spend_epoch, nf) {
                        return Err(CommitError::Shielded(
                            shielded::ShieldedError::NullifierAlreadySpent(*nf),
                        ));
                    }
                }
                // 3. The arithmetic half. This is the step that makes the hidden amounts
                //    safe: it proves the notes existed, were worth what was spent, and that
                //    every output commitment is bound to an in-range conserved amount.
                //    Verified here, in the chokepoint, so no caller can skip it. The anchor's
                //    GENERATION selects the verifier family (v1: MiMC v4/v5/v6, where the
                //    nullifier count then selects the circuit; v7: Rescue spend_full_v7).
                state.shielded.verify_spend_against_anchor(expected_height, &anchor, &nfs, fee, &cm_outs, &proof)
                    .map_err(|e| CommitError::ShieldedProofRejected { reason: e.to_string() })?;
                // 4. Only now mutate. ALL-OR-NOTHING: every tag was proven distinct and
                //    fresh above, and `spend_nullifier_in_epoch` fails only on a duplicate
                //    insert, so no insert in this loop can fail once the first has
                //    succeeded. That is what makes the pair atomic without a rollback path.
                for nf in &nfs {
                    state.shielded.spend_nullifier_in_epoch(spend_epoch, *nf)?;
                }
                //    Outputs land in the tree of the generation the spend was proven in —
                //    never chosen by shape — and the fee leaves that generation's value.
                for (i, cm) in cm_outs.iter().enumerate() {
                    let ct = note_ciphertexts.get(i).cloned().flatten();
                    state.shielded.append_note_in(generation, *cm, ct)?;
                }
                // The fee leaves the shielded domain and is credited transparently.
                if fee > 0 {
                    state.shielded.unlock_value_in(generation, fee)?;
                    if let Some(master) = state.master_wallet {
                        let cur = state.balance_of(&master, &NATIVE);
                        let next = cur
                            .checked_add(fee)
                            .ok_or_else(|| CommitError::DeltaOverflow)?;
                        state.set_balance(master, NATIVE, next);
                    }
                }
                state.shielded.remember_anchor_dirty();
            }

            StateMutation::Unshield { to, amount, anchor, nullifier, cm_outs, proof, note_ciphertexts } => {
                // Same ramp rule as Shield — the exit is the other half of the
                // correlation attack and has to be equally coarse.
                if !shielded::is_denomination(amount) {
                    return Err(CommitError::Shielded(
                        shielded::ShieldedError::NotADenomination { amount },
                    ));
                }
                // Same epoch scoping as `ShieldedSpend` — the anchor names the
                // generation, and the nullifier is only meaningful within it.
                let Some(spend_epoch) = state.shielded.epoch_of_anchor(&anchor) else {
                    return Err(CommitError::UnknownAnchor { anchor });
                };
                let Some(generation) = state.shielded.generation_of_anchor(&anchor) else {
                    return Err(CommitError::UnknownAnchor { anchor });
                };
                if state.shielded.is_spent_in_epoch(spend_epoch, &nullifier) {
                    return Err(CommitError::Shielded(
                        shielded::ShieldedError::NullifierAlreadySpent(nullifier),
                    ));
                }
                // The SAME proof a shielded spend uses, with `amount` in the public-value
                // slot. This is what ties the withdrawal to a note the caller actually
                // owns; `unlock_value`'s overdraw check alone would only cap the theft at
                // the pool's balance, not prevent it.
                state.shielded
                    .verify_spend_against_anchor(expected_height, &anchor, std::slice::from_ref(&nullifier), amount, &cm_outs, &proof)
                    .map_err(|e| CommitError::ShieldedProofRejected { reason: e.to_string() })?;
                state.shielded.unlock_value_in(generation, amount)?;
                state.shielded.spend_nullifier_in_epoch(spend_epoch, nullifier)?;
                for (i, cm) in cm_outs.iter().enumerate() {
                    let ct = note_ciphertexts.get(i).cloned().flatten();
                    state.shielded.append_note_in(generation, *cm, ct)?;
                }
                let cur = state.balance_of(&to, &NATIVE);
                let next = cur
                    .checked_add(amount)
                    .ok_or_else(|| CommitError::DeltaOverflow)?;
                state.set_balance(to, NATIVE, next);
                state.shielded.remember_anchor_dirty();
            }
            StateMutation::SwapDelta {
                from, pool, in_token, in_amt, out_token, out_amt, fee, pool_after,
            } => {
                apply_swap_delta(
                    state, from, pool, in_token, in_amt, out_token, out_amt, fee, pool_after,
                )?;
            }
            StateMutation::LpDelta {
                from, pool, amt_a, amt_b, shares_minted, fee, pool_after,
            } => {
                apply_lp_delta(
                    state, from, pool, amt_a, amt_b, shares_minted, fee, pool_after,
                )?;
            }
            StateMutation::LpBurnDelta {
                from, pool, shares_burned, amt_a_out, amt_b_out, fee, pool_after,
            } => {
                apply_lp_burn_delta(
                    state, from, pool, shares_burned, amt_a_out, amt_b_out, fee, pool_after,
                )?;
            }
            StateMutation::SetMasterWallet { wallet } => {
                if state.master_wallet.is_some() {
                    return Err(CommitError::MasterWalletAlreadySet);
                }
                state.set_master_wallet(wallet);
            }
            StateMutation::RotateMasterWallet { wallet } => {
                // The schedule IS the authority: the pair must match exactly, at exactly this
                // height. No signature, no env, no "operator" flag — a rotation is valid on
                // every node or on none.
                if scheduled_master_rotation_in(schedule, transition.at_height) != Some(wallet) {
                    return Err(CommitError::UnscheduledMasterRotation {
                        at_height: transition.at_height,
                        wallet,
                    });
                }
                state.set_master_wallet(wallet);
            }
        }
    }
    // HARD SUPPLY CAP — the consensus teeth behind the compile-time MAX_SUPPLY.
    // Transfers net to zero supply; only a mint/coinbase/over-funded-genesis can
    // trip this. A violating block is rejected outright — 21M can never inflate.
    // PV-1: shielding moves value OUT of `native_supply` and into the pool, so the cap
    // must govern the sum across both domains. Checking `native_supply` alone would let
    // total issuance drift upward every time value was shielded — a shield would read as
    // a burn, freeing headroom under the cap that was never actually returned.
    let total_issued = state
        .native_supply
        .checked_add(state.shielded.value_locked())
        .ok_or_else(|| CommitError::Invariant("supply accounting overflow".into()))?;
    if total_issued > MAX_SUPPLY {
        return Err(CommitError::SupplyCapExceeded { supply: total_issued, cap: MAX_SUPPLY });
    }

    // Publish the new anonymity-set root so spends built against it can be mined. Done
    // once per transition rather than per mutation: it rebuilds the full pool tree.
    if state.shielded.anchors_dirty() {
        state.shielded.refresh_anchor();
    }

    let roots = state.roots();
    state.clear_block_events();
    Ok(roots)
}

// ── Incremental multiset accumulator (Stargate #1) ─────────────────────────
// An additive multiset hash: root = Σ leaf(entry) over a 256-bit ([u64;4])
// accumulator. Order-independent (commutative), so insert = add4, remove =
// sub4, and the root is identical regardless of mutation order — every node
// computes the same value. O(1) per mutation vs O(state) rehash.

/// Domain-separated 256-bit leaf for a wallet entry `(wallet, token) -> amount`.
fn wallet_leaf(wallet: &WalletId, token: &TokenId, amount: u128) -> [u64; 4] {
    let mut h = blake3::Hasher::new();
    h.update(b"SIGIL/wallet-acc/v1");
    h.update(wallet);
    h.update(token);
    h.update(&amount.to_le_bytes());
    let b = h.finalize();
    let d = b.as_bytes();
    [
        u64::from_le_bytes(d[0..8].try_into().unwrap()),
        u64::from_le_bytes(d[8..16].try_into().unwrap()),
        u64::from_le_bytes(d[16..24].try_into().unwrap()),
        u64::from_le_bytes(d[24..32].try_into().unwrap()),
    ]
}

/// 256-bit add with carry (insert a leaf into the multiset).
#[inline]
fn acc_add(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let (s0, c0) = a[0].overflowing_add(b[0]);
    let (s1, c1a) = a[1].overflowing_add(b[1]);
    let (s1, c1b) = s1.overflowing_add(c0 as u64);
    let (s2, c2a) = a[2].overflowing_add(b[2]);
    let (s2, c2b) = s2.overflowing_add((c1a | c1b) as u64);
    [s0, s1, s2, a[3].wrapping_add(b[3]).wrapping_add((c2a | c2b) as u64)]
}

/// 256-bit sub with borrow (remove a leaf from the multiset).
#[inline]
fn acc_sub(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let (d0, b0) = a[0].overflowing_sub(b[0]);
    let (d1, b1a) = a[1].overflowing_sub(b[1]);
    let (d1, b1b) = d1.overflowing_sub(b0 as u64);
    let (d2, b2a) = a[2].overflowing_sub(b[2]);
    let (d2, b2b) = d2.overflowing_sub((b1a | b1b) as u64);
    [d0, d1, d2, a[3].wrapping_sub(b[3]).wrapping_sub((b2a | b2b) as u64)]
}

/// Domain-separated 256-bit leaf for a DEX pool entry `(pool_id) -> PoolState`.
fn pool_leaf(pool: &PoolId, state: &PoolState) -> [u64; 4] {
    let mut h = blake3::Hasher::new();
    h.update(b"SIGIL/pool-acc/v1");
    h.update(pool);
    h.update(&state.token_a);
    h.update(&state.token_b);
    h.update(&state.reserve_a.to_le_bytes());
    h.update(&state.reserve_b.to_le_bytes());
    h.update(&state.lp_shares.to_le_bytes());
    h.update(&state.fee_bps.to_le_bytes());
    let b = h.finalize();
    let d = b.as_bytes();
    [
        u64::from_le_bytes(d[0..8].try_into().unwrap()),
        u64::from_le_bytes(d[8..16].try_into().unwrap()),
        u64::from_le_bytes(d[16..24].try_into().unwrap()),
        u64::from_le_bytes(d[24..32].try_into().unwrap()),
    ]
}

/// Domain-separated 256-bit leaf for a contract storage slot `(contract, slot) -> value`.
fn contract_leaf(contract: &ContractId, slot: &SlotId, value: &[u8; 32]) -> [u64; 4] {
    let mut h = blake3::Hasher::new();
    h.update(b"SIGIL/contract-acc/v1");
    h.update(contract);
    h.update(slot);
    h.update(value);
    let b = h.finalize();
    let d = b.as_bytes();
    [
        u64::from_le_bytes(d[0..8].try_into().unwrap()),
        u64::from_le_bytes(d[8..16].try_into().unwrap()),
        u64::from_le_bytes(d[16..24].try_into().unwrap()),
        u64::from_le_bytes(d[24..32].try_into().unwrap()),
    ]
}

/// Domain-separated 256-bit leaf for a single event hash.
fn event_leaf(h: &[u8; 32]) -> [u64; 4] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"SIGIL/event-acc/v1");
    hasher.update(h);
    let b = hasher.finalize();
    let d = b.as_bytes();
    [
        u64::from_le_bytes(d[0..8].try_into().unwrap()),
        u64::from_le_bytes(d[8..16].try_into().unwrap()),
        u64::from_le_bytes(d[16..24].try_into().unwrap()),
        u64::from_le_bytes(d[24..32].try_into().unwrap()),
    ]
}

/// Serialize the accumulator to the 32-byte `Root` carried in the header.
fn acc_to_root(acc: [u64; 4]) -> Root {
    let mut r = [0u8; 32];
    for (i, limb) in acc.iter().enumerate() {
        r[i * 8..i * 8 + 8].copy_from_slice(&limb.to_le_bytes());
    }
    r
}

/// From-scratch multiset root over a wallet map — the spec the incremental
/// `wallet_acc` must always equal. Used only by tests + a recovery path.
#[cfg(test)]
fn wallet_multiset_root(map: &BTreeMap<(WalletId, TokenId), u128>) -> [u64; 4] {
    let mut acc = [0u64; 4];
    for ((w, t), v) in map {
        acc = acc_add(acc, wallet_leaf(w, t, *v));
    }
    acc
}

// ── Phase 0 root helpers ──────────────────────────────────────────────────
// Replace with a real SMT in P3.

fn hash_map<K, V>(map: &BTreeMap<K, V>) -> Root
where
    K: Serialize,
    V: Serialize,
{
    // We cannot use `serde_json::to_vec(map)` directly: serde_json refuses
    // BTreeMap with non-string keys (tuple keys, byte-array keys all fail).
    // The previous impl swallowed that error with `if let Ok`, which meant
    // every wallet/pool/contract map silently hashed to BLAKE3("") regardless
    // of contents — every block had identical state roots. sigil-tx's
    // send_changes_wallet_root_and_emits_two_events test caught it: balances
    // updated, but wallet_state_root stayed constant.
    //
    // Fix: walk entries (BTreeMap iteration is sorted, so this stays
    // deterministic) and feed serde_json-of-each-key + serde_json-of-each-value
    // into the hasher with length prefixes to avoid collision between
    // boundaries. Keys serialized in array context succeed even when they'd
    // fail as a map key. P3 swaps the whole helper for a real SMT.
    let mut hasher = blake3::Hasher::new();
    for (k, v) in map {
        let k_bytes = serde_json::to_vec(k).expect("BTreeMap key must serialize");
        let v_bytes = serde_json::to_vec(v).expect("BTreeMap value must serialize");
        hasher.update(&(k_bytes.len() as u32).to_le_bytes());
        hasher.update(&k_bytes);
        hasher.update(&(v_bytes.len() as u32).to_le_bytes());
        hasher.update(&v_bytes);
    }
    *hasher.finalize().as_bytes()
}

fn hash_event_log(events: &[[u8; 32]]) -> Root {
    if events.is_empty() {
        return [0u8; 32];
    }
    // Balanced binary Merkle. Pad with the last hash on odd levels.
    let mut layer: Vec<[u8; 32]> = events.to_vec();
    while layer.len() > 1 {
        if layer.len() % 2 == 1 {
            let last = *layer.last().unwrap();
            layer.push(last);
        }
        let mut next = Vec::with_capacity(layer.len() / 2);
        for pair in layer.chunks(2) {
            let mut h = blake3::Hasher::new();
            h.update(&pair[0]);
            h.update(&pair[1]);
            next.push(*h.finalize().as_bytes());
        }
        layer = next;
    }
    layer[0]
}

#[cfg(test)]
mod changed_balances_tests {
    use super::*;

    #[test]
    fn changed_balances_names_exactly_the_wallets_that_moved() {
        let (w1, w2, w3) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        let mut old = SigilState::default();
        old.set_balance(w1, NATIVE, 100);
        old.set_balance(w2, NATIVE, 50);
        old.set_balance(w2, NONCE_TOKEN, 7);
        let mut new = old.clone();
        new.set_balance(w1, NATIVE, 100); // unchanged
        new.set_balance(w2, NATIVE, 80); // up
        new.set_balance(w2, NONCE_TOKEN, 8); // internal — never a balance event
        new.set_balance(w3, NATIVE, 5); // new wallet
        let got = old.changed_balances(&new);
        assert_eq!(got, vec![(w2, NATIVE, 80), (w3, NATIVE, 5)]);
        assert!(new.changed_balances(&new).is_empty(), "a state compared with itself changes nothing");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_state_has_stable_roots() {
        let s = SigilState::new();
        let r1 = s.roots();
        let r2 = s.roots();
        assert_eq!(r1, r2);
    }

    #[test]
    fn derive_pool_id_is_order_independent() {
        let a: TokenId = [1u8; 32];
        let b: TokenId = [2u8; 32];
        assert_eq!(derive_pool_id(&a, &b, 30), derive_pool_id(&b, &a, 30),
            "the same pair must map to the same pool regardless of which side is named first");
    }

    #[test]
    fn derive_pool_id_varies_with_fee_and_pair() {
        let a: TokenId = [1u8; 32];
        let b: TokenId = [2u8; 32];
        let c: TokenId = [3u8; 32];
        assert_ne!(derive_pool_id(&a, &b, 30), derive_pool_id(&a, &b, 100),
            "different fee tiers must be different pools");
        assert_ne!(derive_pool_id(&a, &b, 30), derive_pool_id(&a, &c, 30),
            "different token pairs must be different pools");
    }

    #[test]
    fn balance_changes_change_wallet_root() {
        let mut s = SigilState::new();
        let before = s.roots().wallet_state_root;
        let t = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::SetBalance {
                wallet: [1u8; 32],
                token: [0u8; 32],
                amount: 100,
            }],
        };
        let roots = commit_state_transition(&mut s, &t, 1).unwrap();
        assert_ne!(roots.wallet_state_root, before);
        assert_eq!(s.balance_of(&[1u8; 32], &[0u8; 32]), 100);
    }

    /// WS2: proof-carrying balance. A wallet-SMT inclusion proof for a real
    /// balance verifies against the SMT root and encodes the claimed amount;
    /// tampering the amount, the proof, or the root all reject; an absent wallet
    /// yields a verifiable NON-membership (zero-balance) proof.
    #[test]
    fn balance_inclusion_proof_roundtrips_and_rejects_tampering() {
        let mut s = SigilState::new();
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        for (w, amt) in [(alice, 4200u128), (bob, 7u128)] {
            let t = StateTransition {
                at_height: 1,
                mutations: vec![StateMutation::SetBalance { wallet: w, token: NATIVE, amount: amt }],
            };
            commit_state_transition(&mut s, &t, 1).unwrap();
        }

        // (1) honest inclusion proof verifies + encodes the balance.
        let (bal, root, proof) = s.prove_balance(&alice, &NATIVE);
        assert_eq!(bal, 4200);
        assert!(verify_proof(&root, &proof), "honest inclusion proof must verify");
        assert_eq!(
            proof.leaf,
            *blake3::hash(&SigilState::wallet_smt_value(4200)).as_bytes(),
            "leaf must commit to the claimed balance"
        );

        // (2) a lying balance is detectable: the leaf does NOT match a wrong amount.
        assert_ne!(
            proof.leaf,
            *blake3::hash(&SigilState::wallet_smt_value(9999)).as_bytes(),
            "leaf must not match a balance the wallet does not hold"
        );

        // (3) tampering the proof rejects against the honest root.
        let mut bad = proof.clone();
        bad.siblings[0][0] ^= 0x01;
        assert!(!verify_proof(&root, &bad), "tampered sibling must reject");

        // (4) verifying against a wrong root rejects.
        let mut wrong_root = root;
        wrong_root[0] ^= 0xff;
        assert!(!verify_proof(&wrong_root, &proof), "wrong root must reject");

        // (5) an absent wallet: verifiable NON-membership (leaf == 0 == balance 0).
        let carol = [9u8; 32];
        let (cbal, croot, cproof) = s.prove_balance(&carol, &NATIVE);
        assert_eq!(cbal, 0);
        assert_eq!(cproof.leaf, [0u8; 32], "absent key proves the empty leaf");
        assert!(verify_proof(&croot, &cproof), "non-membership proof must verify");

        // (6) the SMT root is stable for the same state (determinism).
        assert_eq!(s.wallet_smt_root(), root, "wallet SMT root is deterministic");
    }

    /// SOUNDNESS of the incremental accumulator: after thousands of random
    /// inserts / updates / removals (amount 0 removes), the O(1)-maintained
    /// `wallet_acc` must EXACTLY equal the from-scratch multiset over the map.
    /// Any drift here = nodes computing different wallet roots = consensus split.
    #[test]
    fn incremental_wallet_acc_never_drifts() {
        let mut s = SigilState::new();
        assert_eq!(s.wallet_acc, wallet_multiset_root(&s.wallets)); // empty
        let mut seed = 0xabcd_ef01_2345_6789u64;
        let mut nx = || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
        for _ in 0..10_000 {
            let mut w = [0u8; 32]; w[..8].copy_from_slice(&(nx() % 64).to_le_bytes());
            let t = if nx() & 1 == 0 { NATIVE } else { let mut a = [0u8; 32]; a[0] = 1; a };
            let amount = (nx() % 1000) as u128; // 0 ⇒ remove; same key revisited ⇒ update
            s.set_balance(w, t, amount);
            // invariant must hold after EVERY single mutation
            debug_assert_eq!(s.wallet_acc, wallet_multiset_root(&s.wallets));
        }
        assert_eq!(s.wallet_acc, wallet_multiset_root(&s.wallets),
            "incremental acc drifted from from-scratch multiset");
        assert_eq!(s.roots().wallet_state_root, acc_to_root(wallet_multiset_root(&s.wallets)));
    }

    /// The hard 21M cap: minting exactly MAX_SUPPLY is allowed, one base unit
    /// over is rejected, transfers preserve supply, and non-native tokens are
    /// uncapped. On a rejected commit the state is discarded (producers commit
    /// on a scratch clone), so we attempt the over-cap mint on a clone.
    #[test]
    fn supply_cap_enforced_at_21m() {
        let mut s = SigilState::new();
        assert_eq!(s.native_supply(), 0);
        // 21 MILLION COINS is the property; 10^8 was only what a coin happened to be worth
        // in base units when this line was written. Third literal of this kind to break on
        // the 8 -> 10 decimal move, after `sigil-state`'s cap assert and `sigil-vm`'s
        // SSHARE assert — all three now check the relationship instead.
        assert_eq!(MAX_SUPPLY, 21_000_000 * 10u128.pow(SIGIL_DECIMALS));
        assert_eq!(SIGIL_DECIMALS, 10, "SIGIL is 10 dp; the base unit is the glyph");

        // mint EXACTLY 21M → allowed.
        let mint = StateTransition { at_height: 1, mutations: vec![
            StateMutation::SetBalance { wallet: [1u8; 32], token: NATIVE, amount: MAX_SUPPLY }] };
        commit_state_transition(&mut s, &mint, 1).expect("minting exactly 21M must be allowed");
        assert_eq!(s.native_supply(), MAX_SUPPLY);

        // transfer preserves supply (from -= 100, to += 100).
        let xfer = StateTransition { at_height: 2, mutations: vec![
            StateMutation::SetBalance { wallet: [1u8; 32], token: NATIVE, amount: MAX_SUPPLY - 100 },
            StateMutation::SetBalance { wallet: [2u8; 32], token: NATIVE, amount: 100 }] };
        commit_state_transition(&mut s, &xfer, 2).expect("transfer within cap");
        assert_eq!(s.native_supply(), MAX_SUPPLY);

        // mint ONE base unit over the cap → rejected (on a discardable clone).
        let mut over = s.clone();
        let bad = StateTransition { at_height: 3, mutations: vec![
            StateMutation::SetBalance { wallet: [3u8; 32], token: NATIVE, amount: 1 }] };
        match commit_state_transition(&mut over, &bad, 3) {
            Err(CommitError::SupplyCapExceeded { supply, cap }) => {
                assert_eq!(cap, MAX_SUPPLY);
                assert!(supply > MAX_SUPPLY);
            }
            other => panic!("21M + 1 must be rejected, got {other:?}"),
        }
        assert_eq!(s.native_supply(), MAX_SUPPLY, "good state untouched by the rejected block");

        // non-native tokens are NOT bound by the SIGIL cap (own supply).
        let other = { let mut a = [0u8; 32]; a[0] = 7; a };
        let big = StateTransition { at_height: 3, mutations: vec![
            StateMutation::SetBalance { wallet: [4u8; 32], token: other, amount: u128::MAX / 2 }] };
        commit_state_transition(&mut s, &big, 3).expect("non-native token is not the 21M-capped SIGIL");
        assert_eq!(s.native_supply(), MAX_SUPPLY, "non-native mint must not touch native supply");
    }

    #[test]
    fn commit_rejects_wrong_height() {
        let mut s = SigilState::new();
        let t = StateTransition { at_height: 5, mutations: vec![] };
        let err = commit_state_transition(&mut s, &t, 4).unwrap_err();
        assert!(matches!(err, CommitError::WrongHeight { .. }));
    }

    #[test]
    fn event_log_root_is_merkle_balanced() {
        let mut s = SigilState::new();
        let t = StateTransition {
            at_height: 1,
            mutations: vec![
                StateMutation::PushEventHash([1u8; 32]),
                StateMutation::PushEventHash([2u8; 32]),
                StateMutation::PushEventHash([3u8; 32]),
            ],
        };
        let roots = commit_state_transition(&mut s, &t, 1).unwrap();
        // Three events → padded to 4 → 2 internal nodes → 1 root, not equal
        // to any individual leaf.
        assert_ne!(roots.event_log_root, [0u8; 32]);
        assert_ne!(roots.event_log_root, [1u8; 32]);
    }

    /// THE 2026-09-10 CONSENSUS BREAK, as a unit test.
    ///
    /// A block PRODUCER commits one transaction at a time; a FOLLOWER commits the whole block
    /// in one call. Each commit clears the block-scoped event log, so without
    /// `restore_block_event_log` the producer's `event_log_root` is all-zero while the
    /// follower's is a real Merkle root over every event — and `check_roots_match` covers that
    /// field, so the follower refuses the block and the chain forks. It hid for months because
    /// nothing emitted events, so both shapes agreed at all-zero.
    ///
    /// The `assert_ne!` is the part with teeth: it fails if someone deletes the restore step,
    /// which is what makes this a regression rather than a description.
    #[test]
    fn producer_per_tx_commits_and_follower_single_commit_agree_on_event_log_root() {
        let a = [0xAAu8; 32];
        let b = [0xBBu8; 32];

        // FOLLOWER shape: one commit carrying both events (what ChainTip::apply does).
        let mut follower = SigilState::new();
        let follower_roots = commit_state_transition(
            &mut follower,
            &StateTransition {
                at_height: 1,
                mutations: vec![
                    StateMutation::PushEventHash(a),
                    StateMutation::PushEventHash(b),
                ],
            },
            1,
        )
        .unwrap();
        assert_ne!(
            follower_roots.event_log_root, [0u8; 32],
            "a block with two events must not hash to the empty root"
        );

        // PRODUCER shape: one commit per transaction. Each wipes the log.
        let mut producer = SigilState::new();
        for leaf in [a, b] {
            commit_state_transition(
                &mut producer,
                &StateTransition { at_height: 1, mutations: vec![StateMutation::PushEventHash(leaf)] },
                1,
            )
            .unwrap();
        }
        assert_eq!(
            producer.roots().event_log_root,
            [0u8; 32],
            "this is the bug: after per-tx commits the producer's event log is EMPTY"
        );

        // The fix: rebuild the log from the same leaves, in the same order, that the follower
        // applied — then the two agree by construction.
        producer.restore_block_event_log(&[a, b]);
        assert_eq!(
            producer.roots().event_log_root, follower_roots.event_log_root,
            "producer and follower must compute the SAME event_log_root or the chain forks"
        );
    }

    /// Order is load-bearing: the event log is an ordered, position-bound Merkle list, so
    /// restoring the same leaves in the wrong order yields a different root and forks just as
    /// hard as dropping them. Pinned so nobody "optimises" the leaf collection into a set.
    #[test]
    fn restored_event_log_is_order_sensitive() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let mut s1 = SigilState::new();
        s1.restore_block_event_log(&[a, b]);
        let mut s2 = SigilState::new();
        s2.restore_block_event_log(&[b, a]);
        assert_ne!(
            s1.roots().event_log_root,
            s2.roots().event_log_root,
            "event_log_root must depend on order"
        );
    }

    #[test]
    fn event_log_root_clears_after_commit() {
        let mut s = SigilState::new();
        let t = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::PushEventHash([1u8; 32])],
        };
        let _ = commit_state_transition(&mut s, &t, 1).unwrap();
        // After commit, next block's empty event set hashes to 0.
        assert_eq!(s.roots().event_log_root, [0u8; 32]);
    }

    #[test]
    fn contract_zero_value_deletes_slot() {
        let mut s = SigilState::new();
        let t1 = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::SetContractSlot {
                contract: [3u8; 32], slot: [4u8; 32], value: [9u8; 32],
            }],
        };
        commit_state_transition(&mut s, &t1, 1).unwrap();
        assert_eq!(s.contract_slot(&[3u8; 32], &[4u8; 32]), [9u8; 32]);
        let t2 = StateTransition {
            at_height: 2,
            mutations: vec![StateMutation::SetContractSlot {
                contract: [3u8; 32], slot: [4u8; 32], value: [0u8; 32],
            }],
        };
        commit_state_transition(&mut s, &t2, 2).unwrap();
        assert_eq!(s.contract_slot(&[3u8; 32], &[4u8; 32]), [0u8; 32]);
        assert!(s.contracts.is_empty());
    }

    // ── Regression: every StateMutation variant must JSON-roundtrip ──
    //
    // Paired with `every_event_variant_json_roundtrips_u128_safely` in
    // sigil-events. Same purpose: the P3 demo blocker (rocky msg #33,
    // 2026-05-29) was a bare `u128` field that broke JSON deserialize.
    // Any future StateMutation variant that introduces a u128 without
    // `#[serde(with = "u128_str")]` will fail this test.
    #[test]
    fn every_mutation_variant_json_roundtrips_u128_safely() {
        let big: u128 = 1_000_000_000_000_000_000_000_u128;
        let pool_state = PoolState {
            token_a: [0u8; 32],
            token_b: [1u8; 32],
            reserve_a: big,
            reserve_b: big - 1,
            lp_shares: big / 2,
            fee_bps: 30,
            accrued_fees: 42,
        };
        let mutations = vec![
            StateMutation::SetBalance {
                wallet: [7u8; 32], token: [0u8; 32], amount: big,
            },
            StateMutation::SetPool { pool: [8u8; 32], state: pool_state.clone() },
            StateMutation::PushEventHash([0xAA; 32]),
            StateMutation::SetContractSlot {
                contract: [9u8; 32], slot: [10u8; 32], value: [0xBB; 32],
            },
        ];
        for m in &mutations {
            let bytes = serde_json::to_vec(m)
                .unwrap_or_else(|e| panic!("serialize {:?}: {}", m, e));
            let parsed: StateMutation = serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!(
                    "deserialize {:?} (bytes: {}): {}",
                    m, String::from_utf8_lossy(&bytes), e
                ));
            assert_eq!(*m, parsed, "roundtrip mismatch for {:?}", m);
        }
        // PoolState directly, since it's a Serialize-derived public type
        // that StateMutation::SetPool depends on.
        let bytes = serde_json::to_vec(&pool_state).unwrap();
        let parsed: PoolState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(pool_state, parsed);
    }

    // ── P5-C typed-delta tests ──────────────────────────────────────────

    fn seeded_pool_state(s: &mut SigilState, pool: PoolId, token_b: TokenId) {
        let t = StateTransition {
            at_height: 0,
            mutations: vec![StateMutation::SetPool {
                pool,
                state: PoolState {
                    token_a: NATIVE,
                    token_b,
                    reserve_a: 1_000_000,
                    reserve_b: 1_000_000,
                    lp_shares: 1_000_000,
                    fee_bps: 30,
                    accrued_fees: 0,
                },
            }],
        };
        commit_state_transition(s, &t, 0).unwrap();
    }

    fn fund(s: &mut SigilState, wallet: WalletId, token: TokenId, amt: u128) {
        let t = StateTransition {
            at_height: 0,
            mutations: vec![StateMutation::SetBalance { wallet, token, amount: amt }],
        };
        // Use a synthetic height bump just to satisfy the chokepoint at_height
        // check — height 0 collides with seeded_pool_state's 0, so pump the
        // counter via a fresh chokepoint call at the same height (chokepoint
        // doesn't enforce monotonicity).
        commit_state_transition(s, &t, 0).unwrap();
    }

    #[test]
    fn swap_delta_happy_path_a_to_b() {
        let mut s = SigilState::new();
        let alice: WalletId = [1u8; 32];
        let pool: PoolId = [9u8; 32];
        let other: TokenId = [7u8; 32];
        // Seed pool + alice's NATIVE balance in a single transition so we
        // don't bump the height between them.
        let setup = StateTransition {
            at_height: 0,
            mutations: vec![
                StateMutation::SetPool {
                    pool,
                    state: PoolState {
                        token_a: NATIVE, token_b: other,
                        reserve_a: 1_000_000, reserve_b: 1_000_000,
                        lp_shares: 1_000_000, fee_bps: 30, accrued_fees: 0,
                    },
                },
                StateMutation::SetBalance { wallet: alice, token: NATIVE, amount: 10_000 },
            ],
        };
        commit_state_transition(&mut s, &setup, 0).unwrap();

        // Apply a hand-computed swap delta: alice swaps 1000 NATIVE → ~996 other.
        // The chokepoint doesn't re-derive the AMM curve — it validates that
        // pool_after matches in_amt/out_amt and balances cover the trade.
        let delta = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::SwapDelta {
                from: alice, pool,
                in_token: NATIVE, in_amt: 1000,
                out_token: other, out_amt: 990,
                fee: 1,
                pool_after: PoolState {
                    token_a: NATIVE, token_b: other,
                    reserve_a: 1_001_000, reserve_b: 999_010,
                    lp_shares: 1_000_000, fee_bps: 30, accrued_fees: 0,
                },
            }],
        };
        commit_state_transition(&mut s, &delta, 1).unwrap();
        assert_eq!(s.balance_of(&alice, &NATIVE), 10_000 - 1000 - 1); // -in_amt -fee
        assert_eq!(s.balance_of(&alice, &other), 990);                 // +out_amt
        let p = s.pool(&pool).unwrap();
        assert_eq!(p.reserve_a, 1_001_000);
        assert_eq!(p.reserve_b, 999_010);
        assert_eq!(p.lp_shares, 1_000_000); // swap never mints shares
    }

    #[test]
    fn swap_delta_rejects_when_reserves_dont_match_in_out() {
        let mut s = SigilState::new();
        let alice: WalletId = [1u8; 32];
        let pool: PoolId = [9u8; 32];
        let other: TokenId = [7u8; 32];
        let setup = StateTransition {
            at_height: 0,
            mutations: vec![
                StateMutation::SetPool {
                    pool,
                    state: PoolState {
                        token_a: NATIVE, token_b: other,
                        reserve_a: 1_000_000, reserve_b: 1_000_000,
                        lp_shares: 1_000_000, fee_bps: 30, accrued_fees: 0,
                    },
                },
                StateMutation::SetBalance { wallet: alice, token: NATIVE, amount: 10_000 },
            ],
        };
        commit_state_transition(&mut s, &setup, 0).unwrap();

        // Caller lies — claims in_amt=1000 but pool_after shows reserve_a grew
        // by 5000. Chokepoint catches the inconsistency.
        let bad_delta = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::SwapDelta {
                from: alice, pool,
                in_token: NATIVE, in_amt: 1000,
                out_token: other, out_amt: 990,
                fee: 1,
                pool_after: PoolState {
                    token_a: NATIVE, token_b: other,
                    reserve_a: 1_005_000, // <- lie: should be 1_001_000
                    reserve_b: 999_010,
                    lp_shares: 1_000_000, fee_bps: 30, accrued_fees: 0,
                },
            }],
        };
        let err = commit_state_transition(&mut s, &bad_delta, 1).unwrap_err();
        assert!(matches!(err, CommitError::DeltaInvariant(_)), "got {err:?}");
    }

    #[test]
    fn swap_delta_rejects_token_pair_mismatch() {
        let mut s = SigilState::new();
        let alice: WalletId = [1u8; 32];
        let pool: PoolId = [9u8; 32];
        let other: TokenId = [7u8; 32];
        let third: TokenId = [8u8; 32];
        let setup = StateTransition {
            at_height: 0,
            mutations: vec![
                StateMutation::SetPool {
                    pool,
                    state: PoolState {
                        token_a: NATIVE, token_b: other,
                        reserve_a: 1_000_000, reserve_b: 1_000_000,
                        lp_shares: 1_000_000, fee_bps: 30, accrued_fees: 0,
                    },
                },
                StateMutation::SetBalance { wallet: alice, token: third, amount: 10_000 },
                StateMutation::SetBalance { wallet: alice, token: NATIVE, amount: 10 },
            ],
        };
        commit_state_transition(&mut s, &setup, 0).unwrap();

        // Pool is (NATIVE, other) but delta uses third token — must reject.
        let bogus = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::SwapDelta {
                from: alice, pool,
                in_token: third, in_amt: 100,
                out_token: NATIVE, out_amt: 99,
                fee: 1,
                pool_after: PoolState {
                    token_a: NATIVE, token_b: other,
                    reserve_a: 1_000_000, reserve_b: 1_000_000,
                    lp_shares: 1_000_000, fee_bps: 30, accrued_fees: 0,
                },
            }],
        };
        let err = commit_state_transition(&mut s, &bogus, 1).unwrap_err();
        assert!(matches!(err, CommitError::DeltaInvariant(_)));
    }

    #[test]
    fn lp_delta_first_deposit_creates_pool() {
        let mut s = SigilState::new();
        let alice: WalletId = [1u8; 32];
        let pool: PoolId = [9u8; 32];
        let other: TokenId = [7u8; 32];
        let setup = StateTransition {
            at_height: 0,
            mutations: vec![
                StateMutation::SetBalance { wallet: alice, token: NATIVE, amount: 1_001 },
                StateMutation::SetBalance { wallet: alice, token: other,  amount: 1_000 },
            ],
        };
        commit_state_transition(&mut s, &setup, 0).unwrap();

        let delta = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::LpDelta {
                from: alice, pool,
                amt_a: 1_000, amt_b: 1_000,
                shares_minted: 1_000,
                fee: 1,
                pool_after: PoolState {
                    token_a: NATIVE, token_b: other,
                    reserve_a: 1_000, reserve_b: 1_000,
                    lp_shares: 1_000, fee_bps: 30, accrued_fees: 0,
                },
            }],
        };
        commit_state_transition(&mut s, &delta, 1).unwrap();
        let p = s.pool(&pool).unwrap();
        assert_eq!(p.lp_shares, 1_000);
        assert_eq!(s.balance_of(&alice, &NATIVE), 0);
        assert_eq!(s.balance_of(&alice, &other), 0);
    }

    #[test]
    fn lp_burn_delta_rejects_share_underflow() {
        let mut s = SigilState::new();
        let alice: WalletId = [1u8; 32];
        let pool: PoolId = [9u8; 32];
        let other: TokenId = [7u8; 32];
        let setup = StateTransition {
            at_height: 0,
            mutations: vec![
                StateMutation::SetPool {
                    pool,
                    state: PoolState {
                        token_a: NATIVE, token_b: other,
                        reserve_a: 1_000, reserve_b: 1_000,
                        lp_shares: 100, fee_bps: 30, accrued_fees: 0,
                    },
                },
                StateMutation::SetBalance { wallet: alice, token: NATIVE, amount: 10 },
            ],
        };
        commit_state_transition(&mut s, &setup, 0).unwrap();

        // Trying to burn 500 shares from a 100-share pool — pool_after's
        // lp_shares wraps in a `checked_sub` that the chokepoint catches.
        let bogus = StateTransition {
            at_height: 1,
            mutations: vec![StateMutation::LpBurnDelta {
                from: alice, pool,
                shares_burned: 500,
                amt_a_out: 0, amt_b_out: 0,
                fee: 1,
                pool_after: PoolState {
                    token_a: NATIVE, token_b: other,
                    reserve_a: 1_000, reserve_b: 1_000,
                    lp_shares: 0, // wrong — should fail before getting here
                    fee_bps: 30, accrued_fees: 0,
                },
            }],
        };
        let err = commit_state_transition(&mut s, &bogus, 1).unwrap_err();
        assert!(matches!(err, CommitError::DeltaInvariant(_)));
    }
}


#[cfg(test)]
mod r0_nonce_tests {
    use super::*;

    fn w(b: u8) -> WalletId { [b; 32] }

    #[test]
    fn nonce_of_defaults_to_zero() {
        let st = SigilState::new();
        assert_eq!(st.nonce_of(&w(1)), 0);
    }

    #[test]
    fn strictly_increasing_accepted_replay_rejected() {
        let mut st = SigilState::new();
        let a = w(1);
        assert!(st.check_and_bump_nonce(&a, 1).is_ok());
        assert_eq!(st.nonce_of(&a), 1);
        // replay of the SAME nonce -> rejected (the whole hole this closes).
        assert!(matches!(st.check_and_bump_nonce(&a, 1), Err(CommitError::NonceReplay { got: 1, have: 1 })));
        // a lower nonce -> rejected.
        assert!(matches!(st.check_and_bump_nonce(&a, 0), Err(CommitError::NonceReplay { .. })));
        // strictly-increasing (gaps allowed) -> accepted, advances the high-water.
        assert!(st.check_and_bump_nonce(&a, 2).is_ok());
        assert!(st.check_and_bump_nonce(&a, 9).is_ok());
        assert_eq!(st.nonce_of(&a), 9);
        // a value between old-and-new (reorder) -> rejected.
        assert!(matches!(st.check_and_bump_nonce(&a, 5), Err(CommitError::NonceReplay { .. })));
    }

    #[test]
    fn nonces_are_per_author_independent() {
        let mut st = SigilState::new();
        assert!(st.check_and_bump_nonce(&w(1), 3).is_ok());
        assert!(st.check_and_bump_nonce(&w(2), 1).is_ok()); // author 2 unaffected by author 1
        assert_eq!(st.nonce_of(&w(1)), 3);
        assert_eq!(st.nonce_of(&w(2)), 1);
    }

    #[test]
    fn nonce_is_committed_in_wallet_root_and_audit_consistent() {
        let mut a = SigilState::new();
        let root_empty = a.roots().wallet_state_root;
        a.check_and_bump_nonce(&w(1), 7).unwrap();
        let root_after = a.roots().wallet_state_root;
        assert_ne!(root_empty, root_after, "nonce bump must move wallet_state_root");
        // incremental acc must equal the from-scratch recompute (audit path, lib.rs:227).
        assert_eq!(a.roots().wallet_state_root, a.wallet_root_recompute());
        // determinism: an independent state reaching the same nonce reaches the same root.
        let mut b = SigilState::new();
        b.check_and_bump_nonce(&w(1), 7).unwrap();
        assert_eq!(a.roots().wallet_state_root, b.roots().wallet_state_root);
    }

    #[test]
    fn setbalance_cannot_forge_nonce() {
        let mut st = SigilState::new();
        let t = StateTransition {
            at_height: 0,
            mutations: vec![StateMutation::SetBalance { wallet: w(1), token: NONCE_TOKEN, amount: 999 }],
        };
        assert!(matches!(commit_state_transition(&mut st, &t, 0), Err(CommitError::ReservedToken)));
        assert_eq!(st.nonce_of(&w(1)), 0, "the forged write must not have advanced the nonce");
    }

    // ── MONEY-THROUGHPUT CEILING (one-chain decision, 2026-07-23) ─────────────
    // The number that decides linear-vs-DAG: how fast can real money settle
    // through the ONE chokepoint every design shares? A transfer = 1 tx = a
    // 2-mutation transition (debit + credit) through commit_state_transition
    // (cap check + O(1) accumulator roots). Whatever the block STRUCTURE, money
    // TPS is bounded here. Run: `fluxc test -p sigil-state money_tps -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn money_tps_ceiling() {
        use std::time::Instant;
        let n_wallets = 10_000u64;
        let mut st = SigilState::new();
        // fund the wallets (setup, untimed)
        for i in 0..n_wallets {
            let mut wl = [0u8; 32]; wl[..8].copy_from_slice(&i.to_le_bytes());
            st.set_balance(wl, NATIVE, 1_000_000_000);
        }
        let n_tx = 1_000_000u64;
        let t0 = Instant::now();
        for k in 0..n_tx {
            let a = k % n_wallets;
            let b = (k + 1) % n_wallets;
            let mut wa = [0u8; 32]; wa[..8].copy_from_slice(&a.to_le_bytes());
            let mut wb = [0u8; 32]; wb[..8].copy_from_slice(&b.to_le_bytes());
            let (ba, bb) = (st.balance_of(&wa, &NATIVE), st.balance_of(&wb, &NATIVE));
            let tr = StateTransition {
                at_height: k,
                mutations: vec![
                    StateMutation::SetBalance { wallet: wa, token: NATIVE, amount: ba - 1 },
                    StateMutation::SetBalance { wallet: wb, token: NATIVE, amount: bb + 1 },
                ],
            };
            commit_state_transition(&mut st, &tr, k).unwrap();
        }
        let dt = t0.elapsed().as_secs_f64();
        let tps = n_tx as f64 / dt;
        eprintln!("\n╔═══════════════════════════════════════════════════════════╗");
        eprintln!("║  MONEY SETTLEMENT CEILING (commit_state_transition)       ║");
        eprintln!("║  {} transfers in {:.3}s  =  {:.0} tx/s               ", n_tx, dt, tps);
        eprintln!("║  (2 balance mutations + cap check + O(1) roots per tx)    ║");
        eprintln!("║  This is the money-TPS wall REGARDLESS of block structure ║");
        eprintln!("╚═══════════════════════════════════════════════════════════╝\n");
        assert!(tps > 0.0);
    }
}

#[cfg(test)]
mod master_rotation_tests {
    use super::*;
    // ── v9 master-wallet rotation ────────────────────────────────────────────────────────

    const OLD_MASTER: WalletId = [0x09u8; 32];
    const NEW_MASTER: WalletId = [0x78u8; 32];

    fn state_with_master(m: WalletId) -> SigilState {
        let mut st = SigilState::new();
        commit_state_transition(
            &mut st,
            &StateTransition { at_height: 0, mutations: vec![StateMutation::SetMasterWallet { wallet: m }] },
            0,
        )
        .unwrap();
        st
    }

    fn rotate(at: u64, w: WalletId) -> StateTransition {
        StateTransition { at_height: at, mutations: vec![StateMutation::RotateMasterWallet { wallet: w }] }
    }

    /// A `RotateMasterWallet` for a pair NOT on the schedule is refused at any height — the
    /// theft-vector guard: the dev fee cannot be redirected by whoever mints a block.
    /// NEW_MASTER (0x78 repeated) is deliberately not the real scheduled wallet, so every
    /// height here is off-schedule regardless of what the live table contains.
    #[test]
    fn rotation_is_refused_for_an_unscheduled_pair() {
        let mut st = state_with_master(OLD_MASTER);
        for h in [1u64, 2, 1_000_000, u64::MAX] {
            let err = commit_state_transition(&mut st, &rotate(h, NEW_MASTER), h).unwrap_err();
            assert!(matches!(err, CommitError::UnscheduledMasterRotation { at_height, wallet } if at_height == h && wallet == NEW_MASTER), "{err}");
        }
        assert_eq!(st.master_wallet(), Some(OLD_MASTER), "a refused rotation must leave the master untouched");
    }

    /// The live schedule has exactly the one operator-approved rotation, applied at its
    /// scheduled height through the compiled-in table (not a test schedule). Pins the real
    /// target wallet + height so a careless edit to MASTER_WALLET_ROTATIONS fails CI.
    #[test]
    fn the_live_schedule_rotates_to_78dc_at_its_height() {
        const H: u64 = 6_591_477;
        let want: WalletId = [
            0x78, 0xdc, 0x76, 0xf2, 0xe0, 0x03, 0x32, 0x82, 0x34, 0xa0, 0xa1, 0xdd, 0xec, 0x3b,
            0xe3, 0xb6, 0xe9, 0x4b, 0xda, 0xc8, 0xc6, 0x69, 0x67, 0x45, 0xa1, 0xdf, 0x9f, 0x4a,
            0x08, 0x70, 0xc8, 0x37,
        ];
        assert_eq!(scheduled_master_rotation(H), Some(want), "the live table must schedule 78dc… at H");
        assert_eq!(scheduled_master_rotation(H - 1), None, "nothing scheduled the block before");
        assert_eq!(scheduled_master_rotation(H + 1), None, "nothing scheduled the block after");
        let mut st = state_with_master(OLD_MASTER);
        commit_state_transition(&mut st, &rotate(H, want), H).unwrap();
        assert_eq!(st.master_wallet(), Some(want), "the scheduled pair applies through the compiled-in table");
    }

    /// The scheduled pair is accepted at exactly its height and nowhere else; the wrong
    /// wallet at the right height is refused too. Height and wallet are both load-bearing.
    #[test]
    fn rotation_is_accepted_only_for_the_exact_scheduled_pair() {
        let schedule: &[(u64, WalletId)] = &[(500, NEW_MASTER)];
        // wrong height
        let mut st = state_with_master(OLD_MASTER);
        let err = commit_state_transition_with_master_schedule(&mut st, &rotate(499, NEW_MASTER), 499, schedule).unwrap_err();
        assert!(matches!(err, CommitError::UnscheduledMasterRotation { .. }), "{err}");
        let err = commit_state_transition_with_master_schedule(&mut st, &rotate(501, NEW_MASTER), 501, schedule).unwrap_err();
        assert!(matches!(err, CommitError::UnscheduledMasterRotation { .. }), "{err}");
        // right height, wrong wallet
        let err = commit_state_transition_with_master_schedule(&mut st, &rotate(500, [0xEEu8; 32]), 500, schedule).unwrap_err();
        assert!(matches!(err, CommitError::UnscheduledMasterRotation { .. }), "{err}");
        assert_eq!(st.master_wallet(), Some(OLD_MASTER));
        // the exact pair
        commit_state_transition_with_master_schedule(&mut st, &rotate(500, NEW_MASTER), 500, schedule).unwrap();
        assert_eq!(st.master_wallet(), Some(NEW_MASTER));
        // and the old one-shot install is still refused afterwards
        let err = commit_state_transition_with_master_schedule(
            &mut st,
            &StateTransition { at_height: 501, mutations: vec![StateMutation::SetMasterWallet { wallet: OLD_MASTER }] },
            501,
            schedule,
        )
        .unwrap_err();
        assert!(matches!(err, CommitError::MasterWalletAlreadySet));
    }

    /// A refused transition must be atomic: a rotation that fails AFTER an earlier mutation in
    /// the same transition must not leave that earlier mutation applied. (The chokepoint
    /// applies in order and returns on the first error, so this pins that the caller's state
    /// is what it was — the follower drops the whole block.)
    #[test]
    fn refused_rotation_does_not_leak_earlier_mutations_of_the_same_block() {
        let mut st = state_with_master(OLD_MASTER);
        let before = st.roots();
        let t = StateTransition {
            at_height: 7,
            mutations: vec![
                StateMutation::SetBalance { wallet: [0x11u8; 32], token: NATIVE, amount: 5 },
                StateMutation::RotateMasterWallet { wallet: NEW_MASTER },
            ],
        };
        let mut scratch = st.clone();
        assert!(commit_state_transition(&mut scratch, &t, 7).is_err());
        // Caller discipline: a failed commit is applied to a scratch clone and dropped. The
        // original state is untouched — which is what ChainTip::apply relies on when it
        // rejects a block: it never commits into its canonical state without a match.
        assert_eq!(st.roots(), before);
        assert_eq!(st.master_wallet(), Some(OLD_MASTER));
    }

    /// Wire compatibility: the new variant is LAST, so every pre-existing variant keeps its
    /// bincode index and every block already on disk decodes byte-for-byte as before.
    #[test]
    fn rotate_master_wallet_is_the_last_variant_and_old_encodings_are_stable() {
        let set = bincode::serialize(&StateMutation::SetMasterWallet { wallet: OLD_MASTER }).unwrap();
        let rot = bincode::serialize(&StateMutation::RotateMasterWallet { wallet: NEW_MASTER }).unwrap();
        let set_idx = u32::from_le_bytes(set[..4].try_into().unwrap());
        let rot_idx = u32::from_le_bytes(rot[..4].try_into().unwrap());
        assert_eq!(rot_idx, set_idx + 1, "RotateMasterWallet must directly follow SetMasterWallet — never insert a variant before it");
        let back: StateMutation = bincode::deserialize(&rot).unwrap();
        assert_eq!(back, StateMutation::RotateMasterWallet { wallet: NEW_MASTER });
    }
}

#[cfg(test)]
mod v7_gate_tests {
    use super::*;

    /// THE HEIGHT GATE: below the activation height the pool stays v1 and its root bytes
    /// are untouched; at it the transition seals v1 and opens v7, once, on every node that
    /// commits that block — and never on a thread that did not lower the gate.
    #[test]
    fn v7_activates_exactly_at_the_gate_and_is_idempotent() {
        if crate::shielded::v7_tests::dual_generation_only("v7_activates_exactly_at_the_gate_and_is_idempotent") {
            return;
        }
        let mut state = SigilState::new();
        let empty = |h: u64| StateTransition { at_height: h, mutations: vec![] };
        sigil_header::override_v7_pool_activation_for_simulation(10);
        for h in 0..10 {
            commit_state_transition(&mut state, &empty(h), h).unwrap();
            assert!(!state.shielded().v7_active(), "below the gate at {h}");
        }
        let root_before = state.shielded_pool_root();
        commit_state_transition(&mut state, &empty(10), 10).unwrap();
        assert!(state.shielded().v7_active());
        assert!(state.shielded().v1_live(), "v1 is NOT sealed at activation");
        assert_eq!(state.shielded().epoch(), 0);
        assert_eq!(state.shielded().v7().unwrap().epoch(), 1);
        assert_ne!(state.shielded_pool_root(), root_before, "the fifth root moves with the generation");
        let root_at_gate = state.shielded_pool_root();
        commit_state_transition(&mut state, &empty(11), 11).unwrap();
        assert_eq!(state.shielded().v7().unwrap().epoch(), 1, "no second activation");
        assert_eq!(state.shielded_pool_root(), root_at_gate, "an untouched v7 pool keeps its root");
        sigil_header::override_v7_pool_activation_for_simulation(u64::MAX);
        assert!(!sigil_header::v7_pool_active(10), "the compiled-in gate is off on this network");
    }
}
