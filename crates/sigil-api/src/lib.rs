//! sigil-api — the braid node's money API.
//!
//! A proper axum surface (the Quillon `q-api-server` pattern), annotated with
//! flux-api's `#[api]` so an OpenAPI 3.1 spec + typed TS/Python/Rust/Go SDKs
//! generate for free — the thing plain axum lacks. Replaces the hand-rolled
//! `sigil-rpcd` HTTP once it serves the full money surface.
//!
//! Design borrowed from Quillon (file:line refs in the port notes):
//!   * uniform `ApiResponse<T> { ok, data, error, ts }` envelope,
//!   * intrinsic auth — a `SignedTx` carries its own ed25519 signature, verified
//!     on every node (`verify_signature`), no server-trust bypass (Quillon's
//!     `send_signed` model, which suits sigil-tx's already-client-signed txs),
//!   * tower middleware tuned for money: concurrency cap, timeout, CORS, body limit,
//!   * reads (`balance`, `supply`) are open; mutations require a valid signature.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flux_search::{SearchEngine, SearchQuery};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use sigil_narwhal_mempool::MempoolBackend;
use sigil_state::{SigilState, WalletId, MAX_SUPPLY, NATIVE};
use sigil_tx::{SigilTx, SignedTx};

pub mod mining;
use mining::{MinerKind, MiningBridge, SubmitOutcome};

/// Where each minted block's miner slice actually went. Exists because the
/// "producer wallet takes ~94% while miners take ~0%" failure has now happened
/// twice and both times was invisible to every existing metric. See the
/// module doc.
pub mod attribution;

/// Durable hashrate/miner-count time series backing the wallet's Network
/// Power modal timeframe selector (24h/7d/30d/1y/all) — see module docs.
pub mod mining_history;
use mining_history::MiningHistoryStore;

pub mod send;
use send::SendBridge;

pub mod bridge;
/// The bridge vault's SHIELDED identity — see the module docs for why the lock had to
/// stop being a transparent `Send` (consensus retired those) and become a `Shield` into a
/// vault-owned note.
pub mod bridge_vault;
use bridge::BridgeBridge;

pub mod usds_bridge;
use usds_bridge::UsdsBridgeBridge;

pub mod dex;
use dex::DexBridge;

pub mod usds;
use usds::UsdsBridge;

pub mod eth;

pub mod dagknight;
/// SIGIL-Nation: citizen attestation + welfare claims (dev-fee financed).
pub mod aether;
pub mod court;
/// The K-gauge, computed by the node and published with its inputs — see the module docs.
pub mod kgauge;
/// The last block height this node applied — see the module docs for why it is not the mining tip.
pub mod height;
pub mod nation;
/// PV-1 private transfers: shield / shielded-send / unshield.
pub mod shielded;
/// Push delivery of settlement: event bus, SSE, long-poll wait, signed webhooks.
pub mod events;
pub mod sync_queue;
/// Signed ACCEPTANCE receipts returned synchronously by the submit paths.
/// Acceptance is not settlement — read that module's docs before using it.
pub mod receipt;
/// Where each connected peer really is (this machine / another / behind a relay), from the
/// machine's own socket table — never from the address alone (2026-11-30).
pub mod peer_place;
use dagknight::DagSnapshotBridge;

/// Shared braid state the API reads/writes. `state` is published by the producer
/// after each block-apply (a consistent read snapshot); `mempool` is the SAME
/// `Arc<MempoolBackend>` the producer pulls txs from when it mints the next
/// block — not a coincidence of construction, but the whole point of
/// `MempoolBackend` existing (SIGIL_BRAIDPOOL_v1_1.md Phase B): both crates
/// holding the SAME handle makes it structurally impossible for a transaction
/// accepted here to land somewhere the producer never looks. `mining` is the
/// seam the producer publishes its frontier into and pops verified solves from.
#[derive(Clone)]
pub struct AppState {
    pub mempool: Arc<MempoolBackend>,
    pub state: Arc<RwLock<SigilState>>,
    /// The newest finality certificate this node adopted (Phase 3, 2026-09-08), as the
    /// JSON a client can VERIFY: height, spine block hash, order hash and every
    /// validator's Ed25519 vote. `None` until the gate has raised the line once.
    pub finality: Arc<RwLock<Option<serde_json::Value>>>,
    /// The certified tip signed with the producer's SQIsign L5 key (tip-proof flavor
    /// `SqiSignBlob`, P4.1), refreshed at most once a second — see `/v1/finality/tip-proof`.
    pub tip_proof: Arc<RwLock<Option<serde_json::Value>>>,
    /// The push side of settlement (2026-09-12): every tx status change the shielded
    /// bridge records, every certificate the gate adopts and every tip the producer
    /// publishes goes through here to `/v1/events`, `/v1/transactions/:hash/wait`
    /// and the webhook dispatcher. See the `events` module docs.
    pub events: Arc<events::EventBus>,
    /// Registered settlement webhooks (in RAM, bounded, TTL) — `/v1/webhooks`.
    pub webhooks: Arc<events::WebhookRegistry>,
    pub mining: Arc<MiningBridge>,
    /// The node's user-writable flux-aether artifact store — what the SIGIL OS
    /// terminal reads and writes. Lives in `<base>/aether-user`, deliberately
    /// NOT the chain snapshot dir; see the `aether` module docs.
    pub aether: Arc<aether::AetherStore>,
    /// The wallet-authenticated send queue — see `send` module docs. The
    /// producer drains it once per tick, same shape as `mining`.
    pub send: Arc<SendBridge>,
    /// The shielded-transaction queue — private transfers. Same drain contract as
    /// `send`; see the `shielded` module docs for why its spends carry no signature.
    pub shielded: Arc<shielded::ShieldedBridge>,
    /// The SIGIL <-> Polygon lock/unlock bridge — see `bridge` module docs.
    /// Same "always constructed, inert without traffic" shape; drained by
    /// the producer alongside `send`.
    pub bridge: Arc<BridgeBridge>,
    /// The wallet-authenticated swap / add-liquidity / remove-liquidity
    /// queue — see `dex` module docs. Same shape as `send`/`bridge`; drained
    /// by the producer alongside them.
    pub dex: Arc<DexBridge>,
    /// The wallet-authenticated USDS mint/redeem queue — see `usds` module
    /// docs. Same shape as `dex`; drained by the producer alongside it.
    pub usds: Arc<UsdsBridge>,
    /// The USDS <-> Polygon lock/unlock bridge — see `usds_bridge` module
    /// docs. A separate instance from `bridge` (which does native SIGIL),
    /// its own vault/admin/relayer, drained by the producer alongside it.
    pub usds_bridge: Arc<UsdsBridgeBridge>,
    /// Real wallet/transaction/block search (2026-08-20) — populated by
    /// sigil-node's `search_index` background task, which tails `ChainLog`
    /// independently of block-application (see that module's doc comment for
    /// why: it's a reader of the already-durable log, never coupled to the
    /// consensus-sensitive apply path). `Mutex`, not `RwLock`: `SearchEngine`
    /// isn't internally synchronized and `search()` takes `&mut self` even
    /// for a read (it caches), so a read-lock wouldn't be enough anyway.
    pub search: Arc<Mutex<SearchEngine>>,
    /// Read-only, periodically-refreshed GHOSTDAG snapshot for the DagKnight
    /// visualization — see `dagknight` module docs for why `Braid` itself is
    /// never locked or shared directly.
    pub dagknight: Arc<DagSnapshotBridge>,
    /// Durable hashrate/miner-count time series — see `mining_history`
    /// module docs. Populated by `mining_history::spawn_sampler`, which
    /// polls `mining` on a timer; never written from a request handler.
    pub history: Arc<MiningHistoryStore>,
    /// The libp2p network manager — for the real-peer network map (`/v1/network/topology`).
    /// `None` in tests/lightweight construction (`AppState::new`); production
    /// (main.rs) always sets it. The handler reports a clean "unavailable"
    /// response rather than panicking when it's absent.
    pub network: Option<Arc<flux_p2p::NetworkManager>>,
    /// SIGIL-Nation wallet-authenticated claim/attest queue — same drain
    /// contract as `send`; see the `nation` module docs.
    pub nation: Arc<nation::NationBridge>,
    /// The SIGIL Nation Supreme Court, live: constitution, docket, bench, precedent, and the
    /// sealed-disclosure share links. Its block archive is fed by the producer via
    /// `court::CourtBridge::record_block` — never from a request handler.
    pub court: Arc<court::CourtBridge>,
}

impl AppState {
    /// Build the shared state from the producer's mempool + state handles, with
    /// a fresh mining bridge and an unconfigured (inert) money bridge.
    pub fn new(mempool: Arc<MempoolBackend>, state: Arc<RwLock<SigilState>>) -> Self {
        let events = Arc::new(events::EventBus::new());
        let shielded = Arc::new(shielded::ShieldedBridge::new());
        shielded.set_events(events.clone());
        Self {
            mempool,
            state,
            finality: Arc::new(RwLock::new(None)),
            tip_proof: Arc::new(RwLock::new(None)),
            events,
            webhooks: Arc::new(events::WebhookRegistry::from_env()),
            mining: Arc::new(MiningBridge::new()),
            send: Arc::new(SendBridge::new()),
            shielded,
            bridge: Arc::new(BridgeBridge::new(None, None)),
            dex: Arc::new(DexBridge::new()),
            usds: Arc::new(UsdsBridge::new()),
            usds_bridge: Arc::new(UsdsBridgeBridge::new(None, None)),
            search: Arc::new(Mutex::new(SearchEngine::new())),
            dagknight: Arc::new(DagSnapshotBridge::new()),
            // Ephemeral (temp-dir) store — fine for tests/callers that don't
            // hand in a real snapshot dir. Production construction (main.rs)
            // builds `AppState` via struct literal with a real on-disk path
            // instead of calling this constructor.
            history: Arc::new(MiningHistoryStore::open_ephemeral()),
            network: None,
            nation: Arc::new(nation::NationBridge::new()),
            court: Arc::new(court::CourtBridge::new()),
            aether: Arc::new(aether::AetherStore::open_from_env()),
        }
    }
}

/// Uniform response envelope (Quillon `ApiResponse<T>`): every endpoint returns
/// this shape, timestamped. Application failures come back with `ok:false` +
/// `error` (HTTP 200); only malformed input uses a real 4xx.
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiResponse<T> {
    pub ok: bool,
    // flux-wire: allow — the HTTP JSON envelope every /v1 route returns; sigil-api has no bincode
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    // flux-wire: allow — the HTTP JSON envelope every /v1 route returns
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub ts: u64,
}

impl<T> ApiResponse<T> {
    pub fn ok(data: T) -> Json<Self> {
        Json(Self { ok: true, data: Some(data), error: None, ts: now_ms() })
    }
    pub fn err(msg: impl Into<String>) -> Json<Self> {
        Json(Self { ok: false, data: None, error: Some(msg.into()), ts: now_ms() })
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Public: `sigil-node` uses this to parse `SIGIL_BRIDGE_ADMIN_WALLET`/
/// `SIGIL_BRIDGE_RELAYER_WALLET` env vars into `WalletId`s at startup.
pub fn hex32(s: &str) -> Option<WalletId> {
    let s = s.strip_prefix("0x").unwrap_or(s);
    // ASCII guard (DoS hardening): len() is BYTES, the loop byte-slices s[i*2..i*2+2].
    // A crafted 64-BYTE non-ASCII wallet id would split a UTF-8 boundary and PANIC the
    // API thread. Valid hex is ASCII, so reject non-ASCII up front.
    if s.len() != 64 || !s.is_ascii() { return None; }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod hex32_dos_tests {
    use super::hex32;
    #[test]
    fn crafted_input_never_panics() {
        // The money API decodes wallet ids from requests — a crafted value must return
        // None, never crash the API thread (the DoS-hardening guard this pins).
        assert!(hex32(&"a".repeat(64)).is_some());
        assert!(hex32("").is_none());
        assert!(hex32(&"z".repeat(64)).is_none());              // 64 chars, non-hex
        let straddle = format!("a{}", "€".repeat(21));           // 64 BYTES, multibyte
        assert_eq!(straddle.len(), 64);
        assert!(hex32(&straddle).is_none());                     // no panic on the boundary
    }
}

// ── request/response bodies (serde; flux-api derives their OpenAPI schema) ──
#[derive(Debug, Deserialize)]
pub struct BalanceQuery {
    /// 64-hex wallet address.
    pub wallet: String,
    /// Optional 64-hex token id; default native SIGIL.
    pub token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BalanceResponse {
    pub wallet: String,
    pub token: String,
    /// Balance in base units (8 decimals).
    pub balance: String,
}

#[derive(Debug, Serialize)]
pub struct SupplyResponse {
    pub native_supply: String,
    pub max_supply: String,
    pub minted_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct SubmitResponse {
    pub tx_hash: String,
    pub accepted: bool,
    pub note: String,
}

/// Body for `POST /v1/send` — the wallet's lightweight signed-send request
/// (`gui/sigil-wallet-tron-embedded.html`'s `doSend`). NOT a `SignedTx`: the
/// wallet signs a stable RPC message (see `send` module docs), not
/// `SigilTx::hash()`, so this is its own shape, verified by `SendBridge`.
#[derive(Debug, Deserialize)]
pub struct SendRequest {
    /// 64-hex sender address (== the sender's raw Ed25519 pubkey bytes).
    pub from: String,
    /// 64-hex recipient address.
    pub to: String,
    /// Amount in base units (8 decimals).
    pub amount: u128,
    /// Must be `"SIGIL"` — only the native token is accepted on this route.
    pub token: String,
    /// 128-hex Ed25519 signature over the canonical RPC message.
    pub sig: String,
    /// Client-chosen strictly-increasing nonce (the wallet uses `Date.now()`).
    pub req_nonce: u64,
}

#[derive(Debug, Serialize)]
pub struct TxStatusResponse {
    pub tx_hash: String,
    /// "mempool" (waiting in the transparent mempool) | "pending" (a shielded tx still
    /// being offered to candidates) | "applied" (shielded, settled at finality) |
    /// "rejected" (shielded, evicted after repeated permanent apply failures; see
    /// `reason`) | "unknown" (never seen by this node).
    pub status: String,
    /// The builder's reason when `status == "rejected"`; pending progress otherwise.
    // flux-wire: allow — /v1/transactions/:hash JSON response
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ── handlers (annotated → OpenAPI + SDKs) ───────────────────────────────────

#[flux_api_macros::api(GET, "/v1/health", summary = "Liveness probe")]
pub async fn health() -> Json<ApiResponse<&'static str>> {
    ApiResponse::ok("sigil-api")
}

#[flux_api_macros::api(GET, "/v1/balance", summary = "Get a wallet's balance (base units)")]
pub async fn balance(
    State(st): State<AppState>,
    Query(q): Query<BalanceQuery>,
) -> Json<ApiResponse<BalanceResponse>> {
    let Some(wallet) = hex32(&q.wallet) else {
        return ApiResponse::err("wallet must be 64-hex");
    };
    let token = match q.token.as_deref() {
        None => NATIVE,
        Some(t) => match hex32(t) {
            Some(tk) => tk,
            None => return ApiResponse::err("token must be 64-hex"),
        },
    };
    let bal = st.state.read().map(|s| s.balance_of(&wallet, &token)).unwrap_or(0);
    ApiResponse::ok(BalanceResponse {
        wallet: hex::encode(wallet),
        token: hex::encode(token),
        balance: bal.to_string(),
    })
}

/// Query params for `/v1/search`. `mode=literal` (default) does an exact
/// substring match — the right mode for pasting a hash/address, and the
/// wallet's search bar's main use case. `mode=fuzzy` runs flux-search's real
/// TF-IDF/ranked search for free-text queries ("mint reward", "swap events").
#[derive(Debug, Deserialize)]
pub struct SearchQueryParams {
    pub q: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub page: Option<usize>,
    #[serde(default)]
    pub per_page: Option<usize>,
}

#[flux_api_macros::api(GET, "/v1/search", summary = "Search indexed blocks by address/hash (literal) or free text (fuzzy)")]
pub async fn search_handler(
    State(st): State<AppState>,
    Query(q): Query<SearchQueryParams>,
) -> Json<ApiResponse<flux_search::SearchResponse>> {
    if q.q.trim().is_empty() {
        return ApiResponse::err("q must not be empty");
    }
    let page = q.page.unwrap_or(1);
    let per_page = q.per_page.unwrap_or(10);
    let fuzzy = q.mode.as_deref() == Some("fuzzy");
    let Ok(mut engine) = st.search.lock() else {
        return ApiResponse::err("search index unavailable");
    };
    let resp = if fuzzy {
        engine.search(SearchQuery { q: q.q, page, per_page, ..Default::default() })
    } else {
        engine.literal_search(&q.q, page, per_page, false)
    };
    ApiResponse::ok(resp)
}

#[flux_api_macros::api(GET, "/v1/supply", summary = "Native supply + 21M cap progress")]
pub async fn supply(State(st): State<AppState>) -> Json<ApiResponse<SupplyResponse>> {
    let minted = st.state.read().map(|s| s.native_supply()).unwrap_or(0);
    let pct = (minted as f64) * 100.0 / (MAX_SUPPLY as f64);
    ApiResponse::ok(SupplyResponse {
        native_supply: minted.to_string(),
        max_supply: MAX_SUPPLY.to_string(),
        minted_pct: pct,
    })
}

#[flux_api_macros::api(POST, "/v1/transactions", summary = "Submit a signed transaction into the braid mempool")]
pub async fn submit_transaction(
    State(st): State<AppState>,
    Json(tx): Json<SignedTx>,
) -> Json<ApiResponse<SubmitResponse>> {
    let tx_hash = hex::encode(tx.tx.hash());
    // Intrinsic auth: the tx carries its own signature; verify on THIS node —
    // no trust bypass (Quillon's send_signed model).
    if let Err(e) = tx.verify_signature() {
        return ApiResponse::err(format!("signature invalid: {e:?}"));
    }
    // Ingest into the shared mempool → the producer pulls it into the next block.
    // `MempoolBackend::ingest` handles its own internal locking (and dispatches
    // to whichever tx backend SIGIL_BRAIDPOOL selected) — no Mutex to poison
    // handle here at this call site.
    let accepted = st.mempool.ingest(vec![tx]).accepted > 0;
    ApiResponse::ok(SubmitResponse {
        tx_hash,
        accepted,
        note: if accepted { "queued for the next braid block".into() }
              else { "rejected at mempool ingest (dup / nonce / precheck)".into() },
    })
}

#[flux_api_macros::api(GET, "/v1/transactions/:hash", summary = "Transaction status")]
pub async fn tx_status(
    State(st): State<AppState>,
    axum::extract::Path(hash): axum::extract::Path<String>,
) -> Json<ApiResponse<TxStatusResponse>> {
    let Some(h) = hex32(&hash) else {
        return ApiResponse::err("hash must be 64-hex");
    };
    // Shielded txs live in the bridge's pending pool, not the transparent mempool. Until
    // 2026-09-05 this answered "unknown" for every one of them, so a wallet whose deposit
    // the chain had refused could only find out by waiting 15 minutes for its own timer.
    ApiResponse::ok(tx_status_of(&st, &h, &hash))
}

/// Shared by `tx_status` and `tx_wait`: one place that turns the bridges' view of a
/// hash into the wire vocabulary, so the long-poll can never disagree with the poll.
fn tx_status_of(st: &AppState, h: &[u8; 32], hash: &str) -> TxStatusResponse {
    use shielded::TxOutcome;
    let (status, reason) = match st.shielded.status(h) {
        Some(TxOutcome::Pending { attempts, permanent_fails, in_flight: true }) => (
            "pending".to_string(),
            Some(format!(
                "in a candidate block on the DAG frontier, awaiting finality \
                 (offered to {attempts} candidate(s), {permanent_fails} permanent refusal(s))"
            )),
        ),
        Some(TxOutcome::Pending { attempts, permanent_fails, in_flight: false }) => (
            "pending".to_string(),
            Some(format!("offered to {attempts} candidate(s), {permanent_fails} permanent refusal(s)")),
        ),
        Some(TxOutcome::Applied) => ("applied".to_string(), None),
        Some(TxOutcome::Rejected(r)) => ("rejected".to_string(), Some(r)),
        None if st.mempool.contains(h) => ("mempool".to_string(), None),
        None => ("unknown".to_string(), None),
    };
    TxStatusResponse { tx_hash: hash.to_string(), status, reason }
}

#[derive(Debug, Deserialize)]
pub struct TxWaitQuery {
    /// How long to hold the request open, milliseconds. Clamped to
    /// [`TX_WAIT_MAX_MS`] — the router's own timeout is 30 s and a proxy in front
    /// of the node may be tighter, so a client that needs longer simply calls again.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Longest a `/wait` holds a connection. Under the 30 s `TimeoutLayer` with margin.
pub const TX_WAIT_MAX_MS: u64 = 25_000;
pub const TX_WAIT_DEFAULT_MS: u64 = 20_000;

#[derive(Debug, Serialize)]
pub struct TxWaitResponse {
    // flux-wire: allow — /v1/transactions/:hash/wait JSON response (Serialize only)
    #[serde(flatten)]
    pub status: TxStatusResponse,
    /// True when the wait ended because the tx reached `applied` or `rejected`
    /// (or was already there). False means the timeout elapsed: call again.
    pub terminal: bool,
    /// How long this request actually waited.
    pub waited_ms: u64,
    /// The newest certificate height this node had when the answer was produced —
    /// what "applied" is settled BY. A client verifies it at `/v1/finality/certificate`.
    // flux-wire: allow — /v1/transactions/:hash/wait JSON response
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certified_height: Option<u64>,
}

/// Long-poll form of `/v1/transactions/:hash`: answers the instant the transaction
/// becomes terminal, else on timeout with the current status. This is what turns
/// certificate finality (≈ one block behind the tip) into a confirmation the wallet
/// actually receives at that moment, instead of on its next 2-second poll.
///
/// Subscribes to the bus BEFORE reading the status, so a transition that lands
/// between the two cannot be missed.
#[flux_api_macros::api(GET, "/v1/transactions/:hash/wait", summary = "Long-poll: returns the moment the transaction settles or is rejected (≤ 25 s), else its current status")]
pub async fn tx_wait(
    State(st): State<AppState>,
    axum::extract::Path(hash): axum::extract::Path<String>,
    Query(q): Query<TxWaitQuery>,
) -> Json<ApiResponse<TxWaitResponse>> {
    let Some(h) = hex32(&hash) else {
        return ApiResponse::err("hash must be 64-hex");
    };
    let want = hex::encode(h);
    let budget = Duration::from_millis(q.timeout_ms.unwrap_or(TX_WAIT_DEFAULT_MS).min(TX_WAIT_MAX_MS));
    let started = std::time::Instant::now();
    let mut rx = st.events.subscribe();
    let certified = |st: &AppState| {
        st.finality.read().ok().and_then(|g| g.as_ref().and_then(|v| v.get("height").and_then(|h| h.as_u64())))
    };
    let mut status = tx_status_of(&st, &h, &want);
    let is_terminal = |s: &str| s == "applied" || s == "rejected";
    if !is_terminal(&status.status) {
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() { break; }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(item)) => {
                    let ours = item.event.tx_hash() == Some(want.as_str());
                    if ours && item.event.is_terminal_tx() {
                        status = tx_status_of(&st, &h, &want);
                        break;
                    }
                }
                // Lagged: re-read the status rather than assume anything about what was missed.
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    status = tx_status_of(&st, &h, &want);
                    if is_terminal(&status.status) { break; }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_elapsed) => break,
            }
        }
        if !is_terminal(&status.status) {
            status = tx_status_of(&st, &h, &want);
        }
    }
    let terminal = is_terminal(&status.status);
    ApiResponse::ok(TxWaitResponse {
        status,
        terminal,
        waited_ms: started.elapsed().as_millis() as u64,
        certified_height: certified(&st),
    })
}

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    /// Only events about this transaction (64-hex). Certificate/tip events are
    /// still delivered unless `kinds` excludes them.
    #[serde(default)]
    pub tx: Option<String>,
    /// Comma-separated subset of `tx,certificate,tip,balance,note`. Default: `tx,certificate,tip` (plus `balance`
    /// when `wallet` is given).
    #[serde(default)]
    pub kinds: Option<String>,
    /// 2026-10-23: a wallet (64-hex). The stream then carries `balance` events for it — its public balance, pushed the
    /// instant the node's state moves — starting with one that carries the balance right now.
    #[serde(default)]
    pub wallet: Option<String>,
}

/// Server-Sent Events: every settlement-relevant thing this node learns, as it
/// learns it. `event:` is the kind, `id:` the node-local sequence number, `data:` the
/// JSON. A 15 s keep-alive comment keeps proxies from closing an idle stream.
#[flux_api_macros::api(GET, "/v1/events", summary = "Server-Sent Events stream of tx status changes, finality certificates, tips, a wallet's balance and new notes")]
pub async fn events_stream(
    State(st): State<AppState>,
    Query(q): Query<EventsQuery>,
) -> axum::response::sse::Sse<impl futures_util::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>> {
    use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
    use futures_util::StreamExt;
    use tokio_stream::wrappers::BroadcastStream;
    let want_tx = q.tx.as_deref().and_then(hex32).map(hex::encode);
    let want_wallet = q.wallet.as_deref().and_then(hex32);
    let want_wallet_hex = want_wallet.map(hex::encode);
    let kinds: Option<Vec<String>> = q.kinds.as_deref().map(|k| {
        k.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect()
    });
    // Subscribe FIRST, then read the balance: a change in between arrives as an event as well (never lost).
    let rx = st.events.subscribe();
    // 2026-10-23: while this stream wants `balance` / `note` events the node computes them; dropped with the stream.
    let state_guard = events::stream_wants_state(kinds.as_deref(), want_wallet_hex.as_deref()).then(|| st.events.state_listener());
    let first = want_wallet.and_then(|w| {
        let balance = st.state.read().map(|s| s.balance_of(&w, &NATIVE)).unwrap_or(0);
        let ev = events::Event::Balance {
            wallet: hex::encode(w),
            token: hex::encode(NATIVE),
            balance: balance.to_string(),
            height: crate::height::get().unwrap_or(0),
            ts_ms: events::now_ms(),
        };
        if !events::stream_wants(kinds.as_deref(), None, want_wallet_hex.as_deref(), &ev) {
            return None;
        }
        let data = serde_json::to_string(&events::Sequenced { seq: 0, event: ev }).unwrap_or_else(|_| "{}".into());
        Some(Ok::<_, std::convert::Infallible>(SseEvent::default().event("balance").data(data)))
    });
    let stream = BroadcastStream::new(rx).filter_map(move |item| {
        let _counted = &state_guard; // the stream stays a state listener for as long as it lives
        let want_tx = want_tx.clone();
        let want_wallet = want_wallet_hex.clone();
        let kinds = kinds.clone();
        async move {
            match item {
                Ok(item) => {
                    if !events::stream_wants(kinds.as_deref(), want_tx.as_deref(), want_wallet.as_deref(), &item.event) {
                        return None;
                    }
                    let data = serde_json::to_string(&*item).unwrap_or_else(|_| "{}".into());
                    Some(Ok(SseEvent::default().event(item.event.kind()).id(item.seq.to_string()).data(data)))
                }
                Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(n)) => {
                    Some(Ok(SseEvent::default().event("lagged").data(format!("{{\"missed\":{n}}}"))))
                }
            }
        }
    });
    let stream = futures_util::stream::iter(first).chain(stream);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
}

/// 2026-10-23: what this node's history downloader is fetching right now (sigil-top's Queues tab).
#[flux_api_macros::api(GET, "/v1/sync/queue", summary = "Ranges this node's history downloader is fetching, and the last ones it finished")]
pub async fn sync_queue_handler() -> Json<sync_queue::Snapshot> {
    Json(sync_queue::snapshot())
}

#[derive(Debug, Serialize)]
pub struct WebhookCreated {
    // flux-wire: allow — /v1/webhooks JSON response (Serialize only)
    #[serde(flatten)]
    pub record: events::WebhookRecord,
    /// The HMAC key. Returned exactly once; the node keeps only what it needs to sign.
    pub secret: String,
    /// The header the receiver must verify: `sha256=<hex HMAC-SHA256 of the raw body>`.
    pub signature_header: &'static str,
}

/// Register a settlement webhook: the node POSTs the matching events to `url`, body
/// = the same JSON `/v1/events` streams plus `webhook_id`, signed with HMAC-SHA256
/// in `X-Sigil-Signature`. Lives one hour or until its terminal event (`once`).
#[flux_api_macros::api(POST, "/v1/webhooks", summary = "Register a signed settlement webhook (in-RAM, 1 h TTL, at-most-once + one retry)")]
pub async fn webhook_register(
    State(st): State<AppState>,
    Json(req): Json<events::WebhookRequest>,
) -> Json<ApiResponse<WebhookCreated>> {
    match st.webhooks.register(req) {
        Ok((record, secret)) => ApiResponse::ok(WebhookCreated {
            record,
            secret,
            signature_header: events::SIGNATURE_HEADER,
        }),
        Err(e) => ApiResponse::err(e.message()),
    }
}

#[flux_api_macros::api(GET, "/v1/webhooks/:id", summary = "Delivery counters for one webhook registration")]
pub async fn webhook_get(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<ApiResponse<events::WebhookRecord>> {
    match st.webhooks.get(&id) {
        Some(r) => ApiResponse::ok(r),
        None => ApiResponse::err("no such webhook (expired, delivered its terminal event, or never registered)"),
    }
}

#[flux_api_macros::api(DELETE, "/v1/webhooks/:id", summary = "Remove a webhook registration")]
pub async fn webhook_delete(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<ApiResponse<bool>> {
    ApiResponse::ok(st.webhooks.remove(&id))
}

#[derive(Debug, Serialize)]
pub struct EventsStatus {
    pub subscribers: usize,
    pub published: u64,
    pub webhooks: usize,
    pub bus_capacity: usize,
    pub wait_max_ms: u64,
}

#[flux_api_macros::api(GET, "/v1/events/status", summary = "Counters for the push-delivery bus")]
pub async fn events_status(State(st): State<AppState>) -> Json<ApiResponse<EventsStatus>> {
    ApiResponse::ok(EventsStatus {
        subscribers: st.events.subscribers(),
        published: st.events.published(),
        webhooks: st.webhooks.len(),
        bus_capacity: events::BUS_CAPACITY,
        wait_max_ms: TX_WAIT_MAX_MS,
    })
}

/// The node's own view of its tip height, for the acceptance receipts the submit
/// handlers return.
///
/// `mining.tip()` is the frontier the producer publishes each time it advances
/// (`MiningBridge::publish_tip`) — the same height `/v1/mining/challenge`
/// serves, so it is the node's live tip and not a stale cache. `None` on a node
/// whose producer has never published one (a pure follower); the receipt then
/// omits `earliest_settlement_height` rather than inventing a number, which is
/// the honest answer to "when can this settle" from a node that does not know
/// where the tip is.
fn observed_tip_height(st: &AppState) -> Option<u64> {
    st.mining.tip().map(|t| t.height)
}

/// The wallet-friendly signed-send endpoint. Deliberately returns a FLAT
/// JSON body (`{ok,txid,height,ts_ms}` / `{ok,error}`), not the generic
/// `ApiResponse<T>` envelope (whose payload nests under `.data`) — the
/// wallet's `doSend`/`showReceipt` read `j.txid`/`j.height`/`j.ts_ms`/
/// `j.error` directly off the top-level response object.
///
/// Authentication + queueing happen in `SendBridge::submit` (see its docs
/// for why this isn't routed through `Mempool::ingest`/`SignedTx::
/// verify_signature`). Height is always `null` here: this handler returns
/// the instant a send is authenticated and queued, before the producer has
/// minted the block that includes it — same "accepted, not yet final"
/// semantics `submit_transaction`'s mempool-ingest already has.
#[flux_api_macros::api(POST, "/v1/send", summary = "Wallet-signed native SIGIL send (verify + queue for the next block)")]
pub async fn send_handler(
    State(st): State<AppState>,
    Json(req): Json<SendRequest>,
) -> Json<serde_json::Value> {
    // PRIVACY-ONLY (2026-08-23): transparent peer-to-peer sends are retired at
    // `sigil_tx::SHIELDED_ONLY_HEIGHT`. Refuse here with a usable explanation rather than
    // queueing a transaction the producer will reject at mint — a caller who gets `ok:true`
    // and never sees their money land has no way to find out why.
    if sigil_tx::SHIELDED_ONLY_HEIGHT == 0 {
        return Json(serde_json::json!({
            "ok": false,
            "error": "SIGIL is privacy-only: transparent sends are retired. \
                      Use POST /v1/shield to move value into the shielded pool, then \
                      POST /v1/shielded_send to pay privately, and POST /v1/unshield to exit.",
            "retired_at_height": sigil_tx::SHIELDED_ONLY_HEIGHT,
            "use_instead": ["/v1/shield", "/v1/shielded_send", "/v1/unshield"],
        }));
    }
    match st.send.submit_with_receipt(
        &req.from, &req.to, req.amount, &req.token, &req.sig, req.req_nonce,
        observed_tip_height(&st),
    ) {
        Ok((tx_hash, receipt)) => Json(serde_json::json!({
            "ok": true,
            "txid": hex::encode(tx_hash),
            "height": null,
            "ts_ms": now_ms(),
            "note": "queued for the next braid block",
            // ADDITIVE: existing clients read `txid`/`height`/`ts_ms` and are
            // unaffected. `receipt` is this node's SIGNED statement that it
            // accepted the request — see `crate::receipt`. It is not, and can
            // never be, evidence of settlement.
            "receipt": receipt,
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

/// Publish a wallet's shielded key, so its block rewards are paid into the pool.
///
/// The single highest-leverage call for the network's privacy: a miner registers once and
/// every subsequent reward becomes a pool note owned by them, which is what grows the
/// anonymity set without persuading anyone to change their behaviour.
#[flux_api_macros::api(POST, "/v1/shielded/register", summary = "Register a shielded address so block rewards are paid privately")]
pub async fn shielded_register_handler(
    State(st): State<AppState>,
    Json(req): Json<shielded::RegisterRequest>,
) -> Json<serde_json::Value> {
    match st.shielded.submit_register(
        &req.wallet, &req.pk_shield, &req.pk_encrypt, req.fee, &req.sig, req.req_nonce,
        req.pk_sqi.as_deref(), req.sqi_pop.as_deref(),
    ) {
        Ok(h) => Json(serde_json::json!({
            "ok": true, "txid": hex::encode(h), "ts_ms": now_ms(),
            "note": "queued; once it lands, block rewards for this wallet mint as shielded notes",
            "receipt": receipt::mint(receipt::AcceptanceFacts {
                kind: receipt::SubmitKind::ShieldedRegister,
                tx_id: h,
                wallet: hex32(&req.wallet),
                req_nonce: Some(req.req_nonce),
                accepted_at_height: observed_tip_height(&st),
            }),
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

/// Move value from a transparent wallet into the shielded pool.
///
/// The caller computes `cm = compress2(amount, blinding)` locally and keeps the blinding —
/// the server never sees it, which is exactly what makes the resulting note private.
#[flux_api_macros::api(POST, "/v1/shield", summary = "Deposit transparent SIGIL into the shielded pool")]
pub async fn shield_handler(
    State(st): State<AppState>,
    Json(req): Json<shielded::ShieldRequest>,
) -> Json<serde_json::Value> {
    // Door path: the deposit's opening is checked (its note must be worth exactly `amount`)
    // and the operator brake honoured. See `ShieldedSubmitError::DepositOpeningMissing`.
    match st.shielded.submit_shield_opened(
        &req.from, req.amount, &req.cm, req.fee, &req.sig, req.req_nonce,
        req.note_ciphertext.as_deref(), req.blinding.as_deref(), req.pk_shield.as_deref(),
    ) {
        Ok(h) => Json(serde_json::json!({
            "ok": true, "txid": hex::encode(h), "ts_ms": now_ms(),
            "note": "queued for the next braid block",
            "receipt": receipt::mint(receipt::AcceptanceFacts {
                kind: receipt::SubmitKind::Shield,
                tx_id: h,
                wallet: hex32(&req.from),
                req_nonce: Some(req.req_nonce),
                accepted_at_height: observed_tip_height(&st),
            }),
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

/// A shielded → shielded transfer. Carries no sender, no recipient, and no amount.
#[flux_api_macros::api(POST, "/v1/shielded_send", summary = "Private shielded-to-shielded transfer (amounts hidden)")]
pub async fn shielded_send_handler(
    State(st): State<AppState>,
    Json(req): Json<shielded::ShieldedSendRequest>,
) -> Json<serde_json::Value> {
    let proof = match hex::decode(req.proof.trim_start_matches("0x")) {
        Ok(p) => p,
        Err(_) => return Json(serde_json::json!({ "ok": false, "error": "proof must be hex" })),
    };
    shielded_send_submit(&st, &req, proof)
}

/// The same transfer as `/v1/shielded_send`, with the proof as raw bytes instead of hex
/// (wire: [`decode_proof_upload`]). Hex doubles every proof byte, so a payment uploads
/// about half as much: a ~100 KB proof is ~200 KB as hex. Same door, same queue, same
/// answer as the JSON route — only the transport differs, so the txid is identical.
#[flux_api_macros::api(POST, "/v1/shielded_send/bin", summary = "Private shielded-to-shielded transfer, proof as raw bytes (half the upload)")]
pub async fn shielded_send_bin_handler(
    State(st): State<AppState>,
    body: axum::body::Bytes,
) -> Json<serde_json::Value> {
    match decode_proof_upload::<shielded::ShieldedSendRequest>(&body) {
        Ok((req, proof)) => shielded_send_submit(&st, &req, proof),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e })),
    }
}

fn shielded_send_submit(
    st: &AppState,
    req: &shielded::ShieldedSendRequest,
    proof: Vec<u8>,
) -> Json<serde_json::Value> {
    // Door check against the chain's spent set BEFORE queueing or signing a receipt —
    // otherwise a spent note gets "ok" now and a reversal ~14 s later (2026-09-25, live).
    {
        let guard = match st.state.read() { Ok(g) => g, Err(p) => p.into_inner() };
        let mut nfs: Vec<&str> = vec![req.nullifier.as_str()];
        nfs.extend(req.extra_nullifiers.iter().map(String::as_str));
        if let Err(e) = shielded::refuse_if_spent(guard.shielded(), &req.anchor, &nfs) {
            return Json(serde_json::json!({ "ok": false, "error": e.message(), "permanent": true }));
        }
    }
    match st.shielded.submit_shielded_send(
        &req.anchor, &req.nullifier, &req.extra_nullifiers, &req.cm_outs, req.fee, proof,
        &req.note_ciphertexts,
    ) {
        Ok(h) => Json(serde_json::json!({
            "ok": true, "txid": hex::encode(h), "ts_ms": now_ms(),
            "note": "queued for the next braid block",
            // No wallet and no nonce: a shielded send is authorized by its proof,
            // not by an address. The receipt says so by omitting both — and the
            // absence is inside the signed bytes, so it cannot be filled in later.
            "receipt": receipt::mint(receipt::AcceptanceFacts {
                kind: receipt::SubmitKind::ShieldedSend,
                tx_id: h,
                wallet: None,
                req_nonce: None,
                accepted_at_height: observed_tip_height(st),
            }),
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

/// Move value out of the shielded pool to a transparent wallet.
#[flux_api_macros::api(POST, "/v1/unshield", summary = "Withdraw from the shielded pool to a transparent wallet")]
pub async fn unshield_handler(
    State(st): State<AppState>,
    Json(req): Json<shielded::UnshieldRequest>,
) -> Json<serde_json::Value> {
    let proof = match hex::decode(req.proof.trim_start_matches("0x")) {
        Ok(p) => p,
        Err(_) => return Json(serde_json::json!({ "ok": false, "error": "proof must be hex" })),
    };
    unshield_submit(&st, &req, proof)
}

/// `/v1/unshield` with the proof as raw bytes (wire: [`decode_proof_upload`]).
#[flux_api_macros::api(POST, "/v1/unshield/bin", summary = "Withdraw from the shielded pool, proof as raw bytes (half the upload)")]
pub async fn unshield_bin_handler(
    State(st): State<AppState>,
    body: axum::body::Bytes,
) -> Json<serde_json::Value> {
    match decode_proof_upload::<shielded::UnshieldRequest>(&body) {
        Ok((req, proof)) => unshield_submit(&st, &req, proof),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e })),
    }
}

fn unshield_submit(
    st: &AppState,
    req: &shielded::UnshieldRequest,
    proof: Vec<u8>,
) -> Json<serde_json::Value> {
    {
        let guard = match st.state.read() { Ok(g) => g, Err(p) => p.into_inner() };
        if let Err(e) = shielded::refuse_if_spent(guard.shielded(), &req.anchor, &[req.nullifier.as_str()]) {
            return Json(serde_json::json!({ "ok": false, "error": e.message(), "permanent": true }));
        }
    }
    match st.shielded.submit_unshield(
        &req.to, req.amount, &req.anchor, &req.nullifier, &req.cm_outs, proof, req.fee,
        &req.note_ciphertexts,
    ) {
        Ok(h) => Json(serde_json::json!({
            "ok": true, "txid": hex::encode(h), "ts_ms": now_ms(),
            "note": "queued for the next braid block",
            // `to` is the PAYEE, not the submitter — an unshield is proof-
            // authorized like a shielded send, so `wallet` (which means "who
            // submitted this") stays None rather than being filled with an
            // address that authorized nothing.
            "receipt": receipt::mint(receipt::AcceptanceFacts {
                kind: receipt::SubmitKind::Unshield,
                tx_id: h,
                wallet: None,
                req_nonce: None,
                accepted_at_height: observed_tip_height(st),
            }),
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

/// First four bytes of a binary proof upload: "SGP1" = SIGIL proof upload, framing v1.
pub const PROOF_UPLOAD_MAGIC: [u8; 4] = *b"SGP1";

/// Decode a binary proof upload into the JSON route's request type plus the raw proof.
///
/// ```text
///   "SGP1" ‖ meta_len: u32 LE ‖ meta: JSON (meta_len bytes) ‖ proof: every remaining byte
/// ```
///
/// `meta` is the JSON route's body with the `proof` field left out; everything else
/// (anchor, nullifiers, outputs, fee, ciphertexts) keeps its existing JSON form, so both
/// routes share one request type and one validation path. Only the proof, which is
/// ~98 % of the bytes, travels raw. A `proof` key inside `meta` is refused rather than
/// silently ignored, so a client can never send two proofs and wonder which one counted.
pub fn decode_proof_upload<T: serde::de::DeserializeOwned>(
    body: &[u8],
) -> Result<(T, Vec<u8>), &'static str> {
    if body.len() < 8 || body[..4] != PROOF_UPLOAD_MAGIC {
        return Err("binary upload must start with SGP1 and a 4-byte metadata length");
    }
    let meta_len = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
    let rest = &body[8..];
    if meta_len > rest.len() {
        return Err("metadata length runs past the end of the upload");
    }
    let (meta, proof) = rest.split_at(meta_len);
    if proof.is_empty() {
        return Err("binary upload carries no proof bytes");
    }
    let mut meta: serde_json::Value =
        serde_json::from_slice(meta).map_err(|_| "upload metadata must be a JSON object")?;
    let obj = meta.as_object_mut().ok_or("upload metadata must be a JSON object")?;
    if obj.contains_key("proof") {
        return Err("metadata must not carry a proof; the proof is the bytes after it");
    }
    // The request types require `proof: String`; the real proof travels outside the JSON.
    obj.insert("proof".into(), serde_json::Value::String(String::new()));
    let req = serde_json::from_value(meta).map_err(|_| "upload metadata is missing or has malformed fields")?;
    Ok((req, proof.to_vec()))
}

/// The current anonymity-set root plus the pool's public counters.
///
/// A wallet needs the anchor to build a spend proof, and the note list to find its own
/// notes — note ownership is not discoverable server-side, so the wallet trial-decrypts
/// locally against commitments it fetches here.
#[flux_api_macros::api(GET, "/v1/shielded/anchor", summary = "Current shielded-pool anchor and note count")]
pub async fn shielded_anchor_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let guard = match st.state.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let pool = guard.shielded();
    Json(serde_json::json!({
        "ok": true,
        // 2026-10-19 (sigil-g3): which chain this is. A wallet keeps notes per chain, and a reset
        // (g2 → g3) must start its note book fresh instead of showing the old chain's notes as
        // "on the way" forever. Absent on older nodes (= sigil-g2). Not consensus.
        "network": sigil_header::NETWORK_ID_STR,
        "anchor": hex::encode(pool.current_root()),
        "notes": pool.len(),
        "nullifiers": pool.nullifier_count(),
        // EPOCHS (2026-08-26). The pool's tree is fixed-depth, so an anonymity set fills
        // and the pool rotates into a new generation rather than refusing notes forever.
        // A wallet MUST look here: its notes may sit in a sealed epoch, and a spend has to
        // prove against THAT epoch's root, not the live one. `capacity - notes` is how
        // much room the live generation has left before the next rotation.
        "epoch": pool.epoch(),
        "capacity": sigil_state::shielded::POOL_CAPACITY,
        "sealed_epochs": pool
            .archive()
            .iter()
            .enumerate()
            .map(|(i, a)| serde_json::json!({
                "epoch": i,
                "anchor": hex::encode(a.root),
                "notes": a.notes.len(),
            }))
            .collect::<Vec<_>>(),
        // 2026-08-26: the note count says how big the anonymity set IS; this says
        // how many wallets are set up to keep growing it. A pool stuck at one note
        // with zero registrations is a configuration problem; the same pool with
        // many registrations would be a block-production problem. Same call, two
        // very different diagnoses — and until now neither was visible.
        "registered": pool.registered_addresses(),
        "value_locked": pool.value_locked().to_string(),
        // v7 (2026-10-12): the 256-bit generation, once the node has crossed
        // `sigil_header::V7_POOL_ACTIVATION_HEIGHT`. A v7 wallet proves against THIS anchor
        // and scans THIS epoch (`/v1/shielded/leaves?epoch=<v7.epoch>`). `v1_live` says
        // whether the 64-bit epoch still takes spend outputs (it stops taking deposits the
        // moment v7 opens).
        "v7": pool.v7().map(|e| serde_json::json!({
            "epoch": e.epoch(),
            "anchor": pool.current_root_v7().map(hex::encode),
            "notes": e.len(),
            "value_locked": e.value_locked().to_string(),
        })),
        "v1_live": pool.v1_live(),
        "ts_ms": now_ms(),
    }))
}

/// The real (unpadded) note commitments, in leaf order.
///
/// 2026-08-23: `shielded_anchor_handler`'s own doc comment already promised this ("the
/// wallet ... fetches [the note list] here") but only ever returned a COUNT — no wallet
/// or mining client could actually locate its notes or build a spend's inclusion path
/// without the real commitments. This closes that gap. Padding is intentionally NOT sent:
/// it is deterministically derivable client-side from
/// `sigil_shield::note_v1::padding_leaf_wire` (same formula this server uses), so shipping
/// it would just be ~1MB of bytes the client can already compute for free.
/// 2026-08-24: also returns `ciphertexts`, positionally aligned with `leaves` — the
/// piece that turns "here are the commitments" into "here is what you can actually
/// trial-decrypt to find yours". Before this, a wallet could locate notes it created
/// itself but had no way to discover a payment someone else sent it; the commitments
/// alone carry no ciphertext, so this endpoint had nothing to hand back for a received
/// note until `note_ciphertexts` existed to store one.
/// Is this exact note commitment already in the pool, in ANY epoch?
///
/// A wallet must not reuse a commitment: they are unique per (index, value, key) FOREVER,
/// and the chokepoint refuses a repeat permanently — a re-used commitment is a deposit that
/// can never land, no matter how many times it is retried.
///
/// Until 2026-08-27 a wallet answered this by downloading `/v1/shielded/leaves` and testing
/// membership client-side. That was tolerable at a few hundred notes and impossible after
/// epoch rotation: FOUR epochs at ~9.7 MB each is ~33 MB of JSON, parsed in a browser, to
/// answer one yes/no question. Observed live — the wallet fell over on epoch 1 and refused
/// to submit (correctly, fail-closed), so a 100 SIGIL transfer simply could not be made.
///
/// One commitment in, one boolean out, every epoch consulted server-side.
#[flux_api_macros::api(GET, "/v1/shielded/has", summary = "Is this note commitment already used, in any epoch?")]
pub async fn shielded_has_commitment_handler(
    State(st): State<AppState>,
    Query(q): Query<ShieldedHasQuery>,
) -> Json<serde_json::Value> {
    let Some(cm) = hex::decode(&q.cm).ok().filter(|b| b.len() == 32) else {
        return Json(serde_json::json!({
            "ok": false, "error": "cm must be 64 hex chars (32 bytes)", "ts_ms": now_ms(),
        }));
    };
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&cm);
    let guard = match st.state.read() { Ok(g) => g, Err(p) => p.into_inner() };
    Json(serde_json::json!({
        "ok": true,
        "cm": q.cm,
        // Spans the live epoch AND every sealed one — the guard the chokepoint itself uses.
        "present": guard.shielded().has_ever_held(&arr),
        "epoch": guard.shielded().epoch(),
        "ts_ms": now_ms(),
    }))
}

/// Bucketed membership (2026-10-12). `/v1/shielded/has?cm=` makes a wallet name the exact
/// commitment it cares about, and a gateway (or its log) can tie that to the asker. Here the
/// wallet names only the FIRST BYTE of the encoding and gets back every commitment ever held
/// with that byte, all epochs (~1/256 of the pool), then checks membership locally. The node
/// learns 8 bits, shared by hundreds of commitments. Exactly one byte: a longer prefix would
/// shrink the bucket and leak more, so it is refused.
/// The door's two brakes (2026-10-12): whether deposits are paused, and how much of the
/// rolling 24-hour withdrawal limit is used. Amounts in glyphs (1 SIGIL = 10^10), as
/// strings because they exceed a JSON double. Public: every number here is public anyway.
#[flux_api_macros::api(GET, "/v1/shielded/door", summary = "Deposit pause and withdrawal limit, as the door applies them now")]
pub async fn shielded_door_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let d = st.shielded.door_status();
    Json(serde_json::json!({ "ok": true, "door": d, "ts_ms": now_ms() }))
}

#[flux_api_macros::api(GET, "/v1/shielded/has_bucket", summary = "All commitments (any epoch) whose first byte is p — check membership client-side")]
pub async fn shielded_has_bucket_handler(
    State(st): State<AppState>,
    Query(q): Query<ShieldedBucketQuery>,
) -> Json<serde_json::Value> {
    let Some(p) = hex::decode(&q.p).ok().filter(|b| b.len() == 1) else {
        return Json(serde_json::json!({
            "ok": false, "error": "p must be exactly 2 hex chars (one byte)", "ts_ms": now_ms(),
        }));
    };
    let guard = match st.state.read() { Ok(g) => g, Err(x) => x.into_inner() };
    let cms: Vec<String> = guard.shielded().commitments_with_prefix(&p).iter().map(hex::encode).collect();
    Json(serde_json::json!({
        "ok": true,
        "p": q.p.to_lowercase(),
        "bits": 8,
        "count": cms.len(),
        "cms": cms,
        "epoch": guard.shielded().epoch(),
        "ts_ms": now_ms(),
    }))
}

#[flux_api_macros::api(GET, "/v1/shielded/leaves", summary = "Real (unpadded) note commitments plus delivery ciphertexts, for wallet/miner note discovery and spend proving")]
pub async fn shielded_leaves_handler(
    State(st): State<AppState>,
    Query(q): Query<ShieldedLeavesQuery>,
) -> Json<serde_json::Value> {
    let guard = match st.state.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let pool = guard.shielded();
    // EPOCH SELECTION (2026-08-26). Omitting `epoch` serves the LIVE generation, which is
    // exactly the pre-rotation behaviour. A wallet doing a full scan must walk every epoch
    // from 0 to `epoch` inclusive: a note sealed in an earlier generation is still spendable
    // and still needs to be found, and its ciphertext only exists in that epoch's archive.
    // 2026-10-19 (sigil-g3): once v1 is CLOSED the v7 epoch is THE live generation. On g3 both
    // are numbered 0 and the v1 one is empty, so v7 must win; with v1 open (g2, r1) nothing changes.
    let v1_open = pool.v1_live();
    let live = if v1_open { pool.epoch() } else { pool.v7().map_or(pool.epoch(), |e| e.epoch()) };
    let want = q.epoch.unwrap_or(live);
    // 2026-09-13 (rocky-bps100-0912): borrow, do not clone. This handler used to
    // `.to_vec()` every note AND every delivery ciphertext (14k × 620 B ≈ 9 MB) under the
    // state read lock on EVERY request, then drain the part the caller did not ask for —
    // and the web wallet's scanner asks once a second. Slice the tail instead, and let a
    // prover that only needs commitments skip the ciphertexts entirely
    // (`?ciphertexts=0`: 32 B per note instead of ~650 B — the proof path never reads them).
    let v7_live = pool.v7().map(|e| e.epoch());
    let (leaves_all, cts_all, anchor): (&[[u8; 32]], &[Option<String>], [u8; 32]) = if v1_open && want == pool.epoch() {
        (pool.notes(), pool.ciphertexts(), pool.current_root())
    } else if Some(want) == v7_live {
        // the live v7 epoch (2026-10-12): not in the archive, numbered epoch+1
        let e = pool.v7().expect("v7_live");
        (e.notes(), e.ciphertexts(), pool.current_root_v7().expect("v7 root"))
    } else {
        match pool.archive().get(want as usize) {
            Some(a) => (&a.notes[..], &a.ciphertexts[..], a.root),
            None => {
                return Json(serde_json::json!({
                    "ok": false,
                    "error": format!("no such epoch {want}; live epoch is {live}"),
                    "epoch": live,
                    "ts_ms": now_ms(),
                }));
            }
        }
    };
    // INCREMENTAL TAIL. `from` is a POSITION, and positions are append-only, so the
    // caller can splice what it gets straight onto what it already scanned. `total` is
    // returned unconditionally so a client can tell "nothing new" from "I asked wrong"
    // without a second request.
    let total = leaves_all.len() as u64;
    let from = q.from.unwrap_or(0).min(total);
    let to = q.count.map_or(total, |c| from.saturating_add(c).min(total));
    let leaves = &leaves_all[from as usize..to as usize];
    let want_cts = q.ciphertexts.map(|v| v != 0).unwrap_or(true);
    let ciphertexts: &[Option<String>] = if !want_cts {
        &[]
    } else if (from as usize) < cts_all.len() {
        &cts_all[from as usize..(to as usize).min(cts_all.len())]
    } else {
        &[]
    };
    Json(serde_json::json!({
        "ok": true,
        "epoch": want,
        "live_epoch": live,
        // Where this page starts, and how many leaves the epoch holds in total — the two
        // numbers a client needs to request the next tail.
        "from": from,
        "total": total,
        // The anchor a spend against THIS epoch must prove membership under. For a sealed
        // epoch it is permanent; for the live one it moves as notes arrive.
        "anchor": hex::encode(anchor),
        "sealed": want != live && Some(want) != v7_live,
        "generation": if Some(want) == v7_live { "v7" } else if want == live { "v1" } else {
            pool.archive().get(want as usize).map_or("v1", |a| if a.generation == sigil_state::shielded::PoolGeneration::V7 { "v7" } else { "v1" })
        },
        "leaves": leaves.iter().map(hex::encode).collect::<Vec<_>>(),
        "ciphertexts": ciphertexts,
        "capacity": sigil_state::shielded::POOL_CAPACITY,
        "ts_ms": now_ms(),
    }))
}

#[derive(Debug, Deserialize)]
pub struct ShieldedTagsQuery {
    pub epoch: Option<u32>,
    pub from: Option<u64>,
    pub count: Option<u64>,
}

/// Magic of a `/v1/shielded/tags` reply: "SGT1" = SIGIL view tags, framing v1.
pub const SHIELDED_TAGS_MAGIC: [u8; 4] = *b"SGT1";

/// Bytes per note in a `/v1/shielded/tags` reply.
pub const SHIELDED_TAG_RECORD_LEN: usize = 34;

/// The scan view of the pool: per note only what decides "could this be mine?".
///
/// 1M-users step 2 (2026-10-16). `/v1/shielded/leaves` serves every delivery ciphertext
/// (~1.2 KB of JSON each) because finding your payments meant trial-decrypting them all.
/// With view tags a wallet needs 34 bytes per note — 35× less — runs one X25519 per note
/// (`sigil_shield::note_cipher::may_be_ours`) and then fetches full ciphertexts only for the
/// ~1 in 256 that match, with `/v1/shielded/leaves?from=&count=`.
///
/// Binary, little-endian, `application/octet-stream`:
///
/// ```text
///   "SGT1" ‖ epoch u32 ‖ from u64 ‖ total u64 ‖ n u32 ‖ n × { kind u8 ‖ vt u8 ‖ eph_pk [32] }
///   kind 0 = no ciphertext at that position (nothing to find)
///        1 = ciphertext without a view tag (sealed before tags): fetch and trial-decrypt it
///        2 = tagged: fetch it only if may_be_ours() says so
///        3 = not a readable X25519 envelope: fetch and let the wallet decide
/// ```
#[flux_api_macros::api(GET, "/v1/shielded/tags", summary = "Per-note one-time key + view tag (34 B/note): scan the pool without downloading ciphertexts")]
pub async fn shielded_tags_handler(
    State(st): State<AppState>,
    Query(q): Query<ShieldedTagsQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let guard = match st.state.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let pool = guard.shielded();
    // 2026-10-19 (sigil-g3): same epoch rule as `/v1/shielded/leaves` — with v1 closed the v7
    // epoch is the live generation (both numbered 0 on g3); v7 notes are served from it.
    let v1_open = pool.v1_live();
    let v7_live = pool.v7().map(|e| e.epoch());
    let live = if v1_open { pool.epoch() } else { v7_live.unwrap_or(pool.epoch()) };
    let want = q.epoch.unwrap_or(live);
    let (total, cts_all): (usize, &[Option<String>]) = if v1_open && want == pool.epoch() {
        (pool.notes().len(), pool.ciphertexts())
    } else if Some(want) == v7_live {
        let e = pool.v7().expect("v7_live");
        (e.notes().len(), e.ciphertexts())
    } else {
        match pool.archive().get(want as usize) {
            Some(a) => (a.notes.len(), &a.ciphertexts[..]),
            None => {
                return Json(serde_json::json!({
                    "ok": false,
                    "error": format!("no such epoch {want}; live epoch is {live}"),
                    "epoch": live,
                }))
                .into_response();
            }
        }
    };
    let total = total as u64;
    let from = q.from.unwrap_or(0).min(total);
    let to = q.count.map_or(total, |c| from.saturating_add(c).min(total));
    let n = (to - from) as usize;
    let mut out = Vec::with_capacity(28 + n * SHIELDED_TAG_RECORD_LEN);
    out.extend_from_slice(&SHIELDED_TAGS_MAGIC);
    out.extend_from_slice(&want.to_le_bytes());
    out.extend_from_slice(&from.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    for i in from as usize..to as usize {
        let rec = match cts_all.get(i).and_then(|c| c.as_deref()) {
            None => [0u8; SHIELDED_TAG_RECORD_LEN],
            Some(ct) => {
                let mut r = [0u8; SHIELDED_TAG_RECORD_LEN];
                match sigil_shield::note_cipher::tag_view(ct) {
                    Some(v) => {
                        r[0] = if v.vt.is_some() { 2 } else { 1 };
                        r[1] = v.vt.unwrap_or(0);
                        r[2..].copy_from_slice(&v.eph_pk);
                    }
                    None => r[0] = 3,
                }
                r
            }
        };
        out.extend_from_slice(&rec);
    }
    drop(guard);
    ([(axum::http::header::CONTENT_TYPE, "application/octet-stream")], out).into_response()
}

/// Every spent nullifier — what a wallet needs to net spends out of its balance.
///
/// A wallet finds its notes by trial-decrypting `/v1/shielded/leaves`, but that only
/// yields a GROSS total: a spent note stays in the pool forever (the commitment is never
/// removed — that is what keeps the anonymity set from shrinking). Without the spent set
/// a balance can only ever go up, which is wrong in the one direction that matters.
///
/// The wallet derives `nullifier(position) = compress2(spend_key, position)` for each note
/// it can open and drops the ones listed here. Publishing the set costs nothing: every
/// nullifier is already on-chain as the double-spend guard, and it deliberately does not
/// name the note it consumed.
#[flux_api_macros::api(GET, "/v1/shielded/nullifiers", summary = "Spent nullifiers, so a wallet can net spends out of its shielded balance")]
pub async fn shielded_nullifiers_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let guard = match st.state.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let pool = guard.shielded();
    Json(serde_json::json!({
        "ok": true,
        "nullifiers": pool.nullifiers().iter().map(hex::encode).collect::<Vec<_>>(),
        "count": pool.nullifier_count(),
        "ts_ms": now_ms(),
    }))
}

/// `?wallet=<64-hex>` — the shielded address a payer needs to pay this wallet
/// privately: the circuit key (`pk_shield`, what a note commitment binds to) and the
/// delivery key (`pk_encrypt`, what a note ciphertext is sealed to). Both are public by
/// design — see `sigil_shield::note_cipher`'s module docs on why publishing them costs
/// nothing (they are one-way / cannot be used to spend or decrypt anyone else's notes).
/// `?epoch=N` on `/v1/shielded/leaves` — which pool generation to serve. Omitted means
/// the live one, which is what every pre-rotation client already expects.
/// `?cm=<64 hex>` on `/v1/shielded/has`.
#[derive(serde::Deserialize)]
pub struct ShieldedHasQuery {
    pub cm: String,
}

/// `?p=<2 hex>` on `/v1/shielded/has_bucket`.
#[derive(serde::Deserialize)]
pub struct ShieldedBucketQuery {
    pub p: String,
}

#[derive(serde::Deserialize)]
pub struct ShieldedLeavesQuery {
    pub epoch: Option<u32>,
    /// `0` = commitments only (no delivery ciphertexts) — for a prover that only needs
    /// the Merkle leaves. Default: include them (the scanner needs them).
    pub ciphertexts: Option<u8>,
    /// Serve only leaves from this position onward.
    ///
    /// A wallet must trial-decrypt every ciphertext to find its own notes, so it polls this
    /// endpoint — and the whole page grows without bound as the pool fills. Live on
    /// 2026-08-27: a browser wallet refreshing every 1.5 s was pulling the full list at
    /// 21,000+ notes on every cycle, which is megabytes per poll and could not keep up, so
    /// the displayed balance simply stopped moving. Since positions are append-only and
    /// stable, a client that has already scanned up to N only needs `[N, len)`.
    pub from: Option<u64>,
    /// Serve at most this many leaves from `from` (2026-10-16, view tags). A wallet whose
    /// `/v1/shielded/tags` scan matched a note fetches just that block — e.g. the 64-note
    /// bucket around it, so the node sees a block, not a single position — instead of the
    /// whole tail. Omitted = to the end, as before.
    pub count: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct ShieldedAddressQuery {
    pub wallet: String,
}

#[flux_api_macros::api(GET, "/v1/shielded/address", summary = "Look up a wallet's published shielded address (pk_shield + pk_encrypt) so it can be paid privately")]
pub async fn shielded_address_handler(
    State(st): State<AppState>,
    Query(q): Query<ShieldedAddressQuery>,
) -> Json<serde_json::Value> {
    let Some(wallet) = hex32(&q.wallet) else {
        return Json(serde_json::json!({ "ok": false, "error": "wallet must be 64-hex" }));
    };
    let guard = match st.state.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let pool = guard.shielded();
    let Some(pk_shield) = pool.shielded_address(&wallet) else {
        // "Unregistered" and "publishing right now" are different answers to a payer:
        // the first means ask the owner, the second means wait about a minute and a half.
        // `registration` is "pending" (accepted, not yet in a block), "in_flight" (in a
        // candidate block awaiting finality) or absent (nothing queued).
        // 2026-09-09 OUT OF THE BOX (operator: "it should work automatically and dynamically").
        // A wallet publishes its receiving key the moment it is created; until that
        // registration settles (seconds under a certificate, up to two minutes on the depth
        // rule) a payer used to be told "not published" and had to wait. The keys already sit
        // in this node's pending pool, signed by the wallet itself — hand them over now.
        if let Some((pk_shield, pk_encrypt, in_flight)) = st.shielded.pending_registration_keys(&wallet) {
            return Json(serde_json::json!({
                "ok": true,
                "wallet": hex::encode(wallet),
                "pk_shield": hex::encode(pk_shield),
                "pk_encrypt": pk_encrypt.map(hex::encode),
                "status": "pending",
                "registration": if in_flight { "in_flight" } else { "pending" },
                "ts_ms": now_ms(),
            }));
        }
        let registration = match st.shielded.pending_registration(&wallet) {
            Some(shielded::TxOutcome::Pending { in_flight: true, .. }) => Some("in_flight"),
            Some(shielded::TxOutcome::Pending { .. }) => Some("pending"),
            _ => None,
        };
        return Json(serde_json::json!({
            "ok": false, "error": "wallet has not registered a shielded address",
            "registration": registration,
        }));
    };
    Json(serde_json::json!({
        "ok": true,
        "wallet": hex::encode(wallet),
        "pk_shield": hex::encode(pk_shield),
        "pk_encrypt": pool.encrypt_key(&wallet).map(hex::encode),
        "ts_ms": now_ms(),
    }))
}

/// `?address=0x...` — a 20-byte hex EVM address, NOT a SIGIL wallet address.
/// Different curve, different derivation; there is no relationship between
/// the two, so this is a separate address a caller pastes in (e.g. their
/// MetaMask address), not anything derivable from a SIGIL keypair.
/// `?chain=ethereum|polygon` — optional, defaults to `ethereum`.
#[derive(Debug, Deserialize)]
pub struct UsdcBalanceQuery {
    pub address: String,
    pub chain: Option<String>,
}

/// Read-only USDC balance lookup, on Ethereum mainnet or Polygon PoS — see
/// `eth` module docs for the "why a public RPC, not our own reth node"
/// story. Runs the blocking `ureq` call on a `spawn_blocking` thread so a
/// slow/unreachable public endpoint can never stall the axum runtime this
/// crate's money endpoints share.
#[flux_api_macros::api(GET, "/v1/eth/usdc", summary = "Read-only USDC balance for an EVM address on Ethereum or Polygon (via public RPC)")]
pub async fn eth_usdc_handler(Query(q): Query<UsdcBalanceQuery>) -> Json<serde_json::Value> {
    let chain_str = q.chain.unwrap_or_default();
    let Some(chain) = eth::Chain::parse(&chain_str) else {
        return Json(serde_json::json!({
            "ok": false,
            "error": format!("unsupported chain \"{chain_str}\" — try \"ethereum\" or \"polygon\""),
        }));
    };
    let address = q.address;
    match tokio::task::spawn_blocking(move || eth::usdc_balance_raw(&address, chain)).await {
        Ok(Ok(raw)) => Json(serde_json::json!({
            "ok": true,
            "chain": chain_str_canonical(chain),
            "symbol": "USDC",
            "decimals": 6,
            "balance_raw": raw.to_string(),
            "balance": eth::format_usdc(raw),
        })),
        Ok(Err(e)) => Json(serde_json::json!({ "ok": false, "error": e })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": format!("internal: {e}") })),
    }
}

fn chain_str_canonical(chain: eth::Chain) -> &'static str {
    match chain {
        eth::Chain::Ethereum => "ethereum",
        eth::Chain::Polygon => "polygon",
    }
}

// ── the SIGIL <-> Polygon bridge ────────────────────────────────────────────
// See `bridge` module docs for the full trust-model writeup. Every mutating
// route here returns the SAME flat-JSON shape as `send_handler` (not the
// `ApiResponse<T>` envelope) so a caller only ever needs `j.ok`/`j.error`
// plus whatever data field is relevant — consistent with the one other
// wallet-signed mutation route this crate already ships.

#[derive(Debug, Deserialize)]
pub struct BridgeLockRequest {
    pub from: String,
    pub amount: u128,
    pub dest_polygon_address: String,
    pub sig: String,
    pub req_nonce: u64,
    /// The lock id returned by `/v1/bridge/lock/prepare`.
    #[serde(default)]
    pub lock_id: u64,
    /// The `(amount, cm)` parts exactly as `prepare` issued them, in order.
    #[serde(default)]
    pub parts: Vec<(u128, String)>,
}

#[derive(Debug, Deserialize)]
pub struct BridgePrepareRequest {
    pub amount: u128,
}

/// Phase 1 of a lock. Returns the vault-owned note commitments the depositor must shield
/// into, and which it must sign over.
///
/// Two phases exist because the depositor signs the commitments but must NOT choose them:
/// a caller-chosen commitment would leave the value spendable by the caller while the
/// relayer minted wrapped SIGIL against it. See `bridge_vault`'s module docs.
#[flux_api_macros::api(POST, "/v1/bridge/lock/prepare", summary = "Phase 1: reserve a lock id and get the vault note commitments to sign")]
pub async fn bridge_lock_prepare_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgePrepareRequest>,
) -> Json<serde_json::Value> {
    match st.bridge.prepare_lock(req.amount) {
        Ok((lock_id, parts)) => {
            let wire: Vec<serde_json::Value> = parts
                .iter()
                .map(|p| serde_json::json!({ "amount": p.amount.to_string(), "cm": p.cm_hex }))
                .collect();
            Json(serde_json::json!({
                "ok": true,
                "lock_id": lock_id,
                "parts": wire,
                "sign_message_format":
                    "sigil-rpc/v1|bridge_lock_shielded|{from}|{amount}|{dest}|{amount0}|{cm0}|...|nonce={req_nonce}",
                "note": "sign the message over these parts IN ORDER, then POST /v1/bridge/lock",
            }))
        }
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[flux_api_macros::api(POST, "/v1/bridge/lock", summary = "Wallet-signed: lock native SIGIL into the bridge vault for minting on Polygon")]
pub async fn bridge_lock_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgeLockRequest>,
) -> Json<serde_json::Value> {
    match st.bridge.submit_lock(
        req.lock_id,
        &req.from,
        req.amount,
        &req.dest_polygon_address,
        &req.parts,
        &req.sig,
        req.req_nonce,
    ) {
        Ok(rec) => Json(serde_json::json!({
            "ok": true,
            "lock_id": rec.id,
            "tx_hash": rec.tx_hash,
            "part_tx_hashes": rec.part_tx_hashes,
            "vault": bridge::BridgeBridge::vault_hex(),
            "note": "queued for the next braid block — the relayer mints on Polygon once every part settles",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct LocksSinceQuery {
    #[serde(default)]
    pub since: u64,
}

#[flux_api_macros::api(GET, "/v1/bridge/locks", summary = "Gap-free feed of vault locks for the relayer to poll (?since=<lock_id>)")]
pub async fn bridge_locks_handler(
    State(st): State<AppState>,
    Query(q): Query<LocksSinceQuery>,
) -> Json<ApiResponse<Vec<bridge::LockRecord>>> {
    ApiResponse::ok(st.bridge.locks_since(q.since))
}

#[derive(Debug, Deserialize)]
pub struct BridgeUnlockRequest {
    pub relayer: String,
    pub to: String,
    pub amount: u128,
    pub polygon_burn_tx: String,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/bridge/unlock", summary = "Relayer-signed: release SIGIL from the vault against a verified Polygon burn")]
pub async fn bridge_unlock_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgeUnlockRequest>,
) -> Json<serde_json::Value> {
    // The payout is an `Unshield` spending the vault's own shielded notes, so it needs the
    // live pool: the commitment list to build the Merkle path against the current anchor,
    // and the spent set so a note that already settled elsewhere is not selected again.
    // Snapshot both under one read guard and release it before proving — proof generation
    // takes real time and must not hold the state lock while blocks are being applied.
    let (pool_commitments, spent_nullifiers) = {
        let guard = match st.state.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let pool = guard.shielded();
        (
            // PADDED to POOL_CAPACITY, not the raw note list. The circuit proves a
            // fixed-depth Merkle path, and the chain's anchor is the root of the padded
            // tree — handing `build_spend` only the real leaves builds a shallower tree,
            // which fails as a trace/constraint-degree mismatch inside the prover rather
            // than as anything that reads like "wrong tree".
            pool.padded_leaves(sigil_shield::note_v1::padding_leaf_wire),
            pool.nullifiers().into_iter().collect::<std::collections::BTreeSet<_>>(),
        )
    };

    match st.bridge.submit_unlock(
        &req.relayer,
        &req.to,
        req.amount,
        &req.polygon_burn_tx,
        &req.sig,
        req.req_nonce,
        &pool_commitments,
        &spent_nullifiers,
    ) {
        Ok(hashes) => Json(serde_json::json!({
            "ok": true,
            // Kept as `tx_hash` so existing relayers still parse a single hash; an unlock
            // spanning several denominations reports all of them in `part_tx_hashes`,
            // mirroring how a lock reports its parts.
            "tx_hash": hashes.first().map(hex::encode).unwrap_or_default(),
            "part_tx_hashes": hashes.iter().map(hex::encode).collect::<Vec<_>>(),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct BridgePauseRequest {
    pub admin: String,
    pub paused: bool,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/bridge/pause", summary = "Admin-signed: freeze or unfreeze the bridge (lock + unlock both blocked while paused)")]
pub async fn bridge_pause_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgePauseRequest>,
) -> Json<serde_json::Value> {
    match st.bridge.set_paused(&req.admin, req.paused, &req.sig, req.req_nonce) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "paused": req.paused })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct BridgeRotateRelayerRequest {
    pub admin: String,
    pub new_relayer: String,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/bridge/rotate_relayer", summary = "Admin-signed: replace the relayer wallet authorized to unlock funds")]
pub async fn bridge_rotate_relayer_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgeRotateRelayerRequest>,
) -> Json<serde_json::Value> {
    match st.bridge.rotate_relayer(&req.admin, &req.new_relayer, &req.sig, req.req_nonce) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "relayer": req.new_relayer })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Serialize)]
pub struct BridgeStatusResponse {
    pub vault: String,
    /// The vault's TRANSPARENT balance. Always `0` since locks became `Shield` deposits;
    /// kept for wire compatibility. The backing figure is `vault_note_balance`.
    pub vault_balance: String,
    /// Glyphs held by the vault as shielded notes — what actually backs the wrapped supply.
    /// `null` when no vault is attached to this node.
    pub vault_note_balance: Option<String>,
    pub relayer: Option<String>,
    pub admin: Option<String>,
    pub paused: bool,
    pub lock_count: usize,
}

#[flux_api_macros::api(GET, "/v1/bridge/status", summary = "Bridge vault backing (shielded note balance), relayer/admin wallets, paused state")]
pub async fn bridge_status_handler(State(st): State<AppState>) -> Json<ApiResponse<BridgeStatusResponse>> {
    let vault = bridge::BRIDGE_VAULT_WALLET;
    let vault_balance = st.state.read().map(|s| s.balance_of(&vault, &NATIVE)).unwrap_or(0);
    ApiResponse::ok(BridgeStatusResponse {
        vault: bridge::BridgeBridge::vault_hex(),
        vault_balance: vault_balance.to_string(),
        vault_note_balance: st.bridge.vault_note_balance().map(|v| v.to_string()),
        relayer: st.bridge.relayer_hex(),
        admin: st.bridge.admin_hex(),
        paused: st.bridge.is_paused(),
        lock_count: st.bridge.lock_count(),
    })
}

// ── DEX: swap / add-liquidity / remove-liquidity ────────────────────────────
// Same three routes `sigil-rpcd` served (`/pools /swap /add_liquidity`) — but
// against the REAL braid state (`SigilState::pools`), through the real
// `commit_state_transition` chokepoint, not `sigil-rpcd`'s disconnected,
// long-stale copy. See `dex` module docs for the auth + queueing shape.

/// There is no persistent token-ticker registry on chain yet — `TokenDeploy`
/// only emits an event, it doesn't leave a queryable `TokenId -> ticker`
/// mapping behind (a real follow-on, not invented here). `sym_a`/`sym_b` are
/// therefore best-effort display strings for the wallet's pool picker:
/// `"SIGIL"` for the native token, otherwise the token id's first 8 hex
/// characters — honestly a placeholder, not a real symbol lookup.
fn display_symbol(token: &sigil_state::TokenId) -> String {
    if *token == NATIVE {
        "SIGIL".to_string()
    } else {
        hex::encode(token)[..8].to_uppercase()
    }
}

#[derive(Debug, Serialize)]
pub struct PoolSummary {
    pub id: String,
    pub token_a: String,
    pub token_b: String,
    pub sym_a: String,
    pub sym_b: String,
    pub reserve_a: String,
    pub reserve_b: String,
    pub lp_shares: String,
    pub fee_bps: u16,
}

/// Flat `{ok, pools:[...]}` — NOT the generic `ApiResponse<T>` envelope
/// (whose payload nests under `.data`). The wallet's already-shipped
/// `openSwap()` reads `j.pools` directly off the top-level response
/// (`gui/sigil-wallet-tron-embedded.html`), same reasoning `send_handler`
/// documents for why its own money-moving route breaks the envelope
/// convention: match the client that already exists rather than force a
/// UI change for a shape that isn't actually more consistent, just newer.
#[flux_api_macros::api(GET, "/v1/pools", summary = "List every live DEX pool (reserves, LP shares, fee tier)")]
pub async fn pools_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let pools: Vec<PoolSummary> = st.state.read().map(|s| {
        s.pools_iter()
            .map(|(id, p)| PoolSummary {
                id: hex::encode(id),
                token_a: hex::encode(p.token_a),
                token_b: hex::encode(p.token_b),
                sym_a: display_symbol(&p.token_a),
                sym_b: display_symbol(&p.token_b),
                reserve_a: p.reserve_a.to_string(),
                reserve_b: p.reserve_b.to_string(),
                lp_shares: p.lp_shares.to_string(),
                fee_bps: p.fee_bps,
            })
            .collect()
    }).unwrap_or_default();
    Json(serde_json::json!({ "ok": true, "pools": pools }))
}

/// Body for `POST /v1/swap` — the EXACT shape the wallet already ships
/// (`gui/sigil-wallet-tron-embedded.html`'s `doSwap`, field-for-field
/// identical to what `sigil-rpcd` accepted, so the existing UI needed no
/// signing-logic changes to point at the real chain): `dir` is `"AtoB"` or
/// `"BtoA"` — which side of the pool is being sold — not a raw token id.
#[derive(Debug, Deserialize)]
pub struct SwapRequest {
    pub from: String,
    pub pool: String,
    pub dir: String,
    pub amount_in: u128,
    pub min_out: u128,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/swap", summary = "Wallet-signed: swap one token for another through a real DEX pool")]
pub async fn swap_handler(
    State(st): State<AppState>,
    Json(req): Json<SwapRequest>,
) -> Json<serde_json::Value> {
    let Some(pool_id) = hex32(&req.pool) else {
        return Json(serde_json::json!({ "ok": false, "error": "pool must be a 64-hex pool id" }));
    };
    // Resolve `dir` -> the actual input token from the LIVE pool, before
    // authenticating — the signed message carries `dir` literally (see
    // `dex` module docs), so this resolution never needs to be trusted, only
    // used to build the tx once the signature over `dir` itself checks out.
    let Some(pool) = st.state.read().ok().and_then(|s| s.pool(&pool_id).cloned()) else {
        return Json(serde_json::json!({ "ok": false, "error": "no such pool" }));
    };
    let in_token = match req.dir.as_str() {
        "AtoB" => pool.token_a,
        "BtoA" => pool.token_b,
        _ => return Json(serde_json::json!({ "ok": false, "error": "dir must be \"AtoB\" or \"BtoA\"" })),
    };
    match st.dex.submit_swap(&req.from, &req.pool, &req.dir, in_token, req.amount_in, req.min_out, &req.sig, req.req_nonce) {
        Ok(tx_hash) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(tx_hash),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct AddLiquidityRequest {
    pub from: String,
    pub token_a: String,
    pub token_b: String,
    pub amt_a: u128,
    pub amt_b: u128,
    /// Basis points, e.g. `30` = 0.30%. Locked in on a pool's first deposit
    /// (see `SigilTx::LpDeposit` docs); ignored-but-must-match on later ones
    /// since the pool id is derived FROM this value.
    pub fee_bps: u16,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/add_liquidity", summary = "Wallet-signed: deposit a token pair into a real DEX pool, receive LP shares")]
pub async fn add_liquidity_handler(
    State(st): State<AppState>,
    Json(req): Json<AddLiquidityRequest>,
) -> Json<serde_json::Value> {
    match st.dex.submit_lp_deposit(
        &req.from, &req.token_a, &req.token_b, req.amt_a, req.amt_b, req.fee_bps, &req.sig, req.req_nonce,
    ) {
        Ok((tx_hash, pool)) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(tx_hash),
            "pool": hex::encode(pool),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct RemoveLiquidityRequest {
    pub from: String,
    pub pool: String,
    pub shares: u128,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/remove_liquidity", summary = "Wallet-signed: burn LP shares, withdraw the underlying token pair")]
pub async fn remove_liquidity_handler(
    State(st): State<AppState>,
    Json(req): Json<RemoveLiquidityRequest>,
) -> Json<serde_json::Value> {
    match st.dex.submit_lp_withdraw(&req.from, &req.pool, req.shares, &req.sig, req.req_nonce) {
        Ok(tx_hash) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(tx_hash),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

// ── USDS: SIGIL's native $-pegged stablecoin ────────────────────────────────
// See `sigil_usds` crate docs for the full mechanism (105% collateral buffer
// + the same protocol fee DEX swaps pay). Mint/redeem authenticate + queue
// here, exactly like `dex`; the actual math runs once inside `apply_tx` when
// the queued tx is applied — this layer adds no new consensus logic.

#[derive(Debug, Serialize)]
pub struct UsdsStatusResponse {
    /// Committed oracle price (USD×1e8 per SIGIL). `"0"` if never set.
    pub price: String,
    /// Height the price was pushed at (0 = never height-stamped).
    pub price_height: u64,
    /// Is the price usable at the current tip (non-zero, stamped, younger
    /// than `max_price_age_blocks`)? When false, mint/redeem/welfare refuse.
    pub price_fresh: bool,
    pub max_price_age_blocks: u64,
    /// The delegated feeder wallet (64-hex) or empty.
    pub feeder: String,
    /// SIGIL currently locked in the collateral vault (glyphs).
    pub vault_sigil: String,
    /// Total USDS in circulation, from the committed supply slot (base
    /// units, 1e8 = $1). In the roots, not summed from an index.
    pub usds_supply: String,
    /// Collateral ratio in basis points: vault value at the current price
    /// over outstanding USDS (10_000 = 100 %). `0` when nothing is minted.
    pub collateral_bps: u64,
    /// Current tip height, the USDS activation height, and whether the
    /// feature set is live at the tip.
    pub height: u64,
    pub live_height: u64,
    pub live: bool,
    /// Constants clients need to render amounts honestly.
    pub usds_decimals: u8,
    pub mint_buffer_bps: u64,
    pub fee_bps: u64,
    pub vault_wallet: String,
    pub token_id: String,
    /// usdsIssuer-20261206: is this chain in issuer mode (its GENESIS says so)? `false` on g2 and g3. On an issuer
    /// chain the vault is closed and `collateral_bps` means nothing: USDS there is issued by the master.
    pub issuer_mode: bool,
    /// Total USDS the master ever issued / retired (base units, 1e8 = $1). On an issuer chain
    /// `usds_supply = issued - retired`.
    pub issued: String,
    pub retired: String,
    /// The number the master's next issue or retire must carry (1 = none yet).
    pub issuer_next_nonce: u64,
}

#[flux_api_macros::api(GET, "/v1/usds/status", summary = "USDS oracle price + freshness, feeder, vault collateral, committed supply, collateral ratio, activation")]
pub async fn usds_status_handler(State(st): State<AppState>) -> Json<ApiResponse<UsdsStatusResponse>> {
    let height = st.mining.tip().map(|t| t.height).unwrap_or(0);
    let (price, price_height, fresh, feeder, vault_sigil, supply) = st.state.read().map(|s| {
        (
            sigil_oracle::read_price(&s),
            sigil_oracle::read_price_height(&s),
            sigil_oracle::price_is_fresh(&s, height),
            sigil_oracle::read_feeder(&s),
            s.balance_of(&sigil_usds::VAULT, &NATIVE),
            sigil_usds::read_supply(&s),
        )
    }).unwrap_or((0, 0, false, None, 0, 0));
    let (issuer_mode, issued, retired, issuer_next_nonce) = st.state.read().map(|s| {
        (sigil_usds::issuer_mode(&s), sigil_usds::read_issued(&s), sigil_usds::read_retired(&s), sigil_usds::next_issuer_nonce(&s))
    }).unwrap_or((false, 0, 0, 1));
    // vault value in USD-e8 = glyphs × price / GLYPHS_PER_SIGIL; ratio vs supply.
    let collateral_bps = if supply == 0 || price == 0 {
        0
    } else {
        vault_sigil
            .checked_mul(price)
            .map(|v| v / sigil_usds::GLYPHS_PER_SIGIL)
            .and_then(|v| v.checked_mul(10_000))
            .map(|v| (v / supply).min(u64::MAX as u128) as u64)
            .unwrap_or(0)
    };
    ApiResponse::ok(UsdsStatusResponse {
        price: price.to_string(),
        price_height,
        price_fresh: fresh,
        max_price_age_blocks: sigil_oracle::MAX_PRICE_AGE_BLOCKS,
        feeder: feeder.map(hex::encode).unwrap_or_default(),
        vault_sigil: vault_sigil.to_string(),
        usds_supply: supply.to_string(),
        collateral_bps,
        height,
        live_height: sigil_usds::USDS_LIVE_HEIGHT,
        live: sigil_usds::usds_active(height),
        usds_decimals: 8,
        mint_buffer_bps: sigil_usds::MINT_BUFFER_BPS as u64,
        fee_bps: sigil_bank::MASTER_SWAP_FEE_BPS as u64,
        vault_wallet: hex::encode(sigil_usds::VAULT),
        token_id: hex::encode(sigil_usds::USDS),
        issuer_mode,
        issued: issued.to_string(),
        retired: retired.to_string(),
        issuer_next_nonce,
    })
}

/// Query for `GET /v1/usds/quote` — exactly one of the two amounts.
#[derive(Debug, Deserialize)]
pub struct UsdsQuoteQuery {
    /// 64-hex wallet the quote is for (balances are checked, nothing moves).
    pub wallet: String,
    /// Glyphs to lock → how much USDS that mints.
    #[serde(default)]
    pub sigil_amount: Option<u128>,
    /// USDS base units to burn → how much SIGIL that releases.
    #[serde(default)]
    pub usds_amount: Option<u128>,
}

#[flux_api_macros::api(GET, "/v1/usds/quote", summary = "Dry-run a USDS mint (sigil_amount) or redeem (usds_amount) for a wallet at the tip: the exact figure the chain would credit, or the exact reason it would refuse")]
pub async fn usds_quote_handler(
    State(st): State<AppState>,
    Query(q): Query<UsdsQuoteQuery>,
) -> Json<serde_json::Value> {
    let Some(wallet) = hex32(&q.wallet) else {
        return Json(serde_json::json!({ "ok": false, "error": "wallet must be 64-hex" }));
    };
    let height = st.mining.tip().map(|t| t.height).unwrap_or(0);
    let Ok(s) = st.state.read() else {
        return Json(serde_json::json!({ "ok": false, "error": "state lock poisoned" }));
    };
    let price = sigil_oracle::read_price(&s);
    match (q.sigil_amount, q.usds_amount) {
        (Some(g), None) => match sigil_usds::plan_mint(&s, wallet, g, height) {
            Ok(plan) => Json(serde_json::json!({
                "ok": true, "action": "mint", "height": height, "price": price.to_string(),
                "sigil_locked": g.to_string(), "usds_to_wallet": plan.usds_to_user.to_string(),
                "live": sigil_usds::usds_active(height),
            })),
            Err(e) => Json(serde_json::json!({ "ok": false, "action": "mint", "height": height, "error": e.to_string() })),
        },
        (None, Some(u)) => match sigil_usds::plan_redeem(&s, wallet, u, height) {
            Ok(plan) => Json(serde_json::json!({
                "ok": true, "action": "redeem", "height": height, "price": price.to_string(),
                "usds_burned": u.to_string(), "sigil_to_wallet": plan.sigil_to_user.to_string(),
                "live": sigil_usds::usds_active(height),
            })),
            Err(e) => Json(serde_json::json!({ "ok": false, "action": "redeem", "height": height, "error": e.to_string() })),
        },
        _ => Json(serde_json::json!({ "ok": false, "error": "pass exactly one of sigil_amount or usds_amount" })),
    }
}

#[derive(Debug, Deserialize)]
pub struct UsdsTransferRequest {
    pub from: String,
    pub to: String,
    pub amount: u128,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/usds/transfer", summary = "Wallet-signed: send USDS to another wallet (transparent token transfer; accepted by consensus from USDS_LIVE_HEIGHT)")]
pub async fn usds_transfer_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsTransferRequest>,
) -> Json<serde_json::Value> {
    // Dry-run at the tip first so a pre-activation or underfunded transfer
    // is refused with the chain's own reason instead of sitting in the
    // pending pool until MAX_AGE.
    if let (Some(from), Some(to)) = (hex32(&req.from), hex32(&req.to)) {
        let height = st.mining.tip().map(|t| t.height).unwrap_or(0);
        let tx = sigil_tx::SigilTx::Send { from, to, amount: req.amount, token: sigil_usds::USDS, fee: 0 };
        if let Some(reason) = st.state.read().ok().and_then(|s| {
            sigil_tx::apply_tx_at(&s, &send::to_signed(tx), height).err().map(|e| e.to_string())
        }) {
            return Json(serde_json::json!({ "ok": false, "error": reason, "height": height }));
        }
    }
    match st.usds.submit_transfer(&req.from, &req.to, req.amount, &req.sig, req.req_nonce) {
        Ok(tx_hash) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(tx_hash),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct UsdsMintRequest {
    pub from: String,
    pub sigil_amount: u128,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/usds/mint", summary = "Wallet-signed: lock SIGIL collateral, mint USDS")]
pub async fn usds_mint_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsMintRequest>,
) -> Json<serde_json::Value> {
    match st.usds.submit_mint(&req.from, req.sigil_amount, &req.sig, req.req_nonce) {
        Ok(tx_hash) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(tx_hash),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct UsdsRedeemRequest {
    pub from: String,
    pub usds_amount: u128,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/usds/redeem", summary = "Wallet-signed: burn USDS, release SIGIL collateral")]
pub async fn usds_redeem_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsRedeemRequest>,
) -> Json<serde_json::Value> {
    match st.usds.submit_redeem(&req.from, req.usds_amount, &req.sig, req.req_nonce) {
        Ok(tx_hash) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(tx_hash),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

// ── USDS issuer mode (usdsIssuer-20261206) ──────────────────────────────────
// On a chain whose GENESIS switched USDS to issuer mode, the chain's master issues and retires USDS. Each request
// is signed by the master's own key over a fixed text that names the chain's tag and the next issue number; the
// block carries that signature, and the chain checks it again where the USDS is created. The master's key never
// comes near this server: requests are signed on the master's own machine (`sigil-top usds issue`). On g2/g3 every
// request is refused by name ("not part of this chain").

/// An amount sent as a decimal STRING (any size) or a JSON number. Issued amounts pass JavaScript's exact-integer
/// limit (2^53) almost at once — 10^15 dollars is 10^23 base units — so wallets send strings.
#[derive(Debug, Clone, Copy)]
pub struct AmountU128(pub u128);

impl<'de> Deserialize<'de> for AmountU128 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            S(String),
            N(u64),
        }
        match Raw::deserialize(d)? {
            Raw::S(s) if !s.is_empty() && s.len() <= 39 && s.bytes().all(|b| b.is_ascii_digit()) => {
                s.parse().map(AmountU128).map_err(serde::de::Error::custom)
            }
            Raw::S(_) => Err(serde::de::Error::custom("amount must be a whole number of base units, as a decimal string")),
            Raw::N(n) => Ok(AmountU128(n as u128)),
        }
    }
}

fn zero_amount() -> AmountU128 {
    AmountU128(0)
}

#[derive(Debug, Serialize)]
pub struct UsdsIssuerResponse {
    /// Is this chain in issuer mode? `false` on g2/g3 (then everything below is zero/empty).
    pub issuer_mode: bool,
    /// The chain's master wallet (64-hex) — the only key that may issue or retire.
    pub master: String,
    /// This chain's issuer tag (64-hex): every signed request names it.
    pub chain: String,
    /// The number the next issue/retire must carry. Numbers run 1, 2, 3 … with no gap; send them one at a time.
    pub next_nonce: u64,
    /// Totals in base units (1e8 = $1): ever issued, ever retired, and outstanding (= the committed supply).
    pub issued: String,
    pub retired: String,
    pub outstanding: String,
    pub height: u64,
    /// The exact texts the master signs (`sigil_tx::wallet_auth::wallet_message`). `purpose_hex` = the purpose's
    /// UTF-8 bytes as lowercase hex; every other field lowercase hex or a decimal number, as written.
    pub issue_text: String,
    pub retire_text: String,
    pub max_purpose_bytes: usize,
}

#[flux_api_macros::api(GET, "/v1/usds/issuer", summary = "USDS issuer mode: whether this chain has it (genesis), its master, chain tag, next issue number, totals issued/retired/outstanding, and the exact texts the master signs")]
pub async fn usds_issuer_handler(State(st): State<AppState>) -> Json<ApiResponse<UsdsIssuerResponse>> {
    let height = st.mining.tip().map(|t| t.height).unwrap_or(0);
    let (mode, master, chain, next, issued, retired, supply) = st.state.read().map(|s| {
        (
            sigil_usds::issuer_mode(&s),
            s.master_wallet(),
            sigil_usds::read_issuer_chain(&s),
            sigil_usds::next_issuer_nonce(&s),
            sigil_usds::read_issued(&s),
            sigil_usds::read_retired(&s),
            sigil_usds::read_supply(&s),
        )
    }).unwrap_or((false, None, [0u8; 32], 1, 0, 0, 0));
    ApiResponse::ok(UsdsIssuerResponse {
        issuer_mode: mode,
        master: if mode { master.map(hex::encode).unwrap_or_default() } else { String::new() },
        chain: if mode { hex::encode(chain) } else { String::new() },
        next_nonce: next,
        issued: issued.to_string(),
        retired: retired.to_string(),
        outstanding: supply.to_string(),
        height,
        issue_text: "sigil-rpc/v1|usds_issue|{chain}|{authority}|{to}|{amount}|{purpose_hex}|{fee}|nonce={n}".into(),
        retire_text: "sigil-rpc/v1|usds_retire|{chain}|{authority}|{amount}|{purpose_hex}|{fee}|nonce={n}".into(),
        max_purpose_bytes: sigil_usds::MAX_PURPOSE_BYTES,
    })
}

#[derive(Debug, Deserialize)]
pub struct UsdsIssueRequest {
    /// The chain's master wallet (64-hex), whose key signed.
    pub authority: String,
    /// Who receives the new USDS (64-hex).
    pub to: String,
    /// USDS base units (1e8 = $1), preferably as a decimal string.
    pub amount: AmountU128,
    /// What it is for, ≤ 140 bytes, public.
    pub purpose: String,
    /// This chain's issuer tag (64-hex), from `GET /v1/usds/issuer`.
    pub chain: String,
    /// Native SIGIL fee in glyphs (burns); default 0.
    #[serde(default = "zero_amount")]
    pub fee: AmountU128,
    /// The issue number: `next_nonce` from `GET /v1/usds/issuer`.
    pub nonce: u64,
    /// The master's Ed25519 signature (128 hex) over the issue text.
    pub sig: String,
}

#[derive(Debug, Deserialize)]
pub struct UsdsRetireRequest {
    pub authority: String,
    pub amount: AmountU128,
    pub purpose: String,
    pub chain: String,
    #[serde(default = "zero_amount")]
    pub fee: AmountU128,
    pub nonce: u64,
    pub sig: String,
}

/// Verify the master's signature, dry-run the request against the tip (the chain's own reason if it would be
/// refused), then queue it WITH the signature for the next block.
pub fn usds_issuer_submit(st: &AppState, tx: SigilTx, nonce: u64, sig: &str) -> Json<serde_json::Value> {
    let stx = match usds::UsdsBridge::issuer_signed(tx, nonce, sig) {
        Ok(stx) => stx,
        Err(e) => return Json(serde_json::json!({ "ok": false, "error": e.message() })),
    };
    let height = st.mining.tip().map(|t| t.height).unwrap_or(0);
    if let Some(reason) = st.state.read().ok().and_then(|s| sigil_tx::apply_tx_at(&s, &stx, height).err().map(|e| e.to_string())) {
        return Json(serde_json::json!({ "ok": false, "error": reason, "height": height }));
    }
    let tx_hash = match st.usds.submit_issuer(stx) {
        Ok(h) => h,
        Err(e) => return Json(serde_json::json!({ "ok": false, "error": e.message(), "height": height })),
    };
    Json(serde_json::json!({
        "ok": true,
        "tx_hash": hex::encode(tx_hash),
        "nonce": nonce,
        "note": "queued for the next braid block; the block carries the master's signature",
    }))
}

#[flux_api_macros::api(POST, "/v1/usds/issue", summary = "Master-signed, issuer-mode chains only: issue USDS to a wallet. Signed text: sigil-rpc/v1|usds_issue|{chain}|{authority}|{to}|{amount}|{purpose_hex}|{fee}|nonce={n}")]
pub async fn usds_issue_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsIssueRequest>,
) -> Json<serde_json::Value> {
    let (Some(authority), Some(to), Some(chain)) = (hex32(&req.authority), hex32(&req.to), hex32(&req.chain)) else {
        return Json(serde_json::json!({ "ok": false, "error": "authority, to and chain must be 64-hex" }));
    };
    let tx = SigilTx::UsdsIssue { authority, to, amount: req.amount.0, purpose: req.purpose, chain, fee: req.fee.0 };
    usds_issuer_submit(&st, tx, req.nonce, &req.sig)
}

#[flux_api_macros::api(POST, "/v1/usds/retire", summary = "Master-signed, issuer-mode chains only: destroy USDS from the master's own balance. Signed text: sigil-rpc/v1|usds_retire|{chain}|{authority}|{amount}|{purpose_hex}|{fee}|nonce={n}")]
pub async fn usds_retire_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsRetireRequest>,
) -> Json<serde_json::Value> {
    let (Some(authority), Some(chain)) = (hex32(&req.authority), hex32(&req.chain)) else {
        return Json(serde_json::json!({ "ok": false, "error": "authority and chain must be 64-hex" }));
    };
    let tx = SigilTx::UsdsRetire { authority, amount: req.amount.0, purpose: req.purpose, chain, fee: req.fee.0 };
    usds_issuer_submit(&st, tx, req.nonce, &req.sig)
}

// ── the USDS <-> Polygon bridge ─────────────────────────────────────────────
// A second instance of the SAME lock/unlock pattern `bridge.rs` already
// proved live — see `usds_bridge` module docs for why it's a separate
// vault/admin/relayer instead of a generalized "any token" bridge. Every
// mutating route here returns the same flat-JSON shape `bridge_lock_handler`
// etc. already use.

#[derive(Debug, Deserialize)]
pub struct UsdsBridgeLockRequest {
    pub from: String,
    pub amount: u128,
    pub dest_polygon_address: String,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/usds_bridge/lock", summary = "Wallet-signed: lock USDS into the bridge vault for minting on Polygon")]
pub async fn usds_bridge_lock_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsBridgeLockRequest>,
) -> Json<serde_json::Value> {
    match st.usds_bridge.submit_lock(&req.from, req.amount, &req.dest_polygon_address, &req.sig, req.req_nonce) {
        Ok(rec) => Json(serde_json::json!({
            "ok": true,
            "lock_id": rec.id,
            "tx_hash": rec.tx_hash,
            "vault": usds_bridge::UsdsBridgeBridge::vault_hex(),
            "note": "queued for the next braid block — the relayer mints on Polygon once this settles",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[flux_api_macros::api(GET, "/v1/usds_bridge/locks", summary = "Gap-free feed of USDS vault locks for the relayer to poll (?since=<lock_id>)")]
pub async fn usds_bridge_locks_handler(
    State(st): State<AppState>,
    Query(q): Query<LocksSinceQuery>,
) -> Json<ApiResponse<Vec<usds_bridge::UsdsLockRecord>>> {
    ApiResponse::ok(st.usds_bridge.locks_since(q.since))
}

#[derive(Debug, Deserialize)]
pub struct UsdsBridgeUnlockRequest {
    pub relayer: String,
    pub to: String,
    pub amount: u128,
    pub polygon_burn_tx: String,
    pub sig: String,
    pub req_nonce: u64,
}

#[flux_api_macros::api(POST, "/v1/usds_bridge/unlock", summary = "Relayer-signed: release USDS from the vault against a verified Polygon burn")]
pub async fn usds_bridge_unlock_handler(
    State(st): State<AppState>,
    Json(req): Json<UsdsBridgeUnlockRequest>,
) -> Json<serde_json::Value> {
    match st.usds_bridge.submit_unlock(&req.relayer, &req.to, req.amount, &req.polygon_burn_tx, &req.sig, req.req_nonce) {
        Ok(hash) => Json(serde_json::json!({
            "ok": true,
            "tx_hash": hex::encode(hash),
            "note": "queued for the next braid block",
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[flux_api_macros::api(POST, "/v1/usds_bridge/pause", summary = "Admin-signed: freeze or unfreeze the USDS bridge")]
pub async fn usds_bridge_pause_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgePauseRequest>,
) -> Json<serde_json::Value> {
    match st.usds_bridge.set_paused(&req.admin, req.paused, &req.sig, req.req_nonce) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "paused": req.paused })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[flux_api_macros::api(POST, "/v1/usds_bridge/rotate_relayer", summary = "Admin-signed: replace the USDS bridge's relayer wallet")]
pub async fn usds_bridge_rotate_relayer_handler(
    State(st): State<AppState>,
    Json(req): Json<BridgeRotateRelayerRequest>,
) -> Json<serde_json::Value> {
    match st.usds_bridge.rotate_relayer(&req.admin, &req.new_relayer, &req.sig, req.req_nonce) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "relayer": req.new_relayer })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.message() })),
    }
}

#[derive(Debug, Serialize)]
pub struct UsdsBridgeStatusResponse {
    pub vault: String,
    pub vault_balance: String,
    pub relayer: Option<String>,
    pub admin: Option<String>,
    pub paused: bool,
    pub lock_count: usize,
}

#[flux_api_macros::api(GET, "/v1/usds_bridge/status", summary = "USDS bridge vault balance, relayer/admin wallets, paused state")]
pub async fn usds_bridge_status_handler(State(st): State<AppState>) -> Json<ApiResponse<UsdsBridgeStatusResponse>> {
    let vault = usds_bridge::USDS_BRIDGE_VAULT_WALLET;
    let vault_balance = st.state.read().map(|s| s.balance_of(&vault, &sigil_usds::USDS)).unwrap_or(0);
    ApiResponse::ok(UsdsBridgeStatusResponse {
        vault: usds_bridge::UsdsBridgeBridge::vault_hex(),
        vault_balance: vault_balance.to_string(),
        relayer: st.usds_bridge.relayer_hex(),
        admin: st.usds_bridge.admin_hex(),
        paused: st.usds_bridge.is_paused(),
        lock_count: st.usds_bridge.lock_count(),
    })
}

// ── mining on the braid ─────────────────────────────────────────────────────
//
// The same `flux-miner` challenge/submit contract `sigil-rpcd` serves, bound to
// the braid frontier instead of a separate linear chain. An existing miner needs
// only a new URL. Wire-compatible paths are mounted alongside the `/v1/` ones so
// a rig configured for `/api/v1/mining/*` works unchanged.

#[derive(Debug, Deserialize)]
pub struct ChallengeQuery {
    /// 64-hex miner wallet (canonical lowercase — the header commits to it).
    pub wallet: Option<String>,
    /// Self-reported Lane-A hashes/s; summed across live miners into `net_hps`.
    pub hps: Option<f64>,
    /// 2026-08-24 (MULTI-RIG fix): identifies THIS physical rig, distinct
    /// from the payout wallet — `flux_miner::client::rig_id()` already sends
    /// this on every fetch. Without it, two rigs mining to one wallet
    /// silently clobbered each other's hashrate report (see
    /// `MiningBridge::hps` field doc). `#[serde(default)]` + `Option` so an
    /// old client that doesn't send `&rig=` still parses exactly as before —
    /// it just falls back to the pre-fix per-wallet clobbering, not broken,
    /// only not-yet-improved.
    #[serde(default)]
    pub rig: Option<String>,
    /// 2026-08-25 (CPU/GPU miner list): `"cpu"` or `"gpu"`, sent by
    /// `flux_miner::client::fetch_challenge`. `#[serde(default)]` + `Option`,
    /// same backward-compat shape as `rig` — an old client omitting this
    /// just reports as `MinerKind::Unknown`, never fails to parse.
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MinersResponse {
    pub height: Option<u64>,
    pub net_hps: f64,
    pub live_miners: usize,
    pub blocks_accepted: u64,
    pub shares_accepted: u64,
    pub queued_solves: usize,
    pub rejects: Vec<(String, u64)>,
    /// This caller's own last-reported Lane-A rate — `0.0` unless `?wallet=`
    /// was passed and that wallet has an unexpired self-report (see
    /// [`mining::MiningBridge::hps_for_wallet_total`]). 2026-08-23: the wallet UI's "my
    /// hashrate" topbar pill was reading this off a per-miner array this
    /// endpoint never returned; this is that missing per-wallet readback.
    pub my_hps: f64,
    /// 2026-08-25 (SIGIL Network Power modal): the real per-(wallet, rig)
    /// list — address, rig id, rate, staleness, CPU/GPU kind. See
    /// `mining::MiningBridge::miners_snapshot` doc for why this deliberately
    /// omits blocks-found/rewards-earned/source columns a Quillon port would
    /// otherwise fabricate.
    pub miners: Vec<mining::MinerEntry>,
    /// Live hashrate belonging to miners who HAVE published a shield key — i.e.
    /// the share of network power that actually grows the anonymity set, because
    /// only a registered wallet's coinbase mints a pool note.
    ///
    /// 2026-08-26. SIGIL is privacy-only for peer-to-peer sends, yet its shielded
    /// pool was sitting at one note while 86 MH/s mined away, and no endpoint
    /// reported the discrepancy. `net_hps` answers "how much work is the network
    /// doing"; this answers "how much of that work is buying privacy" — the
    /// number the whole opt-in design lives or dies on.
    pub shielded_hps: f64,
    /// `shielded_hps / net_hps` as a percentage, `0.0` when the network is idle.
    /// Broken out so a dashboard does not have to re-derive it (and get the
    /// divide-by-zero wrong).
    pub shielded_hps_pct: f64,
    /// How many wallets have published a shield key chain-wide — mining or not.
    /// `None` if chain state could not be read.
    pub registered_shield_keys: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct MinersQuery {
    /// 64-hex wallet to look up `my_hps` for. Omit for the aggregate-only view.
    pub wallet: Option<String>,
}

/// `?range=24h|7d|30d|1y|all` — see `mining_history::HistoryRange`. Missing
/// or unrecognized defaults to `24h` (the original Quillon modal's only
/// option), same permissive-default shape as the rest of this API.
#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    pub range: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HistoryResponse {
    pub history: Vec<mining_history::HistoryPoint>,
}

#[flux_api_macros::api(GET, "/v1/mining/hashrate/history", summary = "Durable historical network hashrate/miner-count series (24h/7d/30d/1y/all)")]
pub async fn mining_hashrate_history(
    State(st): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> Json<ApiResponse<HistoryResponse>> {
    let range = mining_history::HistoryRange::parse(q.range.as_deref().unwrap_or("24h"));
    let history = st.history.query_range(range, now_ms() / 1000);
    ApiResponse::ok(HistoryResponse { history })
}

#[flux_api_macros::api(GET, "/v1/mining/challenge", summary = "Dual-lane challenge bound to the braid frontier")]
pub async fn mining_challenge(
    State(st): State<AppState>,
    Query(q): Query<ChallengeQuery>,
) -> Result<Json<flux_miner::client::Challenge>, StatusCode> {
    // WIRE-COMPAT (P1 fix): the shipping flux-miner client deserializes the
    // response body DIRECTLY into `Challenge` (`client.rs` → `.json::<Challenge>()`),
    // exactly as `sigil-rpcd` serves it. Wrapping it in the `ApiResponse` envelope
    // made every miner silently fail to parse the reply and produce 0 shares while
    // still registering as a live miner. Return the RAW `Challenge`, like rpcd.
    let wallet = q.wallet.as_deref().and_then(hex32);
    // Bound + sanitize defensively even though the shipping client already
    // does this (`flux_miner::client::sanitize_rig_id`) — an untrusted caller
    // could send an oversized/adversarial string, and this becomes a HashMap
    // key held for up to HPS_IDLE_MS, so don't trust the wire blindly.
    let rig = q.rig.as_deref().map(|r| {
        r.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
            .take(24)
            .collect::<String>()
    }).filter(|r| !r.is_empty());
    if let Some(hps) = q.hps {
        let kind = MinerKind::parse(q.kind.as_deref());
        st.mining.report_hps_kind(wallet, rig.clone(), Some(hps), kind, now_ms());
    }
    match st.mining.challenge_for(wallet, rig, now_ms()) {
        Some(c) => Ok(Json(c)),
        // No mineable frontier yet → a real 503 so the client's `.error_for_status()?`
        // retries cleanly instead of trying to parse an envelope as a Challenge.
        None => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[flux_api_macros::api(POST, "/v1/mining/submit", summary = "Submit a solved dual-lane share; a full solve mints a braid block")]
pub async fn mining_submit(
    State(st): State<AppState>,
    Json(sub): Json<flux_miner::client::Submission>,
) -> Json<flux_miner::client::SubmitResult> {
    // WIRE-COMPAT (P1 fix): the client reads the response body as a raw
    // `SubmitResult` (`client.rs` → `.json::<SubmitResult>()`), matching rpcd.
    // No `ApiResponse` envelope here for the same reason as `mining_challenge`.
    use flux_miner::client::SubmitResult;
    let result = match st.mining.submit(&sub) {
        SubmitOutcome::Block { .. } => {
            SubmitResult { accepted: true, reason: None, share: false }
        }
        SubmitOutcome::Share { .. } => {
            SubmitResult { accepted: true, reason: None, share: true }
        }
        SubmitOutcome::Rejected { kind, detail } => SubmitResult {
            accepted: false,
            reason: Some(format!("{}: {}", kind.as_str(), detail)),
            share: false,
        },
    };
    Json(result)
}

#[flux_api_macros::api(GET, "/v1/dagknight/recent", summary = "Recent finalized blocks with v2 GHOSTDAG blue/red coloring, for the DagKnight visualization")]
pub async fn dagknight_recent(State(st): State<AppState>) -> Json<ApiResponse<dagknight::DagSnapshot>> {
    ApiResponse::ok(st.dagknight.get())
}

/// What the "Peers" network-map modal renders: this node's own identity +
/// mesh-health aggregate (from `NetworkManager::summary()`) plus the real,
/// individual connected peers (from `connected_peer_infos()`) — everything a
/// caller needs to draw a real hub-and-spoke map of the ACTUAL sigil-g0
/// connections this node has, not a browser-isolated guess at the network.
#[derive(Debug, Serialize)]
pub struct NetworkTopologyResponse {
    pub self_node_id: String,
    pub listen_addr: String,
    pub started: bool,
    pub peer_count: u32,
    pub dagknight_round: u64,
    pub mesh_quality: String,
    pub estimated_drop_rate: f64,
    pub avg_block_latency_ms: f64,
    pub blocks_received: u64,
    pub messages_processed: u64,
    pub fan_out: u32,
    pub topics: Vec<String>,
    pub bootstrap_peers: Vec<String>,
    /// Real connected peers — multiaddr, connected-since, protocols, agent
    /// version. This is the actual list the map draws nodes from.
    pub peers: Vec<flux_p2p::swarm::PeerInfo>,
    /// Each peer's last-known chain height, keyed by peer_id — lets the map
    /// color a peer by how caught-up it is instead of just "connected: yes".
    pub peer_heights: std::collections::HashMap<String, u64>,
    /// 2026-09-07 (K-gauge v2): what each peer last said about its chain — height, tip
    /// hash, wallet state root, finalized — and whether that AGREES with this node's own
    /// block at that height (`tip_matches_local`, `state_root_matches_local`; `None` when
    /// the comparison was not possible). This is the consensus gauge's cross-node channel.
    pub peer_views: std::collections::HashMap<String, flux_p2p::PeerChainView>,
    /// This node's own view, refreshed every heartbeat — what peers compare against.
    pub local_view: Option<flux_p2p::PeerChainView>,
    /// 2026-11-30: where each connected peer really is — `same` (the connection ends in a SIGIL
    /// node on this machine), `other`, `relay` (passes through another program here; the node is
    /// elsewhere) or `unknown` — decided from this machine's own socket table, never from the
    /// address alone (a relay makes a remote node look like 127.0.0.1). See `peer_place`.
    pub peer_places: std::collections::HashMap<String, peer_place::PeerPlace>,
    /// The counts a screen may print: connected / same_machine / other_machine / via_relay /
    /// unknown / machines_at_least, and the method that decided them.
    pub places: peer_place::PlaceCounts,
}

/// The certified tip as a post-quantum tip proof: `sigil-tip-proof` flavor `SqiSignBlob` —
/// the producer's SQIsign L5 signature over `version || network_id || height || the four
/// header roots` of the newest certified spine block. A light client verifies it with
/// `TipProof::verify_sqisign(network_id, producer_pk_sqisign)` and needs neither the chain
/// nor this node's word. Refreshed at most once a second (SQIsign signing is not free).
#[flux_api_macros::api(GET, "/v1/finality/tip-proof", summary = "Certified tip signed with the producer's SQIsign L5 key (tip-proof flavor SqiSignBlob)")]
pub async fn finality_tip_proof_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let tp = st.tip_proof.read().ok().and_then(|g| g.clone());
    Json(serde_json::json!({ "ok": tp.is_some(), "tip_proof": tp, "ts_ms": now_ms() }))
}

/// The newest finality certificate this node settled on — the thing a wallet can check
/// for itself instead of trusting "applied". Each vote is an Ed25519 signature over
/// `b"SIGIL_FINALITY_VOTE_V0" ‖ height (u64 LE) ‖ spine_block_hash ‖ order_hash` by the
/// listed validator (a committee member's public key; on today's chain the producer's,
/// the same key that signs blocks and acceptance receipts). `gate` says under which
/// honesty label this node lets certificates drive settlement — see
/// `FinalityWire::gate_mode` in sigil-node.
#[flux_api_macros::api(GET, "/v1/finality/certificate", summary = "Newest finality certificate this node settled on, with every validator's signed vote")]
pub async fn finality_certificate_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let cert = st.finality.read().ok().and_then(|g| g.clone());
    Json(serde_json::json!({
        "ok": true,
        "certificate": cert,
        "vote_signing_bytes": "SIGIL_FINALITY_VOTE_V0 || height u64 LE || spine_block_hash[32] || order_hash[32]",
        "ts_ms": now_ms(),
    }))
}

/// The K-gauge as THIS NODE measures it, published together with the observables it was computed
/// from — see `kgauge`'s module docs for why that pairing is the whole point.
///
/// `ready` is false on the first call after a restart: K is defined over a window and one sample
/// is not a window. Callers should poll on whatever cadence they care about; the window is simply
/// the wall-clock gap between consecutive calls, and it is reported as `window_secs` so a reader
/// can see the interval their own polling produced rather than assume a configured one.
///
/// `caveats` is not decoration. It names every channel the gauge could not answer, and on this
/// node it will always contain the P2P-bytes entry, because `flux-p2p` counts gossip messages and
/// not bytes and this node refuses to pass one off as the other.
#[flux_api_macros::api(GET, "/v1/kgauge", summary = "The K-gauge computed by this node, published with the observables behind it")]
pub async fn kgauge_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    use flux_kgauge::observables::{CounterSample, NetworkSize};

    let now = now_ms();
    let snap = st.dagknight.get();
    let window = kgauge::window_from_blocks(&snap.blocks);

    let (peer_count, network_height) = match st.network.as_ref() {
        Some(net) => {
            let summary = net.summary();
            let health = summary.mesh_health.unwrap_or_default();
            // The best height any peer claims. Zero means "nobody told us", which the gauge
            // treats as unavailable rather than as "we are fully synced" — the difference
            // between those two is the entire value of the channel.
            let best = health.peer_heights.values().copied().max().unwrap_or(0);
            (u64::from(summary.peer_count), best)
        }
        None => (0, 0),
    };

    let local_height = st.mining.tip().map(|t| t.height).unwrap_or(0);

    // Accepted work is what the bridge counts directly. SUBMITTED has no counter of its own, so
    // it is reconstructed as accepted + everything that was rejected, by reason. That is a real
    // derivation from real counters; setting submitted = accepted would have been easier and
    // would have asserted a 100% acceptance rate this node never measured.
    let (_net_hps, _live_rigs, accepted_blocks, accepted_shares, rejects) = st.mining.stats(now);
    let rejected: u64 = rejects.iter().map(|(_, n)| *n).sum();
    let mining_accepted = accepted_blocks.saturating_add(accepted_shares);
    let mining_submitted = mining_accepted.saturating_add(rejected);

    let current = CounterSample {
        mining_submitted,
        mining_accepted,
        // Deliberately absent, not approximated — see the module docs.
        p2p_bytes_in: 0,
        p2p_bytes_out: 0,
        peer_count,
        local_height,
        network_height,
    };

    // This node plus the peers it can currently see. An estimate, and labelled as one.
    let network_size = NetworkSize::Estimated(peer_count.saturating_add(1));

    match kgauge::observe(current, window, network_size, now) {
        Some(r) => Json(serde_json::json!({
            "ok": true,
            "ready": true,
            "k_enhanced": r.report.k_enhanced,
            "driving_value": r.report.driving_value(),
            "actionable": r.report.is_actionable(),
            "enhancement_ratio": r.report.enhancement_ratio(),
            "report": r.report,
            "observables": r.observables,
            "reject_reasons": rejects,
            "ts_ms": now,
        })),
        None => Json(serde_json::json!({
            "ok": true,
            "ready": false,
            "reason": "a window needs two samples; this call established the baseline. Poll again.",
            "ts_ms": now,
        })),
    }
}

/// EVERYTHING TWO NODES MUST AGREE ON, in one response, so agreement can be CHECKED rather than
/// assumed.
///
/// Redundancy is a claim about disagreement being detectable, and until now SIGIL had no single
/// place to look. The four header roots each commit to a different half of the state, and they
/// were reachable only by reading a block, or a log line, or three separate endpoints.
///
/// **`wallet_state_root` is the answer to "do the balances match".** It is an additive multiset
/// accumulator over every live `(wallet, token) → amount` entry, so two nodes reporting the same
/// `wallet_state_root` at the same height agree on EVERY balance — not a sample of them, all of
/// them. There is no need to enumerate wallets across nodes and diff them; the root already is
/// that diff, computed by both sides independently and committed in the header.
///
/// The other three cover the rest: `dex_state_root` every pool and LP position,
/// `event_log_root` the block's typed event log, `contract_state_root` every VM storage slot.
/// `shielded` covers the private side, where the anchor is the note tree's root and the
/// nullifier count is how many notes have been spent.
///
/// **How to use it.** Poll both nodes until `height` matches, then compare the rest byte for
/// byte. Comparing at DIFFERENT heights proves nothing — the roots roll forward every block, so
/// two honest nodes one block apart legitimately disagree, and reading that as a fork is a
/// mistake this box has made before (2026-09-10, called on 5524521 vs 5524523).
#[flux_api_macros::api(GET, "/v1/integrity", summary = "The four state roots, supply and shielded-pool state — what two nodes must agree on at the same height")]
pub async fn integrity_handler(State(st): State<AppState>) -> Json<serde_json::Value> {
    let guard = match st.state.read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let roots = guard.roots();
    let pool = guard.shielded();
    let supply = guard.native_supply();
    // The height these roots belong to. Comparing roots without it is meaningless — and
    // reporting 0 for "I do not know yet" is WORSE than meaningless: two nodes freshly restarted
    // would both say 0, match, and be compared at heights that are not the same height. A
    // measuring instrument that can report false agreement is not a measuring instrument. So an
    // unknown height is `null` and `ok` is false, and the checker refuses to compare.
    // The APPLIED height, which a follower knows and a mining tip does not. See `height`.
    let height = crate::height::get();

    // The height this node CERTIFIES as final (from the adopted committee certificate). On a
    // healthy node this tracks the tip; on a follower whose state-apply has stalled it can run
    // far ahead of `height` (the APPLIED height). That gap is the one integrity fact this
    // endpoint used to hide: a node can certify H as final while its four state roots still
    // reflect an earlier block M < H, so its roots are NOT the finalized state. We surface it
    // rather than let a consumer read `finalized` and assume the roots below match it.
    let finalized_height: Option<u64> = st.finality.read().ok().and_then(|g| g.clone()).and_then(|v| {
        v.get("height").and_then(|x| x.as_u64())
            .or_else(|| v.get("certificate").and_then(|c| c.get("height")).and_then(|x| x.as_u64()))
    });
    // Blocks certified-final but NOT yet applied to the state these roots come from.
    let unapplied_finalized_gap: Option<u64> = match (finalized_height, height) {
        (Some(f), Some(h)) => Some(f.saturating_sub(h)),
        _ => None,
    };
    // The roots below are the FINALIZED state only when nothing final is still unapplied.
    let roots_are_finalized_state = unapplied_finalized_gap.map(|g| g == 0);

    Json(serde_json::json!({
        "ok": height.is_some(),
        "height": height,
        "applied_height": height,
        "finalized_height": finalized_height,
        "unapplied_finalized_gap": unapplied_finalized_gap,
        "roots_are_finalized_state": roots_are_finalized_state,
        "roots": {
            // Commits to every wallet balance — see this handler's docs.
            "wallet_state_root": hex::encode(roots.wallet_state_root),
            "dex_state_root": hex::encode(roots.dex_state_root),
            "event_log_root": hex::encode(roots.event_log_root),
            "contract_state_root": hex::encode(roots.contract_state_root),
            // THE FIFTH ROOT — the shielded pool commitment (notes root, note count,
            // nullifier multiset, value locked, epoch, sealed-epoch roots). Computed on
            // every node; carried in the header from `shielded_pool_root_in_header`.
            "shielded_pool_root": hex::encode(guard.shielded_pool_root()),
        },
        // `true` once `applied_height` ≥ sigil_header::SHIELDED_POOL_ROOT_ACTIVATION_HEIGHT:
        // from there a follower REFUSES a block whose header root differs from its own.
        "shielded_pool_root_in_header": height.map(sigil_header::shielded_pool_root_required),
        "shielded_pool_root_activation_height": sigil_header::shielded_pool_root_activation_height(),
        "native_supply": supply.to_string(),
        "shielded": {
            "anchor": hex::encode(pool.current_root()),
            "notes": pool.len(),
            "nullifiers": pool.nullifier_count(),
        },
        "compare": "poll both nodes until `height` matches, then compare `roots`, `native_supply` and `shielded`. A difference at DIFFERENT heights is just time passing, not a fork.",
        "caveat": "`height` is the last APPLIED block and the roots are read from live state; SigilState does not carry its own applied height, so under load the pair can be a block or two apart. Agreement is therefore strong evidence, but a SINGLE mismatch is inconclusive — re-sample, and treat only a mismatch that persists across several matched-height samples as a fork. `height: null` means this node does not yet know its tip and nothing here may be compared. If `unapplied_finalized_gap` > 0 the node certifies a higher `finalized_height` than it has APPLIED: these roots reflect `applied_height`, NOT the finalized tip, so do not treat them as this node's finalized state until it catches up.",
        "ts_ms": now_ms(),
    }))
}

#[flux_api_macros::api(GET, "/v1/network/topology", summary = "Real peer connections + mesh health, for the network map UI")]
pub async fn network_topology(State(st): State<AppState>) -> Json<ApiResponse<NetworkTopologyResponse>> {
    let Some(net) = st.network.as_ref() else {
        return ApiResponse::err("network manager not available on this node");
    };
    let summary = net.summary();
    let health = summary.mesh_health.unwrap_or_default();
    let peers = net.connected_peer_infos();
    let ends: Vec<(String, String)> = peers.iter().map(|p| (p.peer_id.clone(), p.multiaddr.clone())).collect();
    // Reads /proc (a full owner scan is ~0.4 s, cached 60 s per socket): off the async runtime.
    let (peer_places, places) = tokio::task::spawn_blocking(move || peer_place::places(&ends))
        .await
        .unwrap_or_else(|_| (Default::default(), peer_place::PlaceCounts { connected: peers.len(), method: "not decided".into(), ..Default::default() }));
    ApiResponse::ok(NetworkTopologyResponse {
        self_node_id: summary.node_id,
        listen_addr: summary.listen_addr,
        started: summary.started,
        peer_count: summary.peer_count,
        dagknight_round: summary.dagknight_round,
        mesh_quality: health.quality,
        estimated_drop_rate: health.estimated_drop_rate,
        avg_block_latency_ms: health.avg_block_latency_ms,
        blocks_received: health.blocks_received,
        messages_processed: health.messages_processed,
        fan_out: health.fan_out,
        topics: summary.topics,
        bootstrap_peers: summary.bootstrap_peers,
        peers,
        peer_heights: health.peer_heights,
        peer_views: health.peer_views,
        local_view: health.local_view,
        peer_places,
        places,
    })
}

/// `?window=<blocks>` — how many recent blocks to attribute over. 0 or missing
/// means everything the ring still holds (~4096 blocks).
#[derive(serde::Deserialize)]
pub struct AttributionQuery {
    pub window: Option<usize>,
}

/// The answer to "are miners actually being paid?", in one call.
#[derive(serde::Serialize)]
pub struct AttributionResponse {
    pub blocks: usize,
    pub height_lo: u64,
    pub height_hi: u64,
    pub real_solve_blocks: usize,
    pub share_pool_blocks: usize,
    pub producer_fallback_blocks: usize,
    /// Stringified — these are u128 raw base units and JSON numbers are f64.
    pub real_solve_value: String,
    pub share_pool_value: String,
    pub producer_fallback_value: String,
    /// Share of emitted VALUE that went to the producer wallet by default.
    /// This is THE number: >50% on a live network means miners are not paid.
    pub producer_fallback_pct: f64,
    pub mean_payees_when_paid: f64,
    /// Blocks whose payout included at least one shielded recipient.
    pub blocks_with_shielded_payees: usize,
    /// Share of paid-out value that landed as PRIVATE notes instead of a transparent
    /// balance. **Check this before concluding a miner is unpaid** — a shielded miner's
    /// `/v1/balance` stays at 0 by design while it earns normally.
    pub shielded_value_pct: f64,
    pub alarm: bool,
    /// Plain-language reading of the numbers above — a bare percentage has
    /// already failed to alarm anyone twice.
    pub verdict: String,
}

#[flux_api_macros::api(GET, "/v1/mining/attribution", summary = "Where each minted block's miner slice went — real solve, share pool, or producer fallback")]
pub async fn mining_attribution(
    Query(q): Query<AttributionQuery>,
) -> Json<ApiResponse<AttributionResponse>> {
    let s = attribution::summary(q.window.unwrap_or(0));
    ApiResponse::ok(AttributionResponse {
        blocks: s.blocks,
        height_lo: if s.blocks == 0 { 0 } else { s.height_lo },
        height_hi: s.height_hi,
        real_solve_blocks: s.real_solve_blocks,
        share_pool_blocks: s.share_pool_blocks,
        producer_fallback_blocks: s.producer_fallback_blocks,
        real_solve_value: s.real_solve_value.to_string(),
        share_pool_value: s.share_pool_value.to_string(),
        producer_fallback_value: s.producer_fallback_value.to_string(),
        producer_fallback_pct: s.producer_fallback_pct,
        mean_payees_when_paid: s.mean_payees_when_paid,
        blocks_with_shielded_payees: s.blocks_with_shielded_payees,
        shielded_value_pct: s.shielded_value_pct,
        alarm: s.alarm,
        verdict: attribution::verdict(&s),
    })
}

#[flux_api_macros::api(GET, "/v1/mining/miners", summary = "Live mining power and accept/reject counters")]
pub async fn mining_miners(
    State(st): State<AppState>,
    Query(q): Query<MinersQuery>,
) -> Json<ApiResponse<MinersResponse>> {
    let (net_hps, live_miners, blocks, shares, rejects) = st.mining.stats(now_ms());
    let wallet = q.wallet.as_deref().and_then(hex32);
    let mut miners = st.mining.miners_snapshot(now_ms());

    // 2026-08-26: annotate each rig with whether its wallet has published a shield
    // key, and total the hashrate that does. `MiningBridge` holds no chain-state
    // handle by design, so this is the layer that can answer it — one read lock,
    // one registry lookup per rig (a HashMap get), well inside this endpoint's
    // existing cost. A poisoned lock yields `None`/`0.0` rather than a confident
    // `false`, which would read as "nobody is registered" — the exact wrong
    // conclusion to draw from a failed read.
    let (shielded_hps, registered_shield_keys) = match st.state.read() {
        Ok(guard) => {
            let pool = guard.shielded();
            let hps = mining::annotate_shielded(&mut miners, |w| Some(pool.shielded_address(w).is_some()));
            (hps, Some(pool.registered_addresses()))
        }
        // Chain state unreadable — say "unknown", never "nobody is registered".
        Err(_) => (mining::annotate_shielded(&mut miners, |_| None), None),
    };
    let shielded_hps_pct = mining::shielded_pct(shielded_hps, net_hps);

    ApiResponse::ok(MinersResponse {
        height: st.mining.tip().map(|t| t.height),
        net_hps,
        live_miners,
        blocks_accepted: blocks,
        shares_accepted: shares,
        queued_solves: st.mining.queued_solves(),
        rejects,
        my_hps: st.mining.hps_for_wallet_total(wallet),
        miners,
        shielded_hps,
        shielded_hps_pct,
        registered_shield_keys,
    })
}

/// Build the money router with tower middleware tuned for a money workload
/// (Quillon's stack: concurrency cap, timeout, permissive CORS, body limit).
pub fn router(state: AppState) -> Router {
    use tower_http::cors::CorsLayer;
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/search", get(search_handler))
        .route("/v1/balance", get(balance))
        .route("/v1/supply", get(supply))
        .route("/v1/transactions", post(submit_transaction))
        .route("/v1/transactions/:hash", get(tx_status))
        .route("/v1/transactions/:hash/wait", get(tx_wait))
        .route("/v1/events", get(events_stream))
        .route("/v1/sync/queue", get(sync_queue_handler))
        .route("/v1/events/status", get(events_status))
        .route("/v1/webhooks", post(webhook_register))
        .route("/v1/webhooks/:id", get(webhook_get).delete(webhook_delete))
        .route("/api/v1/transactions/:hash", get(tx_status))
        .route("/api/v1/transactions/:hash/wait", get(tx_wait))
        .route("/api/v1/events", get(events_stream))
        .route("/v1/send", post(send_handler))
        .route("/v1/shielded/register", post(shielded_register_handler))
        .route("/v1/shield", post(shield_handler))
        .route("/v1/shielded_send", post(shielded_send_handler))
        .route("/v1/shielded_send/bin", post(shielded_send_bin_handler))
        .route("/v1/unshield", post(unshield_handler))
        .route("/v1/unshield/bin", post(unshield_bin_handler))
        .route("/v1/shielded/anchor", get(shielded_anchor_handler))
        .route("/v1/shielded/nullifiers", get(shielded_nullifiers_handler))
        .route("/v1/shielded/leaves", get(shielded_leaves_handler))
        .route("/v1/shielded/tags", get(shielded_tags_handler))
        .route("/v1/shielded/has", get(shielded_has_commitment_handler))
        .route("/v1/shielded/has_bucket", get(shielded_has_bucket_handler))
        .route("/v1/shielded/door", get(shielded_door_handler))
        .route("/v1/shielded/address", get(shielded_address_handler))
        .route("/v1/eth/usdc", get(eth_usdc_handler))
        .route("/v1/aether/root", get(aether::aether_root))
        .route("/v1/aether/ls", get(aether::aether_ls))
        .route("/v1/aether/stat", get(aether::aether_stat))
        .route("/v1/aether/cat", get(aether::aether_cat))
        .route("/v1/aether/recover", get(aether::aether_recover))
        .route("/v1/aether/put", post(aether::aether_put))
        .route("/v1/court/status", get(court::court_status))
        .route("/v1/court/constitution", get(court::court_constitution))
        .route("/v1/court/docket", get(court::court_docket))
        .route("/v1/court/bench", get(court::court_bench))
        .route("/v1/court/precedents", get(court::court_precedents))
        .route("/v1/court/challenge", get(court::court_challenge))
        .route("/v1/court/act_challenge", get(court::court_act_challenge))
        .route("/v1/court/roots", get(court::court_roots))
        .route("/v1/court/case", post(court::court_file_case))
        .route("/v1/court/case/hear", post(court::court_hear))
        .route("/v1/court/case/rule", post(court::court_rule))
        .route("/v1/court/case/appeal", post(court::court_appeal))
        .route("/v1/court/case/decide_appeal", post(court::court_decide_appeal))
        .route("/v1/court/disclosure/self", post(court::court_self_disclosure))
        .route("/v1/court/disclosure/order", post(court::court_order))
        .route("/v1/court/disclosure/revoke", post(court::court_revoke))
        .route("/v1/court/packet/:root", get(court::court_packet))
        .route("/v1/court/packet/:root/csv", get(court::court_packet_csv))
        .route("/v1/court/packet/:root/verify", get(court::court_packet_verify))
        .route("/v1/nation/status", get(nation::nation_status))
        .route("/v1/nation/citizen", get(nation::nation_citizen))
        .route("/v1/nation/attest", post(nation::nation_attest))
        .route("/v1/nation/welfare/claim", post(nation::nation_welfare_claim))
        .route("/v1/nation/attest_wallet", post(nation::nation_attest_wallet))
        .route("/v1/nation/welfare/claim_wallet", post(nation::nation_claim_wallet))
        .route("/v1/nation/oracle/push_wallet", post(nation::nation_oracle_push_wallet))
        .route("/v1/nation/oracle/delegate_wallet", post(nation::nation_oracle_delegate_wallet))
        .route("/v1/gauge", get(nation::gauge_status))
        .route("/v1/gauge/push_wallet", post(nation::gauge_push_wallet))
        .route("/v1/rocky", get(nation::rocky_status))
        .route("/v1/rocky/call_wallet", post(nation::rocky_call_wallet))
        .route("/v1/mining/challenge", get(mining_challenge))
        .route("/v1/mining/submit", post(mining_submit))
        .route("/v1/mining/miners", get(mining_miners))
        .route("/v1/mining/attribution", get(mining_attribution))
        .route("/v1/mining/hashrate/history", get(mining_hashrate_history))
        .route("/v1/dagknight/recent", get(dagknight_recent))
        .route("/v1/kgauge", get(kgauge_handler))
        .route("/v1/integrity", get(integrity_handler))
        .route("/v1/network/topology", get(network_topology))
        .route("/v1/finality/certificate", get(finality_certificate_handler))
        .route("/v1/finality/tip-proof", get(finality_tip_proof_handler))
        .route("/v1/bridge/lock", post(bridge_lock_handler))
        .route("/v1/bridge/lock/prepare", post(bridge_lock_prepare_handler))
        .route("/v1/bridge/locks", get(bridge_locks_handler))
        .route("/v1/bridge/unlock", post(bridge_unlock_handler))
        .route("/v1/bridge/pause", post(bridge_pause_handler))
        .route("/v1/bridge/rotate_relayer", post(bridge_rotate_relayer_handler))
        .route("/v1/bridge/status", get(bridge_status_handler))
        .route("/v1/pools", get(pools_handler))
        .route("/v1/swap", post(swap_handler))
        .route("/v1/add_liquidity", post(add_liquidity_handler))
        .route("/v1/remove_liquidity", post(remove_liquidity_handler))
        .route("/v1/usds/status", get(usds_status_handler))
        .route("/v1/usds/quote", get(usds_quote_handler))
        .route("/v1/usds/mint", post(usds_mint_handler))
        .route("/v1/usds/redeem", post(usds_redeem_handler))
        .route("/v1/usds/transfer", post(usds_transfer_handler))
        .route("/v1/usds/issuer", get(usds_issuer_handler))
        .route("/v1/usds/issue", post(usds_issue_handler))
        .route("/v1/usds/retire", post(usds_retire_handler))
        .route("/v1/usds_bridge/lock", post(usds_bridge_lock_handler))
        .route("/v1/usds_bridge/locks", get(usds_bridge_locks_handler))
        .route("/v1/usds_bridge/unlock", post(usds_bridge_unlock_handler))
        .route("/v1/usds_bridge/pause", post(usds_bridge_pause_handler))
        .route("/v1/usds_bridge/rotate_relayer", post(usds_bridge_rotate_relayer_handler))
        .route("/v1/usds_bridge/status", get(usds_bridge_status_handler))
        // Wire-compatible aliases: a rig pointed at the rpcd paths keeps working
        // when its URL moves to the braid node.
        .route("/api/v1/mining/challenge", get(mining_challenge))
        .route("/api/v1/mining/submit", post(mining_submit))
        .route("/api/v1/mining/miners", get(mining_miners))
        .route("/api/v1/mining/attribution", get(mining_attribution))
        .route("/api/v1/mining/hashrate/history", get(mining_hashrate_history))
        .route("/api/v1/dagknight/recent", get(dagknight_recent))
        .route("/api/v1/kgauge", get(kgauge_handler))
        .route("/api/v1/integrity", get(integrity_handler))
        // Wallet-compatible aliases (2026-08-16): sigil-top's embedded wallet
        // (gui/sigil-wallet-tron-embedded.html) calls these exact /api/v1/...
        // paths same-origin through its proxy, which defaults to rpcd
        // (SIGIL_NODE_URL unset -> :8099) — dead since 2026-08-15, frozen at
        // height 325651, while this braid has been live and growing the whole
        // time. The wallet was showing stale/wrong balance and transaction
        // data with no visible error (operator-reported live). fetchBal()'s
        // parser already handles EITHER response shape defensively
        // (`j.balance` for rpcd's flat body, `j.data.balance` for this API's
        // wrapped ApiResponse envelope), so no client-side change is needed —
        // only routing the request here actually reaches live data. Only
        // balance is aliased in this pass (the specific complaint); a real
        // /api/v1/status + /api/v1/recent port is separate, larger follow-up
        // work, not done here. /api/v1/search WAS the other half of that
        // gap — it's done now (2026-08-20): real indexing via
        // sigil-node's search_index.rs, tailing ChainLog in the background.
        .route("/api/v1/search", get(search_handler))
        .route("/api/v1/balance", get(balance))
        .route("/api/v1/supply", get(supply))
        // The wallet's `doSend` posts here directly (gui/sigil-wallet-tron-
        // embedded.html) — this is the fix for the "HTTP 200 send feature
        // doesn't work" report: the route didn't exist before, so every send
        // 404'd, and serve.rs's proxy (see its own fix) was masking that 404
        // as a fake "200 OK" with an unparseable body.
        .route("/api/v1/send", post(send_handler))
        .route("/api/v1/eth/usdc", get(eth_usdc_handler))
        .route("/api/v1/pools", get(pools_handler))
        .route("/api/v1/swap", post(swap_handler))
        .route("/api/v1/add_liquidity", post(add_liquidity_handler))
        .route("/api/v1/remove_liquidity", post(remove_liquidity_handler))
        .route("/api/v1/usds/status", get(usds_status_handler))
        .route("/api/v1/usds/quote", get(usds_quote_handler))
        .route("/api/v1/usds/mint", post(usds_mint_handler))
        .route("/api/v1/usds/redeem", post(usds_redeem_handler))
        .route("/api/v1/usds/transfer", post(usds_transfer_handler))
        .route("/api/v1/usds/issuer", get(usds_issuer_handler))
        .route("/api/v1/usds/issue", post(usds_issue_handler))
        .route("/api/v1/usds/retire", post(usds_retire_handler))
        .route("/api/v1/nation/oracle/delegate_wallet", post(nation::nation_oracle_delegate_wallet))
        .route("/api/v1/usds_bridge/lock", post(usds_bridge_lock_handler))
        .route("/api/v1/usds_bridge/locks", get(usds_bridge_locks_handler))
        .route("/api/v1/usds_bridge/unlock", post(usds_bridge_unlock_handler))
        .route("/api/v1/usds_bridge/pause", post(usds_bridge_pause_handler))
        .route("/api/v1/usds_bridge/rotate_relayer", post(usds_bridge_rotate_relayer_handler))
        .route("/api/v1/usds_bridge/status", get(usds_bridge_status_handler))
        .layer(axum::extract::DefaultBodyLimit::max(50 * 1024 * 1024))
        .layer(tower_http::timeout::TimeoutLayer::new(Duration::from_secs(30)))
        // Response compression, negotiated per request (`Accept-Encoding`). The JSON this
        // API serves is mostly hex — 4 bits of entropy per byte — so it halves on the wire:
        // `/v1/shielded/leaves` measured 20.77 MB raw → 10.7 MB gzip / 9.8 MB zstd
        // (2026-09-14), and it was the body every phone pulled uncompressed on a rescan.
        // Browsers, OkHttp and reqwest(gzip) decode transparently; a client that sends no
        // `Accept-Encoding` gets the bytes it always got. SSE (`text/event-stream`) is
        // excluded by the layer's default predicate, so `/v1/events` still streams frame by
        // frame. The proxies in front pass `Content-Encoding` through and q-flux checks
        // `already_encoded` before its own gzip, so nothing double-compresses.
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// Spawn the API on `addr` (e.g. "0.0.0.0:8181"), sharing the producer's state.
/// Non-blocking: runs on the caller's tokio runtime.
pub async fn serve(addr: &str, state: AppState) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(state).into_make_service()).await
}

#[cfg(test)]
mod tx_wait_tests {
    use super::*;
    use sigil_tx::SigilTx;

    fn st() -> AppState {
        AppState::new(
            Arc::new(sigil_narwhal_mempool::MempoolBackend::legacy()),
            Arc::new(RwLock::new(SigilState::new())),
        )
    }

    fn queue(st: &AppState, from: u8) -> [u8; 32] {
        // The bridge's door is signature-checked; go in through the same pending
        // insertion `submit_*` ends in, which is what `/wait` observes.
        st.shielded.test_enqueue(SigilTx::Shield {
            from: [from; 32], amount: 200_000, cm: [from ^ 0xff; 32], fee: 0, note_ciphertext: None,
        })
    }

    async fn wait(st: &AppState, h: &[u8; 32], timeout_ms: u64) -> TxWaitResponse {
        tx_wait(
            State(st.clone()),
            axum::extract::Path(hex::encode(h)),
            Query(TxWaitQuery { timeout_ms: Some(timeout_ms) }),
        )
        .await
        .0
        .data
        .unwrap()
    }

    #[tokio::test]
    async fn wait_returns_at_once_when_already_terminal() {
        let st = st();
        let h = queue(&st, 3);
        st.shielded.confirm_applied(&[h]);
        let r = wait(&st, &h, 5_000).await;
        assert!(r.terminal);
        assert_eq!(r.status.status, "applied");
        assert!(r.waited_ms < 1_000, "must not sit out the timeout: {}ms", r.waited_ms);
    }

    #[tokio::test]
    async fn wait_wakes_the_instant_the_tx_settles() {
        let st = st();
        let h = queue(&st, 4);
        let st2 = st.clone();
        let settle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            st2.shielded.confirm_applied(&[h]);
        });
        let t0 = std::time::Instant::now();
        let r = wait(&st, &h, 10_000).await;
        let took = t0.elapsed();
        settle.await.unwrap();
        assert!(r.terminal);
        assert_eq!(r.status.status, "applied");
        assert!(took >= Duration::from_millis(140), "returned before settlement: {took:?}");
        assert!(took < Duration::from_millis(1_500), "did not wake on the event, waited {took:?}");
    }

    #[tokio::test]
    async fn wait_times_out_with_the_current_status_and_says_so() {
        let st = st();
        let h = queue(&st, 5);
        let t0 = std::time::Instant::now();
        let r = wait(&st, &h, 200).await;
        assert!(!r.terminal);
        assert_eq!(r.status.status, "pending");
        assert!(t0.elapsed() >= Duration::from_millis(190));
        assert!(r.waited_ms >= 190);
    }

    #[tokio::test]
    async fn wait_clamps_the_timeout_under_the_router_deadline() {
        assert!(TX_WAIT_MAX_MS < 30_000, "the router's TimeoutLayer is 30 s");
        let st = st();
        let r = tx_wait(
            State(st.clone()),
            axum::extract::Path("zz".into()),
            Query(TxWaitQuery { timeout_ms: Some(999_999) }),
        )
        .await;
        assert!(!r.0.ok, "bad hex is refused, not waited on");
    }

    #[tokio::test]
    async fn wait_ignores_other_transactions_events() {
        let st = st();
        let ours = queue(&st, 6);
        let other = queue(&st, 7);
        let st2 = st.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            st2.shielded.confirm_applied(&[other]);
        });
        let r = wait(&st, &ours, 300).await;
        assert!(!r.terminal, "another tx settling must not end our wait");
        assert_eq!(r.status.status, "pending");
    }
}

#[cfg(test)]
mod events_wire_tests {
    //! The routes on a real socket: what a wallet, sigil-top or a curl actually receives.
    use super::*;
    use std::io::{Read, Write};

    fn st() -> AppState {
        AppState::new(
            Arc::new(sigil_narwhal_mempool::MempoolBackend::legacy()),
            Arc::new(RwLock::new(SigilState::new())),
        )
    }

    async fn serve_on_ephemeral(st: AppState) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, router(st).into_make_service()).await.unwrap();
        });
        port
    }

    fn raw_get(port: u16, path: &str, read_for: Duration) -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(read_for)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&out).to_string()
    }

    fn raw_get_with(port: u16, path: &str, extra_headers: &str, read_for: Duration) -> Vec<u8> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(read_for)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra_headers}\r\n").unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        out
    }

    fn split_head_body(raw: &[u8]) -> (String, Vec<u8>) {
        let i = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("header terminator");
        (String::from_utf8_lossy(&raw[..i]).to_ascii_lowercase(), raw[i + 4..].to_vec())
    }

    /// A chunked body (tower-http streams the compressed output) → the bytes.
    fn dechunk(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut pos = 0;
        loop {
            let nl = body[pos..].windows(2).position(|w| w == b"\r\n").expect("chunk size line");
            let size = usize::from_str_radix(std::str::from_utf8(&body[pos..pos + nl]).unwrap().trim(), 16).unwrap();
            pos += nl + 2;
            if size == 0 { break; }
            out.extend_from_slice(&body[pos..pos + size]);
            pos += size + 2;
        }
        out
    }

    /// The compression layer: a client that asks for gzip gets gzip and decodes to the very
    /// bytes a client that asks for nothing gets; SSE is never compressed (it must stream).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn json_is_gzipped_on_request_and_sse_is_not() {
        let port = serve_on_ephemeral(st()).await;
        let (head_plain, body_plain) = split_head_body(&raw_get_with(port, "/v1/supply", "", Duration::from_secs(3)));
        assert!(head_plain.starts_with("http/1.1 200"), "{head_plain}");
        assert!(!head_plain.contains("content-encoding:"), "no Accept-Encoding → raw bytes: {head_plain}");
        let plain = if head_plain.contains("transfer-encoding: chunked") { dechunk(&body_plain) } else { body_plain };
        assert!(plain.starts_with(b"{"), "{}", String::from_utf8_lossy(&plain));

        let (head_gz, body_gz) = split_head_body(&raw_get_with(
            port, "/v1/supply", "Accept-Encoding: gzip\r\n", Duration::from_secs(3)));
        assert!(head_gz.contains("content-encoding: gzip"), "{head_gz}");
        assert!(head_gz.contains("vary: accept-encoding"), "caches must key on the encoding: {head_gz}");
        let gz = if head_gz.contains("transfer-encoding: chunked") { dechunk(&body_gz) } else { body_gz };
        let mut inflated = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&gz[..]), &mut inflated).expect("valid gzip");
        // Same JSON either way, modulo the `ts` the envelope stamps per response.
        let strip_ts = |b: &[u8]| -> String {
            let v: serde_json::Value = serde_json::from_slice(b).expect("json");
            let mut v = v; v.as_object_mut().unwrap().remove("ts"); v.to_string()
        };
        assert_eq!(strip_ts(&inflated), strip_ts(&plain));

        let sse = raw_get_with(port, "/v1/events", "Accept-Encoding: gzip\r\n", Duration::from_millis(600));
        let (head_sse, _) = split_head_body(&sse);
        assert!(head_sse.contains("content-type: text/event-stream"), "{head_sse}");
        assert!(!head_sse.contains("content-encoding:"), "SSE must stream uncompressed: {head_sse}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sse_stream_carries_tx_and_certificate_frames_in_wire_format() {
        let st = st();
        let port = serve_on_ephemeral(st.clone()).await;
        let bus = st.events.clone();
        let h = [0xabu8; 32];
        let reader = std::thread::spawn(move || raw_get(port, "/v1/events", Duration::from_millis(1200)));
        tokio::time::sleep(Duration::from_millis(300)).await; // let the subscriber attach
        bus.tx_event(&h, "applied", None);
        bus.publish(events::Event::Certificate {
            height: 42, spine_block_hash: "00".repeat(32), votes: 2, committee_size: 2, quorum: 2, ts_ms: 1,
        });
        let body = reader.join().unwrap();
        assert!(body.starts_with("HTTP/1.1 200"), "{body}");
        assert!(body.to_ascii_lowercase().contains("content-type: text/event-stream"), "{body}");
        assert!(body.contains("event: tx\n"), "{body}");
        assert!(body.contains(&format!("\"tx_hash\":\"{}\"", hex::encode(h))), "{body}");
        assert!(body.contains("\"status\":\"applied\""), "{body}");
        assert!(body.contains("event: certificate\n"), "{body}");
        assert!(body.contains("\"height\":42"), "{body}");
        assert!(body.contains("id: 1\n") && body.contains("id: 2\n"), "seq ids as SSE ids: {body}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sse_tx_filter_drops_other_transactions() {
        let st = st();
        let port = serve_on_ephemeral(st.clone()).await;
        let bus = st.events.clone();
        let ours = [1u8; 32];
        let other = [2u8; 32];
        let path = format!("/v1/events?tx={}&kinds=tx", hex::encode(ours));
        let reader = std::thread::spawn(move || raw_get(port, &path, Duration::from_millis(1000)));
        tokio::time::sleep(Duration::from_millis(300)).await;
        bus.tx_event(&other, "applied", None);
        bus.publish(events::Event::Tip { height: 7, ts_ms: 0 });
        bus.tx_event(&ours, "in_block", None);
        let body = reader.join().unwrap();
        assert!(!body.contains(&hex::encode(other)), "{body}");
        assert!(!body.contains("event: tip"), "{body}");
        assert!(body.contains("\"status\":\"in_block\""), "{body}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_route_answers_on_settlement_over_http() {
        let st = st();
        let port = serve_on_ephemeral(st.clone()).await;
        let h = st.shielded.test_enqueue(sigil_tx::SigilTx::Shield {
            from: [9u8; 32], amount: 200_000, cm: [10u8; 32], fee: 0, note_ciphertext: None,
        });
        let path = format!("/v1/transactions/{}/wait?timeout_ms=5000", hex::encode(h));
        let t0 = std::time::Instant::now();
        let reader = std::thread::spawn(move || raw_get(port, &path, Duration::from_secs(8)));
        tokio::time::sleep(Duration::from_millis(250)).await;
        st.shielded.confirm_applied(&[h]);
        let body = reader.join().unwrap();
        let took = t0.elapsed();
        assert!(body.starts_with("HTTP/1.1 200"), "{body}");
        let json = &body[body.find("\r\n\r\n").unwrap() + 4..];
        // chunked or not, the JSON is the last brace-delimited run
        let start = json.find('{').unwrap();
        let end = json.rfind('}').unwrap();
        let v: serde_json::Value = serde_json::from_str(&json[start..=end]).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["data"]["status"], "applied", "{v}");
        assert_eq!(v["data"]["terminal"], true, "{v}");
        assert!(took < Duration::from_millis(2500), "woke on the event, not the timeout: {took:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn webhook_routes_register_report_and_delete() {
        let st = st();
        let port = serve_on_ephemeral(st.clone()).await;
        let body = "{\"url\":\"https://sigilgraph.org/hooks/x\",\"secret\":\"k\",\"tx_hash\":\"".to_string() + &"c".repeat(64) + "\"}";
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(s, "POST /v1/webhooks HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let json = &out[out.find('{').unwrap()..=out.rfind('}').unwrap()];
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        let id = v["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(v["data"]["secret"], "k");
        assert_eq!(v["data"]["once"], true);
        assert_eq!(v["data"]["signature_header"], "X-Sigil-Signature");
        let got = raw_get(port, &format!("/v1/webhooks/{id}"), Duration::from_secs(3));
        assert!(got.contains("\"delivered\":0"), "{got}");
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(s, "DELETE /v1/webhooks/{id} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.contains("\"data\":true"), "{out}");
        assert!(st.webhooks.get(&id).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::new(
            Arc::new(MempoolBackend::legacy()),
            Arc::new(RwLock::new(SigilState::new())),
        )
    }

    /// Fund a wallet through the public chokepoint (the only external path).
    fn fund(st: &AppState, w: WalletId, amount: u128) {
        use sigil_state::{commit_state_transition, StateMutation, StateTransition};
        let mut s = st.state.write().unwrap();
        let h = 0;
        commit_state_transition(
            &mut s,
            &StateTransition {
                at_height: h,
                mutations: vec![StateMutation::SetBalance { wallet: w, token: NATIVE, amount }],
            },
            h,
        ).unwrap();
    }

    #[tokio::test]
    async fn balance_reads_shared_state() {
        let st = state();
        let w = [0xABu8; 32];
        fund(&st, w, 42_00000000);
        let resp = balance(
            State(st.clone()),
            Query(BalanceQuery { wallet: hex::encode(w), token: None }),
        ).await;
        assert!(resp.0.ok);
        assert_eq!(resp.0.data.unwrap().balance, "4200000000");
    }

    #[tokio::test]
    async fn supply_reports_cap() {
        let st = state();
        fund(&st, [1u8; 32], 1_00000000);
        let resp = supply(State(st)).await;
        let d = resp.0.data.unwrap();
        assert_eq!(d.native_supply, "100000000");
        assert_eq!(d.max_supply, MAX_SUPPLY.to_string());
        assert!(d.minted_pct > 0.0 && d.minted_pct < 0.01);
    }

    #[tokio::test]
    async fn bad_wallet_rejected() {
        let resp = balance(
            State(state()),
            Query(BalanceQuery { wallet: "nothex".into(), token: None }),
        ).await;
        assert!(!resp.0.ok);
        assert!(resp.0.error.unwrap().contains("64-hex"));
    }
}
