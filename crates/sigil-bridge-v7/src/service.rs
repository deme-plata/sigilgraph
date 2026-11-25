//! One pass of the bridge, and what it tells the world.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use alloy::primitives::{Address, U256};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sigil_shield::note_v7::Digest4;

use crate::evm::{lock_u256, Evm};
use crate::ledger::{Event, Ledger};
use crate::memo::{meaning, Meaning, UNLOCK_MEMO};
use crate::policy::{choose_source, decide_mint, may_pay, Books, Caps, MintDecision, Source};
use crate::sigil::{is_v7_key, Node, Vault, FEE};
use crate::{fmt_sigil, now_ms, ONE, SHIFT};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub network: String,
    /// The first is read and paid through; a deposit counts only when ALL of them hold it.
    pub sigil_nodes: Vec<String>,
    /// Payments are handed to this node (a block-maker settles them at once; a follower passes them
    /// on slowly). Empty = the first of `sigil_nodes`.
    #[serde(default)]
    pub pay_node: String,
    pub evm_rpcs: Vec<String>,
    pub chain_id: u64,
    pub chain_name: String,
    pub token: String,
    pub token_symbol: String,
    /// First Polygon block to read burns from.
    pub start_block: u64,
    /// First pool generation to read.
    pub start_epoch: u32,
    pub log_chunk: u64,
    pub poll_secs: u64,
    /// A deposit is this old before it counts, whatever the certificate says.
    pub min_age_secs: u64,
    /// SIGIL, as decimals.
    pub min_lock_sigil: f64,
    pub per_lock_sigil: f64,
    pub outstanding_sigil: f64,
    pub per_day_sigil: f64,
    /// Public status file (served by the website). Empty = none.
    pub status_file: String,
}

fn glyphs(x: f64) -> u128 {
    (x * ONE as f64).round() as u128
}

impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        let p = dir.join("bridge.json");
        serde_json::from_str(&std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?).with_context(|| format!("{} does not parse", p.display()))
    }
    pub fn caps(&self) -> Caps {
        Caps { min_lock: glyphs(self.min_lock_sigil), per_lock: glyphs(self.per_lock_sigil), outstanding: glyphs(self.outstanding_sigil), per_day: glyphs(self.per_day_sigil) }
    }
}

pub fn read_seed(p: &Path) -> Result<[u8; 32]> {
    <[u8; 32]>::try_from(hex::decode(std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?.trim())?).map_err(|_| anyhow::anyhow!("{} is not a 32-byte seed", p.display()))
}

pub struct Bridge {
    pub dir: PathBuf,
    pub cfg: Config,
    pub nodes: Vec<Node>,
    pay: Node,
    pub vault: Vault,
    pub evm: Evm,
    pub ledger: Ledger,
    token: Address,
    cursor: u64,
    last_books: Option<Books>,
    last_error: Option<String>,
    waits: BTreeMap<String, String>,
    registered: bool,
}

impl Bridge {
    pub fn open(dir: &Path, with_key: bool) -> Result<Self> {
        let cfg = Config::load(dir)?;
        ensure!(!cfg.sigil_nodes.is_empty(), "no SIGIL node configured");
        let token: Address = cfg.token.parse().context("token address")?;
        let key = dir.join("minter.key");
        let evm = Evm::connect(&cfg.evm_rpcs, token, cfg.chain_id, with_key.then_some(key.as_path()))?;
        let vault = Vault::new(read_seed(&dir.join("vault.seed"))?, cfg.start_epoch);
        let ledger = Ledger::open(&dir.join("ledger.jsonl"))?;
        let cursor = match std::fs::read_to_string(dir.join("cursor.json")) {
            Ok(s) => serde_json::from_str::<Value>(&s)?["block"].as_u64().context("cursor.json names no block")?,
            Err(_) => cfg.start_block,
        };
        let pay = Node::new(if cfg.pay_node.is_empty() { &cfg.sigil_nodes[0] } else { &cfg.pay_node });
        Ok(Self { dir: dir.to_path_buf(), pay, nodes: cfg.sigil_nodes.iter().map(|u| Node::new(u)).collect(), cfg, vault, evm, ledger, token, cursor, last_books: None, last_error: None, waits: BTreeMap::new(), registered: false })
    }

    pub fn paused(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("PAUSE")).ok().map(|s| if s.trim().is_empty() { "paused by the operator".into() } else { s.trim().to_string() })
    }

    /// Something that must never happen did: stop paying until a person has looked.
    fn pause(&self, why: &str) -> Result<()> {
        eprintln!("!! STOPPED: {why}");
        std::fs::write(self.dir.join("PAUSE"), format!("stopped by itself at {}: {why}\n", now_ms()))?;
        Ok(())
    }

    /// The network and chain really are the configured ones.
    pub async fn check_worlds(&self) -> Result<()> {
        for n in self.nodes.iter().chain([&self.pay]) {
            let net = n.network()?;
            ensure!(net == self.cfg.network, "{} is on {net}, expected {}", n.url, self.cfg.network);
        }
        self.evm.check_chain().await?;
        ensure!(self.evm.decimals().await? == 18, "the token does not have 18 decimals");
        Ok(())
    }

    pub async fn pass(&mut self) -> Result<()> {
        let r = self.pass_inner().await;
        self.last_error = r.as_ref().err().map(|e| format!("{e:#}"));
        self.write_status().await;
        r
    }

    async fn pass_inner(&mut self) -> Result<()> {
        // 1. SIGIL: what was paid to the vault?
        self.vault.scan(&self.nodes[0])?;
        self.vault.settle(&self.nodes, self.cfg.min_age_secs * 1000)?;
        if !self.registered {
            self.registered = self.vault.registered(&self.nodes[0])?;
        }
        self.book_deposits()?;
        // 2. Polygon: what was burned?
        let latest = self.evm.latest().await?;
        let finalized = self.evm.finalized().await?.min(latest);
        self.book_burns(finalized).await?;
        // Burns that are visible but not final yet are already out of the supply: count them as owed.
        let pending: u128 = if latest >= self.cursor { self.evm.burns(self.cursor, latest, self.cfg.log_chunk).await?.iter().map(|b| u128::try_from(b.amount_wei / U256::from(SHIFT)).unwrap_or(u128::MAX)).fold(0u128, |a, b| a.saturating_add(b)) } else { 0 };
        let supply_wei = u128::try_from(self.evm.supply_at(latest).await?).context("supply does not fit")?;
        let books = Books { vault: self.vault.balance(), supply_wei, unpaid_burns: self.ledger.book.unpaid_burns() + pending, unminted_locks: self.ledger.book.unminted(), held: self.ledger.book.held() };
        self.last_books = Some(books.clone());
        if self.paused().is_some() {
            return Ok(());
        }
        // 3. Pay first, mint second.
        self.take_requests()?;
        self.payouts(&books)?;
        self.mints(&books).await
    }

    fn book_deposits(&mut self) -> Result<()> {
        let fresh: Vec<_> = self.vault.notes.values().filter(|n| n.is_final && !self.ledger.book.deposits.contains_key(&n.id())).cloned().collect();
        for n in fresh {
            let (kind, to, reason) = match meaning(&n.memo, self.token) {
                Meaning::Lock(a) => ("lock", Some(a.to_checksum(None)), None),
                Meaning::Backing => ("backing", None, None),
                Meaning::Change => ("change", None, None),
                Meaning::Held(why) => ("held", None, Some(why)),
            };
            if n.value == 0 && kind != "change" {
                continue;
            }
            eprintln!("+ {kind} {} SIGIL at {}/{} {}", fmt_sigil(n.value as u128), n.epoch, n.pos, reason.as_deref().unwrap_or(""));
            self.ledger.record(Event::Deposit { id: n.id(), epoch: n.epoch, pos: n.pos, value: n.value.to_string(), kind: kind.into(), to, reason, ts_ms: now_ms() })?;
        }
        Ok(())
    }

    async fn book_burns(&mut self, finalized: u64) -> Result<()> {
        if finalized < self.cursor {
            return Ok(());
        }
        // Read a bounded stretch per pass, so a long catch-up makes progress it can keep.
        let to = finalized.min(self.cursor + 5_000);
        for b in self.evm.burns(self.cursor, to, self.cfg.log_chunk).await? {
            if self.ledger.book.burns.contains_key(&b.id) {
                continue;
            }
            ensure!(self.evm.confirm_burn(&b).await?, "two providers do not agree on burn {} yet", b.id);
            let amount = u128::try_from(b.amount_wei / U256::from(SHIFT)).context("burn does not fit")?;
            eprintln!("+ burn {} → {} SIGIL to {}", b.id, fmt_sigil(amount), &b.dest[..16]);
            self.ledger.record(Event::Burn { id: b.id.clone(), amount: amount.to_string(), dest: b.dest.clone(), block: b.block, ts_ms: now_ms() })?;
            let close = if amount <= 5 * FEE {
                Some("too small to pay out (the network fee is 0.00001 SIGIL)")
            } else if b.dest == self.vault.wallet {
                Some("burned to the vault's own address")
            } else {
                None
            };
            if let Some(why) = close {
                self.ledger.record(Event::BurnClosed { id: b.id, reason: why.into(), ts_ms: now_ms() })?;
            }
        }
        self.cursor = to + 1;
        let tmp = self.dir.join("cursor.json.tmp");
        std::fs::write(&tmp, json!({ "block": self.cursor }).to_string())?;
        std::fs::rename(&tmp, self.dir.join("cursor.json"))?;
        Ok(())
    }

    /// `requests/refund-<lock id>` holding a SIGIL address = the operator asked for a refund.
    fn take_requests(&mut self) -> Result<()> {
        let d = self.dir.join("requests");
        let Ok(rd) = std::fs::read_dir(&d) else { return Ok(()) };
        for f in rd.flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            let Some(id) = name.strip_prefix("refund-") else { continue };
            let to = std::fs::read_to_string(f.path())?.trim().to_string();
            let ok = hex::decode(&to).is_ok_and(|b| b.len() == 32) && self.ledger.book.held.get(id).is_some_and(|h| !h.refunded && h.refund_to.is_none());
            if ok {
                self.ledger.record(Event::RefundAsked { id: id.into(), to, ts_ms: now_ms() })?;
            } else {
                eprintln!("! refund request {name} refused (unknown deposit, already asked, or not a SIGIL address)");
            }
            std::fs::remove_file(f.path())?;
        }
        Ok(())
    }

    fn payouts(&mut self, books: &Books) -> Result<()> {
        if self.ledger.book.open.is_some() && !self.finish_open()? {
            return Ok(());
        }
        // Owing more than the vault holds: whoever is paid first is paid with somebody else's
        // coins. A burn does not change what is owed (supply falls, unpaid burns rise), so a
        // healthy bridge is never stopped by this.
        if let Some(why) = may_pay(books) {
            let ids: Vec<String> = self.ledger.book.burns.iter().filter(|(_, b)| b.paid_ms.is_none() && b.closed.is_none()).map(|(id, _)| id.clone()).collect();
            for id in ids {
                self.waits.insert(id, why.clone());
            }
            return Ok(());
        }
        // Oldest first: (id, destination, owed)
        let mut jobs: Vec<(u64, String, String, u128)> = self.ledger.book.burns.iter().filter(|(_, b)| b.paid_ms.is_none() && b.closed.is_none()).map(|(id, b)| (b.ts_ms, id.clone(), b.dest.clone(), b.amount.saturating_sub(b.merge_fees))).collect();
        for (id, h) in &self.ledger.book.held {
            if let (Some(to), false) = (&h.refund_to, h.refunded) {
                let left = h.value.saturating_sub(self.ledger.book.merge_fees_refund.get(id).copied().unwrap_or(0));
                jobs.push((u64::MAX, format!("refund:{id}"), to.clone(), left));
            }
        }
        jobs.sort();
        for (_, id, dest, owed) in jobs {
            // A destination that cannot be paid yet must not block the others.
            if self.try_pay(&id, &dest, owed)? {
                return Ok(());
            }
        }
        Ok(())
    }

    fn keys_of(&self, dest: &str) -> Result<Option<(Digest4, String)>> {
        let mut seen = None;
        for n in &self.nodes {
            let Some(k) = n.receiving_keys(dest)? else { return Ok(None) };
            if let Some(s) = &seen {
                ensure!(*s == k, "two nodes name different receiving keys for {dest}");
            }
            seen = Some(k);
        }
        let Some((pk, enc)) = seen else { return Ok(None) };
        if !is_v7_key(&pk) {
            return Ok(None);
        }
        Ok(Some((Digest4::from_wire(&pk).map_err(|e| anyhow::anyhow!("{e}"))?, enc)))
    }

    /// Returns true when a payment was started.
    fn try_pay(&mut self, id: &str, dest: &str, owed: u128) -> Result<bool> {
        if owed <= FEE {
            bail!("{id}: {owed} glyphs owed is not payable");
        }
        let Some((pk, enc)) = self.keys_of(dest)? else {
            self.waits.insert(id.into(), "that SIGIL address has published no receiving key yet; open the wallet once and it is paid".into());
            return Ok(false);
        };
        let mut by: BTreeMap<u32, Vec<(u64, u64)>> = BTreeMap::new();
        for n in self.vault.unspent() {
            by.entry(n.epoch).or_default().push((n.pos, n.value));
        }
        let val = |e: u32, ps: &[u64]| ps.iter().map(|p| by[&e].iter().find(|x| x.0 == *p).map_or(0, |x| x.1 as u128)).sum::<u128>();
        let (epoch, positions, merge, outs) = match choose_source(&by, owed) {
            Source::NotEnough => {
                self.waits.insert(id.into(), format!("the vault holds {} spendable SIGIL right now", fmt_sigil(self.vault.balance())));
                return Ok(false);
            }
            Source::Pay { epoch, positions } => {
                let have = val(epoch, &positions);
                let memo = if id.starts_with("refund:") { "sigil-bridge/1 refund".to_string() } else { format!("{UNLOCK_MEMO} {}", &id[..id.len().min(90)]) };
                let outs = [(u64::try_from(owed - FEE)?, pk, enc, memo), self.vault.own_out(u64::try_from(have - owed)?)];
                (epoch, positions, false, outs)
            }
            Source::Merge { epoch, positions } => {
                let have = val(epoch, &positions);
                ensure!(have > FEE && owed > 3 * FEE, "{id}: not worth a merge");
                let outs = [self.vault.own_out(u64::try_from(have - FEE)?), self.vault.own_out(0)];
                (epoch, positions, true, outs)
            }
        };
        self.send(id, epoch, positions, merge, owed, &outs)?;
        Ok(true)
    }

    fn send(&mut self, id: &str, epoch: u32, positions: Vec<u64>, merge: bool, owed: u128, outs: &[(u64, Digest4, String, String); 2]) -> Result<()> {
        let pay = self.vault.build(&self.nodes[0], epoch, &positions, outs)?;
        // On disk BEFORE it leaves: a crash after this line can only re-send the same notes.
        self.ledger.record(Event::Intent { for_id: id.into(), merge, epoch, positions, nullifiers: pay.nullifiers, cm_outs: pay.cm_outs, amount: owed.to_string(), fee: FEE.to_string(), ts_ms: now_ms() })?;
        let r = self.pay.post("/v1/shielded_send", &pay.body)?;
        match r["txid"].as_str() {
            Some(t) => {
                eprintln!("→ {} {id}: tx {t}", if merge { "merge for" } else { "paying" });
                self.ledger.record(Event::Sent { for_id: id.into(), txid: t.into(), ts_ms: now_ms() })
            }
            None => {
                eprintln!("! {id}: the node did not take the payment: {}", r["error"].as_str().unwrap_or("no reason"));
                Ok(())
            }
        }
    }

    /// Follow the payment in flight. Returns true when it is finished and the next may start.
    fn finish_open(&mut self) -> Result<bool> {
        let o = self.ledger.book.open.clone().context("no open payment")?;
        let spent = self.nodes[0].nullifiers()?;
        let gone = o.nullifiers.iter().filter(|n| hex::decode(n).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()).is_some_and(|b| spent.contains(&b))).count();
        if gone == o.nullifiers.len() {
            // Any build of this payment may be the one that landed (they spend the same notes).
            let mut have = false;
            for cm in &o.first_outs {
                have |= self.nodes[0].get(&format!("/v1/shielded/has?cm={cm}"))?["present"] == true;
            }
            if !have {
                self.pause(&format!("the notes for {} are spent but none of our payments for it is on chain: someone else may hold the vault seed", o.for_id))?;
                return Ok(false);
            }
            self.vault.forget_spent();
            self.vault.scan(&self.nodes[0])?;
            eprintln!("✓ {} {}", o.for_id, if o.merge { "merge landed" } else { "PAID" });
            self.ledger.record(Event::Landed { for_id: o.for_id.clone(), merge: o.merge, ts_ms: now_ms() })?;
            self.waits.remove(&o.for_id);
            // The change note has to be seen and final before it can be spent again.
            return Ok(false);
        }
        if gone != 0 {
            self.pause(&format!("only {gone} of {} notes for {} are spent", o.nullifiers.len(), o.for_id))?;
            return Ok(false);
        }
        let age = now_ms().saturating_sub(o.ts_ms);
        let status = match &o.txid {
            Some(t) => self.pay.tx_status(t).unwrap_or_default().0,
            None => "unsent".into(),
        };
        let retry = match status.as_str() {
            "rejected" | "unsent" => age > 15_000,
            "applied" => false,
            _ => age > 300_000,
        };
        if !retry {
            return Ok(false);
        }
        eprintln!("· {}: {status} after {} s; building it again from the SAME notes", o.for_id, age / 1000);
        let dest = match o.for_id.strip_prefix("refund:") {
            Some(l) => self.ledger.book.held.get(l).and_then(|h| h.refund_to.clone()),
            None => self.ledger.book.burns.get(&o.for_id).map(|b| b.dest.clone()),
        }.context("the payment in flight has no destination")?;
        let have: u128 = o.positions.iter().map(|p| self.vault.notes.get(&(o.epoch, *p)).map_or(0, |n| n.value as u128)).sum();
        ensure!(have > 0, "the notes of the payment in flight are not scanned yet");
        let outs = if o.merge {
            [self.vault.own_out(u64::try_from(have - FEE)?), self.vault.own_out(0)]
        } else {
            let Some((pk, enc)) = self.keys_of(&dest)? else { return Ok(false) };
            let memo = if o.for_id.starts_with("refund:") { "sigil-bridge/1 refund".to_string() } else { format!("{UNLOCK_MEMO} {}", &o.for_id[..o.for_id.len().min(90)]) };
            [(u64::try_from(o.amount - FEE)?, pk, enc, memo), self.vault.own_out(u64::try_from(have - o.amount)?)]
        };
        self.send(&o.for_id, o.epoch, o.positions.clone(), o.merge, o.amount, &outs)?;
        Ok(false)
    }

    async fn mints(&mut self, books: &Books) -> Result<()> {
        let mut todo: Vec<_> = self.ledger.book.locks.values().filter(|l| l.minted_ms.is_none()).cloned().collect();
        todo.sort_by_key(|l| (l.ts_ms, l.id.clone()));
        for l in todo {
            let key = lock_u256(&l.id)?;
            if self.evm.used_lock(key).await? {
                self.ledger.record(Event::Minted { id: l.id.clone(), tx: l.mint_tx.clone(), value: l.value.to_string(), ts_ms: now_ms() })?;
                eprintln!("✓ lock {} minted", &l.id[..16]);
                self.waits.remove(&l.id);
                continue;
            }
            let day = self.ledger.book.minted_since(now_ms().saturating_sub(86_400_000));
            match decide_mint(l.value, books, &self.cfg.caps(), self.ledger.book.outstanding(), day) {
                MintDecision::Hold(why) => {
                    eprintln!("· lock {} held: {why}", &l.id[..16]);
                    self.ledger.record(Event::Hold { id: l.id.clone(), reason: why, ts_ms: now_ms() })?;
                }
                MintDecision::Wait(why) => {
                    self.waits.insert(l.id.clone(), why);
                }
                MintDecision::Mint => {
                    if self.evm.operator().await? != self.evm.minter {
                        self.waits.insert(l.id.clone(), "the token has not named this bridge as its operator yet".into());
                        return Ok(());
                    }
                    let to: Address = l.to.parse()?;
                    let wei = U256::from(l.value) * U256::from(SHIFT);
                    let tx = self.evm.mint(to, wei, key).await.with_context(|| format!("mint of lock {}", &l.id[..16]))?;
                    self.ledger.record(Event::MintSent { id: l.id.clone(), tx: format!("{tx:#x}"), ts_ms: now_ms() })?;
                    eprintln!("→ mint {} SIGIL to {} tx {tx:#x}", fmt_sigil(l.value), l.to);
                    match self.evm.wait_receipt(tx, 90).await? {
                        Some(true) => {
                            self.ledger.record(Event::Minted { id: l.id.clone(), tx: Some(format!("{tx:#x}")), value: l.value.to_string(), ts_ms: now_ms() })?;
                            eprintln!("✓ lock {} minted", &l.id[..16]);
                            self.waits.remove(&l.id);
                        }
                        Some(false) => bail!("mint {tx:#x} reverted"),
                        None => bail!("mint {tx:#x} has no receipt after 90 s; the next pass asks the token"),
                    }
                }
            }
        }
        Ok(())
    }

    async fn write_status(&self) {
        if let Err(e) = self.write_status_inner().await {
            eprintln!("! status: {e:#}");
        }
    }

    pub async fn status(&self) -> Result<Value> {
        let b = &self.ledger.book;
        let caps = self.cfg.caps();
        let mut why: Vec<String> = Vec::new();
        if let Some(p) = self.paused() {
            why.push(p);
        }
        if !self.registered {
            why.push("the vault address is not published on SIGIL yet".into());
        }
        let op = self.evm.operator().await.ok();
        if op != Some(self.evm.minter) {
            why.push("the Polygon token has not named this bridge as its operator yet".into());
        }
        let gas = self.evm.gas_balance().await.unwrap_or_default();
        if gas < U256::from(20_000_000_000_000_000u128) {
            why.push("the minter has no POL for network fees".into());
        }
        let books = self.last_books.clone();
        match &books {
            None => why.push("starting".into()),
            Some(k) if k.surplus() < 0 => why.push(format!("the vault is {} SIGIL short of what is owed", fmt_sigil(k.surplus().unsigned_abs()))),
            _ => {}
        }
        if let Some(e) = &self.last_error {
            why.push(format!("last pass failed: {e}"));
        }
        let mut locks: Vec<Value> = b.locks.values().map(|l| json!({
            "id": l.id, "amount": l.value.to_string(), "to": l.to, "state": if l.minted_ms.is_some() { "minted" } else if l.mint_tx.is_some() { "minting" } else { "waiting" },
            "tx": l.mint_tx, "ts_ms": l.ts_ms, "minted_ms": l.minted_ms, "note": self.waits.get(&l.id),
        })).collect();
        locks.extend(b.held.iter().map(|(id, h)| json!({ "id": id, "amount": h.value.to_string(), "state": if h.refunded { "refunded" } else { "held" }, "note": h.reason })));
        locks.sort_by_key(|v| std::cmp::Reverse(v["ts_ms"].as_u64().unwrap_or(0)));
        locks.truncate(40);
        let mut burns: Vec<Value> = b.burns.iter().map(|(id, x)| json!({
            "id": id, "amount": x.amount.to_string(), "state": if x.paid_ms.is_some() { "paid" } else if x.closed.is_some() { "closed" } else { "waiting" },
            "ts_ms": x.ts_ms, "paid_ms": x.paid_ms, "note": x.closed.clone().or_else(|| self.waits.get(id).cloned()),
        })).collect();
        burns.sort_by_key(|v| std::cmp::Reverse(v["ts_ms"].as_u64().unwrap_or(0)));
        burns.truncate(40);
        let k = books.unwrap_or_default();
        Ok(json!({
            "ok": true, "version": 1, "network": self.cfg.network, "testnet": true,
            "active": why.is_empty(), "why_not": why,
            "vault": self.vault.wallet, "chain": self.cfg.chain_name, "chain_id": self.cfg.chain_id,
            "token": self.token.to_checksum(None), "symbol": self.cfg.token_symbol, "minter": self.evm.minter.to_checksum(None), "minter_gas_wei": gas.to_string(),
            "limits": { "min": caps.min_lock.to_string(), "per_transfer": caps.per_lock.to_string(), "outstanding": caps.outstanding.to_string(), "per_day": caps.per_day.to_string() },
            "used": { "outstanding": b.outstanding().to_string(), "minted_24h": b.minted_since(now_ms().saturating_sub(86_400_000)).to_string() },
            "books": { "vault": k.vault.to_string(), "wrapped_supply": k.supply().to_string(), "unpaid_burns": k.unpaid_burns.to_string(), "waiting_deposits": k.unminted_locks.to_string(), "held_deposits": k.held.to_string(), "surplus": k.surplus().to_string() },
            "unit": "glyphs (1 SIGIL = 10000000000)", "unlocated": self.vault.unlocated,
            "deposits": locks, "withdrawals": burns, "polygon_block": self.cursor, "ts_ms": now_ms(),
        }))
    }

    async fn write_status_inner(&self) -> Result<()> {
        let v = self.status().await?;
        let mut targets = vec![self.dir.join("status.json")];
        if !self.cfg.status_file.is_empty() {
            targets.push(PathBuf::from(&self.cfg.status_file));
        }
        for t in targets {
            let tmp = t.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_string_pretty(&v)?)?;
            std::fs::rename(&tmp, &t)?;
        }
        Ok(())
    }
}
