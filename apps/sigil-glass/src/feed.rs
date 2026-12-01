//! Asking the node, again and again, off the window's thread — and turning the answers
//! into one `Frame`: everything the window shows, as plain words and numbers.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::api::{self, Client};
use crate::view::{self, Verdict};

pub const PUBLIC_NODE: &str = "https://sigilgraph.org";
pub const OWN_NODE: &str = "http://127.0.0.1:18181";
/// sigil-top's own little server (the [W] wallet), which relays `/v1` to its node.
pub const SIGIL_TOP: &str = "http://127.0.0.1:9800";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The node to ask; empty = find one (this machine first, then the public one).
    pub endpoint: String,
    /// A second node to cross-check the first against; empty = none.
    pub witness: String,
    pub watch: String,
    pub mask: bool,
    /// The size the window was last left at, in its own units (0 = never set, use the default).
    pub win_w: f32,
    pub win_h: f32,
    /// The page the window was last on (0 = Overview); it reopens there next time.
    pub page: i32,
    /// Where the window was last left, in physical pixels, and whether a place was ever saved.
    /// Restored only when it still lands on a screen, so a window never opens where it can't be seen.
    pub win_x: i32,
    pub win_y: i32,
    pub win_placed: bool,
    /// The reader's own names for miners, by `view::label_key`. Theirs alone: kept here,
    /// shown here, sent nowhere. A miner goes on reporting its own name to its node.
    pub names: std::collections::BTreeMap<String, String>,
}

impl Config {
    fn path() -> Option<std::path::PathBuf> {
        let base = if cfg!(windows) {
            std::env::var_os("APPDATA").map(std::path::PathBuf::from)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        };
        base.map(|b| b.join("sigil-glass").join("config.json"))
    }

    pub fn load() -> Config {
        Self::path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = Self::path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(p, serde_json::to_vec_pretty(self).unwrap_or_default());
        }
    }
}

/// What the window's thread and the asking threads share.
#[derive(Default)]
pub struct Shared {
    pub cfg: Mutex<Config>,
    /// Bumped when the nodes to ask change: every thread starts over.
    pub generation: AtomicU64,
    /// The heartbeat, and how far the node's clock is from ours (ms, ours minus theirs).
    pub pulse: Mutex<(view::Pulse, i64)>,
    /// An address the user asked to look at, not answered yet.
    pub watch: Mutex<Option<String>>,
    /// The latest full hashes, for "copy" in the command palette.
    pub latest: Mutex<Latest>,
}

#[derive(Default, Clone)]
pub struct Latest {
    pub height: u64,
    pub order_hash: String,
    pub spine_hash: String,
}

/// How many dots the Privacy page draws for all notes ever made (ui/app.slint draws the same number).
pub const CROWD_DOTS: u64 = 300;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PeerRow {
    pub id: String,
    pub place: String,
    pub seen: String,
    pub fresh: f32,
    pub height: String,
    pub behind: String,
    pub progress: f32,
    pub angle: f32,
    pub orbit: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MinerRow {
    pub wallet: String,
    /// The whole address, for looking it up; `wallet` is its short form for a row.
    pub full: String,
    /// The name the miner reports.
    pub rig: String,
    /// The name shown: the reader's own for this miner if they gave one, else `rig`.
    pub name: String,
    /// Which miner a name of the reader's belongs to (`view::label_key`).
    pub key: String,
    pub named: bool,
    pub rate: String,
    pub unit: String,
    pub share: f32,
    pub kind: String,
    pub shielded: bool,
    pub seen: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpochRow {
    pub epoch: i32,
    pub notes: String,
    pub fill: f32,
    pub anchor: String,
    pub open: bool,
}

/// Everything the window shows after one round of asking.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub online: bool,
    pub endpoint: String,
    pub remote: bool,
    pub network: String,
    pub problem: String,
    pub height: String,
    pub sealed_height: String,
    pub sealed_n: u64,
    /// Whether the node said where the seal is (now, or a moment ago). False: show it as unknown.
    pub seal_known: bool,
    /// Whether the node said who its peers are. False: the counts are unknown, not 0.
    pub peers_known: bool,
    /// The node's first answer: only the quick questions have been asked so far.
    pub first: bool,
    /// Whether the node said who is mining. False: the figures are unknown, not 0.
    pub miners_known: bool,
    pub gap: String,
    pub pace: String,
    pub sentence: String,
    pub gate: String,
    pub committee: i32,
    pub quorum: i32,
    pub votes: i32,
    pub order_hash: String,
    pub spine_hash: String,
    pub cells: Vec<view::Cell>,
    pub lanes: i32,
    pub producers: i32,
    /// (name, value, empty)
    pub roots: Vec<(String, String, bool)>,
    pub supply: String,
    /// Since this window opened: blocks that arrived, SIGIL minted, and how long that is.
    pub since_blocks: String,
    pub since_minted: String,
    /// When the height shown was read: seconds on the window's clock (0 at opening). The
    /// window counts from it how old its picture is.
    pub read_at: f32,
    pub cap: String,
    pub minted: f32,
    pub minted_pct: String,
    pub supply_open: String,
    pub supply_shielded: String,
    pub pool_share: f32,
    pub pool_share_pct: String,
    pub hashrate: String,
    pub hashrate_unit: String,
    pub hash_bars: Vec<f32>,
    /// One per bar: "150 MH/s · 3 h ago".
    pub hash_notes: Vec<String>,
    /// Five marks for the time axis, oldest to newest.
    pub hash_axis: Vec<String>,
    pub hash_low: String,
    pub hash_high: String,
    pub live_miners: i32,
    pub shares: String,
    pub blocks_mined: String,
    pub rejects: String,
    /// How many of all shares were refused, as a share (the signal; the raw count alone says little).
    pub reject_rate: String,
    pub miners: Vec<MinerRow>,
    pub shielded: f32,
    pub shielded_pct: String,
    pub shield_keys: String,
    pub notes_total: String,
    /// Notes made minus spends seen, the share of notes spent (0..1), and how many notes one dot of the crowd stands for.
    pub notes_unspent: String,
    pub spent_share: f32,
    pub crowd_unit: String,
    pub nullifiers: String,
    pub locked: String,
    pub epochs: Vec<EpochRow>,
    pub peers: Vec<PeerRow>,
    pub peer_count: i32,
    pub synced_peers: i32,
    pub mesh: String,
    pub node_id: String,
    pub witness: i32,
    pub witness_title: String,
    pub witness_detail: String,
    pub witness_host: String,
    pub limits: Vec<String>,
    /// Some when an address was looked up this round: (state 2 ok / 3 failed, balance, note).
    pub watched: Option<(i32, String, String)>,
}

/// What is remembered between rounds.
#[derive(Default)]
struct Memory {
    rate: view::Rate,
    witness: view::Witness,
    supply: Option<api::Supply>,
    topology: Option<api::Topology>,
    shielded: Option<api::Shielded>,
    history: Vec<api::HashPoint>,
    slow_at: Option<Instant>,
    history_at: Option<Instant>,
    /// The first height and the first total supply (glyphs) this window saw, to count from.
    first_tip: Option<u64>,
    first_total: Option<f64>,
    cert: Kept<api::Certificate>,
    integrity: Kept<api::Integrity>,
    miners: Kept<api::Miners>,
    recent: Kept<api::Recent>,
    /// Rounds this node has answered. The first one asks only the four quick questions,
    /// so that there is something to show as soon as possible; the rest follows at once.
    answered: u32,
    /// Whether the round after the first answer has been started without the usual pause.
    hurried: bool,
}

/// The last good answer to one question. A node on a poor line answers some questions and
/// not others, differently every round; the last answer stands in for a short while, so the
/// window does not flicker. After that the answer is unknown — and is shown as unknown,
/// never as zero.
struct Kept<T>(Option<(T, Instant)>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Kept(None)
    }
}

/// How long a node may miss every round before the window says it does not answer.
const SILENT_AFTER: Duration = Duration::from_secs(6);

impl<T: Clone> Kept<T> {
    const FOR: Duration = Duration::from_secs(30);

    /// Whether the last good answer came no more than `within` before `asked`.
    fn newer_than(&self, within: Duration, asked: Instant) -> bool {
        self.0.as_ref().is_some_and(|(_, at)| asked.saturating_duration_since(*at) < within)
    }

    fn or_last<E>(&mut self, fresh: Result<T, E>) -> Option<T> {
        match fresh {
            Ok(v) => {
                self.0 = Some((v.clone(), Instant::now()));
                Some(v)
            }
            Err(_) => self.0.as_ref().filter(|(_, at)| at.elapsed() < Self::FOR).map(|(v, _)| v.clone()),
        }
    }
}

fn is_remote(base: &str) -> bool {
    !(base.contains("127.0.0.1") || base.contains("localhost") || base.contains("[::1]"))
}

/// The first of these that answers: the user's choice, a node on this machine, sigil-top, the public node.
pub fn find_node(wanted: &str) -> String {
    if !wanted.trim().is_empty() {
        return wanted.trim().trim_end_matches('/').to_string();
    }
    for base in [OWN_NODE, SIGIL_TOP] {
        if Client::new(base).health().is_ok() {
            return base.to_string();
        }
    }
    PUBLIC_NODE.to_string()
}

/// One round: ask, remember, and say what to show. `started` is when the window opened.
fn round(node: &Client, second: Option<&Client>, mem: &mut Memory, started: Instant, shared: &Shared) -> Frame {
    let mut f = Frame { endpoint: node.host(), remote: is_remote(&node.base), cap: "21,000,000".into(), ..Default::default() };
    // When this round began. A node that fails slowly can take many seconds over one round,
    // and that time must not count as silence.
    let asked = Instant::now();
    // One after another, on purpose: asked at the same time, 7 rounds of 8 failed whole
    // against sigil-top's own port on Windows, against 2 of 8 this way. (Why is not settled;
    // that port drops connections whose request is not in at once, which four at a time may
    // make more likely.)
    // The seal is asked for last, after the blocks it is held against. Read first, every
    // block in the list was newer than it on a slow node, and the Chain page called all of
    // them "not yet sealed" beside a line saying "sealed at the tip". Read last, a block
    // marked sealed is sealed, and one marked "not yet" was not when the seal was read.
    // When each answer came is kept: the chain moves on between them.
    let recent = node.recent(48);
    let integrity = node.integrity();
    let integrity_at = Instant::now();
    let miners = node.miners();
    let miners_at = Instant::now();
    let cert = node.certificate();
    let cert_at = Instant::now();
    let (cert_fresh, integrity_fresh, miners_fresh) = (cert.is_ok(), integrity.is_ok(), miners.is_ok());
    if let (Err(e), Err(_)) = (&cert, &integrity) {
        // One missed round is not a dead node: a node on a poor line misses rounds all the
        // time, and dimming the whole window each time says more than is known. Only when it
        // has been silent for a while is it said to not answer.
        if !mem.cert.newer_than(SILENT_AFTER, asked) && !mem.integrity.newer_than(SILENT_AFTER, asked) {
            f.problem = format!("{} does not answer: {e}", node.host());
            return f;
        }
    }
    f.online = true;
    // The first answer is shown as it is, before the slower questions (supply, peers, the
    // shielded pool, the hashrate's history, the second node) are asked: those are seven
    // more, and a window that says "asking" all that while has nothing to show for the four
    // answers it already has. What is not asked yet is shown as not known.
    let first = mem.answered == 0;
    mem.answered += 1;
    let now = Instant::now();
    if !first && mem.slow_at.is_none_or(|t| now.duration_since(t) > Duration::from_secs(12)) {
        mem.slow_at = Some(now);
        mem.supply = node.supply().ok().or(mem.supply.take());
        mem.topology = node.topology().ok().or(mem.topology.take());
        mem.shielded = node.shielded().ok().or(mem.shielded.take());
    }
    if !first && mem.history_at.is_none_or(|t| now.duration_since(t) > Duration::from_secs(60)) {
        mem.history_at = Some(now);
        if let Ok(h) = node.hashrate() {
            mem.history = h;
        }
    }

    // Each question on its own: answered now, answered a moment ago, or not known.
    let cert = mem.cert.or_last(cert);
    let seal_known = cert.is_some();
    let cert = cert.unwrap_or_default();
    let integrity = mem.integrity.or_last(integrity).unwrap_or_default();
    let miners = mem.miners.or_last(miners);
    let miners_known = miners.is_some();
    let miners = miners.unwrap_or_default();
    let recent = mem.recent.or_last(recent);
    let from_integrity = integrity.height.or(integrity.applied_height).unwrap_or(0);
    let from_miners = miners.height.saturating_sub(1);
    let tip = from_integrity.max(from_miners).max(cert.height);
    // When the height that became the tip was read, if it is of this round.
    let tip_at = if tip == from_integrity && integrity_fresh {
        Some(integrity_at)
    } else if tip == from_miners && miners_fresh {
        Some(miners_at)
    } else if cert_fresh {
        Some(cert_at)
    } else {
        None
    };
    // The pace is blocks over time, and the time is when the height was read — not when
    // this round was done with its other questions, which against a slow node is many
    // seconds later and made a chain at 8 blocks a second read as 4.
    let rate = mem.rate.push(tip_at.unwrap_or_else(Instant::now).saturating_duration_since(started).as_secs_f64(), tip);
    // After one look there is no pace yet; it is shown as not measured, never as 0.
    let rate = mem.rate.measured().then_some(rate);
    f.read_at = tip_at.unwrap_or(asked).saturating_duration_since(started).as_secs_f32();
    // How long after the height the seal was read — when both are of this round. Against a
    // node taking seconds over each answer the chain moves on by tens of blocks in that
    // time, and the two cannot be held against each other as they stand.
    // The height here is the chain's own (not the seal's, which is the later reading and
    // would always be "at the tip" of itself).
    let chain = from_integrity.max(from_miners);
    let chain_at = if chain == from_integrity && integrity_fresh {
        Some(integrity_at)
    } else if chain == from_miners && miners_fresh {
        Some(miners_at)
    } else {
        None
    };
    let lag = match chain_at {
        Some(t) if cert_fresh => cert_at.saturating_duration_since(t).as_secs_f64(),
        _ => 0.0,
    };
    let gap = view::seal_gap(chain.max(if chain == 0 { cert.height } else { 0 }), cert.height, lag, rate);
    // Since this window opened: how far the chain has come in that time.
    if tip > 0 {
        let first = *mem.first_tip.get_or_insert(tip);
        f.since_blocks = view::int(tip.saturating_sub(first));
    }
    f.height = view::int(tip);
    f.seal_known = seal_known;
    f.sealed_height = if seal_known { view::int(cert.height) } else { "—".into() };
    f.sealed_n = cert.height;
    f.gap = match gap {
        _ if !seal_known => "the node did not say".into(),
        None => "how far behind: not measured yet".into(),
        // Read apart, the two heights shown are not of the same moment: say that the seal
        // was read later, or the distance beside the two numbers reads as a mistake.
        Some(n) if lag >= 0.75 => format!(
            "{} · read {:.0} s after the height",
            match n {
                0 => "about at the tip".to_string(),
                1 => "about 1 block behind".to_string(),
                n => format!("about {} blocks behind", view::int(n)),
            },
            lag
        ),
        Some(0) => "at the tip".into(),
        Some(1) => "1 block behind".into(),
        Some(n) => format!("{} blocks behind", view::int(n)),
    };
    f.pace = rate.map(|r| format!("{r:.1}")).unwrap_or_else(|| "—".into());
    f.gate = if cert.gate.is_empty() { "—".into() } else { cert.gate.clone() };
    f.committee = cert.committee_size as i32;
    f.quorum = cert.quorum as i32;
    f.votes = cert.votes.len() as i32;
    f.order_hash = cert.order_hash.clone();
    f.spine_hash = cert.spine_block_hash.clone();
    *shared.latest.lock().unwrap() = Latest { height: tip, order_hash: cert.order_hash.clone(), spine_hash: cert.spine_block_hash.clone() };

    let blocks = recent.map(|r| r.blocks).unwrap_or_default();
    let blocks_known = !blocks.is_empty();
    f.cells = view::weave(&blocks, 40);
    f.lanes = f.cells.iter().map(|c| c.lane + 1).max().unwrap_or(1) as i32;
    let mut producers: Vec<&str> = f.cells.iter().map(|c| c.producer.as_str()).collect();
    producers.sort();
    producers.dedup();
    f.producers = producers.len() as i32;

    let r = &integrity.roots;
    f.roots = [("WALLETS", &r.wallet_state_root), ("SHIELDED POOL", &r.shielded_pool_root), ("DEX", &r.dex_state_root), ("EVENTS", &r.event_log_root), ("CONTRACTS", &r.contract_state_root)]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(n, v)| (n.to_string(), v.clone(), v.bytes().all(|b| b == b'0')))
        .collect();

    // What was minted = what is held in the open + what is in the shielded pool. Shown only
    // when both are known: the open part alone would read as "all of it" and be wrong.
    if let (Some(s), Some(pool)) = (&mem.supply, &mem.shielded) {
        let (total, of_cap, hidden) = view::issued(s.native_supply, pool.value_locked, s.max_supply);
        f.supply = view::sigil(total, 0);
        let first = *mem.first_total.get_or_insert(total);
        f.since_minted = view::sigil((total - first).max(0.0), 2);
        f.cap = view::sigil(s.max_supply, 0);
        f.minted = of_cap as f32;
        f.minted_pct = view::pct(of_cap * 100.0);
        f.supply_open = view::sigil(s.native_supply, 0);
        f.supply_shielded = view::sigil(pool.value_locked, 0);
        f.pool_share = hidden as f32;
        f.pool_share_pct = view::pct(hidden * 100.0);
    }

    let (rate_text, unit) = view::hps(miners.net_hps);
    f.hashrate = rate_text;
    f.hashrate_unit = unit.into();
    f.live_miners = miners.live_miners as i32;
    let acc_shares = miners.shares_accepted;
    let rej_shares: u64 = miners.rejects.iter().map(|r| r.1 as u64).sum();
    f.shares = view::int(acc_shares);
    f.blocks_mined = view::int(miners.blocks_accepted);
    f.rejects = view::int(rej_shares);
    // the rate is what a miner actually watches — a bare count of refusals says little
    f.reject_rate = {
        let total = acc_shares + rej_shares;
        if total == 0 {
            String::new()
        } else if rej_shares == 0 {
            "none refused".into()
        } else {
            let pct = rej_shares as f64 / total as f64 * 100.0;
            if pct < 0.1 { "under 0.1% of shares".into() } else { format!("{pct:.1}% of shares") }
        }
    };
    // The reader's own names for miners, as they stand now (the window may have changed them).
    let names = shared.cfg.lock().unwrap().names.clone();
    f.miners = miners
        .miners
        .iter()
        .map(|m| {
            let (rate, unit) = view::hps(m.hash_rate);
            let key = view::label_key(&m.wallet, &m.rig);
            let own = names.get(&key).cloned();
            MinerRow {
                wallet: view::short(&m.wallet, 8, 6),
                full: m.wallet.clone(),
                rig: m.rig.clone(),
                named: own.is_some(),
                name: own.unwrap_or_else(|| m.rig.clone()),
                key,
                rate,
                unit: unit.into(),
                share: if miners.net_hps > 0.0 { (m.hash_rate / miners.net_hps).clamp(0.0, 1.0) as f32 } else { 0.0 },
                kind: m.kind.clone(),
                shielded: m.shielded,
                seen: view::ago(m.last_seen_secs_ago),
            }
        })
        .collect();
    let values: Vec<f64> = mem.history.iter().map(|p| p.hashrate).collect();
    let (bars, lo, hi) = view::bars(&values, 96);
    f.hash_bars = bars;
    let points: Vec<(u64, f64)> = mem.history.iter().map(|p| (p.timestamp, p.hashrate)).collect();
    let notes = view::bar_notes(&points, 96, now_ms() / 1000);
    // Five marks under the chart, from its oldest bar to its newest.
    if let Some(last) = notes.len().checked_sub(1) {
        // The newest bar is still filling: on an axis that is "now", whatever its last reading's age.
        f.hash_axis = (0..5).map(|k| (k, notes[last * k / 4].1.clone())).map(|(k, t)| if k == 4 || t == "now" { "now".to_string() } else { format!("{t} ago") }).collect();
    }
    f.hash_notes = notes.into_iter().map(|(v, t)| if t == "now" { format!("{v} · now") } else { format!("{v} · {t} ago") }).collect();
    if !values.is_empty() {
        let (l, lu) = view::hps(lo);
        let (h, hu) = view::hps(hi);
        f.hash_low = format!("{l} {lu}");
        f.hash_high = format!("{h} {hu}");
    }
    f.shielded = (miners.shielded_hps_pct / 100.0).clamp(0.0, 1.0) as f32;
    f.shielded_pct = view::pct(miners.shielded_hps_pct);
    f.shield_keys = view::int(miners.registered_shield_keys);
    f.miners_known = miners_known;
    if !miners_known {
        // not answered is not "nobody is mining"
        f.hashrate = "—".into();
        f.hashrate_unit = String::new();
        f.shares = "—".into();
        f.blocks_mined = "—".into();
        f.rejects = "—".into();
        f.reject_rate = String::new();
        f.shielded_pct = "—".into();
    }

    if let Some(s) = &mem.shielded {
        f.network = s.network.clone();
        f.nullifiers = view::int(s.nullifiers);
        f.locked = view::sigil(s.value_locked, 0);
        if f.shield_keys == "0" {
            f.shield_keys = view::int(s.registered);
        }
        let cap = s.capacity.max(1) as f32;
        let mut epochs: Vec<EpochRow> = s
            .sealed_epochs
            .iter()
            .filter(|e| e.notes > 0)
            .map(|e| EpochRow { epoch: e.epoch as i32, notes: view::int(e.notes), fill: e.notes as f32 / cap, anchor: view::short(&e.anchor, 6, 4), open: false })
            .collect();
        let mut total: u64 = s.sealed_epochs.iter().map(|e| e.notes).sum();
        if let Some(e) = &s.v7 {
            total += e.notes;
            epochs.push(EpochRow { epoch: e.epoch as i32, notes: view::int(e.notes), fill: e.notes as f32 / cap, anchor: view::short(&e.anchor, 6, 4), open: true });
        }
        f.notes_total = view::int(total);
        f.epochs = epochs;
        // The crowd: every note ever made, and how many of them a spend has used up. One
        // spend uses one note, so the rest are still unspent — which ones, nobody can tell.
        f.notes_unspent = view::int(total.saturating_sub(s.nullifiers));
        f.spent_share = if total > 0 { (s.nullifiers as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
        f.crowd_unit = view::int(total.div_ceil(CROWD_DOTS).max(1));
    }

    f.peers_known = mem.topology.is_some();
    if let Some(t) = &mem.topology {
        f.mesh = t.mesh_quality.clone();
        f.node_id = t.self_node_id.clone();
        f.peer_count = t.peers.len() as i32;
        let wall = now_ms();
        f.peers = t
            .peers
            .iter()
            .map(|p| {
                let age = wall.saturating_sub(p.last_seen_ms) / 1000;
                let place = view::place(&p.multiaddr);
                let h = t.peer_heights.get(&p.peer_id).copied();
                let (behind, progress) = match h {
                    Some(h) if tip.saturating_sub(h) <= 128 => ("at the tip".to_string(), 1.0),
                    Some(h) => {
                        let b = tip.saturating_sub(h);
                        // a small gap reads best as blocks; past a few thousand, an exact
                        // seven-digit count is just noise — how long behind is clearer
                        let text = match rate {
                            Some(r) if r > 0.1 && b >= 5_000 => format!("about {} behind", view::ago((b as f64 / r) as u64)),
                            _ => format!("{} blocks behind", view::int(b)),
                        };
                        (text, (h as f64 / tip.max(1) as f64).clamp(0.0, 0.995) as f32)
                    }
                    None => ("height not announced".to_string(), 0.5),
                };
                let seed = p.peer_id.bytes().fold(0u32, |a, b| a.wrapping_mul(131).wrapping_add(b as u32));
                PeerRow {
                    id: format!("…{}", &p.peer_id[p.peer_id.len().saturating_sub(8)..]),
                    place: place.into(),
                    seen: view::ago(age),
                    fresh: (1.0 - age as f32 / 600.0).clamp(0.0, 1.0),
                    height: h.map(view::int).unwrap_or_else(|| "—".into()),
                    behind,
                    progress,
                    angle: (seed % 360) as f32,
                    orbit: match place {
                        "the node's machine" => 0,
                        "private network" => 1,
                        _ => 2,
                    },
                }
            })
            .collect();
        // Two peers whose names put them at the same place on a ring would be drawn on top
        // of each other; move those apart (more degrees on the inner ring, which is smaller).
        for (orbit, gap) in [(0, 18.0), (1, 14.0), (2, 11.0)] {
            let on: Vec<usize> = (0..f.peers.len()).filter(|&i| f.peers[i].orbit == orbit).collect();
            let places: Vec<f32> = on.iter().map(|&i| f.peers[i].angle).collect();
            for (k, a) in view::spread(&places, gap).into_iter().enumerate() {
                f.peers[on[k]].angle = a;
            }
        }
        f.synced_peers =f.peers.iter().filter(|p| p.progress > 0.999).count() as i32;
    }

    // The second witness.
    if seal_known {
        mem.witness.ours(&cert);
    }
    let verdict = match second {
        None => Verdict::Alone,
        Some(other) if first => {
            f.witness_host = other.host();
            Verdict::Waiting("the second node has not been asked yet".to_string())
        }
        Some(other) => {
            f.witness_host = other.host();
            match other.certificate() {
                Ok(c) => {
                    mem.witness.theirs(&c);
                    mem.witness.verdict()
                }
                Err(e) => Verdict::Unreachable(format!("{} does not answer: {e}", other.host())),
            }
        }
    };
    (f.witness, f.witness_title, f.witness_detail) = match &verdict {
        Verdict::Alone => (0, "One node".to_string(), "Only one node is being asked, so there is nothing to compare it with. Name a second node under Wallet → Which nodes to ask.".to_string()),
        Verdict::Unreachable(why) => (1, "No answer".to_string(), format!("{why} — so nothing is cross-checking what the first node says right now.")),
        Verdict::Waiting(why) => (1, "Comparing…".to_string(), format!("Not comparable yet: {why}.")),
        Verdict::Agree { height, exact } => (
            2,
            "2 nodes agree".to_string(),
            format!(
                "Both commit to the same order of blocks at height {}{}.",
                view::int(*height),
                if *exact { ", and the same height was seen on both with the same block" } else { "" }
            ),
        ),
        Verdict::Disagree { height, ours, theirs } => (
            3,
            "Nodes DISAGREE".to_string(),
            format!("At height {} this node says {} and the other says {}. One of them is on another history — do not trust either until you know which.", view::int(*height), view::short(ours, 10, 6), view::short(theirs, 10, 6)),
        ),
    };

    f.sentence = view::sentence(
        rate,
        seal_known.then_some((gap, cert.gate.as_str(), cert.committee_size)),
        f.peers_known.then_some(f.peer_count as u64),
        miners_known.then_some(miners.shielded_hps_pct),
    );
    // On the first answer the rest is missing because it was not asked, not because the
    // node kept quiet: say that, for the moment it lasts.
    f.first = first;
    if first {
        f.sentence = f.sentence.replace("the rest the node did not answer", "the rest not asked yet");
    }
    f.limits = view::limits(cert.committee_size, &cert.gate, producers.len(), &verdict, f.remote);
    // A limit is a claim too: not one about a seal or about blocks the node did not show.
    if !seal_known {
        f.limits.retain(|l| !l.starts_with("Finality is signed by one key"));
    }
    if !blocks_known {
        f.limits.retain(|l| !l.starts_with("Every recent block came from one producer"));
    }

    // An address the user asked about.
    if let Some(addr) = shared.watch.lock().unwrap().take() {
        let a = addr.trim().to_lowercase();
        f.watched = Some(if a.len() != 64 || !a.bytes().all(|b| b.is_ascii_hexdigit()) {
            (3, String::new(), "That is not a SIGIL address: it should be 64 characters, 0–9 and a–f.".into())
        } else {
            match node.balance(&a) {
                Ok(b) => (2, view::sigil(b.balance, 4), format!("Held in the open by {} at height {}. Anything it holds shielded is not in this number, and cannot be.", view::short(&a, 8, 6), view::int(tip))),
                Err(e) => (3, String::new(), format!("The node could not say: {e}")),
            }
        });
    }
    f
}

/// Keep asking and hand every frame to `show`, until the process ends.
pub fn run(shared: Arc<Shared>, started: Instant, show: impl Fn(Frame) + Send + 'static) {
    std::thread::Builder::new()
        .name("glass-ask".into())
        .spawn(move || {
            let mut generation = u64::MAX;
            let mut node = Client::new(PUBLIC_NODE);
            let mut second: Option<Client> = None;
            let mut mem = Memory::default();
            loop {
                let g = shared.generation.load(Ordering::Acquire);
                if g != generation {
                    generation = g;
                    let cfg = shared.cfg.lock().unwrap().clone();
                    let base = find_node(&cfg.endpoint);
                    // With no second node named: cross-check a node of your own against the public one.
                    let other = if !cfg.witness.trim().is_empty() {
                        Some(cfg.witness.trim().trim_end_matches('/').to_string())
                    } else if base != PUBLIC_NODE {
                        Some(PUBLIC_NODE.to_string())
                    } else {
                        None
                    };
                    second = other.filter(|o| *o != base).map(|o| Client::new(&o));
                    node = Client::new(&base);
                    mem = Memory::default();
                    *shared.pulse.lock().unwrap() = Default::default();
                    events(shared.clone(), node.clone(), g);
                }
                show(round(&node, second.as_ref(), &mut mem, started, &shared));
                // About 1.5 s between rounds; sooner when the user asked for something, and
                // no pause at all after a node's first answer — that round left the slower
                // questions out, and the next one asks them.
                let pause = if mem.answered == 1 && !mem.hurried {
                    mem.hurried = true;
                    0
                } else {
                    15
                };
                for _ in 0..pause {
                    if shared.generation.load(Ordering::Acquire) != generation || shared.watch.lock().unwrap().is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
        .expect("thread");
}

/// Follow the node's live events for as long as `generation` holds: every block's own
/// arrival time feeds the heartbeat. A stream that ends is opened again.
fn events(shared: Arc<Shared>, node: Client, generation: u64) {
    let _ = std::thread::Builder::new().name("glass-events".into()).spawn(move || {
        // How many attempts in a row brought nothing. A node without live events is asked
        // less and less often (2 s, 10 s, 30 s, then every minute): each attempt holds a
        // connection to it, and a small node has few to give.
        let mut empty = 0u32;
        while shared.generation.load(Ordering::Acquire) == generation {
            let mut heard = false;
            let _ = node.events(|ev| {
                heard = true;
                if ev.kind == "tip" && ev.ts_ms > 0 {
                    let mut p = shared.pulse.lock().unwrap();
                    // How far apart the clocks are: the smallest gap seen is the closest to the truth.
                    let gap = now_ms() as i64 - ev.ts_ms as i64;
                    if p.1 == 0 || gap.abs() < p.1.abs() {
                        p.1 = gap;
                    }
                    p.0.tip(ev.height, ev.ts_ms);
                }
                shared.generation.load(Ordering::Acquire) == generation
            });
            empty = if heard { 0 } else { empty + 1 };
            for _ in 0..events_pause(empty) {
                if shared.generation.load(Ordering::Acquire) != generation {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

/// Seconds to wait before opening the live events again, after `empty` attempts in a row
/// that brought nothing (0: the last one did bring events, and merely ended).
fn events_pause(empty: u32) -> u64 {
    match empty {
        0 | 1 => 2,
        2 => 10,
        3 => 30,
        _ => 60,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_without_live_events_is_asked_less_and_less() {
        assert_eq!([0, 1, 2, 3, 4, 50].map(events_pause), [2, 2, 10, 30, 60, 60]);
    }

    #[test]
    fn the_last_good_answer_stands_in_for_a_missed_one_for_a_while() {
        let mut k: Kept<u32> = Kept::default();
        assert_eq!(k.or_last(Err::<u32, ()>(())), None, "never answered: not known");
        assert!(!k.newer_than(SILENT_AFTER, Instant::now()));
        assert_eq!(k.or_last(Ok::<u32, ()>(7)), Some(7));
        assert_eq!(k.or_last(Err::<u32, ()>(())), Some(7), "one missed round: the last answer stands");
        assert!(k.newer_than(SILENT_AFTER, Instant::now()));
        // silence is counted to when the round began, not to when its slow failures were all in
        assert!(!k.newer_than(SILENT_AFTER, Instant::now() + Duration::from_secs(20)));
        // an old answer is no answer
        if let Some(long_ago) = Instant::now().checked_sub(Duration::from_secs(31)) {
            k.0 = Some((7, long_ago));
            assert_eq!(k.or_last(Err::<u32, ()>(())), None);
            assert!(!k.newer_than(SILENT_AFTER, Instant::now()));
        }
    }

    #[test]
    fn the_node_on_this_machine_is_not_someone_elses() {
        assert!(!is_remote(OWN_NODE) && !is_remote(SIGIL_TOP) && !is_remote("http://localhost:18181"));
        assert!(is_remote(PUBLIC_NODE) && is_remote("http://10.77.0.5:18181"));
        assert_eq!(find_node(" https://example.org/ "), "https://example.org", "a named node is used as named");
    }

    #[test]
    fn settings_survive_being_written_and_read() {
        let names = [("60ab/rig-1".to_string(), "attic rig".to_string())].into_iter().collect();
        let c = Config { endpoint: "http://127.0.0.1:18181".into(), witness: PUBLIC_NODE.into(), watch: "ab".repeat(32), mask: true, win_w: 1280.0, win_h: 800.0, page: 4, win_x: 120, win_y: 80, win_placed: true, names };
        let back: Config = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        // settings written before miners could be named have no "names": they still load, with none
        let old: Config = serde_json::from_str(r#"{"endpoint":"x","witness":"","watch":"","mask":false}"#).unwrap();
        assert!(old.names.is_empty() && old.endpoint == "x");
        assert_eq!(serde_json::from_str::<Config>("{}").unwrap(), Config::default(), "an old or empty file is fine");
    }
}
