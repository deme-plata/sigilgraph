//! PROBE 2026-11-24 (review F2 + F5, "nonce in state"): before building replay protection, measure
//! what a carried transaction actually binds. Two facts are asserted AS THEY ARE TODAY:
//!
//! 1. `SignedTx::verify_signature` checks a signature over `tx.hash()` only. The `nonce` field is
//!    not part of the signed digest, so anyone holding a signed transaction — a block-maker
//!    included — can rewrite its nonce and the signature still verifies. A "nonce must increase"
//!    rule in state is therefore toothless until the signature covers the nonce.
//! 2. The API wraps every authenticated wallet request (`sigil-api/src/send.rs::to_signed`, and the
//!    same helper in bridge.rs, dex.rs, usds.rs, usds_bridge.rs) as nonce 0, an all-zero signature
//!    and an EMPTY public key. Such a transaction can never pass `verify_signature`, which is what
//!    the validated-blocks checker (sigil-node/src/validated.rs, step 2) demands of every carried tx.
//!
//! If either assertion starts failing, the hole it describes has been closed: delete the probe and
//! keep the real tests that closed it.

use sigil_header::{PubKeyBytes, SigScheme, SignatureBytes};
use sigil_tx::{ed25519_sign_tx, SigilTx, SignedTx};

fn sample_tx(from: [u8; 32]) -> SigilTx {
    // A non-native token transfer: the transparent kind that still moves value after
    // SHIELDED_ONLY_HEIGHT retired native transparent sends.
    SigilTx::Send { from, to: [9u8; 32], amount: 1_000, token: [5u8; 32], fee: 1 }
}

#[test]
fn probe_nonce_is_not_covered_by_the_signature() {
    use ed25519_dalek::SigningKey;
    let sk_bytes = [42u8; 32];
    let pk = SigningKey::from_bytes(&sk_bytes).verifying_key().to_bytes();
    let from = sigil_tx::wallet_id_from_pubkey(&pk);

    let mut signed = ed25519_sign_tx(sample_tx(from), &sk_bytes, &pk);
    assert!(signed.verify_signature().is_ok(), "honest signature must verify");
    let hash_before = signed.tx.hash();

    // A block-maker rewrites the nonce of somebody else's signed payment.
    signed.nonce = 1_000_000;
    assert!(
        signed.verify_signature().is_ok(),
        "TODAY: the rewritten nonce still verifies — the signature does not cover it"
    );
    assert_eq!(signed.tx.hash(), hash_before, "and the tx id is unchanged: two copies are indistinguishable");
}

#[test]
fn probe_api_wrapped_request_carries_no_verifiable_signature() {
    // Byte-for-byte the body of sigil-api/src/send.rs::to_signed (pub(crate), so copied here).
    let tx = sample_tx([3u8; 32]);
    let payer = tx.fee_payer();
    let wrapped = SignedTx {
        tx,
        from_pubkey: payer,
        nonce: 0,
        sig_scheme: SigScheme::Ed25519Hot,
        sig: SignatureBytes(vec![0u8; SigScheme::Ed25519Hot.expected_sig_len()]),
        pubkey: PubKeyBytes(Vec::new()),
    };
    let err = wrapped.verify_signature().unwrap_err();
    assert!(
        format!("{err:?}").contains("PubKeyLength"),
        "TODAY: an API-built tx fails the signature check the validated-blocks rule requires: {err:?}"
    );
}
