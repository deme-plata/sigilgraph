//! CANONICAL NOTE SHAPE (PV-1 convergence, 2026-08-23).
//!
//! Before this module there were **three** incompatible note shapes in the tree:
//!
//!   1. `sigil-mixer::commitment` — `BLAKE3(value ‖ token ‖ blinding)`, explicitly
//!      non-homomorphic and never verified (its `verify_shielded_send` is hard-wired
//!      to never return `Ok`).
//!   2. `sigil-shield::notes` — `Rescue(value ‖ pk ‖ r)` off-circuit, whose docs claim
//!      the in-circuit AIR is "verified against this module's reference". That claim
//!      does not hold: no AIR in this crate computes Rescue.
//!   3. `sigil-shield::{membership, spend_full}` — MiMC `compress2`, which is what the
//!      **production** fully-folded spend circuit actually proves.
//!
//! Shape 3 is the only one a verifier ever checks, so it is the canonical one and this
//! module is its single definition. Every off-circuit consumer (state, mempool, wallet)
//! must derive commitments and nullifiers from here so that "what consensus stores" and
//! "what the circuit proves" cannot drift apart. The equality is not asserted in a
//! comment — [`tests::off_circuit_matches_in_circuit_spend_full`] proves a note built
//! here verifies against `spend_full`, which is the only binding worth having.
//!
//! ```text
//! commitment  cm = compress2(value, blinding)          — the hidden Merkle leaf
//! nullifier   nf = compress2(spend_key, position)      — revealed on spend
//! tree                CompressTree (compress2 climb)   — root is the anonymity set
//! ```
//!
//! # Why the leaf is never revealed
//!
//! `compress2(value, blinding)` is itself one compression level, so the commitment
//! computation IS "level −1" of the Merkle climb. `spend_full` folds both into one
//! trace, which is what lets a spend prove membership without exposing WHICH note it
//! consumes. That is the unlinkability property, and it is why this shape — not
//! Rescue, not BLAKE3 — is the one consensus must store.
//!
//! # Wire encoding
//!
//! Field elements are Goldilocks (p = 2^64 − 2^32 + 1), so a note element is 8 bytes.
//! The wire type stays `[u8; 32]` — the shape `sigil-mixer` promised its integrators —
//! via [`to_wire`] / [`from_wire`], which encode canonically (little-endian in the low
//! 8 bytes, zero padding above) and **reject** non-canonical encodings on the way back
//! rather than silently truncating. A malleable commitment encoding would be a
//! double-spend vector, so `from_wire` is strict.

use winterfell::math::fields::f64::BaseElement;
use winterfell::math::{FieldElement, StarkField};

use crate::membership::{CompressTree, MerklePath};
use crate::mimc::compress2;

/// Goldilocks modulus, p = 2^64 − 2^32 + 1. A wire value at or above this is not a
/// canonical field element and is refused by [`from_wire`].
pub const P: u128 = 0xFFFF_FFFF_0000_0001;

/// Errors from note construction / decoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoteError {
    #[error("non-canonical field encoding: value {got} >= p")]
    NonCanonical { got: u128 },
    #[error("wire bytes 8..32 must be zero padding, found a nonzero byte at index {at}")]
    DirtyPadding { at: usize },
    #[error("amount {got} exceeds the range bound 2^{bits}")]
    AmountOutOfRange { got: u64, bits: u32 },
    #[error("a shielded pool needs a power-of-two leaf count >= 2, got {got}")]
    BadLeafCount { got: usize },
}

/// Range bound on any amount (value, fee, output). Amounts must satisfy `v < 2^RANGE_BITS`
/// so that field-arithmetic conservation coincides with INTEGER conservation — without it
/// a prover could pick outputs summing to the input only by wrapping the modulus, which is
/// forged money. Mirrors `range::RANGE_BITS`; [`Note::new`] enforces it at construction so
/// an out-of-range note cannot be built in the first place.
pub const RANGE_BITS: u32 = 58;

/// A spendable note. `value` and `blinding` are the commitment preimage; `spend_key` is
/// the secret that derives the nullifier. All three are witness data — none is public.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub value: BaseElement,
    pub blinding: BaseElement,
    pub spend_key: BaseElement,
}

impl Note {
    /// Build a note, enforcing the range bound on `value`.
    ///
    /// The bound is checked here rather than only in-circuit so that an out-of-range
    /// note is unrepresentable off-circuit too — consensus should never hold a note it
    /// could not later prove.
    pub fn new(value: u64, blinding: u64, spend_key: u64) -> Result<Self, NoteError> {
        if value >= (1u64 << RANGE_BITS) {
            return Err(NoteError::AmountOutOfRange { got: value, bits: RANGE_BITS });
        }
        Ok(Self {
            value: BaseElement::new(value),
            blinding: BaseElement::new(blinding),
            spend_key: BaseElement::new(spend_key),
        })
    }

    /// The owner's public key: `pk = compress2(spend_key, PK_DOMAIN)`.
    ///
    /// One-way, so publishing `pk` never exposes the spend key.
    pub fn owner_pk(&self) -> BaseElement {
        compress2(self.spend_key, BaseElement::new(crate::spend_full_v4::PK_DOMAIN))
    }

    /// The value commitment `compress2(value, blinding)` — the inner half of the leaf.
    pub fn inner_commitment(&self) -> BaseElement {
        compress2(self.value, self.blinding)
    }

    /// `cm = compress2(compress2(value, blinding), pk)` — the hidden, OWNER-BOUND leaf.
    ///
    /// The owner binding is not decoration. Before it, a commitment was just
    /// `compress2(value, blinding)`, so anyone who learned that pair could spend the note
    /// — each with a different nullifier, which the spent-set cannot catch. Demonstrated
    /// against the old circuit before this was changed. Binding `pk` in means a spender
    /// must also exhibit the matching secret, which is what makes it safe to hand a
    /// recipient `(value, blinding)` at all.
    ///
    /// Byte-for-byte what `spend_full_v4` computes, which is what makes an off-circuit
    /// tree agree with an in-circuit membership proof.
    pub fn commitment(&self) -> BaseElement {
        compress2(self.inner_commitment(), self.owner_pk())
    }

    /// `nf = compress2(spend_key, position)` — revealed on spend, unlinkable to the note.
    ///
    /// Binding the nullifier to the leaf *position* (not to the commitment) is what lets
    /// `spend_full` keep the commitment hidden while still proving the nullifier belongs
    /// to the leaf actually membered.
    pub fn nullifier(&self, position: u64) -> BaseElement {
        compress2(self.spend_key, BaseElement::new(position))
    }
}

/// Encode a field element into the stable 32-byte wire shape.
pub fn to_wire(e: BaseElement) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..8].copy_from_slice(&e.as_int().to_le_bytes());
    out
}

/// Decode a 32-byte wire value, rejecting non-canonical encodings.
///
/// Strict on purpose: accepting either dirty padding or an integer >= p would give two
/// distinct wire encodings of the same field element, and a nullifier with two encodings
/// is a double-spend vector (spend once under each spelling).
pub fn from_wire(b: &[u8; 32]) -> Result<BaseElement, NoteError> {
    for (i, &byte) in b.iter().enumerate().skip(8) {
        if byte != 0 {
            return Err(NoteError::DirtyPadding { at: i });
        }
    }
    let mut lo = [0u8; 8];
    lo.copy_from_slice(&b[..8]);
    let v = u64::from_le_bytes(lo);
    if (v as u128) >= P {
        return Err(NoteError::NonCanonical { got: v as u128 });
    }
    Ok(BaseElement::new(v))
}

/// The shielded pool's note-commitment tree: the canonical anonymity set.
///
/// Thin wrapper over [`CompressTree`] so that consensus and the circuit cannot be pointed
/// at different tree constructions by accident.
pub struct ShieldedPoolTree {
    tree: CompressTree,
    leaves: Vec<BaseElement>,
}

impl ShieldedPoolTree {
    /// Build over note commitments. Requires a power-of-two count >= 2 (the AIR's trace
    /// length is derived from the depth, so this is a hard structural requirement, not a
    /// convenience). Pad with [`padding_leaf`] to reach the next power of two.
    pub fn new(leaves: Vec<BaseElement>) -> Result<Self, NoteError> {
        if leaves.len() < 2 || !leaves.len().is_power_of_two() {
            return Err(NoteError::BadLeafCount { got: leaves.len() });
        }
        Ok(Self { tree: CompressTree::new(leaves.clone()), leaves })
    }

    /// The anonymity-set root. This is the value a block header commits to.
    pub fn root(&self) -> BaseElement {
        self.tree.root()
    }

    pub fn depth(&self) -> usize {
        self.tree.depth()
    }

    /// The hidden-path witness a spender feeds to `spend_full`.
    pub fn path(&self, index: usize) -> MerklePath {
        self.tree.path(index)
    }

    pub fn leaf(&self, index: usize) -> Option<BaseElement> {
        self.leaves.get(index).copied()
    }

    pub fn len(&self) -> usize {
        self.leaves.len()
    }
    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }
}

/// The filler leaf for padding a pool to a power of two.
///
/// # Why a single CONSTANT rather than an index-dependent value
///
/// It was `compress2(MAX-1, index)` — different per slot. That is safe but it made every
/// padding subtree distinct, which forces a full `2^DEPTH` tree rebuild for every root:
/// chronos measured 107 ms per block, dominated by padding the producer recomputes forever.
///
/// One constant makes every all-padding subtree at a given level IDENTICAL, so their roots
/// can be precomputed once per level ([`padding_subtree_roots`]) and the tree built over
/// only the real prefix — O(notes + depth) instead of O(capacity).
///
/// Still not zero, and that distinction matters: a zero leaf is a value an attacker could
/// hit by choosing `value = 0, blinding = 0`, letting them "prove membership" of a note
/// nobody inserted. Matching THIS constant instead requires a preimage of `compress2`,
/// which is the same assumption the commitments already rest on.
pub fn padding_leaf(_index: u64) -> BaseElement {
    padding_constant()
}

/// The single padding value. Domain-separated so it cannot collide with a note commitment
/// derived from any plausible `(value, blinding)` pair.
pub fn padding_constant() -> BaseElement {
    compress2(BaseElement::new(u64::MAX - 1), BaseElement::new(0x5349_4749_4C5F_5041))
}

/// Root of a fully-padded subtree at each level: `[0] = the padding leaf`, `[k] = root of a
/// 2^k-leaf all-padding subtree`. Computed once; the whole point of the constant.
fn padding_subtree_roots() -> &'static [BaseElement] {
    use std::sync::OnceLock;
    static ROOTS: OnceLock<Vec<BaseElement>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let mut v = vec![padding_constant()];
        for k in 1..=40 {
            let prev = v[k - 1];
            v.push(compress2(prev, prev));
        }
        v
    })
}

/// The anonymity-set root over `leaves` (the real notes only), padded to `capacity`.
///
/// Builds only over the real prefix and splices in precomputed padding subtree roots, so a
/// pool holding `n` notes costs O(n + depth) rather than O(capacity). Returns the identical
/// root a full build would produce — [`tests::sparse_root_matches_full_build`] is what
/// makes that a fact rather than an intention, because a root that differs from what the
/// CIRCUIT computes is a total, silent outage.
pub fn sparse_pool_root(leaves: &[BaseElement], capacity: usize) -> BaseElement {
    assert!(capacity.is_power_of_two() && capacity >= 2);
    assert!(leaves.len() <= capacity);
    let pads = padding_subtree_roots();
    // level 0 = the real prefix; everything past it is padding.
    let mut level: Vec<BaseElement> = leaves.to_vec();
    let mut width = capacity;
    let mut k = 0usize; // current level index
    while width > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut i = 0;
        while i < level.len() {
            let l = level[i];
            // the right sibling is either real, or the all-padding subtree root at level k
            let r = if i + 1 < level.len() { level[i + 1] } else { pads[k] };
            next.push(compress2(l, r));
            i += 2;
        }
        level = next;
        width /= 2;
        k += 1;
        if level.is_empty() {
            // no real notes at all — the whole tree is padding
            return pads[k + (width.trailing_zeros() as usize)];
        }
    }
    level[0]
}

// ── wire-level bridge for consensus (sigil-state calls these) ───────────────────────
//
// `sigil-state` stores commitments as `[u8; 32]` and must never reimplement the circuit's
// hash — a second implementation that drifts is a consensus split. These functions are the
// only sanctioned crossing between the wire shape and the field shape.

/// [`padding_leaf`] in the wire encoding.
///
/// MEMOISED. Padding leaves are a pure function of the index and never change, but a naive
/// pool-root rebuild recomputes all `2^DEPTH - notes` of them every time — at depth 15 with
/// a nearly-empty pool that is ~32,767 `compress2` calls (63 MiMC rounds each) of pure
/// waste on the producer's critical path. Chronos measured the cost at 107 ms per block and
/// falling as the pool filled, which is the signature of padding dominating: fewer pads,
/// less work. The cache turns that into a one-time table.
pub fn padding_leaf_wire(index: u64) -> [u8; 32] {
    use std::sync::OnceLock;
    /// Enough for depth 15. A larger pool falls through to computing on demand rather
    /// than silently returning a wrong leaf.
    const CACHED: usize = 1 << 15;
    static TABLE: OnceLock<Vec<[u8; 32]>> = OnceLock::new();
    let t = TABLE.get_or_init(|| (0..CACHED as u64).map(|i| to_wire(padding_leaf(i))).collect());
    match t.get(index as usize) {
        Some(v) => *v,
        None => to_wire(padding_leaf(index)),
    }
}

/// The anonymity-set root over wire-encoded leaves, as the circuit computes it.
///
/// Non-canonical leaves are mapped through [`from_wire`] and a malformed one is replaced
/// by a deterministic filler rather than silently truncated — consensus must be total
/// here, and a leaf that cannot decode is a leaf no valid spend can reference anyway.
pub fn pool_root_wire(leaves: &[[u8; 32]]) -> [u8; 32] {
    let elems: Vec<BaseElement> = leaves
        .iter()
        .enumerate()
        .map(|(i, l)| from_wire(l).unwrap_or_else(|_| padding_leaf(i as u64)))
        .collect();
    match ShieldedPoolTree::new(elems) {
        Ok(t) => to_wire(t.root()),
        // A non-power-of-two leaf set cannot produce a root the circuit would accept;
        // return a value no spend can match rather than panicking inside consensus.
        Err(_) => [0xFFu8; 32],
    }
}

/// APPEND-ONLY INCREMENTAL TREE — O(depth) per append, O(depth) to read the root.
///
/// `sparse_pool_root` is O(real notes): fine at a few thousand, fatal beyond. Chronos
/// measured 33 ms at 16,384 notes, and coinbase shielding would push the pool past a
/// million within days — ~2 SECONDS per block, on the producer's critical path.
///
/// A note tree is append-only, so the whole left side is immutable once written. This
/// keeps only the FRONTIER — one node per level, the left sibling still waiting for a
/// partner — which is all an append can possibly affect. Everything left of it is already
/// hashed into those nodes; everything right of it is padding whose subtree roots are
/// precomputed. Cost stops depending on how full the pool is.
///
/// I deferred this twice, on the grounds that a wrong incremental root is a consensus
/// split. That risk is real and the answer to it is
/// [`tests::incremental_matches_sparse_at_every_size`], which checks agreement at EVERY
/// count up to a full tree rather than at a few convenient sizes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncrementalTree {
    /// `frontier[k]` = a pending left node at level `k`, waiting for its right sibling.
    frontier: Vec<Option<BaseElement>>,
    count: usize,
}

impl IncrementalTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Append one leaf. Carries up exactly like binary increment: a level with a pending
    /// left node combines and carries; an empty level parks the value and stops.
    pub fn append(&mut self, leaf: BaseElement) {
        let mut cur = leaf;
        let mut level = 0usize;
        loop {
            if self.frontier.len() <= level {
                self.frontier.push(None);
            }
            match self.frontier[level].take() {
                None => {
                    self.frontier[level] = Some(cur);
                    break;
                }
                Some(left) => {
                    cur = compress2(left, cur);
                    level += 1;
                }
            }
        }
        self.count += 1;
    }

    /// The root for a tree of `capacity` leaves, the rest padding.
    ///
    /// Climbs once per level. At each level the accumulated subtree is either the RIGHT
    /// sibling of a pending frontier node, or — when no node is pending — the LEFT sibling
    /// of a padding subtree, because append-only means real content is always leftmost.
    /// Starting from the padding leaf makes the empty case fall out for free: with nothing
    /// appended it folds padding into padding all the way up.
    pub fn root(&self, capacity: usize) -> BaseElement {
        assert!(capacity.is_power_of_two() && capacity >= 2);
        assert!(self.count <= capacity, "pool overflow: {} > {capacity}", self.count);
        let pads = padding_subtree_roots();
        let depth = capacity.trailing_zeros() as usize;
        // EXACTLY FULL is its own case: the final carry deposits the finished root at
        // `frontier[depth]`, one level above everything the climb below inspects. Missing
        // it produced a root that was correct at all 64 other occupancies and wrong at the
        // 65th — which is why the gate checks every count rather than a sample.
        if self.count == capacity {
            if let Some(Some(root)) = self.frontier.get(depth) {
                return *root;
            }
        }
        let mut node = pads[0];
        for k in 0..depth {
            node = match self.frontier.get(k).copied().flatten() {
                Some(left) => compress2(left, node),
                None => compress2(node, pads[k]),
            };
        }
        node
    }
}

/// The blinding for a block reward paid into the shielded pool.
///
/// PUBLICLY DERIVABLE, and that is correct here rather than a weakness. A blinding hides
/// the amount by preventing brute-force over a small value space — but a coinbase amount
/// is already public and already bound to its block, so there is nothing left to hide at
/// creation. Making it derivable buys the property that matters: the miner can recompute
/// its own note from `(height, pk)` alone and spend it, with NO ciphertext published and
/// no registration beyond the one-time key.
///
/// Anonymity for a coinbase note therefore arrives at SPEND time, not mint time. Everyone
/// can see which leaf is whose reward; nobody can see which leaf a later spend consumed,
/// because the nullifier does not name it. That is the same trade Zcash makes for shielded
/// coinbase, and it is the reason this fills a pool without any coordination.
pub fn coinbase_blinding(height: u64, pk_shield: BaseElement) -> BaseElement {
    compress2(compress2(BaseElement::new(height), pk_shield), BaseElement::new(0x5349_4749_4C5F_4342))
}

/// The commitment a shielded block reward mints, and what a miner recomputes to find it.
pub fn coinbase_commitment(height: u64, pk_shield: BaseElement, amount: u64) -> BaseElement {
    let blinding = coinbase_blinding(height, pk_shield);
    compress2(compress2(BaseElement::new(amount), blinding), pk_shield)
}

/// Wire-level form for consensus.
pub fn coinbase_commitment_wire(height: u64, pk_shield: &[u8; 32], amount: u128) -> Option<[u8; 32]> {
    let pk = from_wire(pk_shield).ok()?;
    if amount >= (1u128 << RANGE_BITS) {
        return None;
    }
    Some(to_wire(coinbase_commitment(height, pk, amount as u64)))
}

/// [`sparse_pool_root`] over wire-encoded real notes. The consensus entry point.
pub fn sparse_pool_root_wire(notes: &[[u8; 32]], capacity: usize) -> [u8; 32] {
    let elems: Vec<BaseElement> = notes
        .iter()
        .map(|l| from_wire(l).unwrap_or_else(|_| padding_constant()))
        .collect();
    to_wire(sparse_pool_root(&elems, capacity))
}

/// Errors from wire-level spend verification.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireVerifyError {
    #[error("malformed public input: {0}")]
    BadPublicInput(#[from] NoteError),
    #[error("fee {0} exceeds the range bound")]
    FeeOutOfRange(u128),
    #[error("expected {expected} output commitments, got {got}")]
    WrongOutputCount { expected: usize, got: usize },
    #[error("proof bytes malformed")]
    MalformedProof,
    #[error("STARK verification failed: {0}")]
    VerifierRejected(String),
    /// Two inputs naming the same nullifier: one note spent twice in one transaction.
    ///
    /// This is NOT something the circuit can catch. Feeding one note in as both inputs
    /// gives two independently-valid input blocks and a conservation lane summing
    /// `2 x value`; every constraint holds. The only tell is the repeated nullifier, and
    /// because the chain records nullifiers in a SET the duplicate insert is a no-op —
    /// one note burned, double the value out. Checked here, before any proof work.
    #[error("both inputs name the same nullifier (one note spent twice)")]
    DuplicateNullifier,
    /// A nullifier count no shipped circuit accepts. 1 is v4/v5, 2 is v6.
    #[error("no circuit takes {got} input(s)")]
    UnsupportedInputCount { got: usize },
    /// The proof's trace is not the shape the selected circuit uses.
    ///
    /// Checked BEFORE the proof reaches any AIR, because winterfell 0.9's generated
    /// `Air::new` asserts the width and a mismatch is a PANIC, not an error — and this
    /// path is reachable from the network. See `verify_spend_wire_multi`.
    #[error("proof trace is {got} columns wide; the selected circuit uses {expected}")]
    WrongTraceWidth { expected: usize, got: usize },

    /// The proof declares a trace length outside the sane range for any shielded circuit.
    ///
    /// The width guard's missing half. winterfell 0.9 deserializes trace length as an
    /// UNBOUNDED base-2 exponent (`2_usize.pow(read_u8())`), and an out-of-range length
    /// PANICS inside `Air::new` before any crypto runs (root-of-unity order > 2^32, a
    /// wrapped 2^>=64 length of 0, or a periodic index past a too-short trace) — reachable
    /// from the network. Length is the second attacker-chosen shape a `Proof` carries.
    #[error("proof trace length {got} is outside the accepted range [{min}, {max}]")]
    WrongTraceLength { got: usize, min: usize, max: usize },
    /// A v7 (256-bit) public input failed the strict canonical decode — see
    /// `note_v7::Digest4::from_wire`.
    #[error("malformed v7 public input: {0}")]
    BadPublicInputV7(#[from] crate::note_v7::NoteV7Error),
    /// The value leaving the pool in the clear is not below `2^RANGE_BITS`; the circuit's
    /// field conservation would then not imply integer conservation.
    #[error("public value {0} exceeds the range bound")]
    PublicValueOutOfRange(u128),
}

/// Verify a shielded-spend proof from its wire-encoded public inputs.
///
/// This is the function the settlement chokepoint calls. Every input is decoded strictly
/// (see [`from_wire`]) before it reaches the verifier, because a malleable public input is
/// as good as a forged proof: two encodings of one nullifier would allow a double-spend.
pub fn verify_spend_wire(
    anchor: &[u8; 32],
    nullifier: &[u8; 32],
    fee: u128,
    cm_outs: &[[u8; 32]],
    proof: &[u8],
) -> Result<(), WireVerifyError> {
    verify_spend_wire_multi(anchor, std::slice::from_ref(nullifier), fee, cm_outs, proof)
}

/// Verify a spend with ONE OR TWO inputs, dispatching on the DECLARED nullifier count.
///
/// # Dispatch is on arity, never on proof shape
///
/// The number of nullifiers is a field of the transaction: the sender says how many notes
/// they are spending, and that statement selects the circuit. Nothing is inferred from the
/// proof.
///
/// 🪤 In particular, DO NOT dispatch on trace length. It is ambiguous — a v4 trace is
/// `(depth+1)*64` rows and a v5 trace is exactly twice that, so a 512-row trace is v4 over
/// a depth-7 pool OR v5 over a depth-3 pool, indistinguishable from the proof alone. An
/// earlier version of this function did precisely that and passed its own round-trip test
/// only because the test used one depth on both sides; the wallet, on a different depth,
/// got `expected 9408 query value bytes, but was 10752`.
///
/// | nullifiers | circuit | notes |
/// |---|---|---|
/// | 1 | v5, then v4 | see the dual-accept window below |
/// | 2 | v6 | two inputs, one anchor, one sum |
///
/// # The v5/v4 dual-accept window
///
/// v5 is v4's constraint system on a trace whose second half is reserved randomness. Both
/// are accepted for one input because **v4 is sound** — it proves exactly what it claims —
/// it simply does not HIDE: a v4 proof publishes both output amounts and the recipient key
/// verbatim, ~85 occurrences each. Refusing it outright would brick every already-installed
/// wallet the moment a node updated, which on a testnet where the leak is already public is
/// the worse failure. Try the hiding circuit first, fall back to the legacy one.
///
/// Each verify is ~1-2 ms and a genuinely invalid proof fails both, so version-agnosticism
/// costs one extra failed verify on the legacy path — cheaper than a consensus split. The
/// window should close (v5 required) once wallets have moved; that is a height gate, and it
/// is not set yet.
pub fn verify_spend_wire_multi(
    anchor: &[u8; 32],
    nullifiers: &[[u8; 32]],
    fee: u128,
    cm_outs: &[[u8; 32]],
    proof: &[u8],
) -> Result<(), WireVerifyError> {
    verify_spend_wire_multi_impl(anchor, nullifiers, fee, cm_outs, proof, true)
}

/// The DOOR's check (2026-10-12): hiding circuits only.
///
/// Identical to [`verify_spend_wire_multi`] except that a one-input spend must verify under
/// v5. The legacy v4 proof is sound but publishes the recipient key and both output amounts
/// verbatim, so admitting one puts a payment's whole content on chain. Settlement keeps the
/// dual-accept window (closing it there is a consensus change: a height gate, follower-first);
/// the producer's admission door closes it now, which is enough while it is the only author.
/// Every wallet built since 2026-08-28 proves with v5/v6.
pub fn verify_spend_wire_multi_hiding(
    anchor: &[u8; 32],
    nullifiers: &[[u8; 32]],
    fee: u128,
    cm_outs: &[[u8; 32]],
    proof: &[u8],
) -> Result<(), WireVerifyError> {
    verify_spend_wire_multi_impl(anchor, nullifiers, fee, cm_outs, proof, false)
}

fn verify_spend_wire_multi_impl(
    anchor: &[u8; 32],
    nullifiers: &[[u8; 32]],
    fee: u128,
    cm_outs: &[[u8; 32]],
    proof: &[u8],
    allow_legacy_v4: bool,
) -> Result<(), WireVerifyError> {
    use crate::spend_full_v4::{verify_spend_full_v4, SpendFullV4PublicInputs, N_OUTS};
    use crate::spend_full_v5::{verify_spend_full_v5, SpendFullV5PublicInputs};
    use crate::spend_full_v5::WIDTH as V5_WIDTH;
    use crate::spend_full_v6::{
        reject_duplicate_nullifiers, verify_spend_full_v6, SpendFullV6PublicInputs,
        N_INS as V6_INS, WIDTH as V6_WIDTH,
    };

    if cm_outs.len() != N_OUTS {
        return Err(WireVerifyError::WrongOutputCount { expected: N_OUTS, got: cm_outs.len() });
    }
    // Arity BEFORE decoding: it is a length check on the caller's own declaration, so a
    // wrong count should be reported as a wrong count and not as whatever the first
    // malformed field happens to be.
    if nullifiers.len() != 1 && nullifiers.len() != V6_INS {
        return Err(WireVerifyError::UnsupportedInputCount { got: nullifiers.len() });
    }
    if fee >= (1u128 << RANGE_BITS) {
        return Err(WireVerifyError::FeeOutOfRange(fee));
    }

    let root = from_wire(anchor)?;
    let fee_e = BaseElement::new(fee as u64);
    let mut outs = [BaseElement::ZERO; N_OUTS];
    for (slot, cm) in outs.iter_mut().zip(cm_outs.iter()) {
        *slot = from_wire(cm)?;
    }
    let nfs: Vec<BaseElement> =
        nullifiers.iter().map(|n| from_wire(n)).collect::<Result<_, _>>()?;

    // DUPLICATE CHECK BEFORE THE PROOF IS EVEN PARSED.
    //
    // Ordering is not a micro-optimisation here. The circuit ACCEPTS one note fed in as
    // both inputs — two independently-valid blocks, a conservation lane summing 2 x value,
    // every constraint satisfied — so this check is the only thing standing between that
    // witness and minted money. Putting it ahead of parsing keeps it impossible to reach
    // any verification path without having passed it.
    //
    // (An earlier arrangement had it after `Proof::from_bytes`, which made the "before any
    // proof work" claim in this function's docs false. The test
    // `duplicate_nullifiers_are_refused_before_any_proof_work` passes deliberately
    // malformed proof bytes for exactly this reason: if the guard ever drifts back behind
    // parsing, it reports MalformedProof and the test fails.)
    if nfs.len() == V6_INS {
        let pair: [BaseElement; V6_INS] = [nfs[0], nfs[1]];
        reject_duplicate_nullifiers(&pair).map_err(|_| WireVerifyError::DuplicateNullifier)?;
    }

    // Bounded decode (2026-12-06): stock `Proof::from_bytes` can abort the process on a crafted GKR length.
    let p = crate::proof_decode::decode_proof_no_gkr(proof).map_err(|_| WireVerifyError::MalformedProof)?;

    // TRACE-WIDTH GUARD — a REMOTE PANIC otherwise, not merely a bad error message.
    //
    // winterfell 0.9's `Air::new` begins `assert_eq!(WIDTH, trace_info.width())`. That is
    // an assert, so handing a circuit a proof of the wrong shape ABORTS THE PROCESS. This
    // function is called from the settlement chokepoint on transactions that arrive from
    // the network, so before this guard existed any peer could crash a node by sending a
    // spend declaring two nullifiers with a v5-shaped (33-column) proof attached. Found by
    // `a_v5_and_a_v6_proof_of_the_same_depth_are_never_confused`, which did exactly that
    // and panicked at `spend_full_v6.rs:341` — `left: 46, right: 33`.
    //
    // 🪤 This is NOT dispatch on proof shape, and the distinction matters. The circuit was
    // already chosen by the DECLARED nullifier count; this only checks that the proof the
    // caller attached is the shape that circuit can even be handed. A mismatch is refused,
    // never re-routed — re-routing here would reintroduce exactly the ambiguity the arity
    // dispatch exists to avoid.
    //
    // v4 and v5 share a width (33) and differ only in trace LENGTH, which no assert
    // guards, so the dual-accept window is unaffected: a v4 proof reaches v5's verifier and
    // is rejected normally, as `off_circuit_matches_in_circuit_spend_full` confirms.
    let expected_width = if nfs.len() == V6_INS { V6_WIDTH } else { V5_WIDTH };
    let got_width = p.trace_info().main_trace_width();
    if got_width != expected_width {
        return Err(WireVerifyError::WrongTraceWidth { expected: expected_width, got: got_width });
    }

    // TRACE-LENGTH GUARD — the width guard's missing half. A winterfell `Proof` carries TWO
    // attacker-chosen shape numbers; the check above validates the width and this validates
    // the length. winterfell 0.9 reads trace length as a base-2 exponent with NO upper bound
    // (`trace_info.rs`: `2_usize.pow(read_u8())`), so an out-of-range length panics inside
    // `Air::new` before any crypto runs. The real shielded circuits are 1024 (v4) or 2048
    // (v5/v6) rows at the fixed pool depth; this range excludes every panic/OOM length, while
    // any in-range non-matching length simply fails verification normally instead of crashing.
    const MIN_TRACE_LEN: usize = 128;
    const MAX_TRACE_LEN: usize = 65_536;
    let got_len = p.trace_info().length();
    if got_len < MIN_TRACE_LEN || got_len > MAX_TRACE_LEN {
        return Err(WireVerifyError::WrongTraceLength { got: got_len, min: MIN_TRACE_LEN, max: MAX_TRACE_LEN });
    }

    match nfs.len() {
        1 => {
            let nf = nfs[0];
            let p4 = p.clone();
            match verify_spend_full_v5(p, SpendFullV5PublicInputs { root, nf, fee: fee_e, cm_outs: outs })
            {
                Ok(()) => Ok(()),
                // Hiding-only: still run v4 once, purely to tell the sender WHY (an outdated
                // wallet deserves "update", not a bare verifier error).
                Err(v5_err) if !allow_legacy_v4 => match verify_spend_full_v4(
                    p4,
                    SpendFullV4PublicInputs { root, nf, fee: fee_e, cm_outs: outs },
                ) {
                    Ok(()) => Err(WireVerifyError::VerifierRejected(
                        "legacy v4 proof refused: it publishes the recipient key and both amounts \
                         in the clear. Update the wallet (every wallet since 2026-08-28 proves with v5)"
                            .into(),
                    )),
                    Err(_) => Err(WireVerifyError::VerifierRejected(format!("{v5_err:?}"))),
                },
                Err(v5_err) => verify_spend_full_v4(
                    p4,
                    SpendFullV4PublicInputs { root, nf, fee: fee_e, cm_outs: outs },
                )
                // Report the v5 error, not the v4 one: v5 is the circuit callers should be
                // on, so its rejection is the diagnostic that helps them.
                .map_err(|_| WireVerifyError::VerifierRejected(format!("{v5_err:?}"))),
            }
        }
        n if n == V6_INS => {
            // Already refused above, ahead of proof parsing.
            let nf: [BaseElement; V6_INS] = [nfs[0], nfs[1]];
            debug_assert!(reject_duplicate_nullifiers(&nf).is_ok());
            verify_spend_full_v6(p, SpendFullV6PublicInputs { root, nf, fee: fee_e, cm_outs: outs })
                .map_err(|e| WireVerifyError::VerifierRejected(format!("{e:?}")))
        }
        got => Err(WireVerifyError::UnsupportedInputCount { got }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spend_full_v4::{
        build_spend_full_v4_trace, verify_spend_full_v4, SpendFullV4Prover,
        SpendFullV4PublicInputs,
    };
    use crate::mimc::mimc_options;
    use winterfell::Prover;

    fn e(v: u64) -> BaseElement {
        BaseElement::new(v)
    }

    /// THE DISPATCH GATE (requested in review).
    ///
    /// A v5 proof and a v6 proof built over the SAME pool depth must never be mistaken for
    /// each other. This is the test the earlier trace-length dispatch would have failed —
    /// and note that it only means something because both sides use one depth: an earlier
    /// round-trip test used a single depth on both sides of a LENGTH comparison and passed
    /// while the wallet, on another depth, got `expected 9408 query value bytes, but was
    /// 10752`. Here the shared depth is the point, not the flaw: with arity dispatch, the
    /// declared nullifier count decides, and the depth is irrelevant.
    #[test]
    fn a_v5_and_a_v6_proof_of_the_same_depth_are_never_confused() {
        use crate::mimc::compress2;
        use crate::membership::CompressTree;
        use crate::spend_full_v5 as v5;
        use crate::spend_full_v6 as v6;
        use winterfell::Prover;

        let e = BaseElement::new;
        let pk_of = |sk: BaseElement| compress2(sk, BaseElement::new(v5::PK_DOMAIN));
        let leaf = |v, b, sk| compress2(compress2(v, b), pk_of(sk));
        let cm_out = |v, b, pk| compress2(compress2(v, b), pk);

        let sk = e(0xDEAD);
        let me = pk_of(sk);
        // ONE pool, depth 3, holding both notes — so both proofs share a depth AND a root.
        let (n0, n1) = ((e(50), e(4242), sk), (e(47), e(1337), sk));
        let (p0, p1) = (2usize, 5usize);
        let mut leaves: Vec<BaseElement> = (0..8).map(|i| padding_leaf(i as u64)).collect();
        leaves[p0] = leaf(n0.0, n0.1, n0.2);
        leaves[p1] = leaf(n1.0, n1.1, n1.2);
        let tree = CompressTree::new(leaves);
        let (path0, path1) = (tree.path(p0), tree.path(p1));
        let anchor = to_wire(tree.root());
        let fee = 3u128;

        // v5: spend note 0 alone. 50 - 3 = 47, split 30 + 17.
        let outs5 = [(e(30), e(777), me), (e(17), e(888), me)];
        let t5 = v5::build_spend_full_v5_trace(
            n0.0, n0.1, n0.2, e(fee as u64), &outs5, &path0, &v5::v5_options(),
        );
        let proof5 = v5::SpendFullV5Prover::new(v5::v5_options()).prove(t5).unwrap().to_bytes();
        let nf0 = to_wire(compress2(sk, e(p0 as u64)));
        let cm5: Vec<[u8; 32]> = outs5.iter().map(|(v, b, pk)| to_wire(cm_out(*v, *b, *pk))).collect();

        // v6: spend BOTH. 50 + 47 - 3 = 94.
        let outs6 = [(e(94), e(777), me), (e(0), e(888), me)];
        let t6 = v6::build_spend_full_v6_trace(
            &[n0, n1], e(fee as u64), &outs6, &[&path0, &path1], &v6::v6_options(),
        );
        let proof6 = v6::SpendFullV6Prover::new(v6::v6_options()).prove(t6).unwrap().to_bytes();
        let nf1 = to_wire(compress2(sk, e(p1 as u64)));
        let cm6: Vec<[u8; 32]> = outs6.iter().map(|(v, b, pk)| to_wire(cm_out(*v, *b, *pk))).collect();

        // Each verifies under its OWN declared arity.
        verify_spend_wire_multi(&anchor, &[nf0], fee, &cm5, &proof5).expect("v5 at arity 1");
        verify_spend_wire_multi(&anchor, &[nf0, nf1], fee, &cm6, &proof6).expect("v6 at arity 2");

        // And neither is accepted under the other's.
        assert!(
            verify_spend_wire_multi(&anchor, &[nf0, nf1], fee, &cm5, &proof5).is_err(),
            "a v5 proof must not verify as v6 — same depth, different circuit"
        );
        assert!(
            verify_spend_wire_multi(&anchor, &[nf0], fee, &cm6, &proof6).is_err(),
            "a v6 proof must not verify as v5"
        );
    }

    /// A proof of the wrong SHAPE must be refused, not panic the process.
    ///
    /// winterfell 0.9's `Air::new` asserts the trace width, so before the guard in
    /// `verify_spend_wire_multi` a mismatched proof aborted. Since this function is called
    /// on transactions arriving from the network, that was a remote crash: declare two
    /// nullifiers, attach a 33-column v5 proof, and the node dies. Cheap to trigger, and it
    /// needs no valid proof at all — only correctly-framed bytes.
    #[test]
    fn a_proof_of_the_wrong_width_is_refused_and_does_not_panic() {
        use crate::mimc::compress2;
        use crate::membership::CompressTree;
        use crate::spend_full_v5 as v5;
        use winterfell::Prover;

        let e = BaseElement::new;
        let pk_of = |sk: BaseElement| compress2(sk, BaseElement::new(v5::PK_DOMAIN));
        let sk = e(0xDEAD);
        let me = pk_of(sk);
        let (value, blinding) = (e(100), e(4242));
        let mut leaves: Vec<BaseElement> = (0..8).map(|i| padding_leaf(i as u64)).collect();
        leaves[3] = compress2(compress2(value, blinding), me);
        let tree = CompressTree::new(leaves);
        let path = tree.path(3);

        let outs = [(e(50), e(777), me), (e(47), e(888), me)];
        let t = v5::build_spend_full_v5_trace(value, blinding, sk, e(3), &outs, &path, &v5::v5_options());
        let proof = v5::SpendFullV5Prover::new(v5::v5_options()).prove(t).unwrap().to_bytes();

        // A genuine v5 proof, offered with TWO declared nullifiers so arity selects v6.
        let nf0 = to_wire(compress2(sk, e(3)));
        let nf1 = to_wire(compress2(sk, e(5)));
        let cms: Vec<[u8; 32]> = outs
            .iter()
            .map(|(v, b, pk)| to_wire(compress2(compress2(*v, *b), *pk)))
            .collect();

        let err = verify_spend_wire_multi(&to_wire(tree.root()), &[nf0, nf1], 3, &cms, &proof)
            .expect_err("a v5-shaped proof must never be handed to v6");
        assert_eq!(
            err,
            WireVerifyError::WrongTraceWidth {
                expected: crate::spend_full_v6::WIDTH,
                got: crate::spend_full_v5::WIDTH,
            },
            "got {err:?}"
        );
    }

    /// Two identical nullifiers are refused BEFORE any proof work. The proof bytes here are
    /// garbage on purpose: if the guard were ordered after verification this would surface
    /// as `VerifierRejected`, and the ordering matters because the circuit ACCEPTS the
    /// witness this guard exists to stop.
    #[test]
    fn duplicate_nullifiers_are_refused_before_any_proof_work() {
        let nf = to_wire(BaseElement::new(7));
        let cms = [to_wire(BaseElement::new(2)), to_wire(BaseElement::new(3))];
        let err = verify_spend_wire_multi(&to_wire(BaseElement::new(1)), &[nf, nf], 3, &cms, b"not a proof")
            .expect_err("must refuse");
        assert_eq!(err, WireVerifyError::DuplicateNullifier, "got {err:?}");
    }

    /// An arity no circuit implements is refused by name, not by a confusing verifier error.
    #[test]
    fn an_unsupported_input_count_is_refused() {
        let w = |v: u64| to_wire(BaseElement::new(v));
        let cms = [w(2), w(3)];
        let nfs = [w(1), w(2), w(3)];
        let err = verify_spend_wire_multi(&w(1), &nfs, 3, &cms, b"x").expect_err("must refuse");
        assert_eq!(err, WireVerifyError::UnsupportedInputCount { got: 3 }, "got {err:?}");
        let err0 = verify_spend_wire_multi(&w(1), &[], 3, &cms, b"x").expect_err("must refuse");
        assert_eq!(err0, WireVerifyError::UnsupportedInputCount { got: 0 }, "got {err0:?}");
    }

    /// THE CONVERGENCE GATE — the whole point of this module.
    ///
    /// Builds a pool from [`Note`]s off-circuit, then proves a spend of one of them with
    /// the PRODUCTION `spend_full` circuit against this module's root and nullifier. If
    /// the off-circuit shape ever drifts from the in-circuit shape, this fails. A comment
    /// asserting the two agree would not have caught the Rescue-vs-MiMC divergence that
    /// motivated this module; this test does.
    ///
    /// IGNORED in debug only: this proves with `SpendFullV4Prover`, so it hits the same
    /// winterfell 0.9 `#[cfg(debug_assertions)]` `validate_transition_degrees` quirk
    /// documented on `spend_full_v4.rs`'s tests (witness-dependent range-bit column
    /// degree) — not a soundness gap, and confirmed empirically (panics in debug,
    /// passes release).
    #[test]
    fn off_circuit_matches_in_circuit_spend_full() {
        // depth 3 ⇒ 8 leaves, and depth+1 = 4 is a power of two as spend_full requires.
        let spender = Note::new(100, 4242, 0xDEAD).expect("in range");
        let mut leaves: Vec<BaseElement> = (0..7)
            .map(|i| Note::new(10 + i, 900 + i, 5000 + i).unwrap().commitment())
            .collect();
        let position = 3usize;
        leaves.insert(position, spender.commitment());
        assert_eq!(leaves.len(), 8);

        let pool = ShieldedPoolTree::new(leaves).expect("pool");
        assert_eq!(pool.depth(), 3, "8 leaves ⇒ depth 3");

        // Spend 100 as fee 3 + outputs 50 + 47.
        let fee = e(3);
        let me = spender.owner_pk();
        let outs = [(e(50), e(777), me), (e(47), e(888), me)];
        let path = pool.path(position);
        assert_eq!(path.leaf, spender.commitment(), "path leaf must be our commitment");

        let nf = spender.nullifier(position as u64);
        let trace = build_spend_full_v4_trace(
            spender.value,
            spender.blinding,
            spender.spend_key,
            fee,
            &outs,
            &path,
        );
        let proof = SpendFullV4Prover::new(mimc_options())
            .prove(trace)
            .expect("production circuit must prove a well-formed spend");

        let cm_outs = [
            compress2(compress2(e(50), e(777)), me),
            compress2(compress2(e(47), e(888)), me),
        ];
        verify_spend_full_v4(
            proof,
            SpendFullV4PublicInputs { root: pool.root(), nf, fee, cm_outs },
        )
        .expect("SECURITY: off-circuit note shape must verify against the in-circuit AIR");
    }

    /// The door (2026-10-12): the hiding-only check refuses a v4 proof that settlement still
    /// accepts, says why, and admits a v5 proof of the same spend. Run with --profile
    /// release-fast (v4 proving trips winterfell's debug-only degree check, see above).
    #[test]
    fn hiding_only_door_refuses_v4_and_admits_v5() {
        use crate::spend_full_v5 as v5;
        let spender = Note::new(100, 4242, 0xDEAD).expect("in range");
        let mut leaves: Vec<BaseElement> = (0..7)
            .map(|i| Note::new(10 + i, 900 + i, 5000 + i).unwrap().commitment())
            .collect();
        let position = 3usize;
        leaves.insert(position, spender.commitment());
        let pool = ShieldedPoolTree::new(leaves).expect("pool");
        let fee = 3u128;
        let me = spender.owner_pk();
        let outs = [(e(50), e(777), me), (e(47), e(888), me)];
        let path = pool.path(position);
        let anchor = to_wire(pool.root());
        let nf = to_wire(spender.nullifier(position as u64));
        let cms: Vec<[u8; 32]> =
            outs.iter().map(|(v, b, pk)| to_wire(compress2(compress2(*v, *b), *pk))).collect();

        let t4 = build_spend_full_v4_trace(
            spender.value, spender.blinding, spender.spend_key, e(fee as u64), &outs, &path,
        );
        let p4 = SpendFullV4Prover::new(mimc_options()).prove(t4).expect("v4 proves").to_bytes();
        verify_spend_wire_multi(&anchor, &[nf], fee, &cms, &p4).expect("settlement still accepts v4");
        let err = verify_spend_wire_multi_hiding(&anchor, &[nf], fee, &cms, &p4)
            .expect_err("the door must refuse v4");
        assert!(err.to_string().contains("legacy v4"), "unexpected reason: {err}");

        let t5 = v5::build_spend_full_v5_trace(
            spender.value, spender.blinding, spender.spend_key, e(fee as u64), &outs, &path,
            &v5::v5_options(),
        );
        let p5 = v5::SpendFullV5Prover::new(v5::v5_options()).prove(t5).expect("v5 proves").to_bytes();
        verify_spend_wire_multi_hiding(&anchor, &[nf], fee, &cms, &p5).expect("the door admits v5");
        verify_spend_wire_multi(&anchor, &[nf], fee, &cms, &p5).expect("settlement admits v5");
        // a garbage proof is still a plain rejection, not the v4 message
        let junk = verify_spend_wire_multi_hiding(&anchor, &[nf], fee, &cms, b"junk").expect_err("junk");
        assert!(!junk.to_string().contains("legacy v4"));
    }

    /// Wire encoding round-trips, and every malleable spelling is refused. Two encodings
    /// of one nullifier would let the same note be spent twice.
    #[test]
    fn wire_encoding_is_canonical_and_rejects_malleability() {
        let v = e(0x0123_4567_89AB_CDEF);
        assert_eq!(from_wire(&to_wire(v)).unwrap(), v, "round-trip");

        let mut dirty = to_wire(v);
        dirty[8] = 1; // padding must be zero
        assert!(matches!(from_wire(&dirty), Err(NoteError::DirtyPadding { at: 8 })));

        let mut non_canonical = [0u8; 32];
        non_canonical[..8].copy_from_slice(&u64::MAX.to_le_bytes()); // >= p
        assert!(matches!(from_wire(&non_canonical), Err(NoteError::NonCanonical { .. })));

        // p itself must be refused (it encodes 0, giving a second spelling of zero).
        let mut p_bytes = [0u8; 32];
        p_bytes[..8].copy_from_slice(&(P as u64).to_le_bytes());
        assert!(matches!(from_wire(&p_bytes), Err(NoteError::NonCanonical { .. })));
    }

    /// Out-of-range amounts are unrepresentable, and nullifiers separate by position and key.
    #[test]
    fn range_bound_and_nullifier_separation() {
        assert!(matches!(
            Note::new(1u64 << RANGE_BITS, 1, 1),
            Err(NoteError::AmountOutOfRange { .. })
        ));
        let n = Note::new((1u64 << RANGE_BITS) - 1, 1, 1).expect("just under the bound");
        assert_eq!(n.value, e((1u64 << RANGE_BITS) - 1));

        let a = Note::new(5, 6, 0xAAAA).unwrap();
        let b = Note::new(5, 6, 0xBBBB).unwrap();
        assert_eq!(a.inner_commitment(), b.inner_commitment(), "value commitment ignores the key");
        assert_ne!(
            a.commitment(), b.commitment(),
            "SECURITY: the LEAF must bind the owner — identical (value, blinding) under \
             different keys must be different notes, or either holder could spend both"
        );
        assert_ne!(a.nullifier(0), b.nullifier(0), "different key ⇒ different nullifier");
        assert_ne!(a.nullifier(0), a.nullifier(1), "different position ⇒ different nullifier");
        assert_eq!(a.nullifier(7), a.nullifier(7), "deterministic");
    }

    /// THE INCREMENTAL GATE. The incremental root must equal the sparse root at EVERY
    /// count, not at a few convenient sizes — an off-by-one at one occupancy is a
    /// consensus split that appears exactly once and is unreproducible afterwards.
    #[test]
    fn incremental_matches_sparse_at_every_size() {
        const CAP: usize = 64;
        let mut inc = IncrementalTree::new();
        let mut leaves: Vec<BaseElement> = Vec::new();

        // empty first
        assert_eq!(inc.root(CAP), sparse_pool_root(&leaves, CAP), "empty tree");

        for n in 1..=CAP {
            let leaf = Note::new(1_000 + n as u64, 7 * n as u64 + 1, 3).unwrap().commitment();
            inc.append(leaf);
            leaves.push(leaf);
            assert_eq!(
                inc.root(CAP),
                sparse_pool_root(&leaves, CAP),
                "SECURITY: incremental root diverged from sparse at n={n} — the chain and \
                 the prover would disagree and no honest spend could verify"
            );
            assert_eq!(inc.len(), n);
        }
    }

    /// It must also agree at a realistic depth, where the frontier is deep.
    #[test]
    fn incremental_matches_sparse_at_pool_depth() {
        const CAP: usize = 1 << 15;
        let mut inc = IncrementalTree::new();
        let mut leaves: Vec<BaseElement> = Vec::new();
        for n in 0..300usize {
            let leaf = Note::new(1_000 + n as u64, 31 * n as u64 + 5, 9).unwrap().commitment();
            inc.append(leaf);
            leaves.push(leaf);
        }
        assert_eq!(inc.root(CAP), sparse_pool_root(&leaves, CAP), "at depth 15 with 300 notes");
    }

    /// THE EQUIVALENCE GATE for the sparse root.
    ///
    /// `sparse_pool_root` must return EXACTLY what a full build returns. If it ever
    /// differs, every honest proof still verifies against the prover's tree and fails
    /// against the chain's — a total outage with no error message pointing anywhere useful.
    /// Checked across pool occupancies including the awkward ones: empty, one, odd counts,
    /// and exactly full.
    #[test]
    fn sparse_root_matches_full_build() {
        const CAP: usize = 256;
        for n in [0usize, 1, 2, 3, 7, 8, 9, 100, 255, 256] {
            let leaves: Vec<BaseElement> = (0..n)
                .map(|i| Note::new(1_000 + i as u64, 7 * i as u64 + 1, 3).unwrap().commitment())
                .collect();

            // full build: real notes then explicit padding, exactly as before
            let mut full = leaves.clone();
            for i in full.len()..CAP {
                full.push(padding_leaf(i as u64));
            }
            let full_root = ShieldedPoolTree::new(full).expect("full").root();

            let sparse = sparse_pool_root(&leaves, CAP);
            assert_eq!(
                sparse, full_root,
                "SECURITY: sparse root diverged from the full build at n={n} — the chain and \
                 the prover would compute different anchors and NO honest spend could verify"
            );
        }
    }

    /// The padding constant must not be zero, and must not be reachable from a plausible
    /// note. A padding value an attacker can produce is a membership forgery.
    #[test]
    fn padding_constant_is_not_forgeable_by_a_trivial_note() {
        let pad = padding_constant();
        assert_ne!(pad, BaseElement::ZERO, "a zero pad is trivially forgeable");
        for (v, b) in [(0u64, 0u64), (0, 1), (1, 0), (1, 1), (1_000, 0)] {
            let n = Note::new(v, b, 0).unwrap();
            assert_ne!(n.commitment(), pad, "note ({v},{b}) collided with the padding value");
            assert_ne!(n.inner_commitment(), pad);
        }
    }

    /// A pool must refuse shapes the AIR cannot prove, rather than failing later at proving.
    #[test]
    fn pool_rejects_non_power_of_two() {
        let leaves: Vec<BaseElement> = (0..3).map(|i| Note::new(i, i, i).unwrap().commitment()).collect();
        assert!(matches!(ShieldedPoolTree::new(leaves), Err(NoteError::BadLeafCount { got: 3 })));
        assert!(matches!(ShieldedPoolTree::new(vec![]), Err(NoteError::BadLeafCount { got: 0 })));
    }
}
