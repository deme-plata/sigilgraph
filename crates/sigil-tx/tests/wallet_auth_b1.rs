//! E2-min brick B1 (2026-11-26): a follower checks a carried deposit or registration itself,
//! from the wallet's own signed request text — the text the wallets already sign.
//!
//! Every expected text below is written out independently, in the exact `format!` the API
//! door uses (`sigil-api/src/shielded.rs`), so these tests prove the two sides agree rather
//! than testing `wallet_message` against itself.

use ed25519_dalek::{Signer, SigningKey};
use sigil_header::{PubKeyBytes, SigScheme, SignatureBytes};
use sigil_tx::{wallet_auth, SigilTx, SignedTx, TxApplyError};

fn key(seed: u8) -> (SigningKey, [u8; 32]) {
    let sk = SigningKey::from_bytes(&[seed; 32]);
    let pk = sk.verifying_key().to_bytes();
    (sk, pk)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const AMOUNT: u128 = 100_000_000_000; // 10 SIGIL in glyphs
const FEE: u128 = 10_000;
const CM: [u8; 32] = [0xc7; 32];

fn deposit(from: [u8; 32]) -> SigilTx {
    SigilTx::Shield { from, amount: AMOUNT, cm: CM, fee: FEE, note_ciphertext: Some("envelope-A".into()) }
}

/// The door's text for a deposit, spelled the way the wallets send it (lowercase, no `0x`).
fn door_deposit_text(from: &[u8; 32], amount: u128, cm: &[u8; 32], fee: u128, nonce: u64) -> String {
    format!("sigil-rpc/v1|shield|{}|{amount}|{}|{fee}|nonce={nonce}", hex(from), hex(cm))
}

fn signed_deposit(sk: &SigningKey, pk: [u8; 32], nonce: u64) -> SignedTx {
    let sig = sk.sign(door_deposit_text(&pk, AMOUNT, &CM, FEE, nonce).as_bytes()).to_bytes();
    SignedTx::wallet_signed(deposit(pk), nonce, sig).expect("a deposit has a wallet-signed form")
}

#[test]
fn a_deposit_signed_by_its_wallet_verifies_on_a_follower() {
    let (sk, pk) = key(1);
    let stx = signed_deposit(&sk, pk, 1_795_677_000_123);
    assert_eq!(stx.sig_scheme, SigScheme::WalletMessageEd25519);
    assert_eq!(stx.pubkey.0, pk.to_vec(), "the key carried is the wallet address itself");
    stx.verify_signature().expect("a follower verifies the wallet's own signature");
}

#[test]
fn the_rebuilt_text_is_byte_identical_to_the_door_format() {
    let (_, pk) = key(2);
    let n = 42;
    assert_eq!(
        wallet_auth::wallet_message(&deposit(pk), n).unwrap(),
        door_deposit_text(&pk, AMOUNT, &CM, FEE, n),
    );
    let (pk_shield, pk_enc, sqi) = ([0x11; 32], [0x22; 32], vec![0x33u8; 129]);
    let reg = |pk_sqi| SigilTx::RegisterShieldedAddress {
        wallet: pk, pk_shield, pk_encrypt: Some(pk_enc), pk_sqi, fee: 0,
    };
    // `sigil-rpc/v1|shield-register|{wallet}|{pk_shield}|{pk_encrypt}|{fee}|nonce={n}{sqi_part}`
    let base = format!(
        "sigil-rpc/v1|shield-register|{}|{}|{}|0|nonce={n}",
        hex(&pk), hex(&pk_shield), hex(&pk_enc)
    );
    assert_eq!(wallet_auth::wallet_message(&reg(None), n).unwrap(), base);
    assert_eq!(
        wallet_auth::wallet_message(&reg(Some(sqi.clone())), n).unwrap(),
        format!("{base}|sqi={}", hex(&sqi)),
    );
}

#[test]
fn a_rewritten_nonce_is_refused() {
    // The hole the 11-24 probe measured on the old path: there the nonce was not signed.
    let (sk, pk) = key(3);
    let mut stx = signed_deposit(&sk, pk, 7);
    stx.nonce = 8;
    assert!(matches!(stx.verify_signature(), Err(TxApplyError::SignatureInvalid)));
}

#[test]
fn a_rewritten_amount_commitment_or_fee_is_refused() {
    let (sk, pk) = key(4);
    let honest = signed_deposit(&sk, pk, 9);
    for tamper in [
        SigilTx::Shield { from: pk, amount: AMOUNT * 2, cm: CM, fee: FEE, note_ciphertext: None },
        SigilTx::Shield { from: pk, amount: AMOUNT, cm: [0xee; 32], fee: FEE, note_ciphertext: None },
        SigilTx::Shield { from: pk, amount: AMOUNT, cm: CM, fee: FEE + 1, note_ciphertext: None },
    ] {
        let mut stx = honest.clone();
        stx.tx = tamper;
        assert!(matches!(stx.verify_signature(), Err(TxApplyError::SignatureInvalid)));
    }
}

#[test]
fn a_signature_by_another_key_is_refused() {
    let (_, victim) = key(5);
    let (thief_sk, _) = key(6);
    let sig = thief_sk.sign(door_deposit_text(&victim, AMOUNT, &CM, FEE, 1).as_bytes()).to_bytes();
    let stx = SignedTx::wallet_signed(deposit(victim), 1, sig).unwrap();
    assert!(matches!(stx.verify_signature(), Err(TxApplyError::SignatureInvalid)));
}

#[test]
fn a_key_that_is_not_the_paying_wallet_is_refused() {
    let (_, victim) = key(7);
    let (thief_sk, thief) = key(8);
    let sig = thief_sk.sign(door_deposit_text(&victim, AMOUNT, &CM, FEE, 1).as_bytes()).to_bytes();
    let base = SignedTx::wallet_signed(deposit(victim), 1, sig).unwrap();

    // The thief names himself as signer of the victim's deposit: not the payer.
    let mut as_signer = base.clone();
    as_signer.from_pubkey = thief;
    as_signer.pubkey = PubKeyBytes(thief.to_vec());
    assert!(matches!(as_signer.verify_signature(), Err(TxApplyError::SignerNotPayer)));

    // The thief keeps the victim as payer but carries his own key.
    let mut own_key = base;
    own_key.pubkey = PubKeyBytes(thief.to_vec());
    assert!(matches!(own_key.verify_signature(), Err(TxApplyError::WalletBindingMismatch)));
}

#[test]
fn kinds_without_a_wallet_signed_form_are_refused_not_waved_through() {
    let (sk, pk) = key(9);
    let send = SigilTx::Send { from: pk, to: [1; 32], amount: 1, token: [5; 32], fee: 1 };
    assert!(SignedTx::wallet_signed(send.clone(), 1, [0u8; 64]).is_none());
    let forced = SignedTx {
        tx: send,
        from_pubkey: pk,
        nonce: 1,
        sig_scheme: SigScheme::WalletMessageEd25519,
        sig: SignatureBytes(sk.sign(b"anything").to_bytes().to_vec()),
        pubkey: PubKeyBytes(pk.to_vec()),
    };
    assert!(matches!(forced.verify_signature(), Err(TxApplyError::NotImplemented(_))));
}

#[test]
fn a_registration_verifies_with_and_without_a_post_quantum_key_and_the_key_cannot_be_swapped() {
    let (sk, pk) = key(10);
    let (pk_shield, pk_enc) = ([0x44; 32], [0x55; 32]);
    let reg = |pk_sqi: Option<Vec<u8>>| SigilTx::RegisterShieldedAddress {
        wallet: pk, pk_shield, pk_encrypt: Some(pk_enc), pk_sqi, fee: 0,
    };
    for sqi in [None, Some(vec![0x66u8; 129])] {
        let text = wallet_auth::wallet_message(&reg(sqi.clone()), 3).unwrap();
        let sig = sk.sign(text.as_bytes()).to_bytes();
        let stx = SignedTx::wallet_signed(reg(sqi.clone()), 3, sig).unwrap();
        stx.verify_signature().expect("registration verifies");
        let mut swapped = stx.clone();
        swapped.tx = reg(Some(vec![0x77u8; 129]));
        assert!(matches!(swapped.verify_signature(), Err(TxApplyError::SignatureInvalid)));
    }
}

#[test]
fn known_limit_the_deposit_envelope_is_not_covered() {
    // Said out loud in wallet_auth's doc: the text does not include `note_ciphertext`, so a
    // swapped envelope still verifies. The value still lands in the signed `cm`; only a
    // phrase restore could miss it. Fix = wallets sign a hash of the envelope (before mainnet).
    // When that lands, this test flips and must be replaced, not deleted silently.
    let (sk, pk) = key(11);
    let mut stx = signed_deposit(&sk, pk, 5);
    stx.tx = SigilTx::Shield { from: pk, amount: AMOUNT, cm: CM, fee: FEE, note_ciphertext: Some("swapped".into()) };
    assert!(stx.verify_signature().is_ok());
}

#[test]
fn the_new_scheme_round_trips_and_old_indices_are_unchanged() {
    // Positional encodings number enum variants by position: appending keeps every existing
    // scheme's index, so nothing already written reads differently.
    assert_eq!(bincode::serialize(&SigScheme::HybridSqiEd25519).unwrap(), vec![3, 0, 0, 0]);
    assert_eq!(bincode::serialize(&SigScheme::WalletMessageEd25519).unwrap(), vec![4, 0, 0, 0]);
    // A whole transaction is NOT bincode-decodable by design (`SigilTx` is internally tagged,
    // pinned by `sigil_tx_is_internally_tagged_and_therefore_not_bincode_decodable`); every
    // path that carries one is self-describing. Measured 11-26: my first version of this test
    // assumed a bincode round trip and got `DeserializeAnyNotSupported`.
    let (sk, pk) = key(12);
    let stx = signed_deposit(&sk, pk, 99);
    let via_json: SignedTx = serde_json::from_str(&serde_json::to_string(&stx).unwrap()).unwrap();
    assert_eq!(via_json, stx);
    via_json.verify_signature().expect("still verifies after the wire");
}
