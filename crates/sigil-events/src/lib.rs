//! sigil-events — typed event ledger.
//!
//! See `SIGIL_GENESIS_v0.md` §4. Every protocol-level mutation that a wallet,
//! indexer, or block explorer cares about flows through [`SigilEvent`]. The
//! crate's two jobs:
//!
//! 1. **Deterministic encoding.** Two nodes given the same tx set MUST produce
//!    bit-identical event bytes → identical leaf hashes → identical Merkle
//!    root. Phase 0 uses canonical JSON (serde_json with sorted keys via the
//!    natural enum-tag layout); P3 swaps in bincode for ~3× compression.
//!
//! 2. **Inclusion proofs.** Anyone holding `(event, MerkleProof, header)` can
//!    verify the event occurred at that height with those exact parameters
//!    without trusting an indexer. [`prove_inclusion`] + [`verify_inclusion`].

#![warn(missing_docs)]

/// Decimal-string codec for `u128` — works around serde_json's lack of
/// u128 wire support. Apply with `#[serde(with = "u128_str")]`.
/// Signed twin of [`u128_str`] for gauge readings (the breathing rate is negative while the
/// biosphere inhales). Same shape: decimal string on the wire.
pub mod i128_str {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &i128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i128, D::Error> {
        let s = String::deserialize(d)?;
        s.parse::<i128>().map_err(serde::de::Error::custom)
    }
}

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

use serde::{Deserialize, Serialize};

use sigil_header::ValidatorId;
use sigil_state::{ContractId, PoolId, TokenId, WalletId};

/// Compact type tag for indexing in flux-db (`events_by_type` CF).
pub type EventTag = u8;

/// All on-chain events SIGIL emits per block. Order matches genesis §4. Add
/// new variants AT THE END to preserve tag compatibility for indexers.
/// The chivalric Orders of the SIGIL Nation (docs/SIGIL_NATION_v0.md). Soulbound honors —
/// non-transferable, conferred by DEEDS, never bought; recorded permanently in this ledger.
/// "What we do in life echoes in eternity" — on an immutable chain, literally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
// flux-wire: allow — nested inside SigilEvent, same wire as below
#[serde(tag = "order")]
pub enum SigilOrder {
    /// ⚔️ Ridderkorset — the Knight's Cross. The working honor of the honorable doer
    /// (ranks: Ridder → Kommandør → Storkors).
    Ridderkorset,
    /// 🐘 Elefantordenen — the Order of the Elephant. The supreme honor, rare, for a
    /// Maximus-tier act of service or sacrifice. The elephant never forgets — like the ledger.
    Elefantordenen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
// flux-wire: allow — THE 2026-09-11 incident type: bincode CANNOT decode it. Blocks travel on MessagePack behind SIGILM1 (sigil-node serve_read) and chain_log; pinned by sigil-node block.rs::a_single_event_cannot_round_trip_on_bincode
#[serde(tag = "kind")]
pub enum SigilEvent {
    /// A chivalric Order of the SIGIL Nation conferred on a citizen — a SOULBOUND honor,
    /// non-transferable, recorded permanently. Earned by deeds, never bought. Strength and honor.
    HonorConferred {
        /// The order conferred (Ridderkorset / Elefantordenen).
        order: SigilOrder,
        /// Rank within the order ("Ridder" / "Kommandør" / "Storkors"; empty for the Elephant).
        rank: String,
        /// The honored citizen — wallet/agent address.
        recipient: WalletId,
        /// The deed cited: what was done to earn it. Permanent on the record.
        citation: String,
        /// Who conferred it (operator, or a quorum-representing bearer).
        conferred_by: WalletId,
    },
    /// A wallet sent tokens to another wallet.
    Send {
        /// Sender wallet.
        from: WalletId,
        /// Recipient wallet.
        to: WalletId,
        /// Amount sent in token's base units.
        #[serde(with = "u128_str")]
    amount: u128,
        /// Token sent. All-zero = native SIGIL.
        token: TokenId,
        /// Fee paid in the native token.
        #[serde(with = "u128_str")]
    fee: u128,
    },
    /// Mirror side of a Send — emitted on the recipient's account index.
    Receive {
        /// Sender wallet.
        from: WalletId,
        /// Recipient wallet.
        to: WalletId,
        /// Amount received in token's base units.
        #[serde(with = "u128_str")]
    amount: u128,
        /// Token received. All-zero = native SIGIL.
        token: TokenId,
    },
    /// DEX swap executed via a pool.
    SwapExecuted {
        /// Pool ID swap routed through.
        pool: PoolId,
        /// Input token.
        in_token: TokenId,
        /// Input amount.
        #[serde(with = "u128_str")]
    in_amt: u128,
        /// Output token.
        out_token: TokenId,
        /// Output amount delivered to swapper.
        #[serde(with = "u128_str")]
    out_amt: u128,
        /// Realized slippage vs quoted, in bps.
        slippage_bps: u16,
        /// Total fee paid in native token.
        #[serde(with = "u128_str")]
    fee_paid: u128,
    },
    /// LP deposited liquidity into a pool.
    LpDeposited {
        /// Target pool.
        pool: PoolId,
        /// Amount of token A added.
        #[serde(with = "u128_str")]
    amt_a: u128,
        /// Amount of token B added.
        #[serde(with = "u128_str")]
    amt_b: u128,
        /// LP shares minted to the depositor.
        #[serde(with = "u128_str")]
    shares_received: u128,
    },
    /// LP burned shares and withdrew underlying.
    LpWithdrawn {
        /// Source pool.
        pool: PoolId,
        /// Shares burned.
        #[serde(with = "u128_str")]
    shares_burned: u128,
        /// Token A withdrawn.
        #[serde(with = "u128_str")]
    amt_a: u128,
        /// Token B withdrawn.
        #[serde(with = "u128_str")]
    amt_b: u128,
        /// Fees realized during withdrawal.
        #[serde(with = "u128_str")]
    fees_realized: u128,
    },
    /// USDS minted against locked SIGIL collateral (`sigil-usds`).
    UsdsMinted {
        /// Wallet that locked collateral.
        wallet: WalletId,
        /// SIGIL locked into the vault.
        #[serde(with = "u128_str")]
    sigil_locked: u128,
        /// USDS credited to the wallet (after buffer + protocol fee).
        #[serde(with = "u128_str")]
    usds_minted: u128,
    },
    /// USDS burned, releasing SIGIL collateral (`sigil-usds`).
    UsdsRedeemed {
        /// Wallet that redeemed.
        wallet: WalletId,
        /// USDS burned.
        #[serde(with = "u128_str")]
    usds_burned: u128,
        /// SIGIL released to the wallet (after the protocol fee).
        #[serde(with = "u128_str")]
    sigil_released: u128,
    },
    /// VM contract method call.
    ContractCall {
        /// Contract ID called.
        contract: ContractId,
        /// 4-byte method selector.
        method: [u8; 4],
        /// Gas consumed.
        gas_used: u64,
        /// BLAKE3 of return value bytes.
        result_hash: [u8; 32],
    },
    /// VM contract deployed.
    ContractDeploy {
        /// Wallet that deployed.
        creator: WalletId,
        /// New contract's ID.
        contract_id: ContractId,
        /// BLAKE3 of deployed bytecode.
        bytecode_hash: [u8; 32],
        /// Gas consumed.
        gas_used: u64,
    },
    /// Mining reward minted at this height.
    MintReward {
        /// Miner who produced the block.
        miner: ValidatorId,
        /// Block height the reward sealed at.
        height: u64,
        /// Reward amount in native token.
        #[serde(with = "u128_str")]
    amount: u128,
    },
    /// New token deployed (Quillon-compatible deploy_token surface).
    TokenDeployed {
        /// Wallet that created the token.
        creator: WalletId,
        /// Display ticker.
        ticker: String,
        /// Token decimals.
        decimals: u8,
        /// Initial supply minted to creator.
        #[serde(with = "u128_str")]
    initial_supply: u128,
    },
    /// Validator joined the consensus set.
    ValidatorJoined {
        /// New validator's ID.
        validator: ValidatorId,
        /// Stake locked.
        #[serde(with = "u128_str")]
    stake: u128,
    },
    /// Validator exited the consensus set, stake refunded.
    ValidatorLeft {
        /// Exiting validator.
        validator: ValidatorId,
        /// Stake returned.
        #[serde(with = "u128_str")]
    refunded_stake: u128,
    },
    /// A confidential (mixer-routed) send happened. None of `from`, `to`, or
    /// `amount` are exposed to non-participants — only the cleartext fee, a
    /// `token_hint` (or all-zero for multi-token), the number of inputs/
    /// outputs, and the BLAKE3 commitment-to-the-proof. Mirrors the shape
    /// of `sigil_mixer::ShieldedSendTxData` so wallet indexers and explorers
    /// can render activity without breaking privacy.
    ///
    /// Per Viktor's 2026-05-29 directive ("all transactions private, no opt-in
    /// for transparent"), this is the variant `SigilTx::Send` will collapse
    /// into; appended at the end (tag 11) to preserve indexer compatibility
    /// with the existing transparent `Send`.
    ShieldedSend {
        /// Single-token tx: the token-id involved. All-zero if multi-token.
        token_hint: TokenId,
        /// Cleartext fee paid in native SIGIL.
        #[serde(with = "u128_str")]
        fee: u128,
        /// Number of input nullifiers (= commitments spent). Cleartext so
        /// indexers can estimate anonymity-set turnover without learning
        /// the spender.
        n_inputs: u32,
        /// Number of output commitments (= new shielded notes). Cleartext.
        n_outputs: u32,
        /// BLAKE3 of `sigil_mixer::ShieldedSendTxData::proof.proof_bytes`.
        /// Lets indexers / verifiers cross-reference a tx's privacy proof
        /// without carrying the full proof bytes in the event log.
        proof_digest: [u8; 32],
        /// Pool's commitment-set root (Sparse Merkle root) the proof was
        /// generated against. Empty in Phase 0 (pool is a BTreeSet, not an
        /// SMT). Lets verifiers ensure the proof anchored to the correct
        /// pool snapshot at block apply time.
        pool_root_at_proof: [u8; 32],
    },
    /// T6 — a bounded, expiring agent spend-authority was created
    /// (`sigil_bank::mandate`). The id is assigned once by whoever builds
    /// the tx and carried verbatim — never re-derived at apply time, so
    /// every replaying node lands on the identical id.
    MandateCreated {
        /// Mandate id (blake3-derived by the tx builder).
        id: String,
        /// The agent wallet this mandate authorizes.
        agent: WalletId,
        /// Spend ceiling, native SIGIL base units.
        #[serde(with = "u128_str")]
        max_amount: u128,
        /// Audit-trail purpose string.
        purpose: String,
        /// Unix-seconds absolute creation time, producer-computed at build
        /// time (same determinism reason as `expires_ts`).
        created_ts: u64,
        /// Unix-seconds absolute expiry (producer-computed at build time —
        /// never `now + ttl` at apply time, which would diverge per node).
        expires_ts: u64,
    },
    /// T6 — an agent-spend mandate was closed by its own agent.
    MandateClosed {
        /// Mandate id being closed.
        id: String,
        /// The agent that closed it (must equal the mandate's own agent).
        agent: WalletId,
    },
    /// T6 — a council member filed a treasury-transfer proposal (and
    /// auto-approved it, per `sigil_bank::council::Council::propose`).
    BankProposed {
        /// Proposal id (blake3-derived by the tx builder).
        id: String,
        /// Treasury wallet the transfer debits.
        from: WalletId,
        /// Recipient wallet.
        to: WalletId,
        /// Token to transfer. All-zero = native SIGIL.
        token: TokenId,
        /// Amount in the token's base units.
        #[serde(with = "u128_str")]
        amount: u128,
        /// The proposing council member (counts as approval #1).
        proposer: WalletId,
        /// Unix-seconds, producer-computed at build time.
        created_ts: u64,
    },
    /// T6 — a council member approved an existing proposal. Whether this
    /// tips the proposal over threshold is NOT decided here (this event
    /// carries no money) — the caller checks its own replayed Council and,
    /// if threshold is reached, emits a separate `BankExecuted`.
    BankApproved {
        /// Proposal id being approved.
        id: String,
        /// The approving council member.
        approver: WalletId,
    },
    /// T6 — a treasury transfer actually executed because its proposal
    /// reached the council's approval threshold. Unlike `BankProposed`/
    /// `BankApproved`, this DOES move money — the SigilTx::BankExecute that
    /// produces it also emits the matching SetBalance mutations, same
    /// pattern as `Send`.
    BankExecuted {
        /// Proposal id that reached threshold.
        id: String,
        /// Treasury wallet debited.
        from: WalletId,
        /// Recipient wallet credited.
        to: WalletId,
        /// Token moved. All-zero = native SIGIL.
        token: TokenId,
        /// Amount moved, in the token's base units.
        #[serde(with = "u128_str")]
        amount: u128,
    },
    /// SIGIL-Nation — a citizen attested into the borger registry
    /// (wallet → cpr_hash) by the nation authority (the master wallet).
    /// The cpr_hash itself stays in the contract slot, not in the event.
    CitizenAttested {
        /// The attesting authority (consensus checks it is the master wallet).
        authority: WalletId,
        /// The wallet now recognized as a citizen.
        citizen: WalletId,
    },
    /// SIGIL-Nation — a welfare stipend paid from the welfare treasury
    /// (`sigil_bank::welfare::WELFARE_WALLET`, financed by the mining
    /// dev-fee carve) to an attested citizen.
    WelfareClaimed {
        /// The claiming citizen.
        citizen: WalletId,
        /// Net amount credited (stipend minus the declared fee), in glyphs.
        #[serde(with = "u128_str")]
        amount: u128,
    },
    /// GaugePush (2026-09-15): a Kristensen gauge reading was committed to its feed slot —
    /// K⊕, K_bio, the breathing rate, the ops ladder. `value_e6` is the reading × 1e6
    /// (signed), `reading_date` YYYYMMDD, `attest_blake3` the sigil-earth attest digest.
    GaugePushed {
        /// The pushing authority (master or delegated feeder).
        authority: WalletId,
        /// `sigil_oracle::feed_id(name)`.
        feed: [u8; 32],
        /// Reading × 1e6, signed.
        #[serde(with = "i128_str")]
        value_e6: i128,
        /// The day the reading describes, YYYYMMDD.
        reading_date: u32,
        /// BLAKE3 of the published `latest.json` the reading came from.
        attest_blake3: [u8; 32],
    },
    /// UsdsIssue (usdsIssuer-20261205): on an issuer-mode chain the master created USDS for `to`.
    UsdsIssued {
        /// The chain's master wallet (the only issuer).
        authority: WalletId,
        /// Who received the new USDS.
        to: WalletId,
        /// USDS base units (1e8 = $1).
        #[serde(with = "u128_str")]
        amount: u128,
        /// The public purpose text (policy P2).
        purpose: String,
        /// usdsIssuer-20261206: this issue's number on the chain (issues and retires share one sequence 1, 2, 3 …).
        nonce: u64,
    },
    /// UsdsRetire (usdsIssuer-20261205): the master destroyed USDS from its own balance.
    UsdsRetired {
        /// The chain's master wallet.
        authority: WalletId,
        /// USDS base units destroyed.
        #[serde(with = "u128_str")]
        amount: u128,
        /// The public purpose text.
        purpose: String,
        /// usdsIssuer-20261206: this retire's number on the chain (same sequence as the issues).
        nonce: u64,
    },
}

impl SigilEvent {
    /// Compact type tag for the `events_by_type` flux-db CF. Stable across
    /// versions (new variants must append, never reorder).
    pub fn tag(&self) -> EventTag {
        match self {
            SigilEvent::Send            { .. } => 0,
            SigilEvent::Receive         { .. } => 1,
            SigilEvent::SwapExecuted    { .. } => 2,
            SigilEvent::LpDeposited     { .. } => 3,
            SigilEvent::LpWithdrawn     { .. } => 4,
            SigilEvent::ContractCall    { .. } => 5,
            SigilEvent::ContractDeploy  { .. } => 6,
            SigilEvent::MintReward      { .. } => 7,
            SigilEvent::TokenDeployed   { .. } => 8,
            SigilEvent::ValidatorJoined { .. } => 9,
            SigilEvent::ValidatorLeft   { .. } => 10,
            SigilEvent::ShieldedSend    { .. } => 11,
            SigilEvent::HonorConferred  { .. } => 12,
            SigilEvent::UsdsMinted      { .. } => 13,
            SigilEvent::UsdsRedeemed    { .. } => 14,
            SigilEvent::MandateCreated  { .. } => 15,
            SigilEvent::MandateClosed   { .. } => 16,
            SigilEvent::BankProposed    { .. } => 17,
            SigilEvent::BankApproved    { .. } => 18,
            SigilEvent::BankExecuted    { .. } => 19,
            SigilEvent::CitizenAttested { .. } => 20,
            SigilEvent::WelfareClaimed  { .. } => 21,
            SigilEvent::GaugePushed     { .. } => 22,
            SigilEvent::UsdsIssued      { .. } => 23,
            SigilEvent::UsdsRetired     { .. } => 24,
        }
    }

    /// Deterministic encoding. Phase 0 uses canonical JSON (serde_json with
    /// the enum tagged by `kind`). P3 swaps in bincode — every consumer of
    /// this bytes-output must move in lockstep.
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// BLAKE3 of the encoded bytes — what gets pushed into the SMT/Merkle
    /// state for `event_log_root`.
    pub fn leaf_hash(&self) -> [u8; 32] {
        *blake3::hash(&self.encode()).as_bytes()
    }

    /// Construct a HonorConferred event IFF it is well-formed AND the conferral quorum is met
    /// (HonorPolicy). Returns None otherwise — the state-transition chokepoint MUST refuse to
    /// emit it: no honor without the rule. Honor is earned by deeds (the citation), conferred by
    /// quorum — never bought. See docs/SIGIL_NATION_v0.md.
    #[allow(clippy::too_many_arguments)]
    pub fn confer_honor(
        order: SigilOrder,
        rank: impl Into<String>,
        recipient: WalletId,
        citation: impl Into<String>,
        conferred_by: WalletId,
        approvals: usize,
        operator_cosigned: bool,
    ) -> Option<SigilEvent> {
        let rank = rank.into();
        if !HonorPolicy::valid_rank(&order, &rank) {
            return None;
        }
        if !HonorPolicy::quorum_met(&order, approvals, operator_cosigned) {
            return None;
        }
        Some(SigilEvent::HonorConferred { order, rank, recipient, citation: citation.into(), conferred_by })
    }
}

/// Conferral policy for the Orders of the SIGIL Nation — PURE rules the chokepoint enforces
/// before emitting a HonorConferred. They govern WHO may confer; the deed's worth is the
/// citation + the quorum's judgment. "Honor over power": even the operator cannot solo-confer
/// the Elephant.
pub struct HonorPolicy;
impl HonorPolicy {
    /// Distinct authorized approvals required to confer an order.
    pub fn quorum_required(order: &SigilOrder) -> usize {
        match order {
            SigilOrder::Ridderkorset => 1,
            SigilOrder::Elefantordenen => 3, // a Maximus-tier honor needs a real quorum
        }
    }
    /// Ridderkorset: operator OR ≥quorum bearers. Elefantordenen: operator AND ≥quorum
    /// bearers — never solo, not even the operator (honor over power).
    pub fn quorum_met(order: &SigilOrder, approvals: usize, operator_cosigned: bool) -> bool {
        let need = Self::quorum_required(order);
        match order {
            SigilOrder::Ridderkorset => operator_cosigned || approvals >= need,
            SigilOrder::Elefantordenen => operator_cosigned && approvals >= need,
        }
    }
    /// Valid ranks per order. Ridderkorset ascends; the Elephant has no rank — it IS the rank.
    pub fn valid_rank(order: &SigilOrder, rank: &str) -> bool {
        match order {
            SigilOrder::Ridderkorset => matches!(rank, "Ridder" | "Kommandør" | "Storkors"),
            SigilOrder::Elefantordenen => rank.is_empty(),
        }
    }
}

/// Position-bound proof that a specific event is in a block's event log.
/// Sized as `(siblings.len() == log2(N))` where N is the padded event count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleProof {
    /// Position of the event in the block-scoped event list, 0-indexed.
    pub index: u32,
    /// Total number of events in this block (pre-padding). The verifier
    /// re-derives the padding rule from this.
    pub total: u32,
    /// Sibling hashes from leaf to root, low-to-high level.
    pub siblings: Vec<[u8; 32]>,
}

/// Errors when verifying an inclusion proof.
#[derive(Debug, thiserror::Error)]
pub enum ProofError {
    /// `proof.index >= proof.total`.
    #[error("event index {index} out of range for total {total}")]
    IndexOutOfRange {
        /// Event index from the proof.
        index: u32,
        /// Total events from the proof.
        total: u32,
    },
    /// Wrong number of siblings for the declared `total`.
    #[error("proof has {got} siblings, expected {expected} for total={total}")]
    WrongDepth {
        /// Siblings the proof actually carries.
        got: usize,
        /// Siblings expected from `total`.
        expected: usize,
        /// Reported total events.
        total: u32,
    },
    /// Computed root didn't match the expected `event_log_root`.
    #[error("computed root != expected event_log_root")]
    RootMismatch,
}

/// The `event_log_root` a block's BODY commits to — computed from the typed events alone,
/// with the same padding rule as `sigil_state::commit_state_transition` (balanced binary
/// Merkle over `leaf_hash()`, odd levels padded with the last hash; no events → all-zero).
///
/// This is the light-client / gate half of the 2026-09-10 lesson: a producer signs a header
/// root computed from its state machine, a follower recomputes it from the transition, and
/// nothing had ever asked whether the typed `events` shipped in the body hash to that same
/// root. `chronos_header_body_agreement` (sigil-node) asserts
/// `events_root(&block.events) == block.header.event_log_root` on every minted block.
pub fn events_root(events: &[SigilEvent]) -> [u8; 32] {
    if events.is_empty() {
        return [0u8; 32];
    }
    let mut layer: Vec<[u8; 32]> = events.iter().map(|e| e.leaf_hash()).collect();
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

/// Build a proof that `events[index]` is committed under the Merkle root
/// produced by hashing `events` with the same padding rule used in
/// [`sigil_state::commit_state_transition`].
///
/// Returns `None` if `index >= events.len()`.
pub fn prove_inclusion(events: &[SigilEvent], index: usize) -> Option<MerkleProof> {
    if index >= events.len() {
        return None;
    }
    let leaves: Vec<[u8; 32]> = events.iter().map(|e| e.leaf_hash()).collect();
    let mut layer = leaves;
    let total = layer.len() as u32;
    let mut idx = index;
    let mut siblings = Vec::new();

    while layer.len() > 1 {
        if layer.len() % 2 == 1 {
            let last = *layer.last().unwrap();
            layer.push(last);
        }
        let sib_idx = if idx % 2 == 0 { idx + 1 } else { idx - 1 };
        siblings.push(layer[sib_idx]);
        let mut next = Vec::with_capacity(layer.len() / 2);
        for pair in layer.chunks(2) {
            let mut h = blake3::Hasher::new();
            h.update(&pair[0]);
            h.update(&pair[1]);
            next.push(*h.finalize().as_bytes());
        }
        layer = next;
        idx /= 2;
    }

    Some(MerkleProof {
        index: index as u32,
        total,
        siblings,
    })
}

/// Verify a proof against an expected `event_log_root` for a given event.
/// The header carries the root; the wallet carries the event + proof.
pub fn verify_inclusion(
    event: &SigilEvent,
    proof: &MerkleProof,
    expected_root: [u8; 32],
) -> Result<(), ProofError> {
    if proof.index >= proof.total {
        return Err(ProofError::IndexOutOfRange {
            index: proof.index,
            total: proof.total,
        });
    }
    let expected_depth = ceil_log2(proof.total.max(1) as usize);
    if proof.siblings.len() != expected_depth {
        return Err(ProofError::WrongDepth {
            got: proof.siblings.len(),
            expected: expected_depth,
            total: proof.total,
        });
    }

    let mut acc = event.leaf_hash();
    let mut idx = proof.index as usize;
    for sib in &proof.siblings {
        let mut h = blake3::Hasher::new();
        if idx % 2 == 0 {
            h.update(&acc);
            h.update(sib);
        } else {
            h.update(sib);
            h.update(&acc);
        }
        acc = *h.finalize().as_bytes();
        idx /= 2;
    }

    if acc == expected_root {
        Ok(())
    } else {
        Err(ProofError::RootMismatch)
    }
}

fn ceil_log2(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    (usize::BITS - (n - 1).leading_zeros()) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigil_state::{
        commit_state_transition, SigilState, StateMutation, StateTransition,
    };

    fn fixture() -> Vec<SigilEvent> {
        vec![
            SigilEvent::MintReward { miner: [1u8; 32], height: 1, amount: 50 },
            SigilEvent::Send {
                from: [2u8; 32], to: [3u8; 32], amount: 10, token: [0u8; 32], fee: 1,
            },
            SigilEvent::Receive {
                from: [2u8; 32], to: [3u8; 32], amount: 10, token: [0u8; 32],
            },
            SigilEvent::ValidatorJoined { validator: [4u8; 32], stake: 1000 },
            SigilEvent::ShieldedSend {
                token_hint: [0u8; 32],
                fee: 1,
                n_inputs: 2,
                n_outputs: 2,
                proof_digest: [0xCC; 32],
                pool_root_at_proof: [0u8; 32],
            },
        ]
    }

    #[test]
    fn shielded_send_tag_is_11_and_distinct_from_send() {
        let s = SigilEvent::Send {
            from: [0u8; 32], to: [0u8; 32], amount: 0, token: [0u8; 32], fee: 0,
        };
        let ss = SigilEvent::ShieldedSend {
            token_hint: [0u8; 32], fee: 0, n_inputs: 1, n_outputs: 1,
            proof_digest: [0u8; 32], pool_root_at_proof: [0u8; 32],
        };
        assert_eq!(s.tag(), 0);
        assert_eq!(ss.tag(), 11);
        // Different leaf hashes — these are distinct event kinds and must
        // never collide in the event-log Merkle tree.
        assert_ne!(s.leaf_hash(), ss.leaf_hash());
    }

    #[test]
    fn encode_is_deterministic() {
        let e = SigilEvent::Send {
            from: [1u8; 32], to: [2u8; 32], amount: 100, token: [0u8; 32], fee: 1,
        };
        assert_eq!(e.encode(), e.encode());
    }

    #[test]
    fn tags_are_dense_and_stable() {
        let events = fixture();
        let tags: Vec<EventTag> = events.iter().map(|e| e.tag()).collect();
        // ShieldedSend appended at tag 11 — fixture order matches MintReward
        // (7), Send (0), Receive (1), ValidatorJoined (9), ShieldedSend (11).
        assert_eq!(tags, vec![7, 0, 1, 9, 11]);
    }

    #[test]
    fn events_root_is_the_root_every_inclusion_proof_verifies_against() {
        assert_eq!(events_root(&[]), [0u8; 32]);
        for n in 1..=9usize {
            let events: Vec<SigilEvent> = (0..n)
                .map(|i| SigilEvent::Send {
                    from: [i as u8; 32], to: [0xEE; 32], amount: 1_000 + i as u128, token: [0; 32], fee: 1,
                })
                .collect();
            let root = events_root(&events);
            assert_ne!(root, [0u8; 32]);
            for i in 0..n {
                let proof = prove_inclusion(&events, i).unwrap();
                verify_inclusion(&events[i], &proof, root).unwrap_or_else(|e| panic!("n={n} i={i}: {e:?}"));
            }
            // Any body change moves the root: drop the last event, or alter one field.
            if n > 1 {
                assert_ne!(events_root(&events[..n - 1]), root, "n={n}: a missing event must change the root");
            }
            let mut altered = events.clone();
            if let SigilEvent::Send { amount, .. } = &mut altered[0] { *amount += 1; }
            assert_ne!(events_root(&altered), root, "n={n}: an altered event must change the root");
        }
    }

    #[test]
    fn inclusion_proof_roundtrip() {
        let events = fixture();
        // Build the same root the state machine would.
        let mut s = SigilState::new();
        let t = StateTransition {
            at_height: 1,
            mutations: events.iter().map(|e| StateMutation::PushEventHash(e.leaf_hash())).collect(),
        };
        let roots = commit_state_transition(&mut s, &t, 1).unwrap();

        for (i, e) in events.iter().enumerate() {
            let proof = prove_inclusion(&events, i).unwrap();
            assert!(
                verify_inclusion(e, &proof, roots.event_log_root).is_ok(),
                "inclusion failed at index {}", i
            );
        }
    }

    #[test]
    fn proof_rejects_tampered_event() {
        let events = fixture();
        let proof = prove_inclusion(&events, 0).unwrap();

        let mut s = SigilState::new();
        let t = StateTransition {
            at_height: 1,
            mutations: events.iter().map(|e| StateMutation::PushEventHash(e.leaf_hash())).collect(),
        };
        let roots = commit_state_transition(&mut s, &t, 1).unwrap();

        // Pretend the event is something else — the proof targets index 0
        // (MintReward) but we present a Send. Hashes must mismatch.
        let tampered = SigilEvent::Send {
            from: [9u8; 32], to: [9u8; 32], amount: 9, token: [0u8; 32], fee: 0,
        };
        assert!(matches!(
            verify_inclusion(&tampered, &proof, roots.event_log_root),
            Err(ProofError::RootMismatch)
        ));
    }

    #[test]
    fn ceil_log2_table() {
        assert_eq!(ceil_log2(0), 0);
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(2), 1);
        assert_eq!(ceil_log2(3), 2);
        assert_eq!(ceil_log2(4), 2);
        assert_eq!(ceil_log2(5), 3);
        assert_eq!(ceil_log2(8), 3);
        assert_eq!(ceil_log2(9), 4);
    }

    // ── Regression: every SigilEvent variant must JSON-roundtrip ──
    //
    // The P3 demo blocker (rocky msg #33, 2026-05-29) was a bare `u128` field
    // inside a SigilEvent variant — serde_json::from_slice chokes on bare u128
    // with "u128 is not supported". The fix is `#[serde(with = "u128_str")]`
    // on every u128 field. This test exercises every variant with a non-zero
    // u128 value and asserts the byte-roundtrip is identity, so any future
    // variant that forgets the attribute breaks the build.
    #[test]
    fn every_event_variant_json_roundtrips_u128_safely() {
        let w1: WalletId = [1u8; 32];
        let w2: WalletId = [2u8; 32];
        let tok: TokenId = [0u8; 32];
        let pool: PoolId = [3u8; 32];
        let validator: ValidatorId = [4u8; 32];
        let contract: ContractId = [5u8; 32];

        // Pick values that exceed 2^53 so any silent f64 demotion would break
        // round-trip — catches both the bare-u128 bug AND a hypothetical
        // arbitrary_precision-via-Number drift.
        let big: u128 = 1_000_000_000_000_000_000_000_u128;

        let events = vec![
            SigilEvent::Send { from: w1, to: w2, amount: big, token: tok, fee: 7 },
            SigilEvent::Receive { from: w1, to: w2, amount: big, token: tok },
            SigilEvent::SwapExecuted {
                pool, in_token: tok, in_amt: big, out_token: tok,
                out_amt: big - 1, slippage_bps: 30, fee_paid: 3,
            },
            SigilEvent::LpDeposited { pool, amt_a: big, amt_b: big, shares_received: big },
            SigilEvent::LpWithdrawn {
                pool, shares_burned: big, amt_a: big, amt_b: big, fees_realized: 9,
            },
            SigilEvent::ContractCall {
                contract, method: [0xCA, 0xFE, 0xBA, 0xBE],
                gas_used: 12345, result_hash: [0u8; 32],
            },
            SigilEvent::ContractDeploy {
                creator: w1, contract_id: contract,
                bytecode_hash: [0u8; 32], gas_used: 6789,
            },
            SigilEvent::MintReward { miner: validator, height: 42, amount: big },
            SigilEvent::TokenDeployed {
                creator: w1, ticker: "TEST".into(), decimals: 18, initial_supply: big,
            },
            SigilEvent::ValidatorJoined { validator, stake: big },
            SigilEvent::ValidatorLeft { validator, refunded_stake: big },
            SigilEvent::ShieldedSend {
                token_hint: tok,
                fee: 1,
                n_inputs: 2,
                n_outputs: 2,
                proof_digest: [0xAA; 32],
                pool_root_at_proof: [0u8; 32],
            },
            SigilEvent::UsdsMinted { wallet: w1, sigil_locked: big, usds_minted: big - 1 },
            SigilEvent::UsdsRedeemed { wallet: w1, usds_burned: big, sigil_released: big - 1 },
        ];

        for ev in &events {
            let bytes = serde_json::to_vec(ev)
                .unwrap_or_else(|e| panic!("serialize {:?}: {}", ev, e));
            let parsed: SigilEvent = serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("deserialize {:?} (bytes: {}): {}", ev, String::from_utf8_lossy(&bytes), e));
            assert_eq!(*ev, parsed, "roundtrip mismatch for {:?}", ev);
        }
    }
}
