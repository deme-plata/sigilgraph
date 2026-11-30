//! What a SIGIL node says about itself, over its money API (`/v1/*`).
//!
//! Every type here mirrors one answer of the node, read-only. Nothing in SIGIL Glass
//! signs, sends or holds a key: it looks. Fields the node may leave out default to
//! empty, so an older or newer node never makes the window fail — it shows less.
//!
//! The shapes were taken from the live g3 node on 2026-11-27 (`tests/fixtures/*.json`
//! are those answers, byte for byte) and are parsed in the tests below.

use std::collections::HashMap;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// One SIGIL is 10^10 glyphs (a mined 2.8765 SIGIL reads 28,765,200,947 glyphs).
pub const GLYPHS_PER_SIGIL: f64 = 1e10;

/// The node writes big amounts as strings ("1237318239033356"); small ones as numbers.
fn num<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    })
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Supply {
    #[serde(deserialize_with = "num")]
    pub native_supply: f64,
    #[serde(deserialize_with = "num")]
    pub max_supply: f64,
    /// Percent of the cap minted (0.589 = 0.589 %).
    pub minted_pct: f64,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Peer {
    pub peer_id: String,
    pub multiaddr: String,
    pub connected_since_ms: u64,
    pub last_seen_ms: u64,
    pub agent_version: String,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Topology {
    pub self_node_id: String,
    pub peer_count: u64,
    pub mesh_quality: String,
    pub topics: Vec<String>,
    pub peers: Vec<Peer>,
    /// The height each peer last announced (a peer far below the tip is still syncing).
    pub peer_heights: HashMap<String, u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Certificate {
    pub bft: bool,
    pub certified_at_ms: u64,
    pub committee_size: u64,
    /// How the height was sealed: "solo" (one signer), a quorum, or the depth rule.
    pub gate: String,
    pub height: u64,
    /// The node's rolling commitment to the order of blocks: two nodes on the same
    /// chain show the same one.
    pub order_hash: String,
    pub quorum: u64,
    pub spine_block_hash: String,
    pub votes: Vec<Value>,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Roots {
    pub wallet_state_root: String,
    pub dex_state_root: String,
    pub event_log_root: String,
    pub contract_state_root: String,
    pub shielded_pool_root: String,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Integrity {
    pub applied_height: Option<u64>,
    pub finalized_height: Option<u64>,
    pub height: Option<u64>,
    pub unapplied_finalized_gap: u64,
    pub roots: Roots,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Miner {
    pub wallet: String,
    pub rig: String,
    pub hash_rate: f64,
    pub last_seen_secs_ago: u64,
    pub kind: String,
    pub shielded: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Miners {
    pub height: u64,
    pub net_hps: f64,
    pub live_miners: u64,
    pub blocks_accepted: u64,
    pub shares_accepted: u64,
    pub queued_solves: u64,
    /// (reason, how many) for shares the node refused.
    pub rejects: Vec<(String, f64)>,
    pub miners: Vec<Miner>,
    pub shielded_hps: f64,
    /// Percent of the hashrate that mines to a shielded address.
    pub shielded_hps_pct: f64,
    pub registered_shield_keys: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct HashPoint {
    pub timestamp: u64,
    pub hashrate: f64,
    pub miners: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Epoch {
    pub anchor: String,
    pub epoch: u64,
    pub notes: u64,
    #[serde(deserialize_with = "num")]
    pub value_locked: f64,
}

/// The shielded pool as anyone may see it: how many notes exist and how many were
/// spent — never whose, never how much each.
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Shielded {
    pub network: String,
    pub capacity: u64,
    pub nullifiers: u64,
    pub registered: u64,
    pub sealed_epochs: Vec<Epoch>,
    /// The epoch being filled now.
    pub v7: Option<Epoch>,
    #[serde(deserialize_with = "num")]
    pub value_locked: f64,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Block {
    pub hash: Vec<u8>,
    pub parent: Vec<u8>,
    pub merge_parents: Vec<Vec<u8>>,
    pub height: u64,
    pub producer: Vec<u8>,
    pub is_blue: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Recent {
    pub blocks: Vec<Block>,
    pub k: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Balance {
    pub wallet: String,
    #[serde(deserialize_with = "num")]
    pub balance: f64,
}

/// One line of the node's live event stream (`/v1/events`, server-sent events).
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Event {
    pub kind: String,
    pub height: u64,
    pub ts_ms: u64,
}

/// Read an answer. The node wraps most answers as `{"ok":true,"data":{…}}` and a few
/// not at all; `inner` names a further key to step into (the certificate's).
pub fn parse<T: DeserializeOwned>(body: &str, inner: Option<&str>) -> Result<T, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
    if v.get("ok") == Some(&Value::Bool(false)) {
        let why = v.get("error").or(v.get("reason")).and_then(Value::as_str).unwrap_or("the node said no");
        return Err(why.to_string());
    }
    let mut at = match v.get("data") {
        Some(d) if d.is_object() => d,
        _ => &v,
    };
    if let Some(k) = inner {
        at = at.get(k).ok_or_else(|| format!("no `{k}` in the answer"))?;
    }
    serde_json::from_value(at.clone()).map_err(|e| e.to_string())
}

/// `data: {…}` lines of an event stream, as events (other lines — `event:`, `id:`,
/// keep-alives — carry nothing this needs).
pub fn parse_event_line(line: &str) -> Option<Event> {
    serde_json::from_str(line.strip_prefix("data:")?.trim()).ok()
}

/// How long the live-events answer may say nothing before it is given up.
const EVENTS_SILENCE: Duration = Duration::from_secs(20);

/// How many times a question that failed at once is asked again (after 120 ms, 240 ms,
/// 360 ms, 480 ms). Against a node that drops half its connections, two more tries left one
/// question in eight unanswered; four leave about one in thirty.
const RETRIES: u32 = 4;

/// A node to ask. `base` is like `http://127.0.0.1:18181` or `https://sigilgraph.org`.
#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    pub base: String,
}

impl Client {
    pub fn new(base: &str) -> Client {
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("sigil-glass/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .build()
            .expect("http client");
        Client { http, base: base.trim_end_matches('/').to_string() }
    }

    pub fn host(&self) -> String {
        self.base.split("://").nth(1).unwrap_or(&self.base).to_string()
    }

    fn get(&self, path: &str) -> Result<String, String> {
        // Some nodes drop a connection at once, with no answer. sigil-top's own port does on
        // Windows, about half the time: its listener is non-blocking, the connection it
        // accepts inherits that there, and its first read fails when the request is not in
        // yet (sent 300 ms after connecting, 1 request in 20 was answered; sent at once, 7 in
        // 20). Asking again gets through. Only what fails at once is asked again: a node that
        // is slow is not made to wait twice.
        let url = format!("{}{path}", self.base);
        let mut again = 0;
        let (code, body) = loop {
            let answer = self.http.get(&url).send().and_then(|r| {
                let code = r.status();
                r.text().map(|body| (code, body))
            });
            match answer {
                Ok(a) => break a,
                Err(e) if again < RETRIES && !e.is_timeout() => {
                    again += 1;
                    std::thread::sleep(Duration::from_millis(120 * again as u64));
                }
                Err(e) => return Err(short(&e)),
            }
        };
        // A follower answers 503 for what only a producer knows; the body says why.
        if !code.is_success() && !body.trim_start().starts_with('{') {
            return Err(format!("HTTP {}", code.as_u16()));
        }
        Ok(body)
    }

    pub fn health(&self) -> Result<(), String> {
        self.get("/v1/health").map(|_| ())
    }
    pub fn supply(&self) -> Result<Supply, String> {
        parse(&self.get("/v1/supply")?, None)
    }
    pub fn topology(&self) -> Result<Topology, String> {
        parse(&self.get("/v1/network/topology")?, None)
    }
    pub fn certificate(&self) -> Result<Certificate, String> {
        parse(&self.get("/v1/finality/certificate")?, Some("certificate"))
    }
    pub fn integrity(&self) -> Result<Integrity, String> {
        parse(&self.get("/v1/integrity")?, None)
    }
    pub fn miners(&self) -> Result<Miners, String> {
        parse(&self.get("/v1/mining/miners")?, None)
    }
    pub fn hashrate(&self) -> Result<Vec<HashPoint>, String> {
        parse(&self.get("/v1/mining/hashrate/history")?, Some("history"))
    }
    pub fn shielded(&self) -> Result<Shielded, String> {
        parse(&self.get("/v1/shielded/anchor")?, None)
    }
    pub fn recent(&self, limit: usize) -> Result<Recent, String> {
        parse(&self.get(&format!("/v1/dagknight/recent?limit={limit}"))?, None)
    }
    pub fn balance(&self, wallet: &str) -> Result<Balance, String> {
        parse(&self.get(&format!("/v1/balance?wallet={wallet}"))?, None)
    }

    /// Follow the node's live events until the connection ends or `on` says stop.
    pub fn events(&self, mut on: impl FnMut(Event) -> bool) -> Result<(), String> {
        use std::io::BufRead;
        // This answer never ends on purpose, so the limit is on silence, not on the whole of
        // it: the first word, and then each further piece, must come within this time. A
        // node that accepts the request and never says anything (sigil-top's own port does)
        // would otherwise be held on to for ever: a connection and a thread of the node's,
        // taken by a request that brings nothing.
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("sigil-glass/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(4))
            .timeout(EVENTS_SILENCE)
            .build()
            .map_err(|e| short(&e))?;
        let r = http.get(format!("{}/v1/events", self.base)).header("accept", "text/event-stream").send().map_err(|e| short(&e))?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        for line in std::io::BufReader::new(r).lines() {
            let line = line.map_err(|e| e.to_string())?;
            if let Some(ev) = parse_event_line(&line) {
                if !on(ev) {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// An HTTP error in a few words (never the whole chain of causes, never a URL with a wallet in it).
fn short(e: &reqwest::Error) -> String {
    // SIGIL_GLASS_DEBUG=1 prints the whole chain of causes (without the URL) to stderr.
    if std::env::var_os("SIGIL_GLASS_DEBUG").is_some() {
        use std::error::Error;
        let mut line = format!("[sigil-glass] http: connect={} timeout={}", e.is_connect(), e.is_timeout());
        let mut cause = e.source();
        while let Some(c) = cause {
            line.push_str(&format!(" <- {c}"));
            cause = c.source();
        }
        eprintln!("{line}");
    }
    {
        use std::error::Error;
        let mut cause = e.source();
        while let Some(c) = cause {
            if c.to_string().contains("certificate") {
                return "its certificate is not trusted on this computer".into();
            }
            cause = c.source();
        }
    }
    if e.is_timeout() && e.is_connect() {
        "no answer in time (is the node running?)".into()
    } else if e.is_connect() {
        "no answer (is the node running?)".into()
    } else if e.is_timeout() {
        "the node took too long to answer".into()
    } else {
        "the connection broke".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../tests/fixtures/", $name, ".json"))
        };
    }

    #[test]
    fn the_live_nodes_answers_are_read() {
        let s: Supply = parse(fixture!("supply"), None).unwrap();
        assert!(s.native_supply > 1.2e15 && s.max_supply == 2.1e17, "{s:?}");
        assert!((s.native_supply / s.max_supply * 100.0 - s.minted_pct).abs() < 1e-6, "the node's percent is of the cap");
        assert_eq!(s.max_supply / GLYPHS_PER_SIGIL, 21_000_000.0, "21 million SIGIL");

        let c: Certificate = parse(fixture!("certificate"), Some("certificate")).unwrap();
        assert!(c.height > 26_000_000 && c.order_hash.len() == 64 && c.spine_block_hash.len() == 64);
        assert_eq!((c.gate.as_str(), c.committee_size, c.quorum, c.votes.len()), ("solo", 1, 1, 1));

        let i: Integrity = parse(fixture!("integrity"), None).unwrap();
        assert!(i.applied_height.unwrap() >= i.finalized_height.unwrap());
        assert_eq!(i.roots.wallet_state_root.len(), 64);
        assert_eq!(i.roots.shielded_pool_root.len(), 64);

        let t: Topology = parse(fixture!("topology"), None).unwrap();
        assert_eq!(t.peers.len() as u64, t.peer_count);
        assert!(t.topics.iter().all(|x| x.starts_with("/sigil/g3/")), "{:?}", t.topics);
        assert!(t.peers.iter().any(|p| t.peer_heights.contains_key(&p.peer_id)));

        let m: Miners = parse(fixture!("miners"), None).unwrap();
        assert_eq!(m.miners.len() as u64, m.live_miners);
        assert!(m.net_hps > 1e8 && m.shielded_hps_pct == 100.0 && m.registered_shield_keys > 1000);
        assert_eq!(m.rejects[0].0, "stale_height");

        let h: Vec<HashPoint> = parse(fixture!("hashrate"), Some("history")).unwrap();
        assert_eq!(h.len(), 1440, "a point a minute, a day of them");
        assert!(h.windows(2).all(|w| w[0].timestamp < w[1].timestamp));

        let sh: Shielded = parse(fixture!("anchor"), None).unwrap();
        assert_eq!((sh.network.as_str(), sh.capacity), ("sigil-g3", 32768));
        assert_eq!(sh.sealed_epochs.len(), 3);
        let now = sh.v7.unwrap();
        assert!(now.epoch == 3 && now.notes > 0 && now.notes < sh.capacity && now.anchor.len() == 64);

        let r: Recent = parse(fixture!("recent"), None).unwrap();
        assert_eq!(r.blocks.len(), 200);
        assert!(r.blocks.iter().all(|b| b.hash.len() == 32 && b.parent.len() == 32 && b.producer.len() == 32));
        assert!(r.blocks.windows(2).all(|w| w[1].parent == w[0].hash), "each block names the one before it");

        let b: Balance = parse(fixture!("balance"), None).unwrap();
        assert!(b.wallet.len() == 64 && b.balance > 0.0);
    }

    #[test]
    fn a_no_from_the_node_is_an_error_and_missing_fields_are_empty() {
        assert_eq!(parse::<Supply>(r#"{"ok":false,"reason":"a window needs two samples"}"#, None), Err("a window needs two samples".into()));
        assert!(parse::<Supply>("<html>502</html>", None).unwrap_err().starts_with("not JSON"));
        assert!(parse::<Certificate>(r#"{"ok":true}"#, Some("certificate")).is_err());
        // A node that knows less: what it leaves out is empty, not a failure.
        let m: Miners = parse(r#"{"ok":true,"data":{"net_hps":5.0}}"#, None).unwrap();
        assert_eq!((m.net_hps, m.live_miners, m.miners.len()), (5.0, 0, 0));
        let i: Integrity = parse(r#"{"height":null}"#, None).unwrap();
        assert_eq!(i.height, None, "a node that does not know its tip says so");
    }

    #[test]
    fn the_event_stream_is_read_line_by_line() {
        let got: Vec<Event> = fixture!("events").lines().filter_map(parse_event_line).collect();
        assert!(got.len() > 20);
        assert!(got.iter().any(|e| e.kind == "tip") && got.iter().any(|e| e.kind == "certificate"));
        assert!(got.iter().all(|e| e.height > 26_000_000 && e.ts_ms > 1_700_000_000_000));
        assert_eq!(parse_event_line("event: tip"), None);
        assert_eq!(parse_event_line(": keep-alive"), None);
    }
}
