//! Opt-in real Ed25519 signing for self-mined blocks — wiring the header's
//! already-built (but dormant) `verify_producer_sig()` / `H1_PRODUCER_SIG_
//! ACTIVATION_HEIGHT` mechanism (`sigil-header`) to an actual keypair.
//!
//! ## Why this is separate from `coinbase::producer_wallet()`
//!
//! `header.producer` is NOT just an address — for solved (externally-mined)
//! blocks it is part of the PoW challenge itself (`sigil-api::mining`'s doc:
//! "the solved header additionally binds the miner's wallet"; the winning
//! nonce is only valid for the exact `(parent_hash, height, producer)` triple
//! the miner hashed against). Repointing that field to a different signing
//! identity after the fact would invalidate the proof-of-work. So this module
//! deliberately does NOT touch external-miner (`solve = Some(..)`) blocks —
//! only the self-mined (`solve = None`) path, where `producer` already comes
//! from `coinbase::producer_wallet()` and nothing else depends on its exact
//! bytes ahead of time.
//!
//! ## Zero behavior change unless explicitly configured
//!
//! Reading `SIGIL_PRODUCER_SIGNING_SEED_HEX` is the ONLY way this module does
//! anything. Unset means every function here returns `None` / is a no-op, and
//! block minting is byte-for-byte identical to before this file existed.
//!
//! ⚠️ **The seed IS set on Epsilon — corrected 2026-09-02.** This paragraph used to
//! assert it was "unset on every live node, Epsilon included — it runs on the
//! `[0xC1;32]` dev-default wallet with no known key". That is FALSE and was
//! actively misleading: `SIGIL_PRODUCER_SIGNING_SEED_HEX` is present in the live
//! producer's environment, and the key it derives is the one the chain records.
//! Verified without ever reading the secret — the `producer` field of live blocks
//! (`GET /v1/dagknight/recent`) is
//! `73b7745271b6be22dd8ca4be17f6fbff2df794d2d0b3c98ae791b219a6bc33d9`, which
//! matches the pubkey derived from that seed.
//!
//! Why the correction matters beyond tidiness: this node has a REAL, externally
//! anchorable identity. Anything the node signs can be verified by a third party
//! against a key they read off a block it minted — no trust in the operator, no
//! side channel. `sigil-api`'s acceptance receipts depend on exactly that. A
//! reader who believed the old comment would conclude no such identity existed
//! and design around a problem that does not exist.
//!
//! Re-check rather than trust either version of this comment:
//!   curl -s http://127.0.0.1:18181/v1/dagknight/recent | python3 -c \
//!     "import sys,json;print(bytes(json.load(sys.stdin)['data']['blocks'][0]['producer']).hex())"

use ed25519_dalek::{Signer, SigningKey};
use sigil_header::{SigScheme, SignatureBytes, SigilBlockHeaderV0};
use sigil_state::WalletId;

const SEED_ENV: &str = "SIGIL_PRODUCER_SIGNING_SEED_HEX";
/// Path to a file holding the same 64 hex chars. **Preferred over [`SEED_ENV`].**
///
/// This is the node's validator identity. Held in `Environment=` it is readable by anyone who can
/// run `systemctl cat <unit>` or read `/proc/<pid>/environ` — it appears in process metadata, in
/// journal dumps of the unit, and in any support bundle that captures either. A `chmod 600` file
/// keeps it out of all three while deriving the byte-identical key.
///
/// ⚠️ RELOCATE, DO NOT ROTATE. Changing the seed changes the node's on-chain identity: the
/// `producer` field of the blocks it mints, and the key its finality co-signatures verify against.
/// A node that "rotates" this silently leaves the committee it was in. Copy the SAME value into
/// the file, drop the `Environment=` line, restart, and confirm the producer pubkey is unchanged
/// (see the module doc's `dagknight/recent` recipe) before believing the move was clean.
const SEED_ENV_FILE: &str = "SIGIL_PRODUCER_SIGNING_SEED_FILE";

/// The operator-configured signing key, if any. `SIGIL_PRODUCER_SIGNING_SEED_HEX`
/// must be exactly 64 hex chars (32 raw bytes) — the ed25519-dalek `SigningKey`
/// seed. Malformed input is treated as "not configured" (fails safe to the
/// legacy unsigned path) rather than a hard panic — an operator typo should
/// degrade to "not signed yet," not take the producer down.
pub fn configured_signing_key() -> Option<SigningKey> {
    // File first: it is the form that keeps the secret out of process metadata. The env var stays
    // supported so an existing node keeps working across the upgrade with no config change.
    let from_file = std::env::var(SEED_ENV_FILE)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok());
    let hex_seed = match from_file {
        Some(t) => t,
        None => std::env::var(SEED_ENV).ok()?,
    };
    let hex_seed = hex_seed.trim();
    if hex_seed.len() != 64 || !hex_seed.is_ascii() {
        return None; // is_ascii: a 64-BYTE multibyte seed would split a UTF-8 boundary below
    }
    let mut seed = [0u8; 32];
    for i in 0..32 {
        seed[i] = u8::from_str_radix(&hex_seed[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(SigningKey::from_bytes(&seed))
}

/// The wallet address implied by the configured signing key (its raw 32-byte
/// public key — same shape as a `WalletId`/`ValidatorId`, so it can be used
/// directly as both). `None` if no signing key is configured.
pub fn configured_signing_wallet() -> Option<WalletId> {
    configured_signing_key().map(|k| k.verifying_key().to_bytes())
}

/// Resolve the effective producer wallet, reconciling `SIGIL_PRODUCER_WALLET`
/// (the existing explicit-address override) with a configured signing key.
///
/// - Neither set: unchanged legacy behavior — caller falls through to the
///   `[0xC1;32]` dev default (this function only handles the signing-key
///   interaction; `coinbase::producer_wallet()` keeps its own fallback).
/// - Only `SIGIL_PRODUCER_WALLET` set: unchanged legacy behavior, `None` here.
/// - Only the signing key set: the derived wallet becomes the producer
///   wallet, so PoW-binding + reward + signature verification all agree.
/// - Both set and they MATCH: same as "only signing key set."
/// - Both set and they DISAGREE: `Err` — this is very likely an operator
///   mistake (rewards would silently go to an address that can never sign
///   for itself, or a signed identity would never receive its own reward).
///   Fail loud at startup rather than silently pick one.
pub fn reconcile_producer_wallet(
    explicit_wallet_hex: Option<&str>,
) -> Result<Option<WalletId>, String> {
    let Some(derived) = configured_signing_wallet() else {
        return Ok(None);
    };
    if let Some(hex_addr) = explicit_wallet_hex {
        let explicit = parse_hex64(hex_addr)
            .ok_or_else(|| format!("SIGIL_PRODUCER_WALLET is not valid 64-hex: {hex_addr:?}"))?;
        if explicit != derived {
            return Err(format!(
                "SIGIL_PRODUCER_WALLET ({}) does not match the wallet derived from \
                 {SEED_ENV} ({}) — configure them to agree, or unset one.",
                hex::encode(explicit),
                hex::encode(derived),
            ));
        }
    }
    Ok(Some(derived))
}

fn parse_hex64(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 || !s.is_ascii() {
        return None; // is_ascii: a 64-BYTE multibyte string would split a UTF-8 boundary below
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Sign `header` in place if `header.producer` matches the configured signing
/// key's wallet — no-op otherwise (legacy `SqiSign5`/zeroed-sig header passed
/// through unchanged). Must be called with `header.producer_sig` still at
/// whatever placeholder the caller built (it gets overwritten here) and
/// BEFORE the header is hashed/stored anywhere, since `sig_scheme` and
/// `producer_sig` are both part of the block's identity once sealed.
///
/// Real Ed25519 sign-then-verify round trip, not a stub: the exact same
/// `signing_bytes()` canonicalization `verify_producer_sig()` checks against.
pub fn maybe_sign(header: &mut SigilBlockHeaderV0) {
    let Some(key) = configured_signing_key() else { return };
    if key.verifying_key().to_bytes() != header.producer {
        // Configured key doesn't match this header's producer (e.g. an
        // externally-solved block credited a different wallet) — nothing to
        // sign with here. Leave the header exactly as the caller built it.
        return;
    }
    header.sig_scheme = SigScheme::Ed25519Hot;
    header.producer_sig = SignatureBytes(Vec::new()); // zeroed for signing_bytes()
    let sig = key.sign(&header.signing_bytes());
    header.producer_sig = SignatureBytes(sig.to_bytes().to_vec());
}

// ─────────────────────────────────────────────────────────────────────────
// Post-quantum: SQIsign5 + Ed25519, REQUIRE-BOTH (SigScheme::HybridSqiEd25519)
// ─────────────────────────────────────────────────────────────────────────
//
// Ed25519 alone is NOT quantum-resistant — `maybe_sign` above is the
// classical-only leg. This section adds SQIsign5 (isogeny-based, NIST PQC
// Level 5) as a REQUIRED second leg, reusing `flux_sqisign::hybrid` — the
// same require-all acceptance model, domain-separated binding, already used
// for release/artifact provenance signing in this codebase — applied here
// to a block header's `signing_bytes()` instead of a release artifact. A
// break in EITHER family alone does not forge a block.
//
// `header.producer` (32 bytes) can't hold either pubkey directly (SQIsign5's
// alone is 129 bytes) — per `ValidatorId`'s own doc ("content-addressed"),
// it's set to `BLAKE3(sqisign_pk || ed25519_pk)` instead. The full pubkeys
// travel INSIDE the signature bundle (`hybrid::serialize_hybrid` already
// includes each leg's pubkey), so a verifier can extract them from the
// block alone. The actual trust anchor is a single pinned 32-byte value
// (`SIGIL_TRUSTED_PRODUCER_ID_HEX`): every verifying node (including the
// signer itself, which also applies its own blocks) must agree in advance
// on the EXPECTED `producer` value for the real producer — otherwise anyone
// could mint a fresh keypair, embed it, and pass verification against
// itself. Same "pinned trusted pubkey" pattern already used elsewhere in
// this codebase (e.g. the snapshot-anchor `SIGIL_ANCHOR_PK_HEX`).

use flux_sqisign::hybrid::{self, SchemeId};

const SQISIGN_SK_ENV: &str = "SIGIL_PRODUCER_SQISIGN_SK_HEX";
const SQISIGN_PK_ENV: &str = "SIGIL_PRODUCER_SQISIGN_PK_HEX";
const TRUSTED_PRODUCER_ID_ENV: &str = "SIGIL_TRUSTED_PRODUCER_ID_HEX";
/// `SIGIL_HYBRID_ENFORCE`: `0`/unset = OBSERVE-ONLY (every hybrid block is verified on
/// apply and the verdict is logged, nothing is ever rejected); `1` = a failed
/// verification REJECTS the block. Same observe-first posture as
/// `SIGIL_TOPOLOGY_ENFORCE`. Deploy order: followers first, flip to `1` only after a
/// clean checkpoint has been observed on every node (2026-09-15).
const HYBRID_ENFORCE_ENV: &str = "SIGIL_HYBRID_ENFORCE";

/// This node's own SQIsign5 keypair, if configured (only set on an actual
/// signing/producer node — a pure verifier never needs it). `None` on any
/// malformed hex, failing safe to "can't sign" rather than a panic.
fn configured_sqisign_keypair() -> Option<(Vec<u8>, Vec<u8>)> {
    let sk = hex_decode_var(SQISIGN_SK_ENV)?;
    let pk = hex_decode_var(SQISIGN_PK_ENV)?;
    if pk.len() != flux_sqisign::public_key_size() {
        return None;
    }
    Some((sk, pk))
}

fn hex_decode_var(var: &str) -> Option<Vec<u8>> {
    let s = std::env::var(var).ok()?;
    let s = s.trim();
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None; // is_ascii: an even-BYTE multibyte string could straddle a slice below
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// The pinned, independently-agreed "this is the real producer" identities —
/// the EXPECTED values of `header.producer` for a trusted hybrid-signed
/// block. Every node (signer and verifiers alike) must set this to the SAME
/// list out-of-band for hybrid verification to mean anything; unset or
/// unparseable means no hybrid block can ever be trusted (fails closed, not
/// open).
///
/// 2026-09-15 (producer SQIsign key rotation): a LIST, so a verifier can
/// accept the checkpoints minted under a retired key AND the current one —
/// with a single pinned id a fresh sync would reject every pre-rotation
/// checkpoint. Format: comma-separated 64-hex ids, each optionally suffixed
/// `@<from_height>` (the id is trusted only at heights >= from_height;
/// default 0). A bare single hex — the pre-rotation format — still parses.
/// Any malformed entry poisons the whole list (→ empty → fail closed), so a
/// typo cannot silently narrow trust to a subset.
fn trusted_producer_ids() -> Vec<([u8; 32], u64)> {
    let Ok(raw) = std::env::var(TRUSTED_PRODUCER_ID_ENV) else { return Vec::new() };
    parse_trusted_producer_ids(&raw)
}

/// Pure parser for [`trusted_producer_ids`] (unit-tested without env).
pub fn parse_trusted_producer_ids(raw: &str) -> Vec<([u8; 32], u64)> {
    let mut out = Vec::new();
    for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let (id_hex, from) = match entry.split_once('@') {
            Some((h, f)) => match f.trim().parse::<u64>() {
                Ok(n) => (h.trim(), n),
                Err(_) => return Vec::new(),
            },
            None => (entry, 0),
        };
        match parse_hex64(id_hex) {
            Some(id) => out.push((id, from)),
            None => return Vec::new(),
        }
    }
    out
}

/// Is `producer` a trusted hybrid identity at `height`?
fn is_trusted_producer(producer: &[u8; 32], height: u64) -> bool {
    trusted_producer_ids().iter().any(|(id, from)| id == producer && height >= *from)
}

/// Observe-only (default) vs enforce — see [`HYBRID_ENFORCE_ENV`].
pub fn hybrid_enforce() -> bool {
    matches!(std::env::var(HYBRID_ENFORCE_ENV).ok().as_deref().map(str::trim), Some("1") | Some("true"))
}

/// The apply-side gate for `ChainTip::apply` (2026-09-15 — until today
/// `verify_self_mined_hybrid` had NO production caller, so the post-quantum
/// leg was a promise, not a check). Non-hybrid blocks pass untouched. Hybrid
/// blocks are ALWAYS verified; in observe-only mode a failure is logged and
/// the block is still applied, in enforce mode it is rejected.
pub fn check_hybrid_on_apply(header: &SigilBlockHeaderV0) -> Result<(), String> {
    // 2026-12-04: a height the post-quantum checkpoint RULE covers is judged by the rule alone (it never
    // falls back to observe-only). Dormant until `sigil_header::HYBRID_CHECKPOINT_REQUIRED_HEIGHT`, so
    // below activation this function is exactly what it was.
    if sigil_header::hybrid_checkpoint_required(header.height) {
        return check_hybrid_checkpoint_rule(header);
    }
    if header.sig_scheme != SigScheme::HybridSqiEd25519 {
        return Ok(());
    }
    match verify_hybrid_cached(header) {
        Ok(()) => Ok(()),
        Err(e) if hybrid_enforce() => Err(e),
        Err(e) => {
            eprintln!(
                "⚠ hybrid checkpoint at height {} FAILED verification — observe-only ({HYBRID_ENFORCE_ENV}=0), block applied anyway: {e}",
                header.height
            );
            Ok(())
        }
    }
}

/// The post-quantum checkpoint RULE (2026-12-04, Viktor: "enforce the SQIsign signature"). From
/// `sigil_header::HYBRID_CHECKPOINT_REQUIRED_HEIGHT` on, a block at a checkpoint height (a non-zero multiple of the
/// COMPILED network interval, not this node's `SIGIL_HYBRID_CHECKPOINT_INTERVAL`) must:
///   1. carry no mining solve — a solved block names the MINER as `header.producer` (the work is bound to it), and
///      the block-maker cannot sign for the miner; the producer defers solves past checkpoint heights
///      (`solve_credit::take_creditable_solve_from`), so an honest block-maker never makes one;
///   2. be signed `HybridSqiEd25519` — an Ed25519-only block at a checkpoint height is REFUSED (before this rule
///      `check_hybrid_on_apply` waved every non-hybrid block through, so `SIGIL_HYBRID_ENFORCE=1` alone could be
///      bypassed by simply not signing with SQIsign);
///   3. verify against the trusted block-maker list (`SIGIL_TRUSTED_PRODUCER_ID_HEX`, `@from` heights honoured, so a
///      retired key keeps verifying its own epoch) — whatever `SIGIL_HYBRID_ENFORCE` says.
/// Any other height: `Ok` without looking (not the rule's business). Called from `chain::check_block`, the one
/// chokepoint every block passes (gossip, backfill, replay, self-mined), and from the minter before a checkpoint
/// block leaves the node.
pub fn check_hybrid_checkpoint_rule(header: &SigilBlockHeaderV0) -> Result<(), String> {
    let h = header.height;
    if !sigil_header::hybrid_checkpoint_required(h) {
        return Ok(());
    }
    let every = sigil_header::hybrid_checkpoint_interval_network();
    if header_carries_mining_solve(header) {
        return Err(format!(
            "height {h} is a post-quantum checkpoint (every {every} blocks): the block-maker signs it, so it may not \
             carry a mining solve (difficulty {}, producer {}…)",
            header.difficulty,
            hex::encode(&header.producer[..4])
        ));
    }
    if header.sig_scheme != SigScheme::HybridSqiEd25519 {
        return Err(format!(
            "height {h} is a post-quantum checkpoint (every {every} blocks): the block must be signed SQIsign-L5 + \
             Ed25519 by a trusted block-maker, it is signed {:?}",
            header.sig_scheme
        ));
    }
    verify_hybrid_cached(header)
        .map_err(|e| format!("height {h} is a post-quantum checkpoint (every {every} blocks): {e}"))
}

/// Does this header carry (or credit) a mining solve? An exact solve fills the nonce carrier and the VDF proof; a
/// near-miss credit zeroes those but keeps the solve's difficulty `bits`; a self-made block has all of them zero.
pub fn header_carries_mining_solve(header: &SigilBlockHeaderV0) -> bool {
    header.difficulty != 0
        || header.nonce_sqisign.as_bytes().iter().any(|b| *b != 0)
        || !header.vdf_proof.y.is_empty()
        || !header.vdf_proof.pi.is_empty()
        || header.vdf_proof.t != 0
}

/// Verify a `HybridSqiEd25519` header ([`verify_self_mined_hybrid`]) once and remember the success.
///
/// 2026-10-17: a producer rebuilds its frontier from the settled tip on every tick, so
/// during a long stall the SAME checkpoint headers were re-verified many times a second
/// (r1: 14 SQIsign checks per tick, production 8 → 0.3 blk/s, peers' requests timing
/// out). A header that verified once verifies again: remember it. The key is the block
/// hash, which covers `producer_sig` (a copy with a different signature is checked anew),
/// plus the trusted-producer list the verdict depends on (a changed list re-checks).
/// Failures are never remembered.
fn verify_hybrid_cached(header: &SigilBlockHeaderV0) -> Result<(), String> {
    let key: [u8; 32] = {
        let mut k = blake3::Hasher::new();
        k.update(&header.hash());
        k.update(std::env::var(TRUSTED_PRODUCER_ID_ENV).unwrap_or_default().as_bytes());
        *k.finalize().as_bytes()
    };
    if hybrid_verified_cache().lock().map(|c| c.contains(&key)).unwrap_or(false) {
        return Ok(());
    }
    verify_self_mined_hybrid(header)?;
    if let Ok(mut c) = hybrid_verified_cache().lock() {
        if c.len() >= HYBRID_VERIFIED_CACHE_MAX {
            c.clear();
        }
        c.insert(key);
    }
    eprintln!(
        "🔏 hybrid checkpoint verified at height {} (producer {}…)",
        header.height,
        header.producer.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()
    );
    Ok(())
}

/// Headers whose hybrid signature already verified (by block hash). One checkpoint per
/// 1,024 blocks, so 4,096 entries cover ~4 M blocks of unsettled history; cleared when full.
const HYBRID_VERIFIED_CACHE_MAX: usize = 4096;

fn hybrid_verified_cache() -> &'static std::sync::Mutex<std::collections::HashSet<[u8; 32]>> {
    static C: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<[u8; 32]>>> =
        std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Content-address of a (SQIsign pk, Ed25519 pk) pair — what `header.
/// producer` holds for a `HybridSqiEd25519` block.
fn hybrid_producer_id(sqisign_pk: &[u8], ed25519_pk: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(sqisign_pk);
    h.update(ed25519_pk);
    *h.finalize().as_bytes()
}

/// The wallet this node would sign hybrid blocks as, if both an Ed25519
/// signing key AND a SQIsign5 keypair are configured. `None` if either half
/// is missing — hybrid signing requires BOTH legs, no partial credit, same
/// as verification.
pub fn configured_hybrid_producer_wallet() -> Option<WalletId> {
    let ed = configured_signing_key()?;
    let (_, sqisign_pk) = configured_sqisign_keypair()?;
    Some(hybrid_producer_id(&sqisign_pk, &ed.verifying_key().to_bytes()))
}

/// How often (in blocks) a self-mined block gets the full post-quantum
/// hybrid signature, rather than the fast Ed25519-only one.
///
/// MEASURED, not guessed: real SQIsign5 `sign()` costs ~1.16s on this
/// hardware (release build) — roughly 40× Epsilon's current per-block tick
/// budget. Signing every block would throttle production to under 1 blk/s.
/// Operator-directed 2026-08-20: periodic checkpoints instead — matches this
/// codebase's own existing design split (`SigScheme::Ed25519Hot`'s doc:
/// "the CLASSICAL hot-path scheme... SqiSign5 stays the post-quantum
/// SETTLEMENT scheme"). 128 is a round number giving comfortable wall-clock
/// headroom above the ~1.16s sign cost even at a high production rate
/// (≥40 blk/s → ≥3.2s between checkpoints); at slower observed rates the
/// headroom is far larger. Not env-configurable (yet) — a deliberate,
/// reviewable constant, same posture as the activation height.
pub const HYBRID_CHECKPOINT_INTERVAL: u64 = 128;

/// 2026-09-12 (rocky-bps100-0912): the interval is now env-tunable —
/// `SIGIL_HYBRID_CHECKPOINT_INTERVAL` (blocks, default 128, min 1). WHY: the
/// hybrid sign runs INLINE on the produce loop (a block cannot be broadcast
/// before it is signed, and children hash over the parent's signature), and
/// costs 1–3 s measured on Epsilon. At the 128 default that is one 1–3 s stall
/// every 128 blocks: harmless at 5 blk/s (every ~25 s), fatal at 100 blk/s
/// (every 1.28 s — the loop would sign continuously). The follower does NOT
/// enforce checkpoint heights — only `mint.rs` consults this — so which heights
/// carry the post-quantum leg is producer POLICY, not consensus; raising the
/// interval changes no acceptance rule anywhere. Set it so that
/// interval / rate ≫ sign cost (e.g. 8192 at 100 blk/s → one stall per 82 s).
/// Read once per process (the produce loop calls this per block).
///
/// 2026-12-04: the CONSENSUS side is separate and compiled in — `sigil_header::HYBRID_CHECKPOINT_INTERVAL_NETWORK`
/// (32,768 on g3) behind `HYBRID_CHECKPOINT_REQUIRED_HEIGHT` (dormant). This setting stays policy and may only agree
/// with it; the minter signs [`must_sign_hybrid`] heights, and the node warns at start when the two disagree.
pub fn hybrid_checkpoint_interval() -> u64 {
    static INTERVAL: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *INTERVAL.get_or_init(|| {
        std::env::var("SIGIL_HYBRID_CHECKPOINT_INTERVAL")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(HYBRID_CHECKPOINT_INTERVAL)
    })
}

/// True if `height` is a hybrid-checkpoint height (`height % INTERVAL == 0`
/// — includes height 0, which is fine, genesis isn't self-mined through this
/// path). Callers use this to decide whether to even ATTEMPT the ~1.16s
/// hybrid signing path for this block, before touching `header.producer`.
pub fn is_hybrid_checkpoint(height: u64) -> bool {
    height % hybrid_checkpoint_interval() == 0
}

/// 2026-12-04: must the block-maker sign the block at `height` with the hybrid scheme? Its own POLICY
/// ([`is_hybrid_checkpoint`], from `SIGIL_HYBRID_CHECKPOINT_INTERVAL`) OR a height the consensus rule requires
/// (`sigil_header::hybrid_checkpoint_required`, the COMPILED network interval). The rule is dormant, so today this is
/// exactly [`is_hybrid_checkpoint`]; once it activates, a node whose setting disagrees still signs every height the
/// network requires.
pub fn must_sign_hybrid(height: u64) -> bool {
    is_hybrid_checkpoint(height) || sigil_header::hybrid_checkpoint_required(height)
}

/// What a node knows at startup about the post-quantum checkpoint rule — the inputs of [`hybrid_rule_report`].
pub struct HybridRuleView<'a> {
    /// The raw `SIGIL_HYBRID_CHECKPOINT_INTERVAL` setting, if set.
    pub env_interval: Option<&'a str>,
    /// The network's compiled interval (`sigil_header::HYBRID_CHECKPOINT_INTERVAL_NETWORK`; 0 = none).
    pub compiled_interval: u64,
    /// The compiled activation height (`u64::MAX` = dormant).
    pub activation: u64,
    /// This node makes blocks (`SIGIL_PRODUCER=1`).
    pub makes_blocks: bool,
    /// This node's own hybrid block-making identity, if both key halves are configured.
    pub own_hybrid_id: Option<[u8; 32]>,
    /// The parsed trusted block-maker list.
    pub trusted: &'a [([u8; 32], u64)],
}

/// Startup lines about the post-quantum checkpoint rule (pure; see [`hybrid_rule_startup_lines`]). Says loudly when
/// this node's `SIGIL_HYBRID_CHECKPOINT_INTERVAL` disagrees with the compiled network interval, and — once an
/// activation height is compiled in — when this node would refuse every checkpoint (no trusted list) or could not
/// make one (no hybrid keys, or an identity the list does not trust). Warnings only: nothing here stops the node.
pub fn hybrid_rule_report(v: &HybridRuleView) -> Vec<String> {
    let mut out = Vec::new();
    let ci = v.compiled_interval;
    let dormant = v.activation == u64::MAX;
    out.push(match (ci, dormant) {
        (0, _) => "🔏 post-quantum checkpoints: this network has no compiled checkpoint interval — the rule that \
                   requires them cannot activate here"
            .to_string(),
        (_, true) => format!(
            "🔏 post-quantum checkpoints: every {ci} blocks on this network; the rule that REQUIRES them is dormant \
             (no activation height compiled in), so until then {HYBRID_ENFORCE_ENV} decides what a failed check does"
        ),
        (_, false) => format!(
            "🔏 post-quantum checkpoint rule ACTIVE from height {}: every {ci}th block must be SQIsign-L5 + Ed25519 \
             signed by a trusted block-maker and carry no mining solve ({HYBRID_ENFORCE_ENV} cannot loosen it)",
            v.activation
        ),
    });
    let parsed = v.env_interval.map(|raw| raw.trim().parse::<u64>().ok().filter(|&n| n >= 1));
    match parsed {
        Some(None) => out.push(format!(
            "⚠ SIGIL_HYBRID_CHECKPOINT_INTERVAL={:?} is not a whole number ≥ 1 — ignored; this node would sign a \
             post-quantum checkpoint every {HYBRID_CHECKPOINT_INTERVAL} blocks",
            v.env_interval.unwrap_or_default()
        )),
        Some(Some(n)) if ci != 0 && n != ci => out.push(format!(
            "⚠ SIGIL_HYBRID_CHECKPOINT_INTERVAL={n} disagrees with this network's compiled checkpoint interval {ci}. \
             The setting only decides which blocks THIS node signs with SQIsign when it makes blocks; once the rule \
             activates, every node requires a checkpoint every {ci} blocks whatever it says — set it to {ci}"
        )),
        None if v.makes_blocks && ci != 0 && ci != HYBRID_CHECKPOINT_INTERVAL => out.push(format!(
            "⚠ SIGIL_HYBRID_CHECKPOINT_INTERVAL is unset: this block-maker signs a post-quantum checkpoint every \
             {HYBRID_CHECKPOINT_INTERVAL} blocks, the network's compiled interval is {ci} — set it to {ci}"
        )),
        _ => {}
    }
    if !dormant && ci != 0 {
        if v.trusted.is_empty() {
            out.push(format!(
                "🔴 {TRUSTED_PRODUCER_ID_ENV} is unset or malformed: from height {} this node will REFUSE every \
                 post-quantum checkpoint block and stop following the chain there",
                v.activation
            ));
        }
        if v.makes_blocks {
            match v.own_hybrid_id {
                None => out.push(format!(
                    "🔴 this node makes blocks but has no SQIsign + Ed25519 key pair: from height {} it cannot make \
                     the post-quantum checkpoint blocks (it stops at each one)",
                    v.activation
                )),
                Some(id) if !v.trusted.iter().any(|(t, _)| *t == id) => out.push(format!(
                    "🔴 this node's block-making identity {}… is not in {TRUSTED_PRODUCER_ID_ENV}: from height {} every \
                     node refuses its checkpoint blocks, so it will not make them",
                    hex::encode(&id[..4]),
                    v.activation
                )),
                _ => {}
            }
        }
    }
    out
}

/// [`hybrid_rule_report`] for this process: reads the environment and the compiled constants. Printed once at start.
pub fn hybrid_rule_startup_lines(makes_blocks: bool) -> Vec<String> {
    let env = std::env::var("SIGIL_HYBRID_CHECKPOINT_INTERVAL").ok();
    let trusted = trusted_producer_ids();
    hybrid_rule_report(&HybridRuleView {
        env_interval: env.as_deref(),
        compiled_interval: sigil_header::HYBRID_CHECKPOINT_INTERVAL_NETWORK,
        activation: sigil_header::HYBRID_CHECKPOINT_REQUIRED_HEIGHT,
        makes_blocks,
        own_hybrid_id: if makes_blocks { configured_hybrid_producer_wallet() } else { None },
        trusted: &trusted,
    })
}

/// Sign `header` with the REAL post-quantum-safe hybrid scheme in place, if
/// (and only if) both legs are configured AND `header.producer` already
/// matches the resulting wallet — same no-op-unless-matching contract as
/// `maybe_sign`. Callers should try this FIRST (see `mint_next_block`) and
/// fall back to `maybe_sign` (Ed25519-only) only if this doesn't apply.
pub fn maybe_sign_hybrid(header: &mut SigilBlockHeaderV0) {
    let Some(ed) = configured_signing_key() else { return };
    let Some((sqisign_sk, sqisign_pk)) = configured_sqisign_keypair() else { return };
    let ed_pk = ed.verifying_key().to_bytes();
    if hybrid_producer_id(&sqisign_pk, &ed_pk) != header.producer {
        return;
    }

    let mut keys = std::collections::HashMap::new();
    keys.insert(SchemeId::SQIsign, (sqisign_sk, sqisign_pk));
    keys.insert(SchemeId::Ed25519, (ed.to_bytes().to_vec(), ed_pk.to_vec()));

    header.sig_scheme = SigScheme::HybridSqiEd25519;
    header.producer_sig = SignatureBytes(Vec::new()); // zeroed for signing_bytes()
    let record = header.signing_bytes();
    let schemes = [SchemeId::SQIsign, SchemeId::Ed25519];
    match hybrid::hybrid_sign(&record, &keys, &schemes) {
        Ok(bundle) => {
            header.producer_sig = SignatureBytes(hybrid::serialize_hybrid(&bundle));
        }
        Err(e) => {
            // Signing genuinely failed (shouldn't happen with well-formed
            // keys) — fail SAFE by resetting to the legacy unsigned shape
            // rather than shipping a half-built header.
            eprintln!("⚠ hybrid producer-signing failed, falling back to unsigned: {e}");
            header.sig_scheme = SigScheme::SqiSign5;
            header.producer_sig = SignatureBytes(vec![0u8; sigil_header::SQISIGN_L5_LEN]);
        }
    }
}

/// Real verification for a `HybridSqiEd25519` block — the check `sigil-
/// header::verify_producer_sig` deliberately can't do itself (would need to
/// link `flux-sqisign`/`sqisign_rs`, breaking that crate's dependency-light
/// design for light clients). Called from `ChainTip::apply` alongside (not
/// instead of) `header.verify_at_height`.
///
/// Fails closed on anything unconfigured or mismatched:
///   - `SIGIL_TRUSTED_PRODUCER_ID_HEX` unset → no hybrid block ever trusted.
///   - `header.producer` != the pinned trusted id → reject (wrong signer).
///   - the embedded pubkeys don't hash to `header.producer` → reject
///     (bundle doesn't match the identity it claims — belt and suspenders
///     against a crafted bundle with different keys than the id implies).
///   - `hybrid_verify` doesn't return `all_valid` (either leg fails, or the
///     bundle's scheme-set isn't exactly {SQIsign, Ed25519}) → reject.
pub fn verify_self_mined_hybrid(header: &SigilBlockHeaderV0) -> Result<(), String> {
    if trusted_producer_ids().is_empty() {
        return Err(format!(
            "{TRUSTED_PRODUCER_ID_ENV} not configured (or malformed) — no hybrid block can be trusted"
        ));
    }
    if !is_trusted_producer(&header.producer, header.height) {
        return Err(format!(
            "header.producer is not a pinned trusted producer id at height {}",
            header.height
        ));
    }
    let bundle = hybrid::deserialize_hybrid(&header.producer_sig.0)
        .map_err(|e| format!("malformed hybrid signature bundle: {e}"))?;

    let sqisign_pk = bundle
        .signatures
        .iter()
        .find(|s| s.scheme == SchemeId::SQIsign)
        .map(|s| s.public_key.clone())
        .ok_or("hybrid bundle missing SQIsign leg")?;
    let ed_pk_vec = bundle
        .signatures
        .iter()
        .find(|s| s.scheme == SchemeId::Ed25519)
        .map(|s| s.public_key.clone())
        .ok_or("hybrid bundle missing Ed25519 leg")?;
    let ed_pk: [u8; 32] = ed_pk_vec
        .as_slice()
        .try_into()
        .map_err(|_| "malformed Ed25519 pubkey in bundle")?;
    if hybrid_producer_id(&sqisign_pk, &ed_pk) != header.producer {
        return Err("bundle's embedded pubkeys do not hash to header.producer".into());
    }

    let result = hybrid::hybrid_verify(
        &header.signing_bytes(),
        &bundle,
        &[SchemeId::SQIsign, SchemeId::Ed25519],
    );
    if !result.all_valid {
        return Err(format!(
            "hybrid verification failed: {} (passed={:?} failed={:?})",
            result.reason, result.passed_schemes, result.failed_schemes
        ));
    }
    Ok(())
}

// ── this node's own block-making keys (2026-10-23) ─────────────────────────────────────────────────────────────

/// File names of a node's own block-making keys, in its data folder. The two secrets are owner-only.
pub const OWN_SIGNING_SEED_FILE: &str = "producer-signing.seed";
pub const OWN_SQISIGN_SK_FILE: &str = "producer-sqisign.sk";
pub const OWN_SQISIGN_PK_FILE: &str = "producer-sqisign.pk";
/// The node's public block-making identity (64 hex), for the screen.
pub const OWN_ID_FILE: &str = "producer-id";

/// What [`ensure_own_keys`] found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnKeys {
    /// `header.producer` of a block this node signs with them.
    pub id: [u8; 32],
    /// Made during this call (the node's first start).
    pub created: bool,
    /// The signing settings now point at them (`SIGIL_PRODUCER=1` and no operator keys).
    pub in_use: bool,
}

/// 2026-10-23 (Viktor: "nodes should automatically produce the key when startup"; "i want sigil to be
/// permissionless"): every node owns a block-making identity — an Ed25519 key for ordinary blocks and an SQIsign key
/// for the post-quantum checkpoints — made the first time it starts, in its own data folder, the secrets readable only
/// by its owner, never copied anywhere. An IDENTITY, not a permission: it only says who signed a block. The signing
/// settings are pointed at it only when this node is told to make blocks (`SIGIL_PRODUCER=1`); an operator's own keys
/// (`SIGIL_PRODUCER_SIGNING_SEED_HEX|_FILE`, `SIGIL_PRODUCER_SQISIGN_SK_HEX`) always win, and then nothing is made
/// (`Ok(None)`). Call before any thread reads the environment.
pub fn ensure_own_keys(dir: &std::path::Path) -> std::io::Result<Option<OwnKeys>> {
    if [SEED_ENV, SEED_ENV_FILE, SQISIGN_SK_ENV].iter().any(|k| std::env::var_os(k).is_some()) {
        return Ok(None);
    }
    std::fs::create_dir_all(dir)?;
    let (edp, skp, pkp) = (dir.join(OWN_SIGNING_SEED_FILE), dir.join(OWN_SQISIGN_SK_FILE), dir.join(OWN_SQISIGN_PK_FILE));
    let mut created = false;
    if !(edp.exists() && skp.exists() && pkp.exists()) {
        use rand::RngCore;
        let mut seed = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut seed);
        let (sk, pk) = flux_sqisign::keygen();
        write_key_file(&edp, &hex::encode(seed), true)?;
        write_key_file(&skp, &hex::encode(&sk), true)?;
        write_key_file(&pkp, &hex::encode(&pk), false)?;
        created = true;
    }
    let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{what} in {} is not a key", dir.display()));
    let seed: [u8; 32] = hex::decode(std::fs::read_to_string(&edp)?.trim())
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .ok_or_else(|| bad(OWN_SIGNING_SEED_FILE))?;
    let sk_hex = std::fs::read_to_string(&skp)?.trim().to_string();
    let pk_hex = std::fs::read_to_string(&pkp)?.trim().to_string();
    let pk = hex::decode(&pk_hex)
        .ok()
        .filter(|p| p.len() == flux_sqisign::public_key_size())
        .ok_or_else(|| bad(OWN_SQISIGN_PK_FILE))?;
    let id = hybrid_producer_id(&pk, &SigningKey::from_bytes(&seed).verifying_key().to_bytes());
    write_key_file(&dir.join(OWN_ID_FILE), &hex::encode(id), false)?;
    let in_use = matches!(std::env::var("SIGIL_PRODUCER").ok().as_deref().map(str::trim), Some("1") | Some("true"));
    if in_use {
        std::env::set_var(SEED_ENV_FILE, &edp);
        std::env::set_var(SQISIGN_SK_ENV, sk_hex);
        std::env::set_var(SQISIGN_PK_ENV, pk_hex);
    }
    Ok(Some(OwnKeys { id, created, in_use }))
}

/// Write `text` to `path` through a temporary file beside it; `secret` = owner-only from the first byte.
fn write_key_file(path: &std::path::Path, text: &str, secret: bool) -> std::io::Result<()> {
    use std::io::Write;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!("{name}.tmp"));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(if secret { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = secret;
    let mut f = o.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod own_keys_tests {
    use super::*;

    /// Made once and kept, owner-only, unused while the node is not a block-maker, in use (with the identity a
    /// signed block names) when it is — and an operator's keys always win.
    #[test]
    fn a_node_makes_its_keys_once_and_uses_them_only_when_it_makes_blocks() {
        let _g = locked();
        let names = [SEED_ENV, SEED_ENV_FILE, SQISIGN_SK_ENV, SQISIGN_PK_ENV, "SIGIL_PRODUCER"];
        let saved: Vec<(&str, Option<String>)> = names.iter().map(|k| (*k, std::env::var(k).ok())).collect();
        for k in names {
            std::env::remove_var(k);
        }
        let dir = std::env::temp_dir().join(format!("sigil-own-keys-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let first = ensure_own_keys(&dir).unwrap().expect("made on first start");
        assert!(first.created && !first.in_use);
        assert!(std::env::var_os(SQISIGN_SK_ENV).is_none(), "not a block-maker: the keys stay in their files");
        let again = ensure_own_keys(&dir).unwrap().unwrap();
        assert_eq!((again.id, again.created), (first.id, false), "made once, kept after");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [OWN_SIGNING_SEED_FILE, OWN_SQISIGN_SK_FILE] {
                assert_eq!(std::fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f}");
            }
        }
        assert_eq!(std::fs::read_to_string(dir.join(OWN_ID_FILE)).unwrap(), hex::encode(first.id));

        std::env::set_var("SIGIL_PRODUCER", "1");
        let used = ensure_own_keys(&dir).unwrap().unwrap();
        assert!(used.in_use && !used.created);
        assert_eq!(configured_hybrid_producer_wallet(), Some(first.id), "a block it signs names this identity");
        assert_eq!(ensure_own_keys(&dir).unwrap(), None, "keys are configured now — the operator path, nothing made");

        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Rust runs tests in parallel within one process, and any test anywhere in
// this crate that touches `SIGIL_PRODUCER_SIGNING_SEED_HEX` mutates the SAME
// process-wide env var — without serializing, they race. `pub(crate)` (not
// just `mod tests`-private) so `main.rs`'s own integration tests, which mint
// a real block through this same env var, can share the SAME lock rather
// than risk a race against a second, independent lock. Test-only —
// production code (`configured_signing_key` etc.) never touches this.
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
pub(crate) fn locked() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigil_header::{
        ProofBundle, SqiSignature, StarkProof, WesolowskiProof, HEADER_VERSION, NETWORK_ID,
        SQISIGN_L5_LEN,
    };

    fn fake_header(producer: [u8; 32]) -> SigilBlockHeaderV0 {
        SigilBlockHeaderV0 {
            version: HEADER_VERSION,
            network_id: NETWORK_ID,
            height: 42,
            parent_hash: [9u8; 32],
            merge_parents: vec![],
            timestamp_ms: 0,
            nonce_sqisign: SqiSignature::from_array([0u8; SQISIGN_L5_LEN]),
            vdf_input: {
                let mut h = blake3::Hasher::new();
                h.update(&[9u8; 32]);
                h.update(&[0u8; SQISIGN_L5_LEN]);
                *h.finalize().as_bytes()
            },
            vdf_proof: WesolowskiProof { y: vec![], pi: vec![], t: 0 },
            difficulty: 0,
            wallet_state_root: [1u8; 32],
            dex_state_root: [0u8; 32],
            event_log_root: [0u8; 32],
            contract_state_root: [0u8; 32],
            state_transition_proof: StarkProof { bytes: vec![], public_inputs_hash: [0u8; 32] },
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
            topology_commitment: None,
            shielded_pool_root: None,
            extensions: Vec::new(),
        }
    }

    #[test]
    fn unconfigured_env_is_a_complete_no_op() {
        let _guard = locked();
        std::env::remove_var(SEED_ENV);
        assert!(configured_signing_key().is_none());
        assert!(configured_signing_wallet().is_none());
        assert_eq!(reconcile_producer_wallet(None), Ok(None));
        assert_eq!(reconcile_producer_wallet(Some("aa".repeat(32).as_str())), Ok(None));

        let mut header = fake_header([0xC1; 32]);
        let before = header.clone();
        maybe_sign(&mut header);
        assert_eq!(header, before, "no signing key configured => header untouched");
    }

    #[test]
    fn configured_key_signs_and_verifies_real_round_trip() {
        let _guard = locked();
        let seed = [7u8; 32];
        std::env::set_var(SEED_ENV, hex::encode(seed));
        let key = configured_signing_key().expect("seed parses");
        let wallet = key.verifying_key().to_bytes();
        assert_eq!(configured_signing_wallet(), Some(wallet));

        let mut header = fake_header(wallet);
        maybe_sign(&mut header);
        assert_eq!(header.sig_scheme, SigScheme::Ed25519Hot);
        assert_ne!(header.producer_sig.0, vec![0u8; 64], "must be a real signature, not zeroed");
        header.verify_producer_sig().expect("real signature must verify");

        std::env::remove_var(SEED_ENV);
    }

    #[test]
    fn tampering_after_signing_breaks_verification() {
        let _guard = locked();
        let seed = [11u8; 32];
        std::env::set_var(SEED_ENV, hex::encode(seed));
        let key = configured_signing_key().expect("seed parses");
        let wallet = key.verifying_key().to_bytes();

        let mut header = fake_header(wallet);
        maybe_sign(&mut header);
        header.verify_producer_sig().expect("unmodified signed header verifies");

        // Flip one byte of a state root AFTER signing — the signature must
        // no longer verify (this is the entire point: a forged/tampered
        // header must be loudly rejected, not silently accepted).
        header.wallet_state_root[0] ^= 0xFF;
        assert!(header.verify_producer_sig().is_err(), "tampered header must fail verification");

        std::env::remove_var(SEED_ENV);
    }

    #[test]
    fn mismatched_producer_is_left_unsigned() {
        let _guard = locked();
        let seed = [3u8; 32];
        std::env::set_var(SEED_ENV, hex::encode(seed));
        // Header's producer is some OTHER wallet (e.g. an externally-solved
        // block) — must not be signed with a key that doesn't match it.
        let mut header = fake_header([0xAA; 32]);
        let before = header.clone();
        maybe_sign(&mut header);
        assert_eq!(header, before, "producer mismatch => left exactly as built");

        std::env::remove_var(SEED_ENV);
    }

    #[test]
    fn reconcile_rejects_mismatched_explicit_wallet() {
        let _guard = locked();
        let seed = [5u8; 32];
        std::env::set_var(SEED_ENV, hex::encode(seed));
        let derived = configured_signing_wallet().unwrap();

        // Matching explicit wallet: fine.
        assert_eq!(
            reconcile_producer_wallet(Some(hex::encode(derived).as_str())),
            Ok(Some(derived))
        );
        // Mismatched explicit wallet: loud error, not a silent pick.
        assert!(reconcile_producer_wallet(Some(&"bb".repeat(32))).is_err());

        std::env::remove_var(SEED_ENV);
    }

    // ── Hybrid (SQIsign5 + Ed25519, post-quantum) ──
    //
    // Real `flux_sqisign::keygen()`/`sign()` cost real wall-clock time
    // (~0.5s / ~1.2s measured, release build) — these tests use REAL crypto,
    // not mocks, so they're deliberately few and each does real work once.

    fn set_hybrid_env(sqisign_sk: &[u8], sqisign_pk: &[u8], ed_seed: [u8; 32]) {
        std::env::set_var(SQISIGN_SK_ENV, hex::encode(sqisign_sk));
        std::env::set_var(SQISIGN_PK_ENV, hex::encode(sqisign_pk));
        std::env::set_var(SEED_ENV, hex::encode(ed_seed));
    }

    fn clear_hybrid_env() {
        std::env::remove_var(SQISIGN_SK_ENV);
        std::env::remove_var(SQISIGN_PK_ENV);
        std::env::remove_var(SEED_ENV);
        std::env::remove_var(TRUSTED_PRODUCER_ID_ENV);
    }

    #[test]
    fn hybrid_unconfigured_is_a_complete_no_op() {
        let _guard = locked();
        clear_hybrid_env();
        assert!(configured_hybrid_producer_wallet().is_none());
        let mut header = fake_header([0u8; 32]);
        let before = header.clone();
        maybe_sign_hybrid(&mut header);
        assert_eq!(header, before, "no hybrid keys configured => header untouched");
        assert!(
            verify_self_mined_hybrid(&header).is_err(),
            "no trusted id configured => fails closed, not open"
        );
    }

    #[test]
    fn hybrid_real_sign_and_verify_round_trip() {
        let _guard = locked();
        let (sqisign_sk, sqisign_pk) = flux_sqisign::keygen();
        let ed_seed = [77u8; 32];
        set_hybrid_env(&sqisign_sk, &sqisign_pk, ed_seed);

        let wallet = configured_hybrid_producer_wallet().expect("both legs configured");
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, hex::encode(wallet));

        let mut header = fake_header(wallet);
        maybe_sign_hybrid(&mut header);
        assert_eq!(header.sig_scheme, SigScheme::HybridSqiEd25519);
        assert_eq!(header.producer_sig.0.len(), SigScheme::HybridSqiEd25519.expected_sig_len());

        verify_self_mined_hybrid(&header).expect("real hybrid signature must verify");

        clear_hybrid_env();
    }

    #[test]
    fn hybrid_tampered_header_rejected() {
        let _guard = locked();
        let (sqisign_sk, sqisign_pk) = flux_sqisign::keygen();
        let ed_seed = [88u8; 32];
        set_hybrid_env(&sqisign_sk, &sqisign_pk, ed_seed);
        let wallet = configured_hybrid_producer_wallet().unwrap();
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, hex::encode(wallet));

        let mut header = fake_header(wallet);
        maybe_sign_hybrid(&mut header);
        verify_self_mined_hybrid(&header).expect("unmodified signed header verifies");

        header.wallet_state_root[0] ^= 0xFF; // tamper AFTER signing
        assert!(
            verify_self_mined_hybrid(&header).is_err(),
            "tampered header must fail hybrid verification"
        );

        clear_hybrid_env();
    }

    #[test]
    fn hybrid_untrusted_producer_id_rejected_even_with_valid_crypto() {
        let _guard = locked();
        let (sqisign_sk, sqisign_pk) = flux_sqisign::keygen();
        let ed_seed = [99u8; 32];
        set_hybrid_env(&sqisign_sk, &sqisign_pk, ed_seed);
        let wallet = configured_hybrid_producer_wallet().unwrap();
        // Deliberately do NOT set TRUSTED_PRODUCER_ID_ENV to match `wallet` —
        // pin it to something else, simulating a verifier that doesn't trust
        // THIS particular (validly-signing) identity.
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, hex::encode([0xEE; 32]));

        let mut header = fake_header(wallet);
        maybe_sign_hybrid(&mut header); // signs correctly — crypto is fine
        assert_eq!(header.sig_scheme, SigScheme::HybridSqiEd25519, "signing itself succeeds");
        assert!(
            verify_self_mined_hybrid(&header).is_err(),
            "valid crypto from an UNTRUSTED identity must still be rejected"
        );

        clear_hybrid_env();
    }

    #[test]
    fn hybrid_checkpoint_gating_is_periodic() {
        assert!(is_hybrid_checkpoint(0));
        assert!(is_hybrid_checkpoint(HYBRID_CHECKPOINT_INTERVAL));
        assert!(is_hybrid_checkpoint(HYBRID_CHECKPOINT_INTERVAL * 7));
        assert!(!is_hybrid_checkpoint(1));
        assert!(!is_hybrid_checkpoint(HYBRID_CHECKPOINT_INTERVAL - 1));
        assert!(!is_hybrid_checkpoint(HYBRID_CHECKPOINT_INTERVAL + 1));
    }

    #[test]
    fn trusted_id_list_parses_single_multi_and_from_height_and_fails_closed_on_garbage() {
        let a = [0xAA; 32];
        let b = [0xBB; 32];
        let ah = hex::encode(a);
        let bh = hex::encode(b);
        assert_eq!(parse_trusted_producer_ids(&ah), vec![(a, 0)], "pre-rotation single bare hex");
        assert_eq!(parse_trusted_producer_ids(&format!("{ah},{bh}")), vec![(a, 0), (b, 0)]);
        assert_eq!(parse_trusted_producer_ids(&format!(" {ah} , {bh}@18874368 ")), vec![(a, 0), (b, 18874368)]);
        assert!(parse_trusted_producer_ids("").is_empty());
        assert!(parse_trusted_producer_ids(&format!("{ah},zz")).is_empty(), "one bad entry poisons the list");
        assert!(parse_trusted_producer_ids(&format!("{ah}@soon")).is_empty(), "bad from-height poisons the list");
        assert!(parse_trusted_producer_ids(&ah[..60]).is_empty(), "short hex is not an id");
    }

    #[test]
    fn hybrid_rotated_key_verifies_under_a_list_and_from_height_gates_it() {
        let _guard = locked();
        // "old" producer keypair signs at height 42; "new" keypair signs at height 43.
        let (sk_old, pk_old) = flux_sqisign::keygen();
        let (sk_new, pk_new) = flux_sqisign::keygen();
        let ed_seed = [66u8; 32];

        set_hybrid_env(&sk_old, &pk_old, ed_seed);
        let id_old = configured_hybrid_producer_wallet().unwrap();
        let mut h_old = fake_header(id_old);
        h_old.height = 42;
        maybe_sign_hybrid(&mut h_old);
        assert_eq!(h_old.sig_scheme, SigScheme::HybridSqiEd25519);

        set_hybrid_env(&sk_new, &pk_new, ed_seed);
        let id_new = configured_hybrid_producer_wallet().unwrap();
        assert_ne!(id_old, id_new);
        let mut h_new = fake_header(id_new);
        h_new.height = 43;
        maybe_sign_hybrid(&mut h_new);

        // list with both: both epochs verify
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, format!("{},{}", hex::encode(id_old), hex::encode(id_new)));
        verify_self_mined_hybrid(&h_old).expect("retired id still trusted for its epoch");
        verify_self_mined_hybrid(&h_new).expect("current id trusted");
        // apply-side gate: hybrid blocks verified, non-hybrid untouched
        check_hybrid_on_apply(&h_old).expect("gate accepts a listed producer");
        let plain = fake_header([0x11; 32]);
        check_hybrid_on_apply(&plain).expect("non-hybrid block is not the gate's business");

        // only the NEW id pinned (the single-id mistake): the old checkpoint is rejected
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, hex::encode(id_new));
        assert!(verify_self_mined_hybrid(&h_old).is_err(), "single pinned id rejects the pre-rotation checkpoint");
        verify_self_mined_hybrid(&h_new).expect("new still fine");

        // from-height: new id trusted only from 43 → its block at 43 passes, a block at 42 would not
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, format!("{}@43", hex::encode(id_new)));
        verify_self_mined_hybrid(&h_new).expect("height 43 >= from 43");
        let mut h_new_early = h_new.clone();
        h_new_early.height = 42; // signature no longer matches either, but the id gate fires first
        assert!(verify_self_mined_hybrid(&h_new_early).is_err());

        // 2026-10-17 cache: h_old verified (and was remembered) under the two-id list above;
        // under the single-id list it is a different question and must be asked again.
        // A tampered copy of a remembered header is never served from the cache either.
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, format!("{},{}", hex::encode(id_old), hex::encode(id_new)));
        check_hybrid_on_apply(&h_new).expect("verified once");
        let mut forged = h_new.clone();
        forged.producer_sig.0[0] ^= 0xFF;
        std::env::set_var(HYBRID_ENFORCE_ENV, "1");
        check_hybrid_on_apply(&h_new).expect("remembered: still accepted");
        assert!(check_hybrid_on_apply(&forged).is_err(), "a different signature is checked, not remembered");
        std::env::remove_var(HYBRID_ENFORCE_ENV);
        std::env::set_var(TRUSTED_PRODUCER_ID_ENV, hex::encode(id_new));

        // observe-only vs enforce on a rejected block
        std::env::remove_var(HYBRID_ENFORCE_ENV);
        check_hybrid_on_apply(&h_old).expect("observe-only: rejected block is still applied");
        std::env::set_var(HYBRID_ENFORCE_ENV, "1");
        assert!(check_hybrid_on_apply(&h_old).is_err(), "enforce: rejected block is refused");
        std::env::remove_var(HYBRID_ENFORCE_ENV);
        clear_hybrid_env();
    }

    /// 2026-12-04: the rule tells a solved (or solve-crediting) header from a block-maker's own by its PoW fields.
    #[test]
    fn a_mining_solve_is_read_from_the_pow_fields() {
        let own = fake_header([0x11; 32]);
        assert!(!header_carries_mining_solve(&own), "a self-made block: all PoW fields zero");
        let mut near_miss = own.clone();
        near_miss.difficulty = 16; // a near-miss credit keeps only the solve's bits
        assert!(header_carries_mining_solve(&near_miss));
        let mut exact = own.clone();
        let mut carrier = [0u8; SQISIGN_L5_LEN];
        carrier[3] = 7;
        exact.nonce_sqisign = SqiSignature::from_array(carrier);
        assert!(header_carries_mining_solve(&exact), "a filled nonce carrier");
        let mut vdf = own.clone();
        vdf.vdf_proof.t = 8;
        assert!(header_carries_mining_solve(&vdf), "a VDF proof");
        let mut vdf_y = own;
        vdf_y.vdf_proof.y = vec![1];
        assert!(header_carries_mining_solve(&vdf_y));
    }

    /// The rule is dormant in this build: the check passes any header, and `check_hybrid_on_apply` keeps its old
    /// observe-only behaviour (the bypass the rule closes is still open below activation — by design, until scheduled).
    #[test]
    fn the_dormant_rule_changes_nothing() {
        let _guard = locked();
        clear_hybrid_env();
        std::env::remove_var(HYBRID_ENFORCE_ENV);
        let mut h = fake_header([0x22; 32]);
        for height in [0u64, 1, 128, 32_768, 65_536, 31_883_264] {
            h.height = height;
            assert!(check_hybrid_checkpoint_rule(&h).is_ok(), "dormant at {height}");
            assert!(check_hybrid_on_apply(&h).is_ok(), "non-hybrid block, today's gate: untouched at {height}");
            assert_eq!(must_sign_hybrid(height), is_hybrid_checkpoint(height), "the minter signs what it signed before");
        }
    }

    #[test]
    fn the_startup_report_says_when_settings_disagree_or_would_stop_the_node() {
        let id = [0xAB; 32];
        let other = [0xCD; 32];
        let trusted = vec![(id, 0u64)];
        let g3_today = HybridRuleView {
            env_interval: Some("32768"),
            compiled_interval: 32_768,
            activation: u64::MAX,
            makes_blocks: false,
            own_hybrid_id: None,
            trusted: &trusted,
        };
        let r = hybrid_rule_report(&g3_today);
        assert_eq!(r.len(), 1, "a g3 node as configured today: one status line, no warning: {r:?}");
        assert!(r[0].contains("dormant"));
        let r = hybrid_rule_report(&HybridRuleView { makes_blocks: true, own_hybrid_id: Some(id), ..g3_today });
        assert_eq!(r.len(), 1, "the block-maker as configured today: {r:?}");

        let r = hybrid_rule_report(&HybridRuleView { env_interval: Some("128"), ..g3_today });
        assert!(r.iter().any(|l| l.contains("disagrees") && l.contains("32768")), "{r:?}");
        let r = hybrid_rule_report(&HybridRuleView { env_interval: Some(" soon "), ..g3_today });
        assert!(r.iter().any(|l| l.contains("not a whole number")), "{r:?}");
        let r = hybrid_rule_report(&HybridRuleView { env_interval: None, makes_blocks: true, ..g3_today });
        assert!(r.iter().any(|l| l.contains("is unset")), "a block-maker without the setting: {r:?}");
        let r = hybrid_rule_report(&HybridRuleView { env_interval: None, ..g3_today });
        assert_eq!(r.len(), 1, "a follower without the setting: the setting is never read: {r:?}");

        let active = HybridRuleView { activation: 40_000_000, ..g3_today };
        let r = hybrid_rule_report(&active);
        assert!(r[0].contains("ACTIVE from height 40000000"), "{r:?}");
        assert_eq!(r.len(), 1);
        let r = hybrid_rule_report(&HybridRuleView { trusted: &[], ..active });
        assert!(r.iter().any(|l| l.contains("REFUSE every")), "{r:?}");
        let r = hybrid_rule_report(&HybridRuleView { makes_blocks: true, ..active });
        assert!(r.iter().any(|l| l.contains("no SQIsign")), "{r:?}");
        let r = hybrid_rule_report(&HybridRuleView { makes_blocks: true, own_hybrid_id: Some(other), ..active });
        assert!(r.iter().any(|l| l.contains("is not in")), "{r:?}");
        let r = hybrid_rule_report(&HybridRuleView { makes_blocks: true, own_hybrid_id: Some(id), ..active });
        assert_eq!(r.len(), 1, "a trusted block-maker with both keys: {r:?}");

        let other_net = HybridRuleView { compiled_interval: 0, env_interval: Some("128"), ..g3_today };
        let r = hybrid_rule_report(&other_net);
        assert_eq!(r.len(), 1, "no compiled cadence: nothing to disagree with: {r:?}");
        assert!(r[0].contains("no compiled checkpoint interval"));
    }
}
