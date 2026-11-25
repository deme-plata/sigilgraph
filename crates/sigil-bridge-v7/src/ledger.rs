//! Append-only, fsynced record of everything the bridge decided. Replayed at start. The chain
//! guards (`usedLock` on Polygon, nullifiers on SIGIL) stop a double payment even without it;
//! the ledger is what stops a FORGOTTEN one.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Event {
    /// A note paid to the vault, final on SIGIL. `to` = the Polygon address for a lock.
    Deposit { id: String, epoch: u32, pos: u64, value: String, kind: String, to: Option<String>, reason: Option<String>, ts_ms: u64 },
    /// A lock that will not be minted (limits); moves to the refund list.
    Hold { id: String, reason: String, ts_ms: u64 },
    MintSent { id: String, tx: String, ts_ms: u64 },
    Minted { id: String, tx: Option<String>, value: String, ts_ms: u64 },
    /// A finalized burn both providers agree on. `id` = tx:logIndex.
    Burn { id: String, amount: String, dest: String, block: u64, ts_ms: u64 },
    /// Never payable (dust, below the fee).
    BurnClosed { id: String, reason: String, ts_ms: u64 },
    /// Written BEFORE a SIGIL payment is sent. `for_id` = burn id or `refund:<lock id>`.
    Intent { for_id: String, merge: bool, epoch: u32, positions: Vec<u64>, nullifiers: Vec<String>, cm_outs: Vec<String>, amount: String, fee: String, ts_ms: u64 },
    Sent { for_id: String, txid: String, ts_ms: u64 },
    /// The intent's inputs are spent and its outputs are on chain.
    Landed { for_id: String, merge: bool, ts_ms: u64 },
    RefundAsked { id: String, to: String, ts_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    pub id: String,
    pub value: u128,
    pub to: String,
    pub ts_ms: u64,
    pub mint_tx: Option<String>,
    pub minted_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub value: u128,
    pub reason: String,
    pub refund_to: Option<String>,
    pub refunded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Burn {
    pub amount: u128,
    pub dest: String,
    pub block: u64,
    pub ts_ms: u64,
    pub paid_ms: Option<u64>,
    pub closed: Option<String>,
    /// SIGIL fees already spent on merges for this payout.
    pub merge_fees: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenIntent {
    pub for_id: String,
    pub merge: bool,
    pub epoch: u32,
    pub positions: Vec<u64>,
    pub nullifiers: Vec<String>,
    pub cm_outs: Vec<String>,
    pub amount: u128,
    pub fee: u128,
    pub ts_ms: u64,
    pub txid: Option<String>,
    /// The payment output of EVERY build of this payment: a rebuild makes new outputs, and an
    /// earlier build may be the one that lands (same notes, so never both).
    pub first_outs: Vec<String>,
}

/// Everything the ledger says, folded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    pub deposits: BTreeMap<String, (String, u128)>,
    pub locks: BTreeMap<String, Lock>,
    pub held: BTreeMap<String, Held>,
    pub burns: BTreeMap<String, Burn>,
    /// At most one SIGIL payment is in flight at any time.
    pub open: Option<OpenIntent>,
    pub merge_fees_refund: BTreeMap<String, u128>,
}

fn num(s: &str) -> Result<u128> {
    s.parse::<u128>().with_context(|| format!("ledger amount {s:?}"))
}

impl Book {
    pub fn apply(&mut self, e: &Event) -> Result<()> {
        match e {
            Event::Deposit { id, value, kind, to, reason, ts_ms, .. } => {
                if self.deposits.contains_key(id) {
                    bail!("deposit {id} twice in the ledger");
                }
                let v = num(value)?;
                self.deposits.insert(id.clone(), (kind.clone(), v));
                match kind.as_str() {
                    "lock" => {
                        self.locks.insert(id.clone(), Lock { id: id.clone(), value: v, to: to.clone().context("a lock names an address")?, ts_ms: *ts_ms, mint_tx: None, minted_ms: None });
                    }
                    "held" => {
                        self.held.insert(id.clone(), Held { value: v, reason: reason.clone().unwrap_or_default(), refund_to: None, refunded: false });
                    }
                    "backing" | "change" => {}
                    k => bail!("unknown deposit kind {k}"),
                }
            }
            Event::Hold { id, reason, .. } => {
                let l = self.locks.remove(id).with_context(|| format!("hold of unknown lock {id}"))?;
                if l.minted_ms.is_some() {
                    bail!("hold of minted lock {id}");
                }
                self.held.insert(id.clone(), Held { value: l.value, reason: reason.clone(), refund_to: None, refunded: false });
            }
            Event::MintSent { id, tx, .. } => {
                self.locks.get_mut(id).with_context(|| format!("mint of unknown lock {id}"))?.mint_tx = Some(tx.clone());
            }
            Event::Minted { id, tx, ts_ms, .. } => {
                let l = self.locks.get_mut(id).with_context(|| format!("minted unknown lock {id}"))?;
                if tx.is_some() {
                    l.mint_tx = tx.clone();
                }
                l.minted_ms = Some(*ts_ms);
            }
            Event::Burn { id, amount, dest, block, ts_ms } => {
                if self.burns.contains_key(id) {
                    bail!("burn {id} twice in the ledger");
                }
                self.burns.insert(id.clone(), Burn { amount: num(amount)?, dest: dest.clone(), block: *block, ts_ms: *ts_ms, paid_ms: None, closed: None, merge_fees: 0 });
            }
            Event::BurnClosed { id, reason, .. } => {
                self.burns.get_mut(id).with_context(|| format!("close of unknown burn {id}"))?.closed = Some(reason.clone());
            }
            Event::Intent { for_id, merge, epoch, positions, nullifiers, cm_outs, amount, fee, ts_ms } => {
                if let Some(o) = &self.open {
                    // A rebuilt payment must spend the SAME notes: then at most one can ever land.
                    if o.for_id != *for_id || o.epoch != *epoch || o.positions != *positions {
                        bail!("a second payment opened while {} is in flight", o.for_id);
                    }
                }
                let mut first_outs = self.open.take().map(|o| o.first_outs).unwrap_or_default();
                first_outs.extend(cm_outs.first().cloned());
                self.open = Some(OpenIntent { for_id: for_id.clone(), merge: *merge, epoch: *epoch, positions: positions.clone(), nullifiers: nullifiers.clone(), cm_outs: cm_outs.clone(), amount: num(amount)?, fee: num(fee)?, ts_ms: *ts_ms, txid: None, first_outs });
            }
            Event::Sent { for_id, txid, .. } => {
                let o = self.open.as_mut().filter(|o| o.for_id == *for_id).with_context(|| format!("sent without an intent: {for_id}"))?;
                o.txid = Some(txid.clone());
            }
            Event::Landed { for_id, merge, ts_ms } => {
                let o = self.open.take().filter(|o| o.for_id == *for_id && o.merge == *merge).with_context(|| format!("landed without an intent: {for_id}"))?;
                if let Some(lock) = for_id.strip_prefix("refund:") {
                    if o.merge {
                        *self.merge_fees_refund.entry(lock.to_string()).or_default() += o.fee;
                    } else {
                        self.held.get_mut(lock).with_context(|| format!("refund of unknown deposit {lock}"))?.refunded = true;
                    }
                } else {
                    let b = self.burns.get_mut(for_id).with_context(|| format!("payout of unknown burn {for_id}"))?;
                    if o.merge {
                        b.merge_fees += o.fee;
                    } else {
                        b.paid_ms = Some(*ts_ms);
                    }
                }
            }
            Event::RefundAsked { id, to, .. } => {
                self.held.get_mut(id).with_context(|| format!("refund of unknown deposit {id}"))?.refund_to = Some(to.clone());
            }
        }
        Ok(())
    }

    /// Still owed for a burn: the amount minus merge fees already paid for it.
    pub fn unpaid_burns(&self) -> u128 {
        self.burns.values().filter(|b| b.paid_ms.is_none() && b.closed.is_none()).map(|b| b.amount.saturating_sub(b.merge_fees)).sum()
    }
    pub fn unminted(&self) -> u128 {
        self.locks.values().filter(|l| l.minted_ms.is_none()).map(|l| l.value).sum()
    }
    pub fn held(&self) -> u128 {
        self.held.iter().filter(|(_, h)| !h.refunded).map(|(id, h)| h.value.saturating_sub(self.merge_fees_refund.get(id).copied().unwrap_or(0))).sum()
    }
    /// Minted here minus burned (any burn lowers it; never below zero).
    pub fn outstanding(&self) -> u128 {
        let m: u128 = self.locks.values().filter(|l| l.minted_ms.is_some()).map(|l| l.value).sum();
        m.saturating_sub(self.burns.values().map(|b| b.amount).sum())
    }
    pub fn minted_since(&self, since_ms: u64) -> u128 {
        self.locks.values().filter(|l| l.minted_ms.is_some_and(|t| t >= since_ms)).map(|l| l.value).sum()
    }
}

pub struct Ledger {
    f: File,
    pub book: Book,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        let mut book = Book::default();
        if path.exists() {
            for (i, line) in BufReader::new(File::open(path)?).lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                // A line that does not parse is never skipped: that would forget a payment.
                let e: Event = serde_json::from_str(&line).with_context(|| format!("{} line {} does not parse; fix or restore it, nothing was changed", path.display(), i + 1))?;
                book.apply(&e).with_context(|| format!("{} line {}", path.display(), i + 1))?;
            }
        }
        let f = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { f, book })
    }

    /// Checked against the book first, then on disk, then in memory.
    pub fn record(&mut self, e: Event) -> Result<()> {
        let mut next = self.book.clone();
        next.apply(&e)?;
        let mut line = serde_json::to_string(&e)?;
        line.push('\n');
        self.f.write_all(line.as_bytes())?;
        self.f.sync_all()?;
        self.book = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep(id: &str, kind: &str, v: u128) -> Event {
        Event::Deposit { id: id.into(), epoch: 2, pos: 1, value: v.to_string(), kind: kind.into(), to: (kind == "lock").then(|| "0xaa".into()), reason: (kind == "held").then(|| "no memo".into()), ts_ms: 1 }
    }
    fn intent(for_id: &str, merge: bool, pos: Vec<u64>) -> Event {
        Event::Intent { for_id: for_id.into(), merge, epoch: 2, positions: pos, nullifiers: vec!["n".into()], cm_outs: vec!["c".into()], amount: "90".into(), fee: "10".into(), ts_ms: 5 }
    }

    #[test]
    fn the_book_follows_a_round_trip_and_replays_identically() {
        let dir = std::env::temp_dir().join(format!("sbv7-{}-{}", std::process::id(), crate::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ledger.jsonl");
        let mut l = Ledger::open(&p).unwrap();
        l.record(dep("a", "lock", 100)).unwrap();
        l.record(dep("b", "held", 7)).unwrap();
        l.record(dep("c", "backing", 1000)).unwrap();
        l.record(dep("d", "change", 5)).unwrap();
        assert_eq!((l.book.unminted(), l.book.held(), l.book.outstanding()), (100, 7, 0));
        l.record(Event::MintSent { id: "a".into(), tx: "0x1".into(), ts_ms: 2 }).unwrap();
        l.record(Event::Minted { id: "a".into(), tx: Some("0x1".into()), value: "100".into(), ts_ms: 3 }).unwrap();
        assert_eq!((l.book.unminted(), l.book.outstanding(), l.book.minted_since(3), l.book.minted_since(4)), (0, 100, 100, 0));
        l.record(Event::Burn { id: "t:0".into(), amount: "100".into(), dest: "d".into(), block: 9, ts_ms: 4 }).unwrap();
        assert_eq!((l.book.unpaid_burns(), l.book.outstanding()), (100, 0));
        l.record(intent("t:0", true, vec![1, 2])).unwrap();
        l.record(Event::Sent { for_id: "t:0".into(), txid: "x".into(), ts_ms: 6 }).unwrap();
        l.record(Event::Landed { for_id: "t:0".into(), merge: true, ts_ms: 7 }).unwrap();
        assert_eq!(l.book.unpaid_burns(), 90, "the merge fee came out of this payout");
        l.record(intent("t:0", false, vec![3])).unwrap();
        l.record(Event::Landed { for_id: "t:0".into(), merge: false, ts_ms: 8 }).unwrap();
        assert_eq!(l.book.unpaid_burns(), 0);
        l.record(Event::RefundAsked { id: "b".into(), to: "w".into(), ts_ms: 9 }).unwrap();
        let again = Ledger::open(&p).unwrap();
        assert_eq!(again.book, l.book);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn one_payment_at_a_time_and_a_rebuild_spends_the_same_notes() {
        let mut b = Book::default();
        for id in ["t:0", "t:1"] {
            b.apply(&Event::Burn { id: id.into(), amount: "100".into(), dest: "d".into(), block: 9, ts_ms: 4 }).unwrap();
        }
        b.apply(&intent("t:0", false, vec![4])).unwrap();
        assert!(b.apply(&intent("t:1", false, vec![5])).is_err(), "a second payment while one is open");
        assert!(b.apply(&intent("t:0", false, vec![5])).is_err(), "a rebuild with other notes could pay twice");
        b.apply(&intent("t:0", false, vec![4])).unwrap();
        assert_eq!(b.open.as_ref().unwrap().first_outs.len(), 2, "both builds are remembered");
    }

    #[test]
    fn duplicates_and_nonsense_are_refused_not_absorbed() {
        let mut b = Book::default();
        b.apply(&dep("a", "lock", 1)).unwrap();
        assert!(b.apply(&dep("a", "lock", 1)).is_err());
        assert!(b.apply(&Event::Minted { id: "zz".into(), tx: None, value: "1".into(), ts_ms: 1 }).is_err());
        b.apply(&Event::Minted { id: "a".into(), tx: None, value: "1".into(), ts_ms: 1 }).unwrap();
        assert!(b.apply(&Event::Hold { id: "a".into(), reason: "x".into(), ts_ms: 1 }).is_err(), "a minted lock can never be refunded");
        assert!(b.apply(&Event::Landed { for_id: "q".into(), merge: false, ts_ms: 1 }).is_err());
    }

    #[test]
    fn a_damaged_line_stops_the_program() {
        let dir = std::env::temp_dir().join(format!("sbv7d-{}-{}", std::process::id(), crate::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ledger.jsonl");
        std::fs::write(&p, "{\"ev\":\"minted\"").unwrap();
        assert!(Ledger::open(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"ev\":\"minted\"", "and the file is untouched");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
