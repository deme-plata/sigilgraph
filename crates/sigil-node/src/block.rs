//! Block — header + state-transition + emitted events, composed end-to-end.
//!
//! The header is what gossipsubs across the network. The state transition and
//! event list are kept locally so producers can build the header's roots and
//! light clients can verify inclusion proofs against the header. Phase 0
//! `Block` is in-memory only; persistence to flux-db CFs lands in P3.

use serde::{Deserialize, Serialize};

use sigil_events::SigilEvent;
use sigil_header::{SigilBlockHeaderV0, BlockHash};
use sigil_state::{StateRoots, StateTransition};
use sigil_tx::SignedTx;

/// One full block — header committed to the chain plus the local-only
/// supporting data needed to verify or replay it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// The committed header — this is what other nodes see.
    pub header: SigilBlockHeaderV0,
    /// State mutations that produced the header's roots.
    pub transition: StateTransition,
    /// Typed events emitted by the transition. Their leaf hashes appear in
    /// `transition.mutations` as `PushEventHash` entries, but the typed
    /// versions are kept here so wallets + indexers can decode them.
    pub events: Vec<SigilEvent>,
    /// VALIDATED BLOCKS (2026-10-24, roadmap step 4): the signed transactions that produced
    /// `transition`, so every node can re-execute them instead of trusting the mutation list.
    /// Populated by the producer only from `sigil_header::VALIDATED_BLOCKS_ACTIVATION_HEIGHT`
    /// (r3 from genesis; dormant on g3/g2). `skip_serializing_if` keeps every pre-gate block
    /// byte-identical on the wire and in chain.log, so this field changes nothing until the gate
    /// fires. Bound to `header.txs_merkle_root` on verify (the header hash covers that root).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub txs: Vec<SignedTx>,
}

impl Block {
    /// Convenience accessor — block hash is just the header hash.
    pub fn hash(&self) -> BlockHash {
        self.header.hash()
    }

    /// Sanity check the block against the four roots the header committed.
    /// This is the "did the producer actually compute the roots they signed?"
    /// gate — every full node runs it before accepting a block.
    pub fn check_roots_match(&self, computed: &StateRoots) -> bool {
        self.header.wallet_state_root   == computed.wallet_state_root &&
        self.header.dex_state_root      == computed.dex_state_root &&
        self.header.event_log_root      == computed.event_log_root &&
        self.header.contract_state_root == computed.contract_state_root
    }

    /// THE FIFTH ROOT check: from `sigil_header::SHIELDED_POOL_ROOT_ACTIVATION_HEIGHT`
    /// the header must carry exactly the shielded pool root this node computed after
    /// applying the body; below it the header must carry none (a premature root would
    /// hash differently on every node that has not activated). `precheck` refuses the
    /// presence mismatch first; this is the value check, kept gate-aware on purpose so
    /// the two rules cannot drift.
    pub fn check_shielded_pool_root(&self, computed: [u8; 32]) -> bool {
        let required = sigil_header::shielded_pool_root_required(self.header.height);
        match self.header.shielded_pool_root {
            Some(r) => required && r == computed,
            None => !required,
        }
    }
}

/// Test-only: build a tiny `n`-block chain of well-formed-but-fake blocks for
/// serde / snapshot round-trip tests (`snapshot::tests`). Mirrors
/// `sigil_header::tests::fake_header` — heights run 1..=n, every other field is a
/// cheap deterministic constant. NOT consensus-valid; only the serde shape +
/// equality matter here.
#[cfg(test)]
pub(crate) fn __test_chain(n: u64) -> Vec<Block> {
    use sigil_header::{
        ProofBundle, SigScheme, SignatureBytes, SqiSignature, StarkProof, WesolowskiProof,
        HEADER_VERSION, NETWORK_ID, SQISIGN_L5_LEN,
    };
    (1..=n)
        .map(|height| {
            let parent: BlockHash = [(height % 251) as u8; 32];
            let nonce = SqiSignature::from_array([7u8; SQISIGN_L5_LEN]);
            let mut h = blake3::Hasher::new();
            h.update(&parent);
            h.update(nonce.as_bytes());
            let vdf_input: [u8; 32] = *h.finalize().as_bytes();
            let header = SigilBlockHeaderV0 {
                version: HEADER_VERSION,
                network_id: NETWORK_ID,
                height,
                parent_hash: parent,
                merge_parents: vec![],
                timestamp_ms: 1_780_000_000_000 + height,
                nonce_sqisign: nonce,
                vdf_input,
                vdf_proof: WesolowskiProof { y: vec![], pi: vec![], t: 100 },
                difficulty: 0,
                wallet_state_root: [0u8; 32],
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
                producer: [0u8; 32],
                producer_sig: SignatureBytes(vec![0u8; SQISIGN_L5_LEN]),
                topology_commitment: None,
                shielded_pool_root: None,
                extensions: Vec::new(),
            };
            Block {
                header,
                transition: StateTransition { at_height: height, mutations: vec![] },
                events: vec![],
                txs: vec![],
            }
        })
        .collect()
}

#[cfg(test)]
mod bincode_wire_reality {
    //! WHAT THE BACKFILL WIRE CAN AND CANNOT CARRY.
    //!
    //! `BackfillResp` is bincode. `Block` carries `Vec<SigilEvent>`, and `SigilEvent` is declared
    //! `#[serde(tag = "kind")]` — an INTERNALLY TAGGED enum. serde implements those by buffering
    //! the input and asking the deserializer for `deserialize_any`, and bincode, being a
    //! non-self-describing format, cannot answer that. It never could.
    //!
    //! So the wire worked only for as long as no block carried an event. On a shielded-only
    //! chain that was almost every block, which is exactly the kind of coincidence that makes a
    //! structural fault look like a flaky link for months.
    use super::*;
    use sigil_events::SigilEvent;

    fn event() -> SigilEvent {
        SigilEvent::ShieldedSend {
            token_hint: [0u8; 32],
            fee: 100,
            n_inputs: 1,
            n_outputs: 2,
            proof_digest: [7u8; 32],
            pool_root_at_proof: [9u8; 32],
        }
    }

    /// The isolated fact, stated as a test so it cannot be argued with.
    #[test]
    fn a_single_event_cannot_round_trip_on_bincode() {
        let evs = vec![event()];
        let bytes = bincode::serialize(&evs).expect("encoding works — it is DECODING that cannot");
        let back = bincode::deserialize::<Vec<SigilEvent>>(&bytes);
        assert!(
            back.is_err(),
            "if this ever passes, SigilEvent stopped being internally tagged and the              MessagePack framing below can be reconsidered"
        );
    }

    /// …and the same values DO round-trip on a self-describing codec, which is the whole basis
    /// of the fix. MessagePack is what `chain_log` already chose, for this same reason, with its
    /// own comment explaining why not bincode.
    #[test]
    fn the_same_events_round_trip_on_messagepack() {
        let evs = vec![event(), event()];
        let bytes = rmp_serde::to_vec_named(&evs).expect("encode");
        let back: Vec<SigilEvent> = rmp_serde::from_slice(&bytes).expect("self-describing decodes");
        assert_eq!(evs, back);
    }
}
