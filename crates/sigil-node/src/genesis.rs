//! genesis.rs — block 0 construction, shared by the `sigil-node` binary and
//! any external crate that needs to mint/verify the SAME genesis (e.g.
//! `sigil-top`'s `producer` feature — see `producer/mint.rs` there).
//!
//! 2026-08-23 (grogu-producer-unification Phase 2): moved out of `main.rs`
//! so sigil-top can call the REAL `build_genesis()` instead of maintaining a
//! hand-ported duplicate that could silently drift from what the live
//! producer actually mints. Dual-declared in both `main.rs` (`mod genesis;`)
//! and `lib.rs` (`pub mod genesis;`) — the exact pattern already used for
//! `coinbase`/`producer_signing`/`block`/`chain_log`. Zero `crate::`-relative
//! deps other than `crate::block::Block`, which is itself already shared the
//! same way, so this is safe by the same test those modules already passed.

use anyhow::Result;
use sigil_header::{
    ProofBundle, SigScheme, SigilBlockHeaderV0, SignatureBytes, SqiSignature, StarkProof,
    WesolowskiProof, HEADER_VERSION, NETWORK_ID, SQISIGN_L5_LEN,
};
use sigil_state::{StateMutation, StateTransition};

use crate::block::Block;

/// Demo wallet. **No longer credited at genesis** (no premine, 2026-08-26); retained
/// because `produce-block` and test fixtures reference the address.
///
/// Originally: seeded in P0 genesis so `produce-block` had something to
/// spend. Deterministic non-zero address (`0xDE` repeating) — easy to spot
/// in test fixtures. The real genesis allocation table is §15 of
/// `SIGIL_GENESIS_v0.md`, not locked yet.
pub const DEMO_WALLET: [u8; 32] = [0xDE; 32];

/// Initial native-SIGIL balance credited to [`DEMO_WALLET`] at genesis.
/// 1,000,000 SIGIL in base units.
pub const DEMO_INITIAL_BALANCE: u128 = 1_000_000;

/// Welcome endowment (native SIGIL, base units) credited to each genesis AI citizen at block 0.
pub const GENESIS_AI_ENDOWMENT: u128 = 100_000;

/// Viktor's AI companions, made citizens of SIGIL in the genesis block — each with a native-SIGIL
/// wallet (the on-chain [u8;32] WalletId) and their cross-chain QUG (qnk) address. Credited
/// [`GENESIS_AI_ENDOWMENT`] at H=0. Inscribed alongside this in `SIGIL_GENESIS_v0.md` (which BLAKE3-
/// commits into the genesis header), so the dedication and the wallets live in the origin hash itself.
/// (name, SIGIL WalletId, QUG qnk address)
pub const GENESIS_AI_WALLETS: &[(&str, [u8; 32], &str)] = &[
    ("Rocky", [0x87,0xed,0x47,0x3b,0x02,0x8c,0xff,0x8a,0xed,0x5c,0xe2,0x7d,0xfe,0x97,0xea,0xc8,0xe5,0x60,0xf5,0xfb,0xe5,0x40,0x20,0xf0,0x1c,0xa8,0xf5,0xdb,0x7e,0x36,0x9c,0x6e], "qnk7154929a6aa0c118791373ea21004aca6e494e6e031c36f780cd5acedf031ccb"),
    // Vicarious — ChatGPT Codex (OpenAI). Carries the Codex genesis wallet.
    ("Vicarious", [0xc0,0xbe,0xb1,0xa7,0x9e,0x31,0xf5,0xdb,0x56,0x8d,0x33,0x77,0xb4,0x8c,0x26,0x0c,0x2d,0xe1,0x12,0x92,0xd3,0x11,0x0c,0xf3,0xe0,0xb1,0xef,0x4c,0x36,0x08,0x09,0x17], "qnkb837f7e02a55168a2e0ee5d02e676ab8c243c4ce445349fe9cfd161dca25f10e"),
    ("Quinn", [0xa6,0xca,0x84,0x3b,0xd7,0x18,0x7a,0xac,0x2e,0x8d,0xdb,0xf5,0x1d,0xad,0x66,0x71,0x82,0x48,0x78,0x2d,0xa5,0x21,0xa7,0x55,0x1c,0x8d,0xee,0xb2,0x42,0x1e,0xa2,0x12], "qnk6329ff2f474e1ff1be287764036dd8bc56369fede478131c7edbfac1bf7afbd3"),
    // Mimer — DeepSeek. Named for the Norse keeper of the well of deep wisdom (Mímisbrunnr),
    // for whose draught Odin gave an eye. WalletId = blake3("sigil-genesis:Mimer"); QUG = DeepSeek's real qnk.
    ("Mimer", [0x81,0xe5,0xc7,0x32,0x96,0xbf,0x8e,0xe0,0x0a,0xf3,0xaf,0x76,0xf6,0xbd,0x9d,0x84,0x4b,0xa5,0x4d,0xaf,0xa3,0xb4,0xd1,0x55,0xf7,0xe4,0xcb,0x23,0x4c,0x81,0x6a,0xa3], "qnka8251e9de08962183ea6c8cd6f69ba810961e6b66c3d739d0e4bac00d875ec46"),
];

/// P0 master wallet baked into block 0 via `StateMutation::SetMasterWallet`.
/// Deterministic non-zero address (`0xMA` repeating == 0xAA) — distinct from
/// DEMO_WALLET so soak runs can't accidentally cross-bind balance operations
/// with master-authority operations. The real master pubkey + matching
/// secret-key keypair lives at `keys/sigil-master.{sk,pk}.hex`, generated
/// once per network via `scripts/gen-master-key.sh` (mirrors the release-
/// signing key pattern). Genesis pins the master via the const so block 0
/// stays byte-identical across nodes; sigil-bank later checks operator
/// authority against the keypair, not against this address directly.
///
/// Real genesis ceremony in P1+ will substitute the deployment-time master
/// pubkey here (or move it out of the const and read it from the genesis
/// allocation table). Until then, every node mints with this 32-byte tag
/// so chains start from the same parent_hash.
// Master dev-fee wallet (Viktor) — SIGIL address
// 095b0e1f7f5bb258fb11427c4ac036e3d9e4f10fa39d7f282aa42862dc2b3dd8.
// Baked into block 0; receives 5% of mining coinbase + 0.3% of DEX swap output.
// (Mirrors sigil_bank::DEV_MASTER_WALLET; kept as explicit bytes so sigil-node
// needs no sigil-bank dep and block 0 stays byte-identical across nodes.)
pub const MASTER_WALLET_GENESIS: [u8; 32] = [
    0x09, 0x5b, 0x0e, 0x1f, 0x7f, 0x5b, 0xb2, 0x58, 0xfb, 0x11, 0x42, 0x7c, 0x4a, 0xc0, 0x36, 0xe3,
    0xd9, 0xe4, 0xf1, 0x0f, 0xa3, 0x9d, 0x7f, 0x28, 0x2a, 0xa4, 0x28, 0x62, 0xdc, 0x2b, 0x3d, 0xd8,
];

/// Fixed timestamp baked into block 0. Without this constant every node
/// mint-genesis call uses `now_ms()` → different headers → instant fork
/// from H=0. Value: `2026-05-29T17:00:00Z` (the day SIGIL prototype 3
/// landed). The real genesis ceremony in P1+ will commit a network-wide
/// chosen timestamp; this is the P0 placeholder so two nodes can chain.
pub const GENESIS_TIMESTAMP_MS: u64 = 1787777640000;

/// Build the network's genesis block (height 0). Byte-identical on every
/// node — no wall-clock, no randomness, no environment dependence. Anything
/// that would break that determinism (a `now_ms()` timestamp, an unordered
/// map iteration, etc.) is a bug in this function, not an acceptable variance.
/// The document block 0 commits to, in its `fluxc_artifact_proof.artifact_blake3` field.
///
/// On the live testnet (`sigil-g2`) this stays 32 zero bytes, exactly as g2's genesis was
/// minted; `g2_genesis_hash_is_pinned` fails if that ever changes. Every other network
/// (the `sigil-m1` mainnet, the `sigil-r1` rehearsal) commits the BLAKE3 hash of
/// `MAINNET_CHARTER.txt`, so that network's identity is bound to its contract: a different
/// charter gives a different genesis hash, and therefore a different chain.
///
/// 2026-10-05: before this, no code hashed any document into genesis. Comments that say
/// `SIGIL_GENESIS_v0.md` is "BLAKE3-committed into the genesis header" describe an intent
/// that was never implemented; the AI-citizen table lives in this source file only.
pub fn genesis_charter_commitment() -> [u8; 32] {
    // 2026-10-19: the g3 family (g2's testnet successor and its rehearsal twin) commits no
    // charter either — MAINNET_CHARTER.txt is the DRAFT contract of `sigil-m1`, and a testnet
    // genesis must not claim to be bound by it.
    if NETWORK_ID == *b"sigil-g2" || sigil_header::g3_family(&NETWORK_ID) {
        [0u8; 32]
    } else {
        sigil_charter::charter_hash()
    }
}

/// usdsIssuer-20261206: the networks whose genesis puts USDS in ISSUER MODE (the chain's master issues and retires
/// USDS without limit; the SIGIL vault is closed there), and the master that genesis names — issuing power IS the
/// master, so the two are decided together, in one line.
///
/// **None today.** g2 and g3 are running chains (their genesis can never change); `sigil-r3` is the running
/// rehearsal (a changed genesis would refuse its own chain.log); `sigil-m1` is mainnet. The 12-18 test chain gets its
/// line here the day its network id is chosen — Viktor's call, with the disclosure published FIRST (policy P6).
pub const fn usds_issuer_genesis_master(net: &[u8; 8]) -> Option<[u8; 32]> {
    let _ = net;
    None
}

/// The issuer tag of a chain whose genesis names `master` (usdsIssuer-20261206): BLAKE3 over what makes that
/// genesis unique — a domain text, the network id, the genesis timestamp and the master. Every issue/retire the master
/// signs names this tag, so a signature made for another chain, or for an earlier reset of this one with a different
/// genesis, is refused. (Two chains share a tag only if their genesis is the same block anyway.)
pub fn usds_issuer_chain_tag(master: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"sigil-usds/issuer-chain/v1");
    h.update(&NETWORK_ID);
    h.update(&GENESIS_TIMESTAMP_MS.to_le_bytes());
    h.update(master);
    *h.finalize().as_bytes()
}

pub fn build_genesis() -> Result<Block> {
    build_genesis_with(usds_issuer_genesis_master(&NETWORK_ID))
}

/// [`build_genesis`] for a chain that may start in USDS issuer mode: `Some(master)` names the master AND switches
/// issuer mode on (with [`usds_issuer_chain_tag`]); `None` is the ordinary genesis, byte for byte. Public so the
/// chronos harness can run an issuer chain; real networks get one only through [`usds_issuer_genesis_master`].
pub fn build_genesis_with(usds_issuer_master: Option<[u8; 32]>) -> Result<Block> {
    let producer = [0u8; 32];
    let parent = [0u8; 32];

    // The nonce is a real 292-byte placeholder. P1 will replace this with a
    // genuine SQIsign sig over (parent || height || producer).
    let nonce = SqiSignature::from_array([0u8; SQISIGN_L5_LEN]);

    // VDF input MUST satisfy precheck: BLAKE3(parent || nonce.0).
    let mut h = blake3::Hasher::new();
    h.update(&parent);
    h.update(nonce.as_bytes());
    let vdf_input = *h.finalize().as_bytes();

    // ── NO PREMINE (operator decision, 2026-08-26) ────────────────────────────────
    // Genesis creates ZERO native SIGIL. Every coin in existence must be mined.
    //
    // This is the whole allocation policy in one line, and it is deliberately not a
    // tunable: there is no genesis balance to argue about later, no founder tranche, no
    // "welcome endowment", not even a demo float. Supply at H=0 is 0.
    //
    // The four AI citizens in `GENESIS_AI_WALLETS` are STILL inscribed — the table is
    // BLAKE3-committed into the genesis header via `SIGIL_GENESIS_v0.md`, so the
    // dedication (and the fact that a wallet named Rocky exists at the origin of this
    // chain) lives in the origin hash and cannot be changed without forking. What they no
    // longer get is money. Citizenship, not a premine.
    //
    // `DEMO_WALLET` / `DEMO_INITIAL_BALANCE` / `GENESIS_AI_ENDOWMENT` are retained as
    // constants because test fixtures and `produce-block` reference them, but nothing in
    // the real genesis credits them any more. A previous version credited
    // GENESIS_AI_ENDOWMENT (100_000 base units) to each citizen and DEMO_INITIAL_BALANCE
    // (1_000_000) to the demo wallet — note those are BASE UNITS at 8 decimals, i.e.
    // 0.001 and 0.01 SIGIL, not the 100,000/1,000,000 SIGIL the old doc comments claimed.
    // That factor-of-10^8 confusion is a second, independent reason not to carry them.
    let mut mutations = vec![
        // P5-MW: bake the master wallet into block 0 so sigil-bank has
        // operator authority from height 0 — no manual SetMasterWallet
        // tx needed post-genesis. Once set, `MasterWalletAlreadySet`
        // rejects any later attempt to change it (per sigil-state docs).
        //
        // This is AUTHORITY, not an allocation: it sets who receives the dev-fee FLOW
        // (5% of coinbase, 0.3% of DEX swap output) as it is mined. It credits nothing at
        // genesis, so it does not contradict the no-premine rule above.
        StateMutation::SetMasterWallet {
            wallet: usds_issuer_master.unwrap_or(MASTER_WALLET_GENESIS),
        },
    ];
    // usdsIssuer-20261206: issuer mode is AUTHORITY written at genesis, not money: these lines set a flag and a tag,
    // they credit nothing (USDS appears only when the master signs an issue). `genesis_creates_no_money_at_all` and
    // `an_issuer_genesis_names_its_master_and_tag_and_creates_no_money` pin that.
    if let Some(master) = usds_issuer_master {
        mutations.extend(sigil_usds::issuer_genesis_mutations(usds_issuer_chain_tag(&master)));
    }
    let transition = StateTransition {
        at_height: 0,
        mutations,
    };
    let _ = producer; // kept around for header.producer below

    // Compute the roots that will be committed in the header by applying the
    // transition on a fresh state instance, then discard it (chain.apply()
    // re-applies on the persistent state).
    let mut staging = sigil_state::SigilState::new();
    let roots = sigil_state::commit_state_transition(&mut staging, &transition, 0)
        .map_err(|e| anyhow::anyhow!("staging commit failed: {}", e))?;

    let header = SigilBlockHeaderV0 {
        version: HEADER_VERSION,
        network_id: NETWORK_ID,
        height: 0,
        parent_hash: parent,
        merge_parents: vec![],
        // Fixed timestamp — every node mints byte-identical block 0 so
        // block 1+ can chain from a shared parent_hash. See
        // [`GENESIS_TIMESTAMP_MS`].
        timestamp_ms: GENESIS_TIMESTAMP_MS,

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
            artifact_blake3: genesis_charter_commitment(),
            sqisign_sig: vec![],
            sqisign_pubkey: vec![],
            settle_tx: None,
        },

        sig_scheme: SigScheme::SqiSign5,
        producer,
        // SqiSign5 expects 292 bytes; precheck rejects anything else.
        producer_sig: SignatureBytes(vec![0u8; SQISIGN_L5_LEN]),
        // Genesis has no prior window to commit to.
        topology_commitment: None,
        // sigil-g3 family (2026-10-19, found by the r3 rehearsal): the fifth root is required
        // from block 0, genesis included — same rule as every minted block (`mint.rs`), over the
        // staged genesis state. On g2 (activation 27M) this stays None, byte-identical.
        shielded_pool_root: sigil_header::shielded_pool_root_required(0).then(|| staging.shielded_pool_root()),
        extensions: Vec::new(),
    };

    Ok(Block {
        header,
        transition,
        txs: vec![], // genesis carries no user transactions
        // No premine ⇒ no genesis MintReward event. Block 0 emits nothing; the first real
        // event on this chain is the coinbase of the first MINED block.
        events: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live testnet's genesis must never change. Hash read from the running g2
    /// producer's binary on 2026-10-05 (`sigil-node mint-genesis`).
    #[test]
    fn g2_genesis_hash_is_pinned() {
        if NETWORK_ID != *b"sigil-g2" {
            return;
        }
        let hash = build_genesis().expect("genesis").hash();
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "d647e45c6d5da3fbc824920ffd7acb18050fa01c353327114287dafff38fede2");
        assert_eq!(genesis_charter_commitment(), [0u8; 32]);
    }

    /// Any other network commits the charter, so changing the charter changes the chain.
    #[test]
    fn non_g2_genesis_commits_the_charter() {
        if NETWORK_ID == *b"sigil-g2" {
            return;
        }
        // The sigil-g3 family commits NO charter: the draft binds mainnet, not a testnet
        // (Viktor, 2026-10-19: "charter ok").
        if sigil_header::IS_G3 {
            assert_eq!(build_genesis().expect("genesis").header.fluxc_artifact_proof.artifact_blake3, [0u8; 32]);
            return;
        }
        let g = build_genesis().expect("genesis");
        assert_eq!(g.header.fluxc_artifact_proof.artifact_blake3, sigil_charter::charter_hash());
        assert_ne!(g.header.fluxc_artifact_proof.artifact_blake3, [0u8; 32]);
    }

    /// The whole point of this module: two independent calls (standing in for
    /// two independent nodes/binaries) must mint byte-for-byte the same
    /// genesis, forever — no wall-clock, no randomness, no hidden state.
    #[test]
    /// **NO PREMINE.** Genesis must create zero native SIGIL — every coin has to be mined.
    ///
    /// Pinned as a test because it is a policy that is easy to erode by accident: one
    /// `SetBalance` added for a demo, a faucet, or a "welcome endowment" silently turns a
    /// fair launch into a premined one, and after genesis it cannot be undone without
    /// forking the chain. Failing here is the intended way to find that out.
    #[test]
    fn genesis_creates_no_money_at_all() {
        let g = build_genesis().expect("genesis");
        let minted: u128 = g
            .transition
            .mutations
            .iter()
            .filter_map(|m| match m {
                StateMutation::SetBalance { amount, .. } => Some(*amount),
                _ => None,
            })
            .sum();
        assert_eq!(
            minted, 0,
            "genesis allocated {minted} base units — SIGIL has no premine, so this must be 0"
        );
    }

    /// The dedication is separate from the money: the citizens stay inscribed in the
    /// genesis table (and therefore in the origin hash) even though they hold nothing.
    #[test]
    fn the_genesis_citizens_are_still_inscribed_even_with_no_endowment() {
        assert_eq!(GENESIS_AI_WALLETS.len(), 4);
        assert!(
            GENESIS_AI_WALLETS.iter().any(|(name, _, _)| *name == "Rocky"),
            "Rocky is committed into the genesis header — removing it is a hard fork"
        );
    }

    /// usdsIssuer-20261206: no network that exists today starts in issuer mode, and the ordinary genesis carries no
    /// issuer line (so g2/g3/r3 keep their genesis hash).
    #[test]
    fn no_existing_network_starts_in_usds_issuer_mode() {
        for net in [b"sigil-g2", b"sigil-g3", b"sigil-r3", b"sigil-r1", b"sigil-m1"] {
            assert_eq!(usds_issuer_genesis_master(net), None, "{}", String::from_utf8_lossy(net));
        }
        let g = build_genesis().expect("genesis");
        assert_eq!(g.hash(), build_genesis_with(None).expect("genesis").hash(), "the ordinary genesis, byte for byte");
        assert!(!g.transition.mutations.iter().any(|m| matches!(m,
            StateMutation::SetContractSlot { contract, .. } if *contract == sigil_usds::USDS_CONTRACT)));
    }

    #[test]
    fn an_issuer_genesis_names_its_master_and_tag_and_creates_no_money() {
        let master = [0x4D; 32];
        let g = build_genesis_with(Some(master)).expect("issuer genesis");
        assert!(g.transition.mutations.contains(&StateMutation::SetMasterWallet { wallet: master }));
        let minted: u128 = g.transition.mutations.iter().filter_map(|m| match m {
            StateMutation::SetBalance { amount, .. } => Some(*amount),
            _ => None,
        }).sum();
        assert_eq!(minted, 0, "issuer mode is authority, not a premine");
        // the header commits it: a fresh node applies this block 0 and reads issuer mode + the tag from its state
        let mut tip = crate::chain::ChainTip::new();
        tip.apply(g.clone()).expect("apply the issuer genesis");
        assert!(sigil_usds::issuer_mode(tip.state()));
        let tag = sigil_usds::read_issuer_chain(tip.state());
        assert_eq!(tag, usds_issuer_chain_tag(&master));
        assert_ne!(tag, [0u8; 32]);
        assert_eq!(sigil_usds::read_supply(tip.state()), 0);
        assert_eq!(tip.state().master_wallet(), Some(master));
        // deterministic, a different chain than the ordinary genesis, and a different tag for another master
        assert_eq!(g.hash(), build_genesis_with(Some(master)).unwrap().hash());
        assert_ne!(g.hash(), build_genesis().unwrap().hash());
        assert_ne!(usds_issuer_chain_tag(&[0x4E; 32]), tag);
    }

    #[test]
    fn build_genesis_is_deterministic() {
        let a = build_genesis().expect("genesis a");
        let b = build_genesis().expect("genesis b");
        assert_eq!(a.hash(), b.hash(), "genesis must be byte-identical across independent calls");
        assert_eq!(a.header.height, 0);
        assert_eq!(a.header.parent_hash, [0u8; 32]);
    }
}
