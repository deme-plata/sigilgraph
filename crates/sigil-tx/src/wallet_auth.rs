//! Wallet-message authorisation — E2-min brick B1 (2026-11-26).
//!
//! # The problem this closes
//! On g2/g3 a wallet's request is checked once, at the HTTP door of the node it was sent to
//! (`sigil-api`, `verify_wallet_sig`), and then wrapped into the block as nonce 0, an all-zero
//! signature and an empty key (`to_signed`). A follower therefore cannot tell an authorised
//! deposit from one the block-maker invented — it has to trust the maker. That is acceptable
//! with one known maker and impossible on an open chain where anyone may make blocks
//! (probe `tests/probe_replay_1124.rs`, review F2/F5).
//!
//! # The design
//! Every SIGIL wallet (the web page, the phone app's Rust core, sigil-top) already signs a
//! stable text, `sigil-rpc/v1|<action>|<fields>|nonce=<n>`, with the Ed25519 key that IS the
//! wallet's address. That text is built from the same fields the transaction carries, so a
//! follower can rebuild it from the transaction and its `nonce`, and check the signature
//! itself. The block carries the wallet's signature and nothing else new:
//!
//! * `sig_scheme = WalletMessageEd25519`, `sig` = the wallet's 64-byte signature,
//! * `pubkey` = `from_pubkey` = the wallet address (32 bytes, the raw Ed25519 key),
//! * `nonce` = the wallet's request nonce — now covered by the signature, because it is
//!   part of the signed text (a rewritten nonce no longer verifies).
//!
//! No field is added to [`SignedTx`]: the signed text is rebuilt, never stored, so a block
//! carries nothing new beyond the 64-byte signature, every block already written keeps its
//! exact bytes, and no wallet needs a release. (A transaction travels only on
//! self-describing codecs — JSON, MessagePack; it is not bincode-decodable by design.)
//!
//! # Canonical text
//! The API door formats the signed text from the strings the wallet SENT; this module formats
//! it from the decoded bytes, as lowercase hex without `0x`. Measured 2026-11-26: the web page
//! (`b.toString(16).padStart(2,'0')`), sigil-top (`hex::encode`) and the phone's Rust core all
//! write lowercase without `0x`, so both sides produce the same bytes. A request in any other
//! spelling verifies at the door but could not be re-verified by a follower; the door must
//! refuse it on a chain that carries wallet signatures (next step of B1).
//!
//! # Known limit (say it, don't hide it)
//! The deposit text covers `from, amount, cm, fee, nonce` but not the sealed note envelope
//! (`note_ciphertext`). A block-maker could swap the envelope: the value still lands in the
//! signed commitment `cm`, but a wallet restored from its phrase finds its deposits by those
//! envelopes and could miss that one. Closing it needs the wallets to sign a hash of the
//! envelope — a wallet release, scheduled before mainnet, not before the 12-18 test chain.

use crate::{SigilTx, SignedTx, TxApplyError};
use sigil_header::{PubKeyBytes, SigScheme, SignatureBytes};

/// The prefix every wallet-signed request text starts with.
pub const PREFIX: &str = "sigil-rpc/v1";

/// Lowercase hex, no `0x` — the spelling every SIGIL wallet signs.
fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

/// The exact text the wallet signs for `tx` with request nonce `nonce`, or `None` when this
/// kind of transaction has no wallet-signed form (yet).
///
/// Byte-for-byte the formats of `sigil-api/src/shielded.rs`:
/// * deposit: `sigil-rpc/v1|shield|{from}|{amount}|{cm}|{fee}|nonce={n}`
/// * registration: `sigil-rpc/v1|shield-register|{wallet}|{pk_shield}|{pk_encrypt}|{fee}|nonce={n}`
///   followed by `|sqi={pk_sqi}` when a post-quantum key is registered.
///
/// * USDS issue (usdsIssuer-20261206): `sigil-rpc/v1|usds_issue|{chain}|{authority}|{to}|{amount}|{purpose_hex}|{fee}|nonce={n}`
/// * USDS retire: `sigil-rpc/v1|usds_retire|{chain}|{authority}|{amount}|{purpose_hex}|{fee}|nonce={n}`
///
/// The USDS purpose is free text and may contain `|`, so it is signed as the hex of its UTF-8 bytes: no two
/// different requests can produce the same text. `chain` is the chain's issuer tag and `n` its issue number, so one
/// signature is good for one issue on one chain (`sigil_usds::IssuerTicket`).
///
/// Private payments (`ShieldedSend`, `Unshield`) are not here on purpose: their STARK proof
/// is their authorisation and they name no wallet.
pub fn wallet_message(tx: &SigilTx, nonce: u64) -> Option<String> {
    match tx {
        SigilTx::Shield { from, amount, cm, fee, .. } => Some(format!(
            "{PREFIX}|shield|{}|{amount}|{}|{fee}|nonce={nonce}",
            hex_lower(from),
            hex_lower(cm),
        )),
        SigilTx::RegisterShieldedAddress { wallet, pk_shield, pk_encrypt: Some(pk_enc), fee, pk_sqi } => {
            let sqi = pk_sqi.as_ref().map(|k| format!("|sqi={}", hex_lower(k))).unwrap_or_default();
            Some(format!(
                "{PREFIX}|shield-register|{}|{}|{}|{fee}|nonce={nonce}{sqi}",
                hex_lower(wallet),
                hex_lower(pk_shield),
                hex_lower(pk_enc),
            ))
        }
        SigilTx::UsdsIssue { authority, to, amount, purpose, chain, fee } => Some(format!(
            "{PREFIX}|usds_issue|{}|{}|{}|{amount}|{}|{fee}|nonce={nonce}",
            hex_lower(chain),
            hex_lower(authority),
            hex_lower(to),
            hex_lower(purpose.as_bytes()),
        )),
        SigilTx::UsdsRetire { authority, amount, purpose, chain, fee } => Some(format!(
            "{PREFIX}|usds_retire|{}|{}|{amount}|{}|{fee}|nonce={nonce}",
            hex_lower(chain),
            hex_lower(authority),
            hex_lower(purpose.as_bytes()),
        )),
        _ => None,
    }
}

/// The wallet that must have signed `tx`: its address is its Ed25519 public key.
pub fn wallet_signer(tx: &SigilTx) -> Option<[u8; 32]> {
    match tx {
        SigilTx::Shield { from, .. } => Some(*from),
        SigilTx::RegisterShieldedAddress { wallet, .. } => Some(*wallet),
        SigilTx::UsdsIssue { authority, .. } | SigilTx::UsdsRetire { authority, .. } => Some(*authority),
        _ => None,
    }
}

impl SignedTx {
    /// Carry `tx` into a block with its wallet's own signature over the request text.
    /// `None` when the kind has no wallet-signed form. Does not check the signature —
    /// [`SignedTx::verify_signature`] does.
    pub fn wallet_signed(tx: SigilTx, nonce: u64, sig: [u8; 64]) -> Option<SignedTx> {
        let wallet = wallet_signer(&tx)?;
        wallet_message(&tx, nonce)?;
        Some(SignedTx {
            tx,
            from_pubkey: wallet,
            nonce,
            sig_scheme: SigScheme::WalletMessageEd25519,
            sig: SignatureBytes(sig.to_vec()),
            pubkey: PubKeyBytes(wallet.to_vec()),
        })
    }
}

/// The check behind `SigScheme::WalletMessageEd25519` in [`SignedTx::verify_signature`]
/// (called after `precheck`, which already checked the 64-byte length and payer == signer).
pub(crate) fn verify_wallet_message(stx: &SignedTx) -> Result<(), TxApplyError> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let signer = wallet_signer(&stx.tx)
        .ok_or(TxApplyError::NotImplemented("this kind of transaction has no wallet-signed form"))?;
    let want = SigScheme::WalletMessageEd25519.expected_pubkey_len();
    if stx.pubkey.0.len() != want {
        return Err(TxApplyError::PubKeyLengthMismatch {
            scheme: SigScheme::WalletMessageEd25519,
            expected: want,
            got: stx.pubkey.0.len(),
        });
    }
    // The key must be the wallet the transaction spends from — no other binding exists here.
    if stx.pubkey.0.as_slice() != signer.as_slice() || stx.from_pubkey != signer {
        return Err(TxApplyError::WalletBindingMismatch);
    }
    let msg = wallet_message(&stx.tx, stx.nonce)
        .ok_or(TxApplyError::NotImplemented("this kind of transaction has no wallet-signed form"))?;
    let vk = VerifyingKey::from_bytes(&signer).map_err(|_| TxApplyError::SignatureInvalid)?;
    let sg: [u8; 64] = stx.sig.0.as_slice().try_into().map_err(|_| TxApplyError::SignatureInvalid)?;
    vk.verify(msg.as_bytes(), &Signature::from_bytes(&sg)).map_err(|_| TxApplyError::SignatureInvalid)
}

#[cfg(test)]
mod tests {
    use super::{hex_lower, wallet_message};
    use crate::SigilTx;

    #[test]
    fn hex_is_lowercase_without_prefix() {
        assert_eq!(hex_lower(&[0x00, 0x0f, 0xa0, 0xff]), "000fa0ff");
    }

    /// usdsIssuer-20261206: the exact text the master signs. Pinned, because the signer tool, the API door and every
    /// follower must build the same bytes; a purpose with `|` in it cannot shift the fields.
    #[test]
    fn the_usds_issue_and_retire_texts_are_pinned() {
        let issue = SigilTx::UsdsIssue { authority: [0xAA; 32], to: [0xBB; 32], amount: 500, purpose: "a|b".into(), chain: [0x01; 32], fee: 0 };
        assert_eq!(wallet_message(&issue, 7).unwrap(), format!(
            "sigil-rpc/v1|usds_issue|{}|{}|{}|500|617c62|0|nonce=7", "01".repeat(32), "aa".repeat(32), "bb".repeat(32)));
        let retire = SigilTx::UsdsRetire { authority: [0xAA; 32], amount: 9, purpose: "x".into(), chain: [0x01; 32], fee: 3 };
        assert_eq!(wallet_message(&retire, 8).unwrap(), format!(
            "sigil-rpc/v1|usds_retire|{}|{}|9|78|3|nonce=8", "01".repeat(32), "aa".repeat(32)));
    }
}
