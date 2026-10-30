//! HEADER V2 — the template-bound proof-of-work preimage for epoch-2 permissionless PoW
//! (Option A, hash-only; 2026-10-30). See `EMISSION-V2-SPEC.md` and the Codex implementation reply.
//!
//! The whole point: **a block's work is bound to its entire immutable template.** The PoW digest
//! covers every consensus field — the parents, the timestamp, the target, the payout, the
//! transaction root, every state root, the extensions, and the nonce. Change ANY of them and the
//! old work is worthless; there are no unconstrained bytes a miner could flip to get a second block
//! vertex carrying the same work. Pure, canonical, deterministic — identical on every node.
//!
//! This is the codec + binding + PoW check + block identity. It has NO consensus caller yet: the
//! DAG admission, the derived difficulty, and the ledger land in later bricks. Dormant until a
//! fresh epoch-2 genesis wires it in.

/// Domain tag for the PoW preimage — fixed, versioned, so a V2 digest can never collide with any
/// other SIGIL hashing domain.
pub const POW_DOMAIN: &[u8; 12] = b"SIGIL/POW/V2";
/// Domain tag for the block identifier (distinct from the PoW digest).
pub const BLOCK_ID_DOMAIN: &[u8; 14] = b"SIGIL/BLOCK/V2";

/// The consensus state roots committed in every V2 block, in FROZEN order. The count and meaning
/// are part of the protocol: `[wallet, dex, event_log, contract, shielded_pool]`. Adding or
/// reordering a root is a new protocol version, never a silent change.
pub const EXECUTION_ROOT_COUNT: usize = 5;

/// Upper bound on parents per block (a codec guard against unbounded allocation; the real
/// anticone/mergeset limits are consensus parameters set with the DAG rules).
pub const MAX_PARENTS: usize = 256;

/// `pow_limit = 2^255 - 1`: the easiest permitted target (devnet candidate). A target must be
/// `0 < target <= POW_LIMIT`. As 32 big-endian bytes: `0x7f` then 31 × `0xff`.
pub const POW_LIMIT: [u8; 32] = {
    let mut t = [0xffu8; 32];
    t[0] = 0x7f;
    t
};

type H256 = [u8; 32];

/// A V2 block header — exactly the fields the PoW digest binds, nothing more. There are no
/// signature or VDF bytes: in Option A, work alone makes a block, and no field outside this
/// struct can change the block's identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowV2Header {
    /// The network's genesis id (domain-separates chains).
    pub network_genesis: H256,
    /// The epoch-2 activation anchor; all-zero for a fresh epoch-2 genesis.
    pub activation_anchor: H256,
    /// Header format version.
    pub version: u16,
    /// Consensus epoch (2 = permissionless PoW).
    pub epoch: u32,
    /// Parent block ids — an antichain, strictly ascending (sorted + deduplicated) on the wire.
    pub parents: Vec<H256>,
    /// Block timestamp, milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    /// The required difficulty target, 32 bytes unsigned big-endian.
    pub target: H256,
    /// Commitment to the coinbase payout descriptor.
    pub payout_commitment: H256,
    /// Merkle root of the block's transactions.
    pub transaction_root: H256,
    /// The consensus state roots, in [`EXECUTION_ROOT_COUNT`]'s frozen order.
    pub execution_roots: [H256; EXECUTION_ROOT_COUNT],
    /// Root committing the header's extensions (empty = a fixed constant).
    pub extension_root: H256,
    /// The proof-of-work nonce.
    pub nonce: u64,
}

/// Why a V2 header is structurally invalid (independent of whether its work meets the target).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowV2Error {
    /// More than [`MAX_PARENTS`] parents.
    TooManyParents,
    /// Parents are not strictly ascending — unsorted, or a duplicate parent.
    ParentsNotStrictlyAscending,
    /// `target == 0`.
    ZeroTarget,
    /// `target > POW_LIMIT`.
    TargetAbovePowLimit,
}

impl PowV2Header {
    /// Structural validity: parent bounds + canonical (strictly ascending, deduplicated) parent
    /// order + target in range. This must pass before the work or identity means anything —
    /// a noncanonical header would otherwise encode (and hash) differently on different nodes.
    pub fn validate_shape(&self) -> Result<(), PowV2Error> {
        if self.parents.len() > MAX_PARENTS {
            return Err(PowV2Error::TooManyParents);
        }
        // Strictly ascending ⇒ sorted AND no duplicates, in one check.
        if !self.parents.windows(2).all(|w| w[0] < w[1]) {
            return Err(PowV2Error::ParentsNotStrictlyAscending);
        }
        if self.target == [0u8; 32] {
            return Err(PowV2Error::ZeroTarget);
        }
        if self.target > POW_LIMIT {
            return Err(PowV2Error::TargetAbovePowLimit);
        }
        Ok(())
    }

    /// The canonical PoW preimage — the exact, unambiguous bytes the digest is taken over. Every
    /// field appears exactly once, in a fixed order, with fixed-width little-endian integers and
    /// raw 32-byte roots; `parent_count` is bound to `parents.len()`. There is no second encoding
    /// of the same header.
    pub fn encode_pow_preimage(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            12 + 32 + 32 + 2 + 4 + 2 + self.parents.len() * 32 + 8 + 32 + 32 + 32
                + EXECUTION_ROOT_COUNT * 32 + 32 + 8,
        );
        out.extend_from_slice(POW_DOMAIN);
        out.extend_from_slice(&self.network_genesis);
        out.extend_from_slice(&self.activation_anchor);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.epoch.to_le_bytes());
        out.extend_from_slice(&(self.parents.len() as u16).to_le_bytes());
        for p in &self.parents {
            out.extend_from_slice(p);
        }
        out.extend_from_slice(&self.timestamp_ms.to_le_bytes());
        out.extend_from_slice(&self.target);
        out.extend_from_slice(&self.payout_commitment);
        out.extend_from_slice(&self.transaction_root);
        for r in &self.execution_roots {
            out.extend_from_slice(r);
        }
        out.extend_from_slice(&self.extension_root);
        out.extend_from_slice(&self.nonce.to_le_bytes());
        out
    }

    /// `pow_digest = BLAKE3(canonical_preimage)`, all 256 bits.
    pub fn pow_digest(&self) -> H256 {
        *blake3::hash(&self.encode_pow_preimage()).as_bytes()
    }

    /// `block_id = BLAKE3("SIGIL/BLOCK/V2" || canonical_preimage)` — the block's identity, distinct
    /// from the PoW digest, and bound to the nonce so no two vertices share one work solution.
    pub fn block_id(&self) -> H256 {
        let mut h = blake3::Hasher::new();
        h.update(BLOCK_ID_DOMAIN);
        h.update(&self.encode_pow_preimage());
        *h.finalize().as_bytes()
    }

    /// Does this header carry valid work for its CLAIMED target? Shape must be valid, then the
    /// digest (as a 256-bit big-endian integer) must be `<= target`. The 32-byte arrays compare
    /// lexicographically, which for big-endian unsigned IS numeric order — no bignum needed.
    ///
    /// This is the cheap self-consistency filter. The separate consensus check that `target`
    /// equals the difficulty DERIVED from the block's validated DAG past is a later brick.
    pub fn verify_pow(&self) -> bool {
        self.validate_shape().is_ok() && self.pow_digest() <= self.target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PowV2Header {
        PowV2Header {
            network_genesis: [1u8; 32],
            activation_anchor: [0u8; 32],
            version: 2,
            epoch: 2,
            parents: vec![[0x10u8; 32], [0x20u8; 32]], // strictly ascending
            timestamp_ms: 1_793_000_000_000,
            target: POW_LIMIT, // easiest target: any digest ≤ 2^255-1... (see verify test)
            payout_commitment: [3u8; 32],
            transaction_root: [4u8; 32],
            execution_roots: [[5u8; 32], [6u8; 32], [7u8; 32], [8u8; 32], [9u8; 32]],
            extension_root: [0u8; 32],
            nonce: 42,
        }
    }

    #[test]
    fn encoding_is_deterministic_and_the_exact_expected_length() {
        let h = sample();
        assert_eq!(h.encode_pow_preimage(), h.encode_pow_preimage());
        // 12 + 32 + 32 + 2 + 4 + 2 + 2*32 + 8 + 32 + 32 + 32 + 5*32 + 32 + 8
        let want = 12 + 32 + 32 + 2 + 4 + 2 + 64 + 8 + 32 + 32 + 32 + 160 + 32 + 8;
        assert_eq!(h.encode_pow_preimage().len(), want);
    }

    #[test]
    fn changing_any_committed_field_invalidates_the_work_and_changes_the_id() {
        let base = sample();
        let d0 = base.pow_digest();
        let id0 = base.block_id();
        // block_id and pow_digest are domain-separated — never equal.
        assert_ne!(d0, id0);

        let mut mutations: Vec<PowV2Header> = Vec::new();
        let mut m;
        m = base.clone(); m.network_genesis[0] ^= 1; mutations.push(m);
        m = base.clone(); m.activation_anchor[0] ^= 1; mutations.push(m);
        m = base.clone(); m.version ^= 1; mutations.push(m);
        m = base.clone(); m.epoch ^= 1; mutations.push(m);
        m = base.clone(); m.parents.push([0x30u8; 32]); mutations.push(m);
        m = base.clone(); m.parents[0][0] ^= 1; mutations.push(m); // still ascending
        m = base.clone(); m.timestamp_ms ^= 1; mutations.push(m);
        m = base.clone(); m.target[1] ^= 1; mutations.push(m);
        m = base.clone(); m.payout_commitment[0] ^= 1; mutations.push(m);
        m = base.clone(); m.transaction_root[0] ^= 1; mutations.push(m);
        m = base.clone(); m.execution_roots[2][0] ^= 1; mutations.push(m);
        m = base.clone(); m.extension_root[0] ^= 1; mutations.push(m);
        m = base.clone(); m.nonce ^= 1; mutations.push(m);

        for (i, mutated) in mutations.iter().enumerate() {
            assert_ne!(mutated.pow_digest(), d0, "field #{i}: digest must change");
            assert_ne!(mutated.block_id(), id0, "field #{i}: block id must change");
        }
    }

    #[test]
    fn shape_rejects_noncanonical_parents_and_bad_targets() {
        let mut h = sample();
        assert!(h.validate_shape().is_ok());

        h.parents = vec![[0x20u8; 32], [0x10u8; 32]]; // descending
        assert_eq!(h.validate_shape(), Err(PowV2Error::ParentsNotStrictlyAscending));
        h.parents = vec![[0x10u8; 32], [0x10u8; 32]]; // duplicate
        assert_eq!(h.validate_shape(), Err(PowV2Error::ParentsNotStrictlyAscending));
        h.parents = (0..=MAX_PARENTS).map(|i| { let mut p = [0u8; 32]; p[0..8].copy_from_slice(&(i as u64).to_be_bytes()); p }).collect();
        assert_eq!(h.validate_shape(), Err(PowV2Error::TooManyParents));

        let mut h = sample();
        h.target = [0u8; 32];
        assert_eq!(h.validate_shape(), Err(PowV2Error::ZeroTarget));
        h.target = [0xffu8; 32]; // 2^256-1 > POW_LIMIT
        assert_eq!(h.validate_shape(), Err(PowV2Error::TargetAbovePowLimit));
    }

    #[test]
    fn verify_pow_is_digest_less_or_equal_target() {
        let mut h = sample();
        let d = h.pow_digest();
        // target exactly the digest → valid (digest <= target), provided it is in range.
        if d <= POW_LIMIT {
            h.target = d;
            assert!(h.verify_pow(), "digest == target must pass");
            // one below the digest → invalid (digest > target).
            let mut below = d;
            for i in (0..32).rev() { if below[i] == 0 { below[i] = 0xff; } else { below[i] -= 1; break; } }
            h.target = below;
            assert!(!h.verify_pow(), "digest > target must fail");
        }
        // A noncanonical header never verifies, whatever its target.
        let mut bad = sample();
        bad.parents = vec![[0x20u8; 32], [0x10u8; 32]];
        bad.target = bad.pow_digest();
        assert!(!bad.verify_pow(), "noncanonical shape must fail verify");
    }
}
