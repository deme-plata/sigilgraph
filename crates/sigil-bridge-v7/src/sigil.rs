//! The SIGIL side: read the pool, find notes paid to the vault, pay out privately.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sigil_shield::flux_memo::Memo;
use sigil_shield::note_cipher::{may_be_ours, try_open_note_v7, NoteCiphertext, NotePlaintextV7, TagView};
use sigil_shield::note_v7::Digest4;
use sigil_shield::wallet_v7::{build_spend_k_v7, build_spend_v7, scoped_nullifier_v7, seal_output_v7, AccountV7, NoteStoreV7, OwnedNoteV7, SpendBundleV7};
use sigil_state::shielded::{POOL_CAPACITY, SHIELDED_FEE};

use crate::now_ms;

pub const FEE: u128 = SHIELDED_FEE;
const TAG_CHUNK: u64 = 8192;

#[derive(Clone)]
pub struct Node {
    pub url: String,
}

fn h32(s: &str) -> Result<[u8; 32]> {
    <[u8; 32]>::try_from(hex::decode(s.trim())?).map_err(|_| anyhow::anyhow!("not 32 bytes: {s}"))
}

impl Node {
    pub fn new(url: &str) -> Self {
        Self { url: url.trim_end_matches('/').to_string() }
    }
    pub fn raw(&self, path: &str) -> Result<Vec<u8>> {
        let url = format!("{}{path}", self.url);
        let r = ureq::get(&url).timeout(Duration::from_secs(30)).call().with_context(|| format!("GET {url}"))?;
        let mut b = Vec::new();
        r.into_reader().take(256 * 1024 * 1024).read_to_end(&mut b)?;
        Ok(b)
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        serde_json::from_slice(&self.raw(path)?).with_context(|| format!("{}{path}: not JSON", self.url))
    }
    pub fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{}{path}", self.url);
        match ureq::post(&url).timeout(Duration::from_secs(60)).send_json(body) {
            Ok(r) => Ok(r.into_json()?),
            Err(ureq::Error::Status(_, r)) => Ok(r.into_json().unwrap_or(Value::Null)),
            Err(e) => Err(e).with_context(|| format!("POST {url}")),
        }
    }
    pub fn anchor(&self) -> Result<Value> {
        self.get("/v1/shielded/anchor")
    }
    pub fn network(&self) -> Result<String> {
        Ok(self.anchor()?["network"].as_str().context("anchor names no network")?.to_string())
    }
    /// Height this node's state is at.
    pub fn applied_height(&self) -> Result<u64> {
        let v = self.get("/v1/integrity")?;
        v["applied_height"].as_u64().or_else(|| v["height"].as_u64()).context("no height")
    }
    /// Height covered by a finality certificate.
    pub fn certified_height(&self) -> Result<u64> {
        self.get("/v1/finality/certificate")?["certificate"]["height"].as_u64().context("no finality certificate")
    }
    pub fn leaf(&self, epoch: u32, pos: u64) -> Result<Option<[u8; 32]>> {
        let v = self.get(&format!("/v1/shielded/leaves?epoch={epoch}&from={pos}&count=1&ciphertexts=0"))?;
        if v["ok"] != true || v["from"].as_u64() != Some(pos) {
            return Ok(None);
        }
        v["leaves"].as_array().and_then(|a| a.first()).and_then(Value::as_str).map(h32).transpose()
    }
    pub fn leaves(&self, epoch: u32) -> Result<Vec<[u8; 32]>> {
        let mut out: Vec<[u8; 32]> = Vec::new();
        loop {
            let v = self.get(&format!("/v1/shielded/leaves?epoch={epoch}&ciphertexts=0&from={}", out.len()))?;
            ensure!(v["ok"] == true, "leaves of generation {epoch}: {v}");
            ensure!(v["generation"] == "v7", "generation {epoch} is not v7");
            let total = v["total"].as_u64().context("total")? as usize;
            let before = out.len();
            for l in v["leaves"].as_array().context("leaves")? {
                out.push(h32(l.as_str().context("leaf")?)?);
            }
            if out.len() >= total {
                return Ok(out);
            }
            ensure!(out.len() > before, "the node returned an empty page");
        }
    }
    pub fn nullifiers(&self) -> Result<BTreeSet<[u8; 32]>> {
        self.get("/v1/shielded/nullifiers")?["nullifiers"].as_array().context("nullifiers")?.iter().map(|n| h32(n.as_str().context("nullifier")?)).collect()
    }
    /// A wallet's published receiving keys: (owner key, delivery key).
    pub fn receiving_keys(&self, wallet: &str) -> Result<Option<([u8; 32], String)>> {
        let v = self.get(&format!("/v1/shielded/address?wallet={wallet}"))?;
        // A pending registration is not final; wait for it.
        if v["ok"] != true || v["status"] == "pending" {
            return Ok(None);
        }
        let pk = h32(v["pk_shield"].as_str().context("pk_shield")?)?;
        let Some(enc) = v["pk_encrypt"].as_str() else { return Ok(None) };
        Ok(Some((pk, enc.to_string())))
    }
    pub fn tx_status(&self, hash: &str) -> Result<(String, String)> {
        let v = self.get(&format!("/v1/transactions/{hash}"))?;
        let d = if v["data"].is_object() { &v["data"] } else { &v };
        Ok((d["status"].as_str().unwrap_or("").to_string(), d["reason"].as_str().unwrap_or("").to_string()))
    }
}

/// A v7 owner key is four non-trivial limbs; a v1 key is one limb padded with zeros. Paying a v7
/// note to a v1 key would create coins nobody can spend.
pub fn is_v7_key(pk: &[u8; 32]) -> bool {
    Digest4::from_wire(pk).is_ok() && pk[8..].iter().any(|b| *b != 0)
}

#[derive(Debug, Clone)]
pub struct VaultNote {
    pub epoch: u32,
    pub pos: u64,
    pub value: u64,
    pub blinding: Digest4,
    pub cm: [u8; 32],
    pub memo: Memo,
    /// The node's applied height when this note was first seen.
    pub seen_height: u64,
    pub seen_ms: u64,
    /// Covered by a finality certificate and held by every configured node.
    pub is_final: bool,
}

impl VaultNote {
    /// Content-derived: the same note always has the same id, on any machine, after any restart.
    pub fn id(&self) -> String {
        let mut h = blake3::Hasher::new_derive_key("sigil-bridge-v7 2026-11-25 lock id");
        h.update(&self.epoch.to_le_bytes());
        h.update(&self.pos.to_le_bytes());
        h.update(&self.cm);
        hex::encode(h.finalize().as_bytes())
    }
}

pub struct Vault {
    pub account: AccountV7,
    pub wallet: String,
    sk: SigningKey,
    pub notes: BTreeMap<(u32, u64), VaultNote>,
    scanned: BTreeMap<u32, u64>,
    sealed_done: BTreeSet<u32>,
    pub spent: BTreeSet<[u8; 32]>,
    spent_count: Option<u64>,
    /// Envelopes that opened but whose note is not where they arrived.
    pub unlocated: u64,
    start_epoch: u32,
}

impl Vault {
    pub fn new(seed: [u8; 32], start_epoch: u32) -> Self {
        let sk = SigningKey::from_bytes(&seed);
        Self {
            account: AccountV7::from_seed(seed),
            wallet: hex::encode(sk.verifying_key().to_bytes()),
            sk,
            notes: BTreeMap::new(),
            scanned: BTreeMap::new(),
            sealed_done: BTreeSet::new(),
            spent: BTreeSet::new(),
            spent_count: None,
            unlocated: 0,
            start_epoch,
        }
    }

    /// Publish the vault's receiving keys on chain so any wallet can pay its address.
    pub fn register(&self, n: &Node) -> Result<Value> {
        let pk = hex::encode(self.account.owner_pk().to_wire());
        let enc = self.account.pk_enc_hex();
        let nonce = now_ms();
        let msg = format!("sigil-rpc/v1|shield-register|{}|{pk}|{enc}|0|nonce={nonce}", self.wallet);
        n.post("/v1/shielded/register", &json!({
            "wallet": self.wallet, "pk_shield": pk, "pk_encrypt": enc, "fee": "0",
            "sig": hex::encode(self.sk.sign(msg.as_bytes()).to_bytes()), "req_nonce": nonce,
        }))
    }

    /// `true` only when the chain names exactly our keys.
    pub fn registered(&self, n: &Node) -> Result<bool> {
        match n.receiving_keys(&self.wallet)? {
            None => Ok(false),
            Some((pk, enc)) => {
                ensure!(pk == self.account.owner_pk().to_wire() && enc.eq_ignore_ascii_case(&self.account.pk_enc_hex()), "the chain names OTHER keys for the vault address; stop");
                Ok(true)
            }
        }
    }

    /// Read whatever is new in the pool.
    pub fn scan(&mut self, n: &Node) -> Result<()> {
        let height = n.applied_height()?;
        let a = n.anchor()?;
        let live = a["v7"]["epoch"].as_u64().context("the pool has no v7 generation")? as u32;
        let sealed: BTreeSet<u32> = a["sealed_epochs"].as_array().map(|v| v.iter().filter_map(|s| s["epoch"].as_u64()).map(|e| e as u32).collect()).unwrap_or_default();
        for e in self.start_epoch..=live {
            if !self.sealed_done.contains(&e) {
                self.scan_epoch(n, e, height)?;
                if sealed.contains(&e) {
                    self.sealed_done.insert(e);
                }
            }
        }
        let count = a["nullifiers"].as_u64();
        if !self.notes.is_empty() && self.spent_count != count {
            self.spent = n.nullifiers()?;
            self.spent_count = count;
        }
        Ok(())
    }

    /// Force a fresh spent set on the next scan (before any decision that depends on it).
    pub fn forget_spent(&mut self) {
        self.spent_count = None;
    }

    fn scan_epoch(&mut self, n: &Node, e: u32, height: u64) -> Result<()> {
        let id = self.account.enc_identity();
        loop {
            let from = self.scanned.get(&e).copied().unwrap_or(0);
            let b = n.raw(&format!("/v1/shielded/tags?epoch={e}&from={from}&count={TAG_CHUNK}"))?;
            ensure!(b.len() >= 28 && &b[..4] == b"SGT1", "tags of generation {e}: unreadable reply");
            let got_epoch = u32::from_le_bytes(b[4..8].try_into()?);
            let got_from = u64::from_le_bytes(b[8..16].try_into()?);
            let total = u64::from_le_bytes(b[16..24].try_into()?);
            let cnt = u32::from_le_bytes(b[24..28].try_into()?) as usize;
            ensure!(got_epoch == e && b.len() == 28 + cnt * 34, "tags of generation {e}: wrong shape");
            // Fewer notes than we already read = another chain behind this URL. Never continue.
            ensure!(got_from == from && total >= from, "generation {e} shrank from {from} to {total}: this is another chain");
            for (i, r) in b[28..].chunks_exact(34).enumerate() {
                let pos = from + i as u64;
                if r[0] == 0 {
                    continue;
                }
                let view = TagView { eph_pk: r[2..34].try_into()?, vt: (r[0] == 2).then_some(r[1]) };
                if !may_be_ours(&view, &id) {
                    continue;
                }
                self.try_position(n, e, pos, height)?;
            }
            self.scanned.insert(e, from + cnt as u64);
            if from + cnt as u64 >= total {
                return Ok(());
            }
            ensure!(cnt > 0, "the node returned an empty tag page");
        }
    }

    fn try_position(&mut self, n: &Node, e: u32, pos: u64, height: u64) -> Result<()> {
        // One before and one after: a payment's two envelopes sit next to each other.
        let lo = pos.saturating_sub(1);
        let v = n.get(&format!("/v1/shielded/leaves?epoch={e}&from={lo}&count=3&ciphertexts=1"))?;
        ensure!(v["ok"] == true && v["from"].as_u64() == Some(lo), "leaves {e}/{pos}: {}", v["error"]);
        let leaves = v["leaves"].as_array().context("leaves")?;
        let Some(ct) = v["ciphertexts"].as_array().and_then(|a| a.get((pos - lo) as usize)).and_then(Value::as_str) else { return Ok(()) };
        let Ok(pt) = try_open_note_v7(&NoteCiphertext(ct.to_string()), &self.account.enc_identity()) else { return Ok(()) };
        let note = self.account.note_with_blinding(*pt.blinding.elements(), pt.value)?;
        // The commitment binds OUR owner key: a note the payer could still spend cannot match.
        let cm = note.commitment().to_wire();
        let order = [pos - lo, 0, 1, 2];
        for k in order {
            let p = lo + k;
            if leaves.get(k as usize).and_then(Value::as_str).map(h32).transpose()? == Some(cm) && !self.notes.contains_key(&(e, p)) {
                self.notes.insert((e, p), VaultNote { epoch: e, pos: p, value: pt.value, blinding: pt.blinding, cm, memo: pt.memo.kind(), seen_height: height, seen_ms: now_ms(), is_final: false });
                return Ok(());
            }
        }
        self.unlocated += 1;
        Ok(())
    }

    /// A note counts once a finality certificate covers the height it was seen at AND every
    /// configured node holds the same commitment at the same position.
    pub fn settle(&mut self, nodes: &[Node], min_age_ms: u64) -> Result<()> {
        let todo: Vec<(u32, u64)> = self.notes.iter().filter(|(_, n)| !n.is_final).map(|(k, _)| *k).collect();
        if todo.is_empty() {
            return Ok(());
        }
        let certified = nodes[0].certified_height()?;
        for k in todo {
            let note = self.notes[&k].clone();
            if certified < note.seen_height || now_ms().saturating_sub(note.seen_ms) < min_age_ms {
                continue;
            }
            let mut all = true;
            for n in nodes {
                if n.leaf(note.epoch, note.pos)? != Some(note.cm) {
                    all = false;
                }
            }
            if all {
                self.notes.get_mut(&k).expect("key").is_final = true;
            }
        }
        Ok(())
    }

    pub fn scoped(&self, n: &VaultNote) -> [u8; 32] {
        scoped_nullifier_v7(n.epoch, self.account.nullifier_at(n.pos).to_wire())
    }
    pub fn is_spent(&self, n: &VaultNote) -> bool {
        self.spent.contains(&self.scoped(n))
    }
    pub fn unspent(&self) -> Vec<&VaultNote> {
        self.notes.values().filter(|n| n.is_final && !self.is_spent(n)).collect()
    }
    pub fn balance(&self) -> u128 {
        self.unspent().iter().map(|n| n.value as u128).sum()
    }

    /// Prove a payment spending exactly these notes of one generation.
    /// `outs` = [(value, owner key, delivery key, memo); 2].
    pub fn build(&self, n: &Node, epoch: u32, positions: &[u64], outs: &[(u64, Digest4, String, String); 2]) -> Result<Payment> {
        let leaves = n.leaves(epoch)?;
        let mut store = NoteStoreV7::new();
        for p in positions {
            let note = self.notes.get(&(epoch, *p)).with_context(|| format!("no vault note at {epoch}/{p}"))?;
            store.notes.push(OwnedNoteV7 { index: None, value: note.value, blinding: *note.blinding.elements(), position: Some(*p), spent: false, memo: None });
        }
        let spec = [(outs[0].0, outs[0].1), (outs[1].0, outs[1].1)];
        let fee = FEE as u64;
        let b: SpendBundleV7 = match positions.len() {
            1 => build_spend_v7(&self.account, &mut store, &leaves, POOL_CAPACITY, 0, fee, &spec)?,
            2 | 4 => build_spend_k_v7(&self.account, &mut store, &leaves, POOL_CAPACITY, &(0..positions.len()).collect::<Vec<_>>(), fee, &spec)?,
            k => bail!("{k} inputs is not a size the chain accepts"),
        };
        let mut cts = Vec::new();
        for ((v, bl), (_, _, enc, memo)) in b.out_preimages.iter().zip(outs) {
            cts.push(seal_output_v7(*v, *bl, enc, memo)?.0);
        }
        let body = json!({
            "anchor": hex::encode(b.anchor), "nullifier": hex::encode(b.nullifier),
            "extra_nullifiers": b.extra_nullifiers.iter().map(hex::encode).collect::<Vec<_>>(),
            "cm_outs": b.cm_outs.iter().map(hex::encode).collect::<Vec<_>>(), "fee": FEE.to_string(),
            "proof": hex::encode(&b.proof), "note_ciphertexts": cts,
        });
        let nullifiers = positions.iter().map(|p| hex::encode(self.scoped(&self.notes[&(epoch, *p)]))).collect();
        Ok(Payment { body, nullifiers, cm_outs: b.cm_outs.iter().map(hex::encode).collect() })
    }

    pub fn own_out(&self, value: u64) -> (u64, Digest4, String, String) {
        (value, self.account.owner_pk(), self.account.pk_enc_hex(), crate::memo::CHANGE_MEMO.to_string())
    }
}

pub struct Payment {
    pub body: Value,
    pub nullifiers: Vec<String>,
    pub cm_outs: Vec<String>,
}

/// The opening of a delivered note, for tests that play the user.
pub fn open_for(account: &AccountV7, ct: &str) -> Option<NotePlaintextV7> {
    try_open_note_v7(&NoteCiphertext(ct.to_string()), &account.enc_identity()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_v1_key_is_not_a_place_to_send_v7_coins() {
        let v7 = AccountV7::from_seed([3; 32]).owner_pk().to_wire();
        assert!(is_v7_key(&v7));
        let mut v1 = [0u8; 32];
        v1[..8].copy_from_slice(&123_456_789u64.to_le_bytes());
        assert!(!is_v7_key(&v1));
        assert!(!is_v7_key(&[0xff; 32]), "non-canonical limbs");
        assert!(!is_v7_key(&[0; 32]));
    }

    #[test]
    fn lock_ids_are_content_derived_and_position_bound() {
        let n = VaultNote { epoch: 2, pos: 7, value: 5, blinding: Digest4::from_wire(&[0; 32]).unwrap(), cm: [9; 32], memo: Memo::Empty, seen_height: 1, seen_ms: 2, is_final: false };
        assert_eq!(n.id(), VaultNote { seen_height: 99, seen_ms: 98, is_final: true, value: 6, ..n.clone() }.id());
        assert_ne!(n.id(), VaultNote { pos: 8, ..n.clone() }.id(), "the same commitment twice is two deposits");
        assert_ne!(n.id(), VaultNote { epoch: 3, ..n.clone() }.id());
    }
}
