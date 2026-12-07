// sigil-top/src/serve.rs — Embedded HTTP static-file server (v0.7.0)
//
// No external process. No fluxc binary needed. A single TcpListener thread
// serves the wallet + vite-engine + static assets on localhost:9800.
// The wallet HTML is compiled INTO the binary via include_str!.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::local_api::LocalApi;
use crate::mine_local_api;

/// Start the embedded server on 127.0.0.1:port, serving static_dir.
/// Returns a shutdown signal (set to true to stop the server).
///
/// OUT-OF-THE-BOX: the static dir does NOT need to exist. On a user's own machine
/// (who just downloaded sigil-top) there is no `dist-fluxapp` — the wallet, onboarding,
/// explorer, vite-engine and WASM prover are compiled INTO the binary (`include_str!`)
/// and served from there. We bind regardless; the dir supplies everything else (feed
/// JSON, downloads, site pages).
///
/// 2026-08-26: those built-in surfaces are now served IN PREFERENCE to the dir, not as a
/// fallback from it — see [`embedded_surface`]. A dist folder can no longer shadow the
/// wallet a release just shipped. `SIGIL_UI_PREFER_DISK=1` opts back out for local dev.
pub fn start(static_dir: &str, port: u16) -> Result<Arc<AtomicBool>, String> {
    start_with_api(static_dir, port, None)
}

/// v0.11.0: like [`start`], but also serves the explorer's `/api/v1/*` from a LOCAL
/// verified-spine view (blocks / status / aether-verify / cortex / peers) before
/// proxying to the remote node. Pass `None` for the old pure-proxy behaviour.
pub fn start_with_api(
    static_dir: &str,
    port: u16,
    local_api: Option<Arc<LocalApi>>,
) -> Result<Arc<AtomicBool>, String> {
    let dir = PathBuf::from(static_dir); // may not exist — embedded wallet still serves
    let listener =
        TcpListener::bind(format!("127.0.0.1:{port}")).map_err(|e| format!("bind :{port}: {e}"))?;
    // 10.8.3: the signer's session key exists from the start; a script of the owner's reads it here.
    write_signer_key_file(listener.local_addr().map(|a| a.port()).unwrap_or(port));
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("nonblocking: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    thread::spawn(move || {
        serve_loop(listener, dir, stop_clone, local_api);
    });
    // 2026-10-23: the [W] page reads the private balance from this process's scanner (/api/v1/private-balance);
    // once per seed, so the screen's own start of it is not doubled.
    #[cfg(feature = "shield-register")]
    if let Some(seed_hex) = crate::top_core::miner_seed().map(hex::encode) {
        let _ = crate::shield_setup::spawn_shielded_scanner(&crate::top_core::money_node_url(), &seed_hex);
    }
    Ok(stop)
}

fn serve_loop(
    listener: TcpListener,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    local_api: Option<Arc<LocalApi>>,
) {
    // Accept-poll cadence — see the WouldBlock arm below for why this is not a constant.
    let mut last_accept = std::time::Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                last_accept = std::time::Instant::now();
                // The listener is non-blocking (so `stop` can end this loop). On Windows a
                // connection inherits that from the listener it was accepted on; on Linux it
                // does not. Left as it was, the handler's first read failed at once there
                // whenever the request was not in yet, was taken for "the client went away",
                // and the connection was closed without an answer. Measured on Windows
                // 2026-11-30 against /v1/health: request sent at once after connecting, 7 of
                // 20 answered; sent 300 ms after connecting, 1 of 20. (The read timeout set in
                // read_http_request only means anything on a blocking connection.)
                let _ = stream.set_nonblocking(false);
                let dir = dir.clone();
                let api = local_api.clone();
                thread::spawn(move || handle_conn(&mut stream, &dir, api.as_deref()));
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // WHY THIS ISN'T A FLAT 50 ms ANY MORE. The listener is non-blocking so the
                // `stop` flag can end this loop, and the poll interval is therefore charged
                // to every single request as pure waiting. At a flat 50 ms that dominated
                // everything: measured on this box 2026-09-02, `GET /api/v1/mine-wallet`
                // (answered locally, no node call at all) took 35-53 ms, while the same class
                // of request straight to `sigil-api` took 0.5 ms — an ~80x tax on every page
                // load, every balance poll and every Send, and the largest single reason the
                // wallet felt slow. Re-measured after this change: min 2.7 ms.
                //
                // A browser session is a continuous stream of requests, so "was anyone here
                // recently?" separates the two regimes cleanly: 1 ms while a wallet is open
                // (~1000 EWOULDBLOCK accepts/second on one thread, far below the noise floor
                // of a process that also mines and syncs), 25 ms once nobody has connected
                // for five seconds, so an idle sigil-top on a laptop stays cheap.
                let hot = last_accept.elapsed() < Duration::from_secs(5);
                thread::sleep(Duration::from_millis(if hot { 1 } else { 25 }));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// The only web origins allowed to drive the local signing endpoints (mine-sign, shield,
/// private send, pay). One list, used by both the preflight and the POST guard.
const LOCAL_SIGNING_ORIGINS: &[&str] = &[
    "https://sigilgraph.org",
    "https://www.sigilgraph.org",
    "https://sigilgraph.quillon.xyz",
    "http://127.0.0.1:9800",
    "http://localhost:9800",
];

/// First value of header `name` (case-insensitive) in a raw HTTP request head.
fn request_header(req: &str, name: &str) -> Option<String> {
    let head = req.split("\r\n\r\n").next().unwrap_or(req);
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
    })
}

/// Why a POST to a local signing endpoint must be refused, or `None` to let it through.
///
/// Origin: absent is allowed (curl, the CLI, and same-origin navigations that send none);
/// present must be allowlisted. Host: must name the loopback (any port), which is what stops
/// a DNS-rebound hostname — its Origin would also fail, but the signer should not depend on
/// a single check.
fn refuse_local_signing(req: &str) -> Option<&'static str> {
    let host = request_header(req, "host").unwrap_or_default().to_ascii_lowercase();
    let hostname = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map(|(h, _)| h).unwrap_or(&host)
    };
    let loopback_host = matches!(hostname, "127.0.0.1" | "localhost" | "::1");
    if let Some(origin) = request_header(req, "origin") {
        // 2026-10-13: the page THIS process serves is always allowed to use its own signer —
        // `Origin` equal to the (loopback) `Host` it was fetched from is the same-origin case,
        // whatever port `sigil-top serve --port` was given. The static list stays for the
        // hosted wallets. Before this, a serve on any port but 9800 refused its own page.
        let same_origin = loopback_host && origin.eq_ignore_ascii_case(&format!("http://{host}"));
        if !same_origin && !LOCAL_SIGNING_ORIGINS.contains(&origin.as_str()) {
            return Some("origin not allowed to use the local signer");
        }
    }
    if !loopback_host {
        return Some("host is not the loopback");
    }
    None
}

// ── 🔒 THE LOCAL SIGNER'S SESSION KEY (10.8.3, 2026-12-04) ───────────────────────────────────────
//
// Until 10.8.3 the signer trusted two callers it should not have (review 2026-10-18, still open on
// 12-04): a request WITHOUT an Origin header — that is any program, or any other user, on this
// computer: one POST and it spent, no phrase — and every page ever served from sigilgraph.org, so a
// single bad script there could spend for every visitor who runs sigil-top. Now every signing request
// must ALSO carry this process's session key: 32 random bytes made when sigil-top starts, from the same
// generator that makes wallets. Only two places ever hold it:
//   * the wallet page this server sends to the loopback address ([W]); that page is no longer readable
//     by other websites, and a DNS-rebound host name is never sent the key;
//   * `<home>/.flux/sigil-top-signer-<port>.token`, owner-only, for a script of your own.
// The hosted sigilgraph.org page has no key, so its "sign with my local sigil-top" shortcut now falls
// through to the recovery phrase — which that page already does on any failure.
static SIGNER_KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// This process's signer session key (64 hex). Made once, on first use.
pub(crate) fn signer_key() -> &'static str {
    SIGNER_KEY.get_or_init(|| hex::encode(sigil_oauth::random_seed()))
}

/// Where a script of the owner's can read the key for the server on `port`.
pub(crate) fn signer_key_path(port: u16) -> String {
    format!("{}/.flux/sigil-top-signer-{port}.token", crate::flux_home())
}

/// Write the key file, owner-only on unix: written beside, then renamed into place.
fn write_signer_key_file(port: u16) {
    let p = signer_key_path(port);
    if let Some(dir) = std::path::Path::new(&p).parent() { let _ = std::fs::create_dir_all(dir); }
    let tmp = format!("{p}.tmp");
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)
    };
    #[cfg(not(unix))]
    let opened = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp);
    if let Ok(mut f) = opened {
        use std::io::Write;
        if f.write_all(signer_key().as_bytes()).is_ok() { let _ = std::fs::rename(&tmp, &p); }
    }
}

/// True when the request carries this process's session key (`X-Sigil-Signer`), compared in constant time.
fn carries_signer_key(req: &str) -> bool {
    let Some(got) = request_header(req, "x-sigil-signer") else { return false };
    let (got, want) = (got.as_bytes(), signer_key().as_bytes());
    got.len() == want.len() && got.iter().zip(want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// True when the request's Host names the loopback (any port). A DNS-rebound name is not loopback.
fn host_is_loopback(req: &str) -> bool {
    let host = request_header(req, "host").unwrap_or_default().to_ascii_lowercase();
    let hostname = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map(|(h, _)| h).unwrap_or(&host)
    };
    matches!(hostname, "127.0.0.1" | "localhost" | "::1")
}

/// The script that makes the [W] page's OWN signing calls carry the key. It touches only loopback URLs
/// on the signing paths (and use-wallet); every other request goes out exactly as before.
const SIGNER_SCRIPT_HEAD: &str = r#"<script>/* sigil-top 10.8.3: this page's own signing calls carry the local session key */(function(){var K=""#;
const SIGNER_SCRIPT_TAIL: &str = r#"",P=/\/api\/v1\/(mine-sign|mine-shield|mine-send-private|pay(\/status)?|use-wallet|ai\/(chat|status|claude-key))$/,L=/^(127\.0\.0\.1|localhost|\[::1\])$/,F=window.fetch;window.fetch=function(u,o){try{var s=typeof u==="string"?u:(u&&u.url)||"",x=new URL(s,location.href);if(L.test(x.hostname)&&P.test(x.pathname)){o=Object.assign({},o||{});var h=new Headers(o.headers||(typeof u!=="string"&&u.headers)||undefined);h.set("X-Sigil-Signer",K);o.headers=h;}}catch(e){}return F.call(this,u,o);};})();</script>"#;

/// Put the key script right after `<head …>` so it runs before any script of the page. It also names this computer's
/// own wallets (`window.__SIGIL_OWN_WALLETS`, public addresses only) so the page can tell "your wallet" from a public
/// address someone linked with `?addr=` (the read-only view, 10.8.3).
fn inject_signer_key(body: Vec<u8>, key: &str, own: &[String]) -> Vec<u8> {
    let html = match String::from_utf8(body) { Ok(h) => h, Err(e) => return e.into_bytes() };
    let own: Vec<String> = own.iter().filter(|a| a.len() == 64 && a.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|a| format!("\"{}\"", a.to_ascii_lowercase())).collect();
    let script = format!("<script>window.__SIGIL_OWN_WALLETS=[{}];</script>{SIGNER_SCRIPT_HEAD}{key}{SIGNER_SCRIPT_TAIL}", own.join(","));
    let at = html.find("<head").and_then(|i| html[i..].find('>').map(|j| i + j + 1)).unwrap_or(0);
    let mut out = String::with_capacity(html.len() + script.len());
    out.push_str(&html[..at]);
    out.push_str(&script);
    out.push_str(&html[at..]);
    out.into_bytes()
}

/// The wallet pages that may carry the key (the ones `embedded_surface` builds from gui/).
fn is_wallet_page(safe: &str) -> bool {
    // 10.8.4: SIGIL OS (the wallet's Nation › SIGIL OS frame) talks to sigil-top's AI, so it carries the key too
    names(safe, "sigil-wallet-tron.html") || names(safe, "sigil-wallet-tron-embedded.html") || names(safe, "flux-os.html")
}

/// Largest request body the local server accepts. A private send is ~210 KB as JSON and
/// ~104 KB as a binary upload; 16 MiB leaves room for anything a wallet sends.
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// Read one whole HTTP request: the head (text) and exactly `Content-Length` body bytes.
///
/// 2026-10-17: this used to be ONE `read` into a 4 KiB buffer. A private send from the [W]
/// page (proof ≈ 210 KB of JSON) reached the node cut off at ~4 KB — measured:
/// "Failed to parse the request body as JSON: proof: EOF while parsing a string at line 1
/// column 3946" — so the page could never pay through this server (sigil-top's own native
/// send does not come through here, which is why it went unnoticed). `Err(status)` = answer
/// with that status; `Ok(None)` = the client went away.
fn read_http_request(stream: &mut std::net::TcpStream) -> Result<Option<(String, Vec<u8>)>, &'static str> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let head_end = loop {
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if raw.len() > 64 * 1024 {
            return Err("431 Request Header Fields Too Large");
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) if raw.is_empty() => return Ok(None),
            Ok(0) | Err(_) => break raw.len(), // no blank line: treat what came as the head
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let declared = request_header(&head, "content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    if declared > MAX_REQUEST_BODY {
        return Err("413 Payload Too Large");
    }
    let mut body: Vec<u8> = raw.get(head_end + 4..).map(|b| b.to_vec()).unwrap_or_default();
    while body.len() < declared {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return Err("400 Bad Request"), // shorter than it said: never forward half a body
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(declared);
    Ok(Some((head, body)))
}

/// 10.4.39: the address `/w` redirects to — handed over by the TUI, which already knows its
/// mining address. Never computed here: `miner_wallet()` CREATES a wallet when none exists, and
/// a page visit must not mint a seed file as a side effect. Empty = `/w` behaves like `/`.
static SHORT_LINK_ADDR: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// Tell the server which PUBLIC address `/w` opens (called whenever the TUI brings it up).
pub(crate) fn remember_wallet_addr(addr: &str) {
    if let Ok(mut g) = SHORT_LINK_ADDR.write() {
        *g = addr.to_string();
    }
}

/// Where `/w` sends the browser. Only an exact 64-hex address goes into the header — anything
/// else (unset, or junk with CR/LF in it) gets the plain wallet page.
fn short_link_location() -> String {
    let a = SHORT_LINK_ADDR.read().map(|g| g.clone()).unwrap_or_default();
    if a.len() == 64 && a.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("/?addr={a}")
    } else {
        "/".into()
    }
}

fn handle_conn(stream: &mut std::net::TcpStream, dir: &PathBuf, local_api: Option<&LocalApi>) {
    let (head, req_body_bytes) = match read_http_request(stream) {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(status) => {
            let body = format!("{{\"ok\":false,\"error\":\"{status}\"}}");
            let _ = stream.write_all(format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).as_bytes());
            return;
        }
    };
    let req = head.as_str();
    let first_line = req.lines().next().unwrap_or("GET / HTTP/1.1");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts.next().unwrap_or("/");
    // v7.0.10-fix: capture the request body so POSTs (e.g. /api/v1/send) proxy correctly. The
    // old proxy hardcoded GET + dropped the body, so every wallet Send hit the node as a GET →
    // "unknown route". 2026-10-17: the whole body, as bytes (see `read_http_request`); the
    // local endpoints take it as text, the node proxy forwards the bytes untouched.
    let req_body = String::from_utf8_lossy(&req_body_bytes).into_owned();
    let req_content_type = request_header(req, "content-type").unwrap_or_else(|| "application/json".into());

    // 2026-10-23 (Viktor: "add private balance to [W]"): the private balance from this process's own scanner — the
    // page never holds the key, so a locked [W] cannot scan. SAME ORIGIN ONLY: no CORS header, and a request carrying
    // any other web origin is refused, so only the [W] page itself can read a wallet's private balance.
    if method == "GET" && path.split('?').next() == Some("/api/v1/private-balance") {
        let host = request_header(req, "host").unwrap_or_default();
        let same_origin = request_header(req, "origin").map_or(true, |o| o.trim() == format!("http://{}", host.trim()));
        let (status, body) = if !same_origin {
            ("403 Forbidden", r#"{"ok":false,"error":"same-origin only"}"#.to_string())
        } else {
            #[cfg(feature = "shield-register")]
            let snap = crate::shield_setup::latest_shielded();
            #[cfg(feature = "shield-register")]
            let body = match snap {
                Some(s) => format!(r#"{{"ok":true,"balance":"{}","notes":{},"spent":{}}}"#, s.balance, s.owned, s.spent),
                None => r#"{"ok":false,"scanning":true}"#.to_string(),
            };
            #[cfg(not(feature = "shield-register"))]
            let body = r#"{"ok":false,"error":"this build has no private scanner"}"#.to_string();
            ("200 OK", body)
        };
        let _ = stream.write_all(format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).as_bytes());
        return;
    }

    // 2026-08-26: LOCAL-ONLY fast-path signing/shield endpoints — pressing Shield/Send/
    // Swap/Bridge from THIS box's own wallet (opened via [W], localhost:9800) completes
    // with ZERO prompts when SIGIL_MINE_SEED is configured, the exact same secret this
    // process already uses to mine. Checked BEFORE the generic /api/`/v1 dispatch below
    // for two reasons: (1) these are POST mutations carrying a JSON body `LocalApi::
    // handle()` was never built to see — it only ever answers a bare path+query, GET-
    // style (see its own module docs); (2) the response crosses this box's own trust
    // boundary only and must NEVER be forwarded to a remote node the way `proxy_api`
    // below would. See `mine_local_api.rs`'s module docs for the full design and the
    // secret-never-leaves-the-process invariant.
    // ── PRIVATE NETWORK ACCESS (2026-08-27) ─────────────────────────────────────────
    //
    // Chrome refuses a request from a PUBLIC origin to the LOOPBACK address space unless
    // the loopback server explicitly opts in. Measured from the hosted wallet:
    //
    //   Access to fetch at 'http://127.0.0.1:9800/api/v1/mine-sign' from origin
    //   'https://sigilgraph.org' has been blocked by CORS policy: Permission was denied
    //   for this request to access the `loopback` address space.
    //
    // That is the entire reason the hosted wallet demanded a recovery phrase for Swap and
    // Bridge while a wallet opened from THIS server (same origin, no loopback crossing)
    // never did. Opting in makes the signer reachable from sigilgraph.org, so the hosted
    // wallet signs with the mining seed already in this process — no phrase, no paste.
    //
    // 🔒 ORIGIN-ALLOWLISTED ON PURPOSE. Everything else here answers
    // `Access-Control-Allow-Origin: *`, which is harmless for reads. It is NOT harmless
    // for a SIGNING endpoint: combined with private-network access, `*` would let ANY web
    // page a user happens to have open ask this process to sign with the mining key —
    // a drive-by signature oracle for the user's own money. So the preflight reflects only
    // known SIGIL origins and refuses the rest, and the allowance is granted ONLY on the
    // `mine_local_api` signing paths, never on the generic proxy below.
    fn pna_allowed_origin(req: &str) -> Option<String> {
        let origin = request_header(req, "origin")?;
        LOCAL_SIGNING_ORIGINS.contains(&origin.as_str()).then_some(origin)
    }

    // Preflight for the signing endpoints. Answered before anything else so the generic
    // `*` responses below can never satisfy a private-network preflight by accident.
    if method == "OPTIONS" && (mine_local_api::is_local_path(path) || pay::is_local_path(path)) {
        let resp = match pna_allowed_origin(&req) {
            Some(origin) => format!(
                "HTTP/1.1 204 No Content\r\n\
                 Access-Control-Allow-Origin: {origin}\r\n\
                 Vary: Origin\r\n\
                 Access-Control-Allow-Methods: POST, OPTIONS\r\n\
                 Access-Control-Allow-Headers: content-type, x-sigil-signer\r\n\
                 Access-Control-Allow-Private-Network: true\r\n\
                 Access-Control-Max-Age: 600\r\n\
                 Content-Length: 0\r\nConnection: close\r\n\r\n"
            ),
            // No ACAO at all -> the browser blocks it. An unknown site gets no signer.
            None => "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string(),
        };
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
        return;
    }

    // `/api/v1/pay` rides the SAME origin-allowlisted, private-network-gated dispatch as
    // the three `mine_local_api` signing endpoints, and must: it spends with the mining
    // seed, so it needs exactly that protection and no less.
    if method == "POST" && (mine_local_api::is_local_path(path) || pay::is_local_path(path)) {
        // 🔒 ENFORCE, don't just decorate (2026-09-27). Until this guard the allowlist above
        // only chose which CORS header came BACK — the handler below ran for every caller. A
        // "simple" cross-origin POST (text/plain, no preflight) from any web page the user had
        // open still spent with the mining seed; the browser merely hid the answer from the
        // attacker afterwards. Two checks, both before any handler runs:
        //   1. Origin, when present, must be allowlisted. Browsers always send it on a
        //      cross-origin POST; local tools (curl, the CLI) send none and stay allowed.
        //   2. Host must name the loopback, so a DNS-rebound hostname cannot reach the signer.
        if let Some(reason) = refuse_local_signing(&req) {
            let body = format!("{{\"ok\":false,\"error\":\"{reason}\"}}");
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nVary: Origin\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            return;
        }
        // 10.8.3: and it must carry this process's session key (see SIGNER_KEY). The allowlisted origin gets
        // an answer it can read, so the hosted page falls through to the recovery phrase instead of hanging.
        if !carries_signer_key(&req) {
            let body = "{\"ok\":false,\"error\":\"no local wallet key: open the wallet from sigil-top ([W], or localhost:9800/w on this computer)\"}";
            let acao = pna_allowed_origin(&req).map(|o| format!("Access-Control-Allow-Origin: {o}\r\n")).unwrap_or_default();
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{acao}Vary: Origin\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            return;
        }
        let (status, resp_body) = if pay::is_local_path(path) {
            pay::handle(path, &req_body)
        } else {
            mine_local_api::handle(path, &req_body)
        };
        // Echo the specific allowlisted origin rather than `*`: a response to a request
        // that crossed into the loopback address space must name its origin, and `*` is
        // the wrong answer for a signing endpoint regardless (see `pna_allowed_origin`).
        // A same-origin call (the wallet opened from this server) sends no Origin header
        // and needs no ACAO at all, so `*` remains the correct fallback there.
        let acao = pna_allowed_origin(&req).unwrap_or_else(|| "*".to_string());
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: {acao}\r\nVary: Origin\r\nAccess-Control-Allow-Private-Network: true\r\nConnection: close\r\n\r\n",
            resp_body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(resp_body.as_bytes());
        let _ = stream.flush();
        return;
    }

    // /api/* → LOCAL-FIRST. If this node has a verified-spine view that can answer the
    // request (blocks / status / aether-verify / cortex / peers), serve it locally
    // (trust-minimised). Otherwise relay to the SIGIL node over std TCP — same-origin,
    // no CORS / mixed-content. Default node is the public sigil-rpcd; override with
    // SIGIL_NODE_URL to point at a LOCAL node.
    // 2026-08-19: also proxy bare /v1/* the same way. sigil-api mounts MOST routes
    // under both /v1/* and /api/v1/* (see its own route table), but the native SIGIL
    // bridge (/v1/bridge/lock etc., bridge.rs::submit_lock) was only ever registered
    // at the bare /v1/ prefix — no /api/v1/ mirror exists for it. The wallet's Bridge
    // modal called /api/v1/bridge/lock (matching every OTHER mutation route in this
    // app) and got a real HTTP 404 back, live (operator-reported: pressed Lock &
    // Bridge on a real 42-SIGIL balance, saw "✗ HTTP 404"). Fixing this by fixing the
    // ONE modal to call /v1/bridge/lock wouldn't be enough by itself — serve.rs never
    // proxied bare /v1/* at all before this line, so that path would 404 right here
    // regardless of what sigil-api registers. This is the actual fix: forward /v1/*
    // through the exact same LOCAL-FIRST → proxy_api path /api/* already gets.
    // 10.8.4: sigil-top's AI for the SIGIL OS console (ai_bridge.rs): chat, status, and saving a pasted Claude key.
    // Loopback + this process's session key only, so only sigil-top's own pages can use it (and spend AI credits).
    if path.starts_with("/api/v1/ai/") {
        let bare = path.split('?').next().unwrap_or(path);
        let reply = |stream: &mut std::net::TcpStream, code: &str, body: &str| {
            let _ = stream.write_all(format!("HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            let _ = stream.flush();
        };
        if refuse_local_signing(&req).is_some() || !carries_signer_key(&req) {
            reply(stream, "403 Forbidden", "{\"ok\":false,\"error\":\"no local wallet key: open SIGIL OS from sigil-top ([W])\"}");
            return;
        }
        match (method.as_str(), bare) {
            ("POST", "/api/v1/ai/chat") => crate::ai_bridge::serve_chat(stream, &req_body_bytes),
            ("GET", "/api/v1/ai/status") => reply(stream, "200 OK", &crate::ai_bridge::status_json()),
            ("POST", "/api/v1/ai/claude-key") => {
                let (code, body) = crate::ai_bridge::claude_key_json(&req_body_bytes);
                reply(stream, if code == 200 { "200 OK" } else if code == 400 { "400 Bad Request" } else { "500 Internal Server Error" }, &body);
            }
            _ => reply(stream, "404 Not Found", "{\"ok\":false,\"error\":\"no such AI route\"}"),
        }
        return;
    }
    if path.starts_with("/api/") || path.starts_with("/v1/") {
        // 10.8.3: GET /api/v1/use-wallet CHANGES this computer's mining address, so it needs the same key as a
        // signing call; mine-wallet/use-wallet name your wallet, so they no longer answer every website (`*`).
        let wallet_pair = path.starts_with("/api/v1/mine-wallet") || path.starts_with("/api/v1/use-wallet");
        if path.starts_with("/api/v1/use-wallet") && (refuse_local_signing(&req).is_some() || !carries_signer_key(&req)) {
            let body = "{\"ok\":false,\"error\":\"no local wallet key\"}";
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nVary: Origin\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            return;
        }
        if let Some(api) = local_api {
            if let Some(body) = api.handle(path) {
                let acao = if wallet_pair {
                    pna_allowed_origin(&req).map(|o| format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n")).unwrap_or_default()
                } else {
                    "Access-Control-Allow-Origin: *\r\n".to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{acao}Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
                return;
            }
        }
        // 2026-10-23: state reads go to your own node when it is caught up; the answer says which node gave it.
        let (node, source) = proxy_target(&method, path);
        let (mut status, mut body, mut ct) = proxy_api_to(&node, &method, path, &req_body_bytes, &req_content_type);
        let mut source = source;
        if source == "your-node" && (status.starts_with("502") || status.starts_with("504")) {
            // your node stopped between two looks — ask the network instead of showing an error
            let net = std::env::var("SIGIL_NODE_URL").unwrap_or_else(|_| crate::top_core::NETWORK_NODE_URL.into());
            (status, body, ct) = proxy_api_to(&net, &method, path, &req_body_bytes, &req_content_type);
            source = "network";
        }
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nX-Sigil-Node: {source}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(&body);
        let _ = stream.flush();
        return;
    }

    // Decode URL (static files)
    let path = path.split('?').next().unwrap_or(path);
    // 10.4.39: `localhost:9800/w` is the SHORT [W] link — 23 characters instead of ~110 (a
    // 64-hex address), so it fits any terminal and can be copied. Same page, same address.
    if path == "/w" || path == "/w/" {
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            short_link_location()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
        return;
    }
    let path = if path == "/" { "/sigil-wallet-tron.html" } else { path };
    let safe = path.trim_start_matches('/').replace("..", "").replace('\\', "");

    let (status, body, ct) = serve_file(dir, &safe);
    // v0.59 FEED-LESS HOST FIX: a client with no co-located producer doesn't have the live DAG
    // feed files on disk (they're published only on the producer box), so serve_file 404s, the
    // explorer's same-origin fetch fails, and it falls back to the rpcd MINING sub-chain — showing
    // height ~3k / 56k-high blocks instead of the real multi-million DAG chain. Proxy the known
    // feed files from the sigilgraph host SERVER-SIDE (reqwest HTTPS — no CORS, no mixed-content)
    // so the explorer sees the REAL chain on any host. Everything else keeps its normal 404.
    let (status, body, ct): (&str, Vec<u8>, &str) = if status.starts_with("404") && is_feed_path(&safe) {
        match proxy_feed(&safe) {
            Some((b, c)) => ("200 OK", b, c),
            None => (status, body, ct),
        }
    } else {
        (status, body, ct)
    };

    // 10.8.3: the [W] page carries the signer key — but only to a loopback Host (a DNS-rebound name gets the
    // page without it), and no HTML goes out with `Access-Control-Allow-Origin: *`, so no other website can
    // read the page (and with it the key).
    let is_html = ct.starts_with("text/html");
    let body = if is_html && status.starts_with("200") && is_wallet_page(&safe) && host_is_loopback(&req) {
        let own: Vec<String> = std::iter::once(crate::miner_wallet()).chain(crate::payout::chosen()).collect();
        inject_signer_key(body, signer_key(), &own)
    } else {
        body
    };
    let acao = if is_html { "" } else { "Access-Control-Allow-Origin: *\r\n" };
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n{acao}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

/// Hosts publishing the live DAG-chain feeds (recent-blocks, tip, tip-live, anchor key), tried in order.
/// `SIGIL_FEED_URL` names one host and nothing else is tried. Used only for the feed-less-host fallback
/// in `handle_conn`.
/// 2026-11-09: sigilgraph.org first — the SIGIL home (operator ruling 2026-08-26); the fluxapp root
/// second, because two of the four files (sigil-tip-live.json, sigil-anchor-key.json) are still written
/// only there. A host that answers an unknown path with its SPA page (HTTP 200, text/html) is skipped.
fn feed_hosts() -> Vec<String> {
    match std::env::var("SIGIL_FEED_URL") {
        Ok(u) if !u.trim().is_empty() => vec![u],
        _ => vec!["https://sigilgraph.org".into(), "https://sigilgraph.fluxapp.xyz".into()],
    }
}

/// The static feed files a feed-less client may request but won't have on disk. Restricted to this
/// known set so the fallback can never become an open proxy.
fn is_feed_path(safe: &str) -> bool {
    matches!(
        safe,
        "sigil-recent-blocks.json" | "sigil-tip.json" | "sigil-tip-live.json" | "sigil-anchor-key.json"
    )
}

/// Fetch a feed file from the first host in `feed_hosts()` that answers it as JSON. Blocking (we run
/// per-connection in a thread); `None` when no host does, so the caller falls back to the original 404.
fn proxy_feed(safe: &str) -> Option<(Vec<u8>, &'static str)> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    for host in feed_hosts() {
        let url = format!("{}/{}", host.trim_end_matches('/'), safe);
        let resp = match client.get(&url).send() {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let is_json = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.contains("json"))
            .unwrap_or(false);
        if !is_json {
            continue; // the host's SPA fallback page, not the feed
        }
        if let Ok(b) = resp.bytes() {
            return Some((b.to_vec(), "application/json; charset=utf-8"));
        }
    }
    None
}

/// True when `safe` is exactly `name`, or a path whose last segment is `name`.
///
/// Byte-compares the separator instead of building `format!("/{name}")` so this stays
/// allocation-free on the hot request path.
fn names(safe: &str, name: &str) -> bool {
    safe == name
        || (safe.len() > name.len()
            && safe.ends_with(name)
            && safe.as_bytes()[safe.len() - name.len() - 1] == b'/')
}

/// Every UI surface compiled INTO the binary, so a downloaded `sigil-top` carries the
/// complete wallet + explorer + prover with no filesystem overlay and no network fetch.
///
/// 2026-08-26 — THIS IS NOW CHECKED BEFORE THE FILESYSTEM, and that reversal is the
/// whole point. Previously `serve_file` read `dir` first and only fell back here, so any
/// box that happened to have a `dist-fluxapp/` (every producer box, and any user who ever
/// unpacked one) served whatever stale HTML was sitting on disk and silently shadowed the
/// wallet shipped inside the binary. Measured on Epsilon the day this changed: `GET /`
/// returned an Aug-19 `sigil-wallet-tron.html` (240,979 B) whose Send button still POSTed
/// to the retired `/api/v1/send`, while the v7.1.86 wallet compiled into the running
/// binary (321,359 B, zero-prompt signing via `mine_local_api`) was never reachable. A
/// shipped fix that a week-old file on disk can veto is not shipped.
///
/// Consequence to keep in mind when editing: a release now genuinely updates these
/// surfaces for everyone, so `dist-fluxapp` is no longer a way to hot-patch the wallet
/// without cutting a build. Set `SIGIL_UI_PREFER_DISK=1` for that (see `prefer_disk_ui`).
// 2026-08-26: gui/sigil-wallet-tron-embedded.html + gui/enter-sigil.html gained the
// MetaMask/Polygon surface (connect, wallet-from-signature, bidirectional bridge modal,
// miner drill-down, address book, balance-history chart). sigil-metamask.js is INLINED
// into both because only the surfaces listed below are served on :9800 — an external
// script-src would 404 there. This comment also exists to bump the .rs mtime: the flux
// wrapper cache keys only .rs sources, so a gui/-only edit would NOT rebuild this unit.
/// One-action send, injected into the wallet THIS server hands out.
///
/// Not part of `gui/sigil-wallet-tron-embedded.html`: that file is shared with
/// `sigilgraph.org`, which has no `/api/v1/pay` and no local seed. Injecting here keeps the
/// hosted copy byte-identical to what it serves today while the copy served from this box —
/// the one `[W]` opens, the one a user who just downloaded sigil-top sees — gets the
/// single-call payment path. The script is self-contained and hands control straight back to
/// the page's own `doUnifiedSend` on a 404, so a build with no seed behaves exactly as before.
const ONE_ACTION_SEND_JS: &str = r##"
<script>
/* ══ ONE-ACTION SEND, INJECTED BY sigil-top's :9800 SERVER ═══════════════════════════
 *
 * Injected by crates/sigil-top/src/serve.rs (see `inject_one_action_send`), NOT part of
 * gui/sigil-wallet-tron-embedded.html. It only ever runs on this box's own :9800, where
 * /api/v1/pay exists; the hosted copy at sigilgraph.org is untouched and keeps its
 * current behaviour.
 *
 * WHY IT OVERRIDES doUnifiedSend RATHER THAN PATCHING IT. The page's own unified flow
 * cannot succeed, for two independent SCOPE bugs (both read from source, both in the
 * shipped file):
 *
 *   1. `showReceipt` is declared inside the IIFE that spans the send script — it is NOT
 *      on `window`. doUnifiedSend's step 1 detects a successful shield by swapping
 *      `window.showReceipt` for a probe; doShield calls the LEXICAL `showReceipt`, so the
 *      probe never fires, `shielded` stays false, and step 1 reports FAILURE on every
 *      shield that actually succeeded.
 *   2. doPrivateSend lives in a LATER, separate IIFE and calls the same non-global
 *      `showReceipt` — a ReferenceError, swallowed by its own try/catch. `data-kind="send"`
 *      is therefore never set on the receipt pane, and step 2's success test
 *      (`sent && rcPane.getAttribute('data-kind')==='send'`) can never be true.
 *
 * So the browser flow reports failure whether or not money moved. Overriding the entry
 * point sidesteps both, and moves the sequencing to the server where it is one call.
 *
 * UNITS — READ THIS BEFORE CHANGING THE SCALE. This block used to hardcode 1e8 / 8 dp,
 * on the stated grounds that the rest of the page did too, so display and entry at least
 * agreed with each other. That reasoning was correct WHEN WRITTEN and is now stale: the
 * page moved to the chain's real scale (`var SIGIL_DECIMALS = 10n`, and it exports
 * `window.SIGIL_UNITS` / `window.SIGIL_DP`). A hardcoded 1e8 against a 1e10 page is not a
 * cosmetic label bug — `toRaw("1")` yields 1e8 glyphs, i.e. 0.01 SIGIL, so a user asking
 * to send 1 sends a HUNDREDTH of it.
 *
 * That latent 100x was harmless only because this whole block failed to parse (a
 * double-escaped apostrophe further down), so the override never installed. Fixing the
 * escape makes this path live, which makes the scale load-bearing in the same breath.
 *
 * So: take the scale FROM THE PAGE, never restate it here. Two sources of truth for money
 * is the bug; the constants below are a last-resort fallback for a page too old to export
 * them, and if that ever fires the amounts are wrong again. There is exactly one right
 * scale and the page already knows it.
 */
(function(){
  if (window.__sigilOneActionSend) return;
  window.__sigilOneActionSend = true;

  // The page's own scale, not ours — see the UNITS note above.
  var RAW_PER_UNIT = (typeof window.SIGIL_UNITS === 'bigint') ? window.SIGIL_UNITS : 10000000000n;
  var DP = (typeof window.SIGIL_DP === 'number') ? window.SIGIL_DP : 10;
  var DP_ZEROS = '0'.repeat(DP);
  /* The page defines doUnifiedSend in a script ABOVE this one, so it is already
     here to hand back to on a 404. */
  var legacy = (typeof window.doUnifiedSend === 'function') ? window.doUnifiedSend : null;

  function el(id){ return document.getElementById(id); }
  function toRaw(s){
    var p = String(s).split('.');
    return BigInt(p[0]||'0')*RAW_PER_UNIT + BigInt(((p[1]||'')+DP_ZEROS).slice(0,DP));
  }
  function fmt(raw){
    var b = BigInt(raw), w = b/RAW_PER_UNIT, f = (b%RAW_PER_UNIT).toString().padStart(DP,'0');
    return w + '.' + f;
  }
  function msg(t,c){ var m=el('uniMsg'); if(m){ m.textContent=t||''; m.style.color=c||'#8fb3c2'; } }
  function step(n,state,label){
    var e = el('uniStep'+n); if(!e) return;
    var mark = {todo:'○',busy:'◐',done:'●',fail:'✗'}[state]||'○';
    var col  = {todo:'#5a93a8',busy:'#6df3ff',done:'#00e0c6',fail:'#ff8a8a'}[state]||'#5a93a8';
    e.textContent = mark+' '+n+' · '+label; e.style.color = col;
  }
  function myNotesRaw(addr){
    try{
      var a = JSON.parse(localStorage.getItem('sigil-shielded-notes-'+addr)||'[]');
      /* Only ONE note is ever spent (the circuit is 1-in/2-out), and serve.rs reads the
         request in a single 4 KB read, so send the biggest few rather than the lot. */
      return a.filter(function(n){ return n && !n.spent; })
              .map(function(n){ return {index:Number(n.index), value:String(n.value)}; })
              .sort(function(x,y){ return (BigInt(y.value) > BigInt(x.value)) ? 1 : -1; })
              .slice(0, 24);
    }catch(e){ return []; }
  }
  function recordNote(addr,index,value){
    try{
      var k='sigil-shielded-notes-'+addr;
      var a=JSON.parse(localStorage.getItem(k)||'[]');
      a.push({index:index, value:String(value), ts:Date.now()});
      localStorage.setItem(k, JSON.stringify(a));
    }catch(e){}
  }
  function short(h){ return h ? (h.slice(0,10)+'…'+h.slice(-8)) : '—'; }
  function row(label, value, colour){
    return '<div style="display:flex;justify-content:space-between;gap:12px;padding:8px 0;border-bottom:1px solid rgba(33,212,253,.10);font-family:\'JetBrains Mono\';font-size:10.5px">'
         + '<span style="color:#5a93a8">'+label+'</span>'
         + '<span style="color:'+(colour||'#cfe9f2')+';word-break:break-all;text-align:right">'+value+'</span></div>';
  }
  /* Receipt written straight into the DOM — deliberately NOT via the page's showReceipt,
     which is unreachable from here (bug 2 above). */
  function receipt(kind, amtStr, rows, foot){
    var rc = el('sendReceipt'); if(!rc) return;
    var icon = el('rcIcon'), head = el('rcHead'), amt = el('rcAmt'),
        body = el('rcRows'), ft = el('rcFoot');
    var spec = {
      pending: ['⏳','PAYMENT STARTED','#6df3ff'],
      paid:    ['🔒','SENT PRIVATELY','#c0a8fa'],
      failed:  ['✗','NOT SENT','#fbbf24']
    }[kind] || ['⏳','PAYMENT STARTED','#6df3ff'];
    if(icon) icon.textContent = spec[0];
    if(head){ head.textContent = spec[1]; head.style.color = spec[2]; }
    if(amt)  amt.textContent = amtStr + ' SIGIL';
    if(body) body.innerHTML = rows;
    if(ft)   ft.textContent = foot || '';
    rc.setAttribute('data-kind', kind === 'paid' ? 'send' : kind);
    var form = el('sendForm'); if(form) form.style.display='none';
    rc.style.display='flex';
  }

  /* ── THE SIGNED ACCEPTANCE RECEIPT, AND AN HONEST CLOCK ────────────────────
   *
   * The node returns a `receipt` object the instant it authenticates and queues a
   * payment — signed in ~43us with the SAME producer key the chain records in every
   * block header, so a third party can verify it against a key they read off the
   * chain rather than taking our word for it.
   *
   * What it is NOT is a settlement proof, and that distinction is the whole point of
   * showing it. Settlement is `depth_blocks` (512) deep — about 80 seconds — and that
   * depth IS the security: it is the number of blocks that must pile on before a reorg
   * becomes implausible. No proof system shortens it, because it is not a computation
   * waiting to be sped up.
   *
   * A UI that shows only "sent" for 80 seconds is lying by omission in the direction
   * that costs money: a user reads it as final, ships goods, and a dropped payment
   * looks identical to a settled one. So we show BOTH facts at once — the id is real
   * NOW, the settlement is not yet — and run the clock down so the wait is visible
   * rather than a mystery. The receipt's own `finality` string is displayed verbatim;
   * it is a signed field, so weakening the wording here could not survive verification.
   */
  function renderReceipt(rcpt){
    if(!rcpt) return '';
    var st  = rcpt.settlement || {};
    var eta = Number(st.eta_seconds_estimate || 0);
    var id  = 'rcSettle_' + Math.random().toString(36).slice(2);
    // Count down from the node's own estimate. `eta_is_estimate` is set by the node,
    // so the "~" is its claim, not ours — an exact-looking countdown on an estimated
    // quantity is its own small lie.
    setTimeout(function(){
      var left = eta, node = document.getElementById(id);
      if(!node) return;
      var t = setInterval(function(){
        left -= 1;
        var n = document.getElementById(id);
        if(!n){ clearInterval(t); return; }
        if(left <= 0){
          clearInterval(t);
          n.textContent = 'earliest settlement reached — confirm on chain before treating as final';
          n.style.color = '#6df3ff';
        } else {
          n.textContent = '~' + left + 's to earliest settlement (' + (st.depth_blocks||512) + ' blocks)';
        }
      }, 1000);
    }, 0);
    var anchored = rcpt.key_provenance && rcpt.key_provenance.indexOf('ephemeral') === -1;
    return ''
      + '<div style="margin-top:10px;border:1px solid rgba(109,243,255,.28);border-radius:10px;'
      +      'padding:10px 12px;background:rgba(109,243,255,.05)">'
      +   '<div style="font-family:\'JetBrains Mono\';font-size:10px;letter-spacing:1px;'
      +        'text-transform:uppercase;color:#6df3ff;margin-bottom:6px">signed acceptance receipt</div>'
      +   '<div style="font-family:\'JetBrains Mono\';font-size:11px;color:#fbbf24;margin-bottom:4px">'
      +     esc(rcpt.finality || 'accepted, not settled') + '</div>'
      +   '<div id="' + id + '" style="font-family:\'JetBrains Mono\';font-size:11px;color:#9fb4c7">'
      +     '~' + eta + 's to earliest settlement (' + (st.depth_blocks||512) + ' blocks)</div>'
      +   '<div style="font-family:\'JetBrains Mono\';font-size:9.5px;color:#5a93a8;margin-top:6px">'
      +     (anchored ? 'signed by this node\'s block-producer key — verifiable against any block it minted'
                      : 'signed by an ephemeral process key — NOT externally anchorable')
      +   '</div>'
      + '</div>';
  }

  function esc(x){ return String(x==null?'':x).replace(/[&<>"]/g, function(c){
    return {'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]; }); }

  async function post(path, payload){
    var r = await fetch(path, {method:'POST', headers:{'Content-Type':'application/json'},
                              body: JSON.stringify(payload)});
    var j = null; try{ j = await r.json(); }catch(e){}
    return {status:r.status, ok:r.ok, json:j};
  }

  window.doUnifiedSend = async function(){
    var btn  = el('uniGo');
    var addr = (el('uniAddr').value||'').trim().toLowerCase();
    var amtS = (el('uniAmt').value||'').trim();
    msg('');
    // Payment codes carry receiving keys. 2026-10-23 (Viktor: [W] asked for the phrase to pay a code): a code whose
    // wallet published the SAME keys on chain is just a long address — pay it through sigil-top, no phrase. Different
    // keys = refused (a tampered code), never a prompt. Keys-only codes / unregistered wallets keep the browser path.
    if(!/^[0-9a-f]{64}$/.test(addr) && window.sigilParsePayee){
      var pc = window.sigilParsePayee(addr);
      if(pc && pc.wallet){
        var chainKeys = null;
        try{
          var kr = await fetch('/v1/shielded/address?wallet='+pc.wallet, {cache:'no-store'});
          var kj = await kr.json();
          if(kj && kj.ok && kj.pk_shield && kj.pk_encrypt) chainKeys = kj;
        }catch(e){}
        if(chainKeys && (!pc.keyed || (String(chainKeys.pk_shield).toLowerCase() === pc.pk_shield
                                       && String(chainKeys.pk_encrypt).toLowerCase() === pc.pk_encrypt))){
          addr = pc.wallet;
        } else if(chainKeys && pc.keyed){
          msg('This payment code carries different keys than the ones '+pc.wallet.slice(0,10)+'… published on the chain — not paying it. Ask the recipient for a fresh code.', '#ff8a8a');
          return;
        }
      }
      if(!/^[0-9a-f]{64}$/.test(addr) && window.sigilParsePayee(addr) && typeof legacy === 'function') return legacy.apply(this, arguments);
    }
    if(!/^[0-9a-f]{64}$/.test(addr)){ msg("Enter the recipient's 64-character SIGIL address first.", '#ff8a8a'); return; }
    if(!(new RegExp('^\\d+(\\.\\d{1,'+DP+'})?$')).test(amtS) || Number(amtS) <= 0){ msg('Enter an amount greater than 0 (up to '+DP+' decimals).', '#ff8a8a'); return; }

    var from = (window.MINE_ADDR||window.ADDR||'').toLowerCase();
    if(!/^[0-9a-f]{64}$/.test(from)){ msg('No wallet address loaded.', '#ff8a8a'); return; }

    var amountRaw = toRaw(amtS);
    var steps = el('uniSteps'); if(steps) steps.style.display='flex';
    step(1,'busy','submitting your payment');
    step(2,'todo','confirming on the DAG');
    if(btn){ btn.disabled = true; btn.style.opacity = '.55'; }
    function done(){ if(btn){ btn.disabled=false; btn.style.opacity='1'; } }

    var res;
    try{
      res = await post('/api/v1/pay', {
        to: addr, amount: amountRaw.toString(), memo: '',
        from: from, notes: myNotesRaw(from)
      });
    }catch(e){ res = {status:0, ok:false, json:null}; }

    /* 404 = this box has no local seed (or an older sigil-top). Hand straight back to the
       page's own flow — this override is additive, never a required step. */
    if(res.status === 404 || res.status === 0){
      step(1,'todo','move funds into your private balance');
      step(2,'todo','pay the recipient privately');
      done();
      if(typeof legacy === 'function') return legacy.apply(this, arguments);
      msg('Local payment service unavailable on this host.', '#fbbf24');
      return;
    }

    var j = res.json || {};
    if(!j.ok){
      step(1,'fail','submitting your payment');
      msg(j.error || 'The payment could not be started.', '#ff8a8a');
      done();
      return;
    }

    /* Already had a covering private note → this IS the payment txid, right now. */
    if(j.stage === 'paid'){
      step(1,'done','private balance already covered it');
      step(2,'done','paid');
      window.__lastTxid = j.txid || '';
      receipt('paid', fmt(amountRaw),
        row('to', short(addr)) + row('payment txid', short(j.txid), '#c0a8fa') + renderReceipt(j.receipt),
        'Paid from a note that was already in your private balance.');
      if(window.refresh) setTimeout(window.refresh, 600);
      done();
      return;
    }

    /* Otherwise the shield is already on-chain and its txid exists NOW. Show it, then
       track the payment leg. The receipt never calls this a payment txid. */
    window.__lastTxid = j.shield_txid || j.txid || '';
    if(j.stage === 'shielding'){
      step(1,'done','funds moved into your private balance');
      if(j.shield_index !== null && j.shield_index !== undefined){
        recordNote(from, j.shield_index, j.shield_value);
      }
    }else if(j.stage === 'preparing'){
      step(1,'busy','counting your private coins');   /* wholeBalance-20261201 */
    }else{
      step(1,'done','private balance already covered it');
    }
    step(2,'busy','confirming on the DAG, then paying');
    receipt('pending', fmt(amountRaw),
      row('to', short(addr))
      + (j.shield_txid ? row('shield txid (on-chain now)', short(j.shield_txid), '#00e0c6') : '')
      + row('payment txid', 'waiting for the note to land…', '#6df3ff')
      + renderReceipt(j.receipt),
      (j.stage === 'preparing'
        ? 'Paying from your whole private balance: your coins are counted, combined if needed, then sent. '
          + 'This window updates itself.'
        : 'Your funds are in the private pool. The payment is submitted as soon as that note '
          + 'appears on the DAG — this window updates itself.'));

    var job = j.job, tries = 0;
    while(tries < 150){   /* wholeBalance-20261201: combining coins takes steps — up to 5 minutes */
      tries++;
      await new Promise(function(r){ setTimeout(r, 2000); });
      var s;
      try{ s = await post('/api/v1/pay/status', {job: job}); }catch(e){ continue; }
      var sj = (s && s.json) || {};
      if(sj.progress){ step(1,'busy', sj.progress); }   /* wholeBalance-20261201: what the job is doing now */
      if(sj.stage === 'paid'){
        step(1,'done','coins ready');
        step(2,'done','paid');
        window.__lastTxid = sj.txid || '';
        receipt('paid', fmt(amountRaw),
          row('to', short(addr))
          + (sj.shield_txid ? row('shield txid', short(sj.shield_txid), '#00e0c6') : '')
          + row('payment txid', short(sj.txid), '#c0a8fa'),
          'Sent privately. Nothing on-chain links the shield above to this payment.');
        if(window.refresh) setTimeout(window.refresh, 600);
        done();
        return;
      }
      if(sj.stage === 'unconfirmed'){
        step(2,'fail','could not confirm');
        receipt('failed', fmt(amountRaw),
          row('to', short(addr))
          + (sj.shield_txid ? row('shield txid', short(sj.shield_txid), '#00e0c6') : '')
          + row('why', sj.error || 'unknown', '#fbbf24'),
          'This payment MAY have gone through. Do NOT press SEND again — check your balance first.');
        done();
        return;
      }
      if(sj.stage === 'failed'){
        step(2,'fail','payment could not be built');
        receipt('failed', fmt(amountRaw),
          row('to', short(addr))
          + (sj.shield_txid ? row('shield txid', short(sj.shield_txid), '#00e0c6') : '')
          + row('why', sj.error || 'unknown', '#fbbf24'),
          'Nothing was paid, and your money is safe in your balance. The reason is shown above.');
        done();
        return;
      }
    }
    step(2,'fail','still confirming');
    msg('Still waiting for the DAG. Do NOT press SEND again until this shows paid or your balance changes — the payment may still land.', '#fbbf24');
    done();
  };

})();
</script>
"##;

/// Splice [`ONE_ACTION_SEND_JS`] in just before `</body>`, so it runs after every script the
/// page defines (it needs `window.doUnifiedSend` to already exist in order to capture it as
/// the fallback). Appends if there is no `</body>` at all rather than dropping the script.
/// The node-details row of the [W] page that names the mining wallet.
const MINE_WALLET_ROW: &str = "shortHex(mw.data&&mw.data.mining_wallet)";

fn inject_one_action_send(html: &str) -> Vec<u8> {
    // 10.8.0: with a payout address set ([P]) that row names the address rewards really go to.
    let html = &html.replace(MINE_WALLET_ROW, "shortHex(mw.data&&(mw.data.payout||mw.data.mining_wallet))");
    match html.rfind("</body>") {
        Some(i) => {
            let mut out = String::with_capacity(html.len() + ONE_ACTION_SEND_JS.len() + 8);
            out.push_str(&html[..i]);
            out.push_str(ONE_ACTION_SEND_JS);
            out.push_str(&html[i..]);
            out.into_bytes()
        }
        None => {
            let mut out = html.to_string();
            out.push_str(ONE_ACTION_SEND_JS);
            out.into_bytes()
        }
    }
}

fn embedded_surface(safe: &str) -> Option<(Vec<u8>, &'static str)> {
    const HTML: &str = "text/html; charset=utf-8";
    const JS: &str = "text/javascript; charset=utf-8";

    // Wallet visual layer — kept beside the embedded HTML it styles.
    if names(safe, "sigil-wallet-codex.css") {
        return Some((
            include_str!("../../../gui/sigil-wallet-codex.css").as_bytes().to_vec(),
            "text/css; charset=utf-8",
        ));
    }
    // The wallet itself. Carries the #stats network-stats modal ([T]), the #activity
    // deep-link ([B]) which opens the Explorer same-origin so its /api/v1/search proxies
    // to THIS node, the Swap modal, and the shielded Send modal whose local fast path
    // signs with SIGIL_MINE_SEED and never prompts for a recovery phrase.
    // NOTE: the flux wrapper cache keys only .rs sources, so an edit to the embedded HTML
    // alone does NOT rebuild this unit — touch this file alongside any gui/ change.
    // 2026-09-02: the gate (gui/enter-sigil.html, imported from sigilgraph.org) redirects
    // to sigil-wallet-tron-embedded.html, the hosted file name — alias it here or a
    // fresh wallet created at localhost:9800/enter-sigil.html lands on a 404.
    if names(safe, "sigil-wallet-tron.html") || names(safe, "sigil-wallet-tron-embedded.html") {
        return Some((
            inject_one_action_send(include_str!("../../../gui/sigil-wallet-tron-embedded.html")),
            HTML,
        ));
    }
    // Onboarding — 6-word mnemonic → fresh wallet. The wallet gate redirects fresh users
    // here; it must be served or [W] dead-ends on a 404.
    if names(safe, "enter-sigil.html") {
        return Some((include_str!("../../../gui/enter-sigil.html").as_bytes().to_vec(), HTML));
    }
    if names(safe, "sigil-explorer.html") {
        return Some((include_str!("../../../gui/sigil-explorer.html").as_bytes().to_vec(), HTML));
    }
    // 2026-12-07: the explorer people actually use. `sigil-explorer.html` above is now only a forward to it: the
    // old page read routes that died with g2, so the wallet's search box and its Explorer view led nowhere. This
    // one searches by height, block hash or wallet address and shows a wallet card. Its /v1 reads go through this
    // program like the wallet's, so `own_node_may_answer` decides which of them your own node answers.
    if names(safe, "sigil-testnet.html") {
        return Some((include_str!("../../../gui/sigil-testnet.html").as_bytes().to_vec(), HTML));
    }
    if names(safe, "assets/hero.css") {
        return Some((include_str!("../../../gui/assets/hero.css").as_bytes().to_vec(), "text/css; charset=utf-8"));
    }
    if names(safe, "assets/hero.js") {
        return Some((include_str!("../../../gui/assets/hero.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "vite-engine.html") {
        return Some((include_str!("../../../gui/vite-engine-embedded.html").as_bytes().to_vec(), HTML));
    }
    if names(safe, "sigil-tron-p2p.js") {
        return Some((
            include_str!("../../../gui/sigil-wallet/dist-tron-p2p/sigil-tron-p2p.js").as_bytes().to_vec(),
            JS,
        ));
    }
    // The private-send WASM prover, so a shielded spend can be proven with no CDN.
    if names(safe, "wasm/sigil_shield.js") {
        return Some((include_str!("../../../gui/wasm/sigil_shield.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "wasm/sigil_shield_bg.wasm") {
        return Some((include_bytes!("../../../gui/wasm/sigil_shield_bg.wasm").to_vec(), "application/wasm"));
    }
    // ── 2026-09-02: parity with sigilgraph.org ──────────────────────────────────
    // The wallet compiled in here is now the SAME file sigilgraph.org serves (Nation ›
    // Welfare + SIGIL OS, v2 Argon2id derivation, per-commitment /shielded/has check).
    // That file pulls these siblings by RELATIVE path, and only what is listed in this
    // function exists on :9800 — anything missing 404s silently (sigil-metamask.js and
    // sigil-pq.mjs had been 404ing here since 2026-08-26). Keep this list in step with
    // `<script src=`/`import` in the three HTML surfaces above.
    if names(safe, "flux-os.html") {            // SIGIL OS — the Nation › SIGIL OS modal's iframe
        return Some((include_str!("../../../gui/flux-os.html").as_bytes().to_vec(), HTML));
    }
    if names(safe, "sigil-nation-whitepaper.html") {
        return Some((include_str!("../../../gui/sigil-nation-whitepaper.html").as_bytes().to_vec(), HTML));
    }
    // 2026-10-27: wallet v3 (BIP39 words + optional password) and the fast v2 engine — crates/sigil-wallet-phrase
    // as wasm. The wallet page loads it in its own module; without it [W] stays on the JS Argon2id and has no v3.
    if names(safe, "sigil-wallet-phrase.mjs") {
        return Some((include_str!("../../../gui/sigil-wallet-phrase.mjs").as_bytes().to_vec(), JS));
    }
    if names(safe, "wasm/sigil_wallet_phrase.wasm") {
        return Some((include_bytes!("../../../gui/wasm/sigil_wallet_phrase.wasm").to_vec(), "application/wasm"));
    }
    if names(safe, "sigil-argon2.mjs") {        // v2 (12-word) key derivation — Send is dead without it
        return Some((include_str!("../../../gui/sigil-argon2.mjs").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-ed25519.mjs") {
        return Some((include_str!("../../../gui/sigil-ed25519.mjs").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-sha3.mjs") {
        return Some((include_str!("../../../gui/sigil-sha3.mjs").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-sha512.mjs") {
        return Some((include_str!("../../../gui/sigil-sha512.mjs").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-pq.mjs") {
        return Some((include_str!("../../../gui/sigil-pq.mjs").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-metamask.js") {
        return Some((include_str!("../../../gui/sigil-metamask.js").as_bytes().to_vec(), JS));
    }
    // Exchange UI 2026-10-15 r2: reviewed minimum + submission latches.
    if names(safe, "sigil-address-book.js") {
        return Some((include_str!("../../../gui/sigil-address-book.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-send.js") {
        return Some((include_str!("../../../gui/sigil-send.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-exchange.js") {
        return Some((include_str!("../../../gui/sigil-exchange.js").as_bytes().to_vec(), JS));
    }
    // 2026-11-19: the wSIGIL3/USDC swap window (exchange-v2, live on sigilgraph.org the same day). The wallet page
    // loads /exchange-v2/sigil-metamask.js + /exchange-v2/sigil-swap.js; the script then fetches its stylesheet and its
    // network list from beside itself. The list must answer as JSON (the script refuses anything else), and every
    // address in it is re-checked on chain in the browser before a signature, so a stale list reads "not ready".
    if names(safe, "sigil-swap.js") {
        return Some((include_str!("../../../gui/sigil-swap.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "sigil-swap.css") {
        return Some((include_str!("../../../gui/sigil-swap.css").as_bytes().to_vec(), "text/css; charset=utf-8"));
    }
    if names(safe, "sigil-swap-networks.json") {
        return Some((
            include_str!("../../../gui/sigil-swap-networks.json").as_bytes().to_vec(),
            "application/json; charset=utf-8",
        ));
    }
    // 2026-11-25: the Send window's "Scan QR" (live on sigilgraph.org since 11-23). The page loads
    // /send-v1/sigil-qrscan.js, which fetches jsQR from beside itself on first use. The page got the button on 11-23
    // without these two, so in [W] it answered 404 and the button did nothing.
    if names(safe, "sigil-qrscan.js") {
        return Some((include_str!("../../../gui/sigil-qrscan.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "jsQR-1.4.0.js") {
        return Some((include_str!("../../../gui/jsQR-1.4.0.js").as_bytes().to_vec(), JS));
    }
    // The wallet's Settings > Bluetooth button; the page loads it, sigilgraph.org serves it, [W] answered 404.
    if safe == "sigil-ble.js" {
        return Some((include_str!("../../../gui/sigil-ble.js").as_bytes().to_vec(), JS));
    }
    // 2026-11-11: the ◈ NETWORK STATS 3D map. The page imports /sigil-netmap.js, which imports three.js from
    // /three/ — all three files ride in the binary, so [W] never loads script from another host (this origin
    // holds the local signer). Exact paths only: `names` would also match these under any folder.
    if safe == "sigil-netmap.js" {
        return Some((include_str!("../../../gui/sigil-netmap.js").as_bytes().to_vec(), JS));
    }
    // 2026-12-06: SIGIL OS › SIGIL VM, the market as a desktop (drag, drop, sliders). flux-os.html loads
    // /sigil-vm-os.js; without this route [W] answers 404 and the OS says "SIGIL VM is not in this build".
    if safe == "sigil-vm-os.js" {
        return Some((include_str!("../../../gui/sigil-vm-os.js").as_bytes().to_vec(), JS));
    }
    // 2026-12-06: the wallet page loads /sigil-wallet-ops.js (SIGIL VM swap hand-off + the operator panel that seeds
    // the first SIGIL/USDS pool). Without this route [W] answers 404 and both silently do nothing.
    if safe == "sigil-wallet-ops.js" {
        return Some((include_str!("../../../gui/sigil-wallet-ops.js").as_bytes().to_vec(), JS));
    }
    if safe == "three/three.module.min.js" {
        return Some((include_str!("../../../gui/three/three.module.min.js").as_bytes().to_vec(), JS));
    }
    if safe == "three/three.core.min.js" {
        return Some((include_str!("../../../gui/three/three.core.min.js").as_bytes().to_vec(), JS));
    }
    if names(safe, "wsigil-market.js") {        // the wSIGIL/USDC ribbon; absent = ribbon shows nothing
        return Some((include_str!("../../../gui/wsigil-market.js").as_bytes().to_vec(), JS));
    }
    None
}

/// `SIGIL_UI_PREFER_DISK=1` restores the pre-2026-08-26 order (filesystem first), for the
/// one case that reversal takes away: iterating on a surface in `FLUX_STATIC_DIR` without
/// rebuilding the binary. Off by default — a shipped wallet should not be overridable by
/// a stale file nobody remembers putting there.
fn prefer_disk_ui() -> bool {
    std::env::var("SIGIL_UI_PREFER_DISK")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn serve_file(dir: &PathBuf, safe: &str) -> (&'static str, Vec<u8>, &'static str) {
    // 1. Built-in surfaces win over the filesystem — see `embedded_surface` for why.
    if !prefer_disk_ui() {
        if let Some((body, ct)) = embedded_surface(safe) {
            return ("200 OK", body, ct);
        }
    }

    // 2. Filesystem: everything that is NOT a built-in surface (feed JSON, downloads,
    //    site pages, any asset a deployment adds) still comes from `dir`.
    let file_path = dir.join(safe);
    if file_path.exists() && file_path.starts_with(dir) {
        if let Ok(data) = std::fs::read(&file_path) {
            return ("200 OK", data, content_type(safe));
        }
    }

    // 3. SPA fallback: index.html in the requested path's directory.
    if let Some(slash) = safe.rfind('/') {
        let parent = &safe[..slash];
        let index_path = dir.join(format!("{parent}/index.html"));
        if index_path.exists() {
            if let Ok(data) = std::fs::read(&index_path) {
                return ("200 OK", data, "text/html; charset=utf-8");
            }
        }
    }

    // 4. Disk-preferred mode still falls back to the built-in copy, so an override dir
    //    that only carries one file doesn't 404 every other surface.
    if prefer_disk_ui() {
        if let Some((body, ct)) = embedded_surface(safe) {
            return ("200 OK", body, ct);
        }
    }

    ("404 Not Found", b"404 Not Found\n".to_vec(), "text/plain")
}

/// Proxy a `GET /api/...` to the SIGIL node over std TCP and relay its JSON body.
/// Node = `SIGIL_NODE_URL` env (point at a LOCAL node), else the live braid API.
/// The node speaks plain HTTP, so this works from the http://localhost wallet with
/// no CORS / mixed-content issues.
///
/// ⚠️ BUG FIX (2026-08-16): this defaulted to `:8099` (sigil-rpcd) — dead since
/// 2026-08-15, frozen at height 325651. `engine_node_url()` (the mining default,
/// a few hundred lines away) already correctly points at `:18181` (the live
/// sigil-api braid money API, same host). This function — everything the wallet's
/// balance/status/send/search calls go through — never got the same fix, so the
/// wallet kept silently showing pre-reset-era balances from the dead chain with
/// no visible error. Operator-reported live: wallet showed 6,211 SIGIL from the
/// wallet's session cache (refresh() deliberately never regresses on a null
/// fetch, so an old good value sticks around forever if new fetches quietly
/// fail) while the server-verified balance for that exact address was 0 on the
/// live chain. sigil-api aliases /api/v1/balance + /api/v1/supply (this same
/// session, sigil-api/src/lib.rs) so this port actually serves what the wallet
/// asks for now — status/recent/search/send are NOT yet ported (separate,
/// larger follow-up: sigil-api has no transaction-history indexing yet).
/// 2026-10-23 (Viktor: "make the wallet use my own node"): the wallet's state READS that your own node answers as well
/// as the network's server — balances, the private pool, recipients' published keys, finality, supply, integrity.
/// Everything else keeps going to the network: payments and deposits, "has my payment landed" (the block-maker tracks
/// it), mining and door statistics (block-maker only), search, and any route not listed here.
fn own_node_may_answer(method: &str, path: &str) -> bool {
    if method != "GET" {
        return false;
    }
    let p = path.split('?').next().unwrap_or(path);
    let p = p.strip_prefix("/api").unwrap_or(p);
    const READS: &[&str] = &[
        "/v1/balance", "/v1/shielded/anchor", "/v1/shielded/leaves", "/v1/shielded/tags", "/v1/shielded/nullifiers",
        "/v1/shielded/address", "/v1/shielded/has_bucket", "/v1/finality/certificate", "/v1/supply", "/v1/integrity",
    ];
    READS.contains(&p)
}

/// Where the [W] page's request goes, and the label its answer carries (`X-Sigil-Node`).
fn proxy_target(method: &str, path: &str) -> (String, &'static str) {
    let network = std::env::var("SIGIL_NODE_URL").unwrap_or_else(|_| crate::top_core::NETWORK_NODE_URL.into());
    if std::env::var_os("SIGIL_NODE_URL").is_none() && own_node_may_answer(method, path) {
        #[cfg(feature = "producer")]
        if let Some(a) = crate::own_node::caught_up_api() {
            return (a, "your-node");
        }
    }
    (network, "network")
}

#[allow(dead_code)]
fn proxy_api(method: &str, path_and_query: &str, req_body: &[u8], content_type: &str) -> (String, Vec<u8>, &'static str) {
    let node = std::env::var("SIGIL_NODE_URL")
        .unwrap_or_else(|_| crate::top_core::NETWORK_NODE_URL.into());
    proxy_api_to(&node, method, path_and_query, req_body, content_type)
}

fn proxy_api_to(node: &str, method: &str, path_and_query: &str, req_body: &[u8], content_type: &str) -> (String, Vec<u8>, &'static str) {
    let hostport = node
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let hostport = hostport.split('/').next().unwrap_or(hostport);
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(18181)),
        None => (hostport.to_string(), 18181),
    };

    let mut stream = match std::net::TcpStream::connect((host.as_str(), port)) {
        Ok(s) => s,
        Err(e) => {
            return (
                "502 Bad Gateway".to_string(),
                format!("{{\"error\":\"node unreachable: {e}\"}}").into_bytes(),
                "application/json",
            )
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(6)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(6)));
    // v7.0.10-fix: forward the REAL method + body (was hardcoded GET) so POST /api/v1/send etc.
    // reach the node's POST routes instead of falling through to "unknown route".
    // 2026-10-17: the body is forwarded as BYTES with the browser's own Content-Type, so a
    // binary proof upload ("SGP1" + metadata + raw proof, application/octet-stream) reaches the
    // node's /v1/shielded_send/bin intact. It used to be a &str under a fixed JSON label.
    let content_type: String = content_type.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    let req = format!(
        "{method} {path_and_query} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        req_body.len()
    );
    if stream.write_all(req.as_bytes()).and_then(|_| stream.write_all(req_body)).is_err() {
        return (
            "502 Bad Gateway".to_string(),
            b"{\"error\":\"node write failed\"}".to_vec(),
            "application/json",
        );
    }
    let mut raw = Vec::new();
    let read_err = stream.read_to_end(&mut raw).err();
    let header_end = raw.windows(4).position(|w| w == b"\r\n\r\n");
    // Relay the UPSTREAM's real status line ("200 OK", "404 Not Found", ...)
    // instead of hardcoding success. Previously this always returned "200 OK"
    // regardless of what the node actually answered, so a real 404 (e.g. a
    // route that didn't exist yet, like /api/v1/send before it was added)
    // reached the browser as a fake 200 with an unparseable body — the wallet
    // saw `HTTP 200` in its error banner while the request had actually
    // failed. Parsed from the head, not assumed.
    let status = {
        let head = match header_end {
            Some(i) => &raw[..i],
            None => raw.as_slice(),
        };
        String::from_utf8_lossy(head)
            .lines()
            .next()
            .and_then(|line| line.splitn(2, ' ').nth(1))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "502 Bad Gateway".to_string())
    };
    let declared = header_end.and_then(|i| declared_content_length(&raw[..i]));
    let chunked = header_end.map_or(false, |i| is_chunked(&raw[..i]));
    // split off the HTTP headers; relay the body (sigil-rpcd sends Content-Length + close)
    let body = match header_end {
        Some(i) => raw[i + 4..].to_vec(),
        None => raw,
    };
    // 2026-10-09: sigil-api answers HTTP/1.1 with `transfer-encoding: chunked` since its
    // CompressionLayer (2026-09-14). This proxy relayed the body WITH its chunk framing, so the
    // browser got `1E1\r\n{"ok":true,…}\r\n0\r\n\r\n` — not JSON. Every data call of the [W]
    // wallet failed: "0 H/s", no height, no data (Viktor, Windows, v10.4.19). The sigilgraph.org
    // gate had the same fault and was fixed on 09-15; this copy of it never was. De-chunk here;
    // a frame we cannot decode is an error, never a body.
    let body = if chunked {
        match dechunk_body(&body) {
            Some(b) => b,
            None => {
                return (
                    "502 Bad Gateway".to_string(),
                    b"{\"error\":\"node reply had broken chunked framing\"}".to_vec(),
                    "application/json",
                )
            }
        }
    } else {
        body
    };
    // A read that died mid-body (the 6 s timeout, a reset) used to be relayed under the upstream's
    // "200 OK" with a body cut off at an arbitrary byte — the wallet then parsed half a JSON document.
    // If we know the body is short, say so.
    if let Some(e) = read_err {
        if header_end.is_none() || declared.map_or(true, |n| body.len() < n) {
            return (
                "504 Gateway Timeout".to_string(),
                format!("{{\"error\":\"node reply cut off: {e} — for a POST the request may already have been applied; check before repeating it\"}}").into_bytes(),
                "application/json",
            );
        }
    }
    (status, body, "application/json")
}

/// Does this raw HTTP head declare `transfer-encoding: chunked`?
fn is_chunked(head: &[u8]) -> bool {
    String::from_utf8_lossy(head).lines().any(|l| {
        l.split_once(':').map_or(false, |(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
        })
    })
}

/// Decode a chunked body. `None` if the framing is malformed or incomplete.
fn dechunk_body(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0usize;
    loop {
        let line_end = body.get(i..)?.windows(2).position(|w| w == b"\r\n")? + i;
        let size_str = std::str::from_utf8(&body[i..line_end]).ok()?;
        let size = usize::from_str_radix(size_str.split(';').next()?.trim(), 16).ok()?;
        i = line_end + 2;
        if size == 0 {
            return Some(out); // trailers, if any, are dropped
        }
        if i + size + 2 > body.len() || &body[i + size..i + size + 2] != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&body[i..i + size]);
        i += size + 2;
    }
}

/// `Content-Length` from a raw HTTP head, if present and numeric.
fn declared_content_length(head: &[u8]) -> Option<usize> {
    String::from_utf8_lossy(head).lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
    })
}

fn content_type(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".wasm") {
        "application/wasm"
    } else {
        "application/octet-stream"
    }
}


// ══ ONE-ACTION PAYMENT (`POST /api/v1/pay`) ═════════════════════════════════════════
//
// WHY THIS EXISTS. SIGIL has no transparent send — `sigil_tx::SHIELDED_ONLY_HEIGHT == 0`,
// so `POST /v1/send` refuses unconditionally (sigil-api/src/lib.rs:416). A payment on this
// chain IS `shield` → `shielded_send`. Mining, meanwhile, pays out as TRANSPARENT coinbase
// balance. So the very first thing a new user has (mined rewards) is in the one domain from
// which nothing can be paid, and the wallet asked them to understand and sequence the ramp
// themselves. That is the whole of "sending is too complicated".
//
// `mine_local_api` already performs each leg completely on this box (derive → build → prove
// a real `spend_full_v4` STARK → sign → submit). What was missing is the ORCHESTRATION: a
// single call that decides whether a shield is even needed, sizes it correctly, submits it,
// and then keeps trying the payment leg until the freshly-shielded note is visible in the
// pool. That is what this module is. It composes `mine_local_api::handle` and adds no
// crypto of its own — a spend/proof bug cannot be introduced here.
//
// ── WHAT "INSTANT TXID" HONESTLY MEANS HERE ──────────────────────────────────────────
// The payment txid is `blake3(encode(SigilTx::ShieldedSend{ .., proof }))`. The proof cannot
// exist until the note being spent has LANDED in the pool, which needs a block. So for a
// user starting from transparent mined balance there is no way — client-side precomputation
// included — to know the payment txid at the moment Confirm is pressed. What CAN be returned
// in that instant is the SHIELD txid, which is real, on-chain and checkable at
// `/v1/transactions/<hash>`. So:
//
//   * a covering shielded note already exists  → the payment is done inline and the response
//     carries the PAYMENT txid (`stage:"paid"`). Cost is one STARK proof.
//   * no covering note                          → the shield is submitted and the response
//     returns immediately with the SHIELD txid (`stage:"shielding"`) plus a `job` id; a
//     background thread finishes the payment leg and `/api/v1/pay/status` reports its txid.
//
// The response never calls a shield txid a payment txid. `stage` is the field that says
// which one you are holding.
//
// ── THE 1-IN/2-OUT RULE, WHICH IS WHY "SHIELD THE SHORTFALL" IS WRONG ────────────────
// The spend circuit takes ONE input note. A payment therefore needs ONE note worth at least
// `amount + SHIELDED_FEE` — the SUM of your notes is irrelevant. Topping up by the shortfall
// (`amount - sum(notes)`) can leave a wallet holding plenty of value and still unable to pay,
// forever. So when a shield is needed this module shields exactly ONE ramp denomination that
// is >= amount + fee, which by construction produces a single covering note.
pub mod pay {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    pub const PAY: &str = "/api/v1/pay";
    pub const PAY_STATUS: &str = "/api/v1/pay/status";

    /// How long the background leg keeps trying before giving up. A shield lands as soon as
    /// it is included in a block (measured live 2026-09-02: 6.6 blk/s), not at finality
    /// (512 blocks ~= 78 s) — but the pool's leaf view updates on commit, so this is sized
    /// generously past the finality window rather than tightly against block time.
    const MAX_ATTEMPTS: u32 = 60;
    const RETRY_EVERY: Duration = Duration::from_secs(2);

    /// Paths `serve.rs` routes here. Deliberately reuses the SAME origin-allowlisted,
    /// private-network-gated dispatch as `mine_local_api`: this endpoint spends money with
    /// the mining seed, so it needs exactly that protection and no less.
    pub fn is_local_path(path: &str) -> bool {
        path == PAY || path == PAY_STATUS
    }

    /// Live state of one payment. Serialised verbatim as the `/api/v1/pay/status` body.
    ///
    /// SECRET-SAFETY: every field here is a public outcome (a txid, a note index, a
    /// denomination, an error string) — the same invariant `mine_local_api` documents. The
    /// seed and anything derived from it never appears in this struct.
    #[derive(Clone, Default, serde::Serialize)]
    pub struct Job {
        /// `shielding` | `waiting` | `settling` | `paid` | `failed`
        pub stage: String,
        pub shield_txid: String,
        pub shield_index: Option<u64>,
        pub shield_value: String,
        pub txid: String,
        pub attempts: u32,
        pub error: Option<String>,
        pub updated_ms: u64,
        /// Honest finality signal, set ONLY at the `paid` transition (the payment's
        /// nullifier has landed in a block). Serialised as the JSON key `final` — a Rust
        /// keyword, hence the field rename. On SIGIL's single-producer topology a
        /// nullifier reaching a block IS finality (no competing block can reorg it), so
        /// this is INCLUSION-finality, not Byzantine finality; `finality_basis` says so
        /// in words and must not be strengthened past what the topology guarantees.
        #[serde(rename = "final")]
        pub is_final: bool,
        /// Why `is_final` is true, in plain language. Empty until `paid`.
        pub finality_basis: String,
        /// 2026-12-01 (wholeBalance): one plain sentence about what the job is doing right now ("Combining 4 of your
        /// coins into one (step 2)…"). Amounts and counts only — never a key or an opening.
        pub progress: String,
    }

    impl Job {
        /// Stamp the honest finality signal at the `paid` transition — called ONLY once a
        /// payment reaches `paid` (its nullifier is in a block). Purely additive: it
        /// records the BASIS for a settlement decision already made elsewhere; it does not
        /// make, gate, or alter that decision.
        fn mark_final(&mut self) {
            self.is_final = true;
            self.finality_basis = "single-producer block inclusion".into();
        }
    }

    fn jobs() -> &'static Mutex<HashMap<String, Job>> {
        static J: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
        J.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn put_job(id: &str, mut job: Job) {
        job.updated_ms = now_ms();
        let mut g = jobs().lock().unwrap_or_else(|p| p.into_inner());
        // A single operator's own box; a few hundred receipts is the whole lifetime of a
        // session. Trim rather than grow without bound if one is ever left running for weeks.
        if g.len() > 512 {
            let oldest = g
                .iter()
                .min_by_key(|(_, j)| j.updated_ms)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                g.remove(&k);
            }
        }
        g.insert(id.to_string(), job);
    }

    pub fn get_job(id: &str) -> Option<Job> {
        jobs()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    fn new_job_id(seed_addr: &str, to: &str, amount: u128) -> String {
        let mut h = blake3::Hasher::new();
        h.update(seed_addr.as_bytes());
        h.update(to.as_bytes());
        h.update(&amount.to_le_bytes());
        h.update(&now_ms().to_le_bytes());
        hex::encode(&h.finalize().as_bytes()[..8])
    }

    /// The smallest ramp denomination that covers `need`.
    ///
    /// `sigil_state::shielded::DENOMINATIONS` is the 1/2/5 x 10^k ladder and is sorted
    /// ascending, so the first entry >= `need` is the smallest one. Overshoot is at most
    /// 2.5x and is NOT lost — it becomes change back into this wallet's own shielded
    /// balance on the very spend it enables.
    pub fn smallest_denomination_at_least(need: u128) -> Option<u128> {
        sigil_state::shielded::DENOMINATIONS
            .iter()
            .copied()
            .find(|d| *d >= need)
    }

    pub fn is_hex64(s: &str) -> bool {
        s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
    }

    #[derive(Clone, serde::Deserialize, serde::Serialize)]
    pub struct CandidateNote {
        pub index: u64,
        /// Raw base units (glyphs) as a decimal string — the wallet's own localStorage shape.
        pub value: String,
        /// 2026-10-13: `"v7"` for a 256-bit note; absent = v1. Passed through to the local
        /// send, which spends one generation per payment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub gen: Option<String>,
    }

    #[derive(serde::Deserialize)]
    struct PayReq {
        to: String,
        /// Raw base units (glyphs), decimal string — same convention as `mine-shield`.
        amount: String,
        #[serde(default)]
        memo: String,
        /// This wallet's own already-shielded notes, exactly the `{index, value}` pairs the
        /// browser keeps in `localStorage['sigil-shielded-notes-'+addr]`. Optional: an empty
        /// list simply means "nothing shielded yet", which is the out-of-the-box case.
        #[serde(default)]
        notes: Vec<CandidateNote>,
        /// The address the CALLER believes it is spending from. Guard, not input: this box
        /// can only ever spend the wallet its own seed derives, so a mismatch means the
        /// browser is showing a different wallet and must use the manual flow instead of
        /// silently moving the miner's money.
        #[serde(default)]
        from: Option<String>,
    }

    #[derive(serde::Deserialize)]
    struct StatusReq {
        job: String,
    }

    fn ok_json(v: serde_json::Value) -> (&'static str, String) {
        ("200 OK", v.to_string())
    }

    /// Feature-absent / wrong-wallet / no-seed: HTTP 404, mirroring `mine_local_api`'s
    /// availability contract so the page's existing "fall through to the manual flow"
    /// branch fires unchanged.
    fn not_available(reason: &str) -> (&'static str, String) {
        (
            "404 Not Found",
            serde_json::json!({ "ok": false, "error": reason }).to_string(),
        )
    }

    /// Understood the request, could not complete it. HTTP 200 with `ok:false` — same
    /// reasoning as `mine_local_api::bad_request`.
    fn failed(stage: &str, reason: impl Into<String>) -> (&'static str, String) {
        ok_json(serde_json::json!({
            "ok": false, "stage": stage, "error": reason.into(),
        }))
    }

    /// One shared client for the whole process.
    ///
    /// Measured 2026-09-02 on this box: building a fresh `reqwest::blocking::Client` costs
    /// ~25 ms because the rustls builder loads the bundled webpki root store every time —
    /// which dwarfs the actual call (a loopback round-trip to `sigil-api` measured 0.4 ms
    /// mean over 10 samples). Two builds per `/api/v1/pay` were most of that endpoint's
    /// latency. Building once removes it and is the difference between "instant" being a
    /// claim and being true.
    fn client() -> Result<&'static reqwest::blocking::Client, String> {
        static C: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
        C.get_or_init(|| {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| "http client init failed".to_string())
    }

    /// The wallet this box holds the seed for, lowercase hex. `None` when no seed is
    /// configured, which is the whole availability gate for this endpoint.
    fn local_wallet() -> Option<String> {
        crate::miner_keypair().map(|kp| kp.pubkey_hex().to_ascii_lowercase())
    }

    /// `(pk_shield, pk_encrypt)` for a recipient, from the node's own registry.
    ///
    /// Both halves are required: `pk_shield` binds the output note to the recipient inside
    /// the proof, `pk_encrypt` is what the note ciphertext is sealed to. A wallet that
    /// registered only the first can be paid to in the circuit but could never OPEN the
    /// note, so refusing here is the honest answer, not a limitation to route around.
    fn recipient_keys(to: &str) -> Result<(String, String), String> {
        let node = crate::top_core::money_node_url();
        let url = format!(
            "{}/v1/shielded/address?wallet={to}",
            node.trim_end_matches('/')
        );
        let c = client()?;
        let v: serde_json::Value = c
            .get(&url)
            .send()
            .map_err(|e| format!("could not reach the node: {e}"))?
            .json()
            .map_err(|e| format!("bad response from the node: {e}"))?;
        if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
            return Err(v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("this address cannot receive private payments yet")
                .to_string());
        }
        let pk_shield = v
            .get("pk_shield")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let pk_encrypt = v
            .get("pk_encrypt")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        if pk_shield.is_empty() || pk_encrypt.is_empty() {
            return Err(
                "the recipient has not published an encryption key, so a private note \
                 could be paid to them but never opened by them"
                    .into(),
            );
        }
        Ok((pk_shield, pk_encrypt))
    }

    fn transparent_balance(wallet: &str) -> Result<u128, String> {
        let node = crate::top_core::money_node_url();
        let url = format!("{}/v1/balance?wallet={wallet}", node.trim_end_matches('/'));
        let c = client()?;
        let v: serde_json::Value = c
            .get(&url)
            .send()
            .map_err(|e| format!("could not reach the node: {e}"))?
            .json()
            .map_err(|e| format!("bad response from the node: {e}"))?;
        v.get("data")
            .and_then(|d| d.get("balance"))
            .and_then(|b| b.as_str())
            .and_then(|s| s.parse::<u128>().ok())
            .ok_or_else(|| "could not read this wallet's balance".to_string())
    }

    /// Everything the payment leg needs, cloneable into the background thread.
    #[derive(Clone)]
    struct SendCtx {
        pk_shield: String,
        pk_encrypt: String,
        amount: u128,
        memo: String,
        notes: Vec<CandidateNote>,
    }

    /// How long to WATCH an already-submitted spend for settlement before giving up. This is
    /// the patient wait, NOT a retry: measured live 2026-09-06, a shielded send at
    /// steady-state block production (~0.83 blk/s) commonly needs well over a minute to reach
    /// the spent set (a shield block, then the spend's own block, then finality visibility).
    /// The watch NEVER resubmits — it only asks "is my nullifier on chain yet".
    const WATCH_MAX_ATTEMPTS: u32 = 120; // × WATCH_EVERY
    const WATCH_EVERY: Duration = Duration::from_secs(3); // → 6 min ceiling

    /// The outcome of one payment attempt. What matters is whether the tx reached the chain:
    /// `Retryable` happened BEFORE submission (the freshly shielded note is not in the pool
    /// yet) and is safe to retry; `Pending`/`Terminal`/`Paid` all mean a proof was built and
    /// SUBMITTED, so retrying would broadcast the SAME nullifier again — never do that.
    enum SendOutcome {
        /// Submitted AND our nullifier confirmed on chain — the honest "paid".
        Paid(String),
        /// Submitted, proof valid, no hard rejection — but the block carrying our nullifier
        /// has not landed yet. Carries (nullifier, txid) so the caller can WATCH it.
        Pending { nf: String, txid: String },
        /// Submitted, then HARD-rejected (bad proof, unknown anchor, insufficient). Terminal.
        Terminal(String),
        /// Failed before submission (note not yet visible in the pool). Safe to retry.
        Retryable(String),
    }

    /// One attempt at the payment leg. Composes `mine_local_api`'s endpoint (in-process — no
    /// HTTP timeout) rather than re-deriving any crypto.
    fn send_once(ctx: &SendCtx) -> SendOutcome {
        let payload = serde_json::json!({
            "recipient_pk_shield": ctx.pk_shield,
            "recipient_pk_encrypt": ctx.pk_encrypt,
            "amount": ctx.amount.to_string(),
            "memo": ctx.memo,
            "notes": ctx.notes,
        });
        let (_status, body) =
            crate::mine_local_api::handle("/api/v1/mine-send-private", &payload.to_string());
        let v: serde_json::Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(e) => return SendOutcome::Retryable(format!("bad local response: {e}")),
        };
        classify_reply(&v)
    }

    /// Map the local send endpoint's JSON reply to what the payment job must do next. Pure, so
    /// the money rules are pinned by tests: only a reply that says the POST NEVER left
    /// (`submitted` absent, `outcome_unknown` absent) is safe to retry.
    fn classify_reply(v: &serde_json::Value) -> SendOutcome {
        let txid = v.get("txid").and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let nf = v.get("nullifier").and_then(|x| x.as_str()).unwrap_or_default().to_string();
        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
            return if v.get("settled").and_then(|x| x.as_bool()) == Some(true) {
                SendOutcome::Paid(txid)
            } else {
                SendOutcome::Pending { nf, txid }
            };
        }
        let reason = v
            .get("error")
            .and_then(|x| x.as_str())
            .unwrap_or("unknown error")
            .to_string();
        // The POST may have LANDED even though we never got a readable answer (timeout, torn reply).
        // Retrying would rebuild the proof — with another covering note that is a SECOND payment.
        // Hand the nullifier to the watch, which asks the chain instead of guessing.
        if v.get("outcome_unknown").and_then(|x| x.as_bool()) == Some(true) && !nf.is_empty() {
            return SendOutcome::Pending { nf, txid };
        }
        if v.get("submitted").and_then(|x| x.as_bool()) == Some(true) {
            SendOutcome::Terminal(reason)
        } else {
            SendOutcome::Retryable(reason)
        }
    }

    /// Is this nullifier in the chain's spent set? The one authoritative "did it settle".
    ///
    /// `Err` means the chain could NOT be asked (no client, connect error, non-JSON reply, no
    /// `nullifiers` key). It used to fold into `false` = "not spent", so a node that was merely
    /// unreachable for six minutes turned a PAID payment into stage `failed`, and the wallet then
    /// told the user "Press SEND again" — a second payment. "Could not ask" is not "no".
    fn nullifier_check(nf_hex: &str) -> Result<bool, String> {
        nullifier_check_at(&crate::top_core::money_node_url(), nf_hex)
    }

    fn nullifier_check_at(node: &str, nf_hex: &str) -> Result<bool, String> {
        if nf_hex.is_empty() {
            return Ok(false);
        }
        let url = format!("{}/v1/shielded/nullifiers", node.trim_end_matches('/'));
        let c = client()?;
        let v: serde_json::Value = c
            .get(&url)
            .send()
            .map_err(|e| format!("node unreachable: {e}"))?
            .json()
            .map_err(|e| format!("unreadable reply from node: {e}"))?;
        let list = v
            .get("nullifiers")
            .and_then(|n| n.as_array())
            .ok_or_else(|| "node reply had no nullifier list".to_string())?;
        Ok(list.iter().filter_map(|x| x.as_str()).any(|s| s.eq_ignore_ascii_case(nf_hex)))
    }

    #[cfg(test)]
    mod nullifier_tests {
        use super::*;
        use std::io::{Read, Write};

        /// One-shot HTTP stub: answers the first request with `body`.
        fn stub(body: &'static str) -> String {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            std::thread::spawn(move || {
                if let Ok((mut c, _)) = l.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = c.read(&mut buf);
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                }
            });
            format!("http://{addr}")
        }

        #[test]
        fn spent_and_not_spent_are_answers() {
            assert_eq!(nullifier_check_at(&stub(r#"{"nullifiers":["aa","BB"]}"#), "bb"), Ok(true));
            assert_eq!(nullifier_check_at(&stub(r#"{"nullifiers":["aa"]}"#), "cc"), Ok(false));
        }

        #[test]
        fn an_unreachable_or_unreadable_node_is_an_error_never_not_spent() {
            let dead = { let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); format!("http://{}", l.local_addr().unwrap()) };
            assert!(nullifier_check_at(&dead, "aa").is_err(), "connection refused must not read as 'not spent'");
            assert!(nullifier_check_at(&stub("not json"), "aa").is_err());
            assert!(nullifier_check_at(&stub(r#"{"other":1}"#), "aa").is_err());
        }
    }

    #[cfg(test)]
    mod classify_tests {
        use super::*;
        fn j(s: &str) -> serde_json::Value { serde_json::from_str(s).unwrap() }

        #[test]
        fn a_timeout_with_a_nullifier_is_watched_not_retried() {
            let o = classify_reply(&j(r#"{"ok":false,"error":"timed out","outcome_unknown":true,"nullifier":"ab12"}"#));
            assert!(matches!(o, SendOutcome::Pending { ref nf, .. } if nf == "ab12"), "must hand the nullifier to the watch");
        }

        #[test]
        fn a_pre_submission_failure_is_still_retryable() {
            assert!(matches!(classify_reply(&j(r#"{"ok":false,"error":"no covering note yet"}"#)), SendOutcome::Retryable(_)));
        }

        #[test]
        fn an_unknown_outcome_without_a_nullifier_is_not_treated_as_pending() {
            // No nullifier = nothing to watch; falls through to the ordinary rules.
            assert!(matches!(classify_reply(&j(r#"{"ok":false,"error":"x","outcome_unknown":true}"#)), SendOutcome::Retryable(_)));
        }

        #[test]
        fn submitted_then_rejected_is_terminal_and_settled_is_paid() {
            assert!(matches!(classify_reply(&j(r#"{"ok":false,"error":"bad proof","submitted":true}"#)), SendOutcome::Terminal(_)));
            assert!(matches!(classify_reply(&j(r#"{"ok":true,"settled":true,"txid":"t"}"#)), SendOutcome::Paid(_)));
            assert!(matches!(classify_reply(&j(r#"{"ok":true,"txid":"t","nullifier":"n"}"#)), SendOutcome::Pending { .. }));
        }
    }

    /// WATCH an already-submitted spend to settlement. Polls the nullifier, never resubmits.
    fn spawn_settlement_watch(id: String, nf: String, txid: String, mut job: Job) {
        std::thread::spawn(move || {
            job.stage = "settling".into();
            job.txid = txid.clone();
            job.error = None;
            put_job(&id, job.clone());
            let mut last_err: Option<String> = None;
            for _ in 0..WATCH_MAX_ATTEMPTS {
                match nullifier_check(&nf) {
                    Ok(true) => {
                        job.stage = "paid".into();
                        job.txid = txid;
                        job.error = None;
                        job.mark_final();
                        put_job(&id, job);
                        return;
                    }
                    Ok(false) => last_err = None,
                    Err(e) => last_err = Some(e),
                }
                std::thread::sleep(WATCH_EVERY);
            }
            if let Some(e) = last_err {
                // The chain could not be ASKED at the end of the window. That is not "not paid":
                // the wallet must not invite a resend.
                job.stage = "unconfirmed".into();
                job.error = Some(format!(
                    "could not reach the node to confirm ({e}) — this payment MAY have gone \
                     through. Do NOT send it again; check your balance or /v1/shielded/nullifiers first"
                ));
                put_job(&id, job);
                return;
            }
            // The chain answered every time and never carried the nullifier within the ceiling.
            // Honest failure — but the nullifier is public in flight, so the operator can still
            // confirm it later; we do NOT resubmit.
            job.stage = "failed".into();
            job.error = Some(
                "submitted, but the chain did not carry this nullifier to a block within the \
                 watch window — check /v1/shielded/nullifiers before retrying"
                    .into(),
            );
            put_job(&id, job);
        });
    }

    /// Keep trying the payment leg until the note is visible in the pool, then hand off to the
    /// settlement watch. Runs detached so `POST /api/v1/pay` returns immediately.
    fn spawn_payment_leg(id: String, ctx: SendCtx, mut job: Job) {
        std::thread::spawn(move || {
            for attempt in 1..=MAX_ATTEMPTS {
                job.attempts = attempt;
                job.stage = "waiting".into();
                put_job(&id, job.clone());
                match send_once(&ctx) {
                    SendOutcome::Paid(txid) => {
                        job.stage = "paid".into();
                        job.txid = txid;
                        job.error = None;
                        job.mark_final();
                        put_job(&id, job);
                        return;
                    }
                    SendOutcome::Pending { nf, txid } => {
                        // Submitted; the nullifier is in flight. Hand off to the patient watch
                        // — do NOT loop (that would resubmit the same nullifier).
                        spawn_settlement_watch(id.clone(), nf, txid, job);
                        return;
                    }
                    SendOutcome::Terminal(e) => {
                        job.stage = "failed".into();
                        job.error = Some(e);
                        put_job(&id, job);
                        return;
                    }
                    SendOutcome::Retryable(e) => {
                        // Note not visible in the pool yet — keep waiting.
                        job.error = Some(e);
                    }
                }
                std::thread::sleep(RETRY_EVERY);
            }
            job.stage = "failed".into();
            put_job(&id, job);
        });
    }

    pub fn handle(path: &str, body: &str) -> (&'static str, String) {
        match path {
            PAY => start(body),
            PAY_STATUS => status(body),
            _ => not_available("unknown local endpoint"),
        }
    }

    /// 2026-12-01 (wholeBalance): start a payment from the WHOLE private balance as a background job and answer at
    /// once with its id (`stage: "preparing"`); the page polls `/api/v1/pay/status`, whose `progress` says what is
    /// happening. `None` = no v7 generation on this chain (or no shield support in this build): the old one-coin
    /// path then runs unchanged.
    #[cfg(not(feature = "shield-register"))]
    fn whole_balance_start(_: &str, _: &str, _: u128, _: &str, _: &str, _: &str) -> Option<(&'static str, String)> {
        None
    }
    #[cfg(feature = "shield-register")]
    fn whole_balance_start(
        seed_addr: &str,
        to: &str,
        amount: u128,
        memo: &str,
        pk_shield: &str,
        pk_encrypt: &str,
    ) -> Option<(&'static str, String)> {
        let c = crate::w_pay::client().ok()?;
        crate::w_pay::live_v7_epoch(c, &crate::top_core::money_node_url())?;
        let Ok(amount) = u64::try_from(amount) else {
            return Some(failed("amount", "that amount is larger than one payment can carry"));
        };
        let pk7 = match hex::decode(pk_shield).ok().and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok()) {
            Some(b) => match sigil_shield::note_v7::Digest4::from_wire(&b) {
                Ok(d) => d,
                Err(_) => {
                    return Some(failed(
                        "recipient",
                        "the recipient's published key is not a current (256-bit) key — they need to open their \
                         wallet once on this network before they can be paid",
                    ))
                }
            },
            None => return Some(failed("recipient", "the recipient's published key is not 64 hex characters")),
        };
        let id = new_job_id(seed_addr, to, amount as u128);
        put_job(&id, Job { stage: "preparing".into(), progress: "Counting your private coins…".into(), ..Default::default() });
        let (jid, who, memo, pk_enc) = (id.clone(), seed_addr.to_string(), memo.to_string(), pk_encrypt.to_string());
        let spawned = std::thread::Builder::new()
            .name("w-pay".into())
            .spawn(move || run_whole_balance(&jid, &who, amount, &memo, pk7, &pk_enc));
        if spawned.is_err() {
            return Some(failed("request", "could not start the payment worker"));
        }
        Some(ok_json(serde_json::json!({
            "ok": true, "stage": "preparing", "job": id, "txid": serde_json::Value::Null,
            "note": "paying from your whole private balance — this window updates itself",
        })))
    }

    /// The job behind [`whole_balance_start`]. Count every coin → pay with 1, 2 or 4 coins of one generation, or
    /// combine the biggest ones first and count again → wait until the payment's spent-marker is on chain. Every
    /// failure says whether anything was sent.
    #[cfg(feature = "shield-register")]
    fn run_whole_balance(id: &str, seed_addr: &str, amount: u64, memo: &str, pk7: sigil_shield::note_v7::Digest4, pk_enc: &str) {
        use crate::w_pay::{self, Plan, Submitted};
        use sigil_shield::wallet_v7::{AccountV7, OwnedNoteV7};
        let update = |stage: &str, progress: String, f: &dyn Fn(&mut Job)| {
            let mut j = get_job(id).unwrap_or_default();
            j.stage = stage.into();
            j.progress = progress;
            f(&mut j);
            put_job(id, j);
        };
        let fail = |why: String| update("failed", String::new(), &|j: &mut Job| j.error = Some(why.clone()));
        let Some(seed) = crate::miner_seed() else {
            return fail("this sigil-top holds no wallet seed".into());
        };
        let Ok(c) = w_pay::client() else {
            return fail("http client init failed".into());
        };
        let account = AccountV7::from_seed(seed);
        let read_node = crate::top_core::money_node_url();
        let fee = sigil_state::shielded::SHIELDED_FEE as u64;
        let need = amount.saturating_add(fee);
        let (mut merges, mut shield_waits, mut shielded) = (0usize, 0u32, false);
        loop {
            let live = w_pay::live_v7_epoch(c, &read_node);
            let Some(coins) = w_pay::coins(c, seed, &read_node) else {
                return fail("could not read your coins from the network — nothing was sent; try again in a minute".into());
            };
            let vals: Vec<(u32, Vec<u64>)> = coins.iter().map(|(e, ns)| (*e, ns.iter().map(|n| n.value).collect())).collect();
            let pick = |epoch: u32, picks: &[usize]| -> Vec<OwnedNoteV7> {
                coins
                    .iter()
                    .find(|(e, _)| *e == epoch)
                    .map(|(_, ns)| picks.iter().map(|&i| ns[i].clone()).collect())
                    .unwrap_or_default()
            };
            match w_pay::plan(&vals, need, fee) {
                Plan::Pay { epoch, picks } => {
                    let inputs = pick(epoch, &picks);
                    let sum: u128 = inputs.iter().map(|n| n.value as u128).sum();
                    let change = sum.saturating_sub(need as u128) as u64;
                    let k = inputs.len();
                    update("proving", format!("Building the private proof (spending {k} coin{})…", if k == 1 { "" } else { "s" }), &|_: &mut Job| {});
                    let outs = [
                        (amount, pk7, pk_enc.to_string(), memo.to_string()),
                        (change, account.owner_pk(), account.pk_enc_hex(), String::new()),
                    ];
                    let built = match w_pay::build(c, &read_node, &account, epoch, Some(epoch) != live, &inputs, fee, outs) {
                        Ok(b) => b,
                        Err(e) => return fail(format!("{e} — nothing was sent")),
                    };
                    let txid = match w_pay::submit(c, &crate::top_core::money_submit_url(), &built) {
                        Submitted::Queued { txid } => txid,
                        Submitted::Refused(e) => return fail(format!("the network refused the payment: {e} — nothing was sent")),
                        Submitted::Unknown(e) => {
                            update("settling", format!("{e}; watching whether it landed…"), &|_: &mut Job| {});
                            String::new()
                        }
                    };
                    let t = txid.clone();
                    update("settling", "Sent — waiting for the block that carries it…".into(), &|j: &mut Job| j.txid = t.clone());
                    match w_pay::wait_spent(c, &read_node, &txid, &built.scoped_nf, Duration::from_secs(150)) {
                        Some(true) => update("paid", String::new(), &|j: &mut Job| {
                            j.txid = t.clone();
                            j.attempts = 1 + merges as u32;
                            j.mark_final();
                        }),
                        Some(false) => update("unconfirmed", String::new(), &|j: &mut Job| {
                            j.error = Some(
                                "the payment was sent but has not appeared in a block within 2½ minutes. Do NOT send it \
                                 again — check your balance first."
                                    .into(),
                            )
                        }),
                        None => update("unconfirmed", String::new(), &|j: &mut Job| {
                            j.error = Some(
                                "the payment was sent, but the network's spent list could not be read to confirm it. Do \
                                 NOT send it again — check your balance first."
                                    .into(),
                            )
                        }),
                    }
                    return;
                }
                Plan::Merge { epoch, picks } => {
                    if merges >= w_pay::MAX_MERGES {
                        return fail(format!(
                            "stopped after {merges} combine steps — nothing was paid yet; your coins are now fewer and \
                             bigger, press SEND again"
                        ));
                    }
                    merges += 1;
                    let inputs = pick(epoch, &picks);
                    let sum: u128 = inputs.iter().map(|n| n.value as u128).sum();
                    if sum <= fee as u128 {
                        return fail("these coins are smaller than the network fee together — nothing was sent".into());
                    }
                    let merged = (sum - fee as u128) as u64;
                    let left = vals.iter().find(|(e, _)| *e == epoch).map(|(_, v)| v.len()).unwrap_or(0);
                    update(
                        "combining",
                        format!(
                            "Preparing your coins: combining {} into one (step {merges}; {left} coins in this pool) — a few \
                             seconds per step…",
                            inputs.len()
                        ),
                        &|_: &mut Job| {},
                    );
                    let (me_pk, me_enc) = (account.owner_pk(), account.pk_enc_hex());
                    let outs = [(merged, me_pk, me_enc.clone(), String::new()), (0, me_pk, me_enc, String::new())];
                    let built = match w_pay::build(c, &read_node, &account, epoch, Some(epoch) != live, &inputs, fee, outs) {
                        Ok(b) => b,
                        Err(e) => return fail(format!("{e} (while combining coins) — nothing was paid")),
                    };
                    let txid = match w_pay::submit(c, &crate::top_core::money_submit_url(), &built) {
                        Submitted::Queued { txid } => txid,
                        Submitted::Refused(e) => return fail(format!("the network refused a combine step: {e} — nothing was paid")),
                        Submitted::Unknown(_) => String::new(),
                    };
                    if w_pay::wait_spent(c, &read_node, &txid, &built.scoped_nf, Duration::from_secs(90)) != Some(true) {
                        return fail(
                            "a combine step did not land within 90 seconds — nothing was paid; press SEND again in a minute".into(),
                        );
                    }
                }
                Plan::Short { best, total } => {
                    // A wallet whose money is still public (just mined): move ONE covering coin in first, once.
                    let public = transparent_balance(seed_addr).unwrap_or(0);
                    if !shielded {
                        if let Some(denom) = smallest_denomination_at_least(need as u128) {
                            if public >= denom {
                                update(
                                    "preparing",
                                    format!("Moving {} SIGIL of your public balance into your private balance first…", w_pay::sigil(denom)),
                                    &|_: &mut Job| {},
                                );
                                let req = serde_json::json!({ "amount": denom.to_string() }).to_string();
                                let (_, body) = crate::mine_local_api::handle("/api/v1/mine-shield", &req);
                                let ok = serde_json::from_str::<serde_json::Value>(&body)
                                    .ok()
                                    .and_then(|v| v.get("ok").and_then(|x| x.as_bool()))
                                    == Some(true);
                                if !ok {
                                    return fail(format!(
                                        "could not move your public balance into your private balance — nothing was sent ({body})"
                                    ));
                                }
                                shielded = true;
                                continue;
                            }
                        }
                    }
                    if shielded && shield_waits < 25 {
                        shield_waits += 1;
                        update("preparing", "Waiting for your new private coin to land…".into(), &|_: &mut Job| {});
                        std::thread::sleep(Duration::from_secs(3));
                        continue;
                    }
                    return fail(format!(
                        "this payment needs {} SIGIL (amount + 0.00001 fee) from ONE pool generation. The most one payment \
                         can send right now is {} SIGIL; your private coins total {} SIGIL (coins in different pool \
                         generations cannot be spent together) and your public balance is {} SIGIL. Nothing was sent.",
                        w_pay::sigil(need as u128),
                        w_pay::sigil(best),
                        w_pay::sigil(total),
                        w_pay::sigil(public)
                    ));
                }
            }
        }
    }

    fn status(body: &str) -> (&'static str, String) {
        let req: StatusReq = match serde_json::from_str(body) {
            Ok(r) => r,
            Err(e) => return failed("status", format!("bad request body: {e}")),
        };
        match get_job(&req.job) {
            Some(j) => {
                let mut v = serde_json::to_value(&j).unwrap_or_else(|_| serde_json::json!({}));
                v["ok"] = serde_json::json!(j.stage != "failed");
                v["job"] = serde_json::json!(req.job);
                ok_json(v)
            }
            None => failed("status", "no such payment"),
        }
    }

    fn start(body: &str) -> (&'static str, String) {
        let Some(seed_addr) = local_wallet() else {
            return not_available("no local mining seed configured (SIGIL_MINE_SEED unset)");
        };
        let req: PayReq = match serde_json::from_str(body) {
            Ok(r) => r,
            Err(e) => return failed("request", format!("bad request body: {e}")),
        };

        // Wrong-wallet guard — see `PayReq::from`.
        if let Some(f) = req.from.as_ref() {
            let f = f.trim().to_ascii_lowercase();
            if !f.is_empty() && f != seed_addr {
                return not_available(
                    "this page's wallet is not the wallet this sigil-top holds the seed for",
                );
            }
        }

        let to = req.to.trim().to_ascii_lowercase();
        if !is_hex64(&to) {
            return failed(
                "recipient",
                "the recipient must be a 64-character hex SIGIL address",
            );
        }
        if to == seed_addr {
            return failed("recipient", "that is this wallet's own address");
        }
        let amount: u128 = match req.amount.trim().parse() {
            Ok(a) if a > 0 => a,
            _ => {
                return failed(
                    "amount",
                    "amount must be a positive base-10 integer string (raw base units)",
                )
            }
        };

        let (pk_shield, pk_encrypt) = match recipient_keys(&to) {
            Ok(k) => k,
            Err(e) => return failed("recipient", e),
        };

        // 2026-12-01 (wholeBalance): on a v7 chain pay from the WHOLE private balance — every coin this seed owns,
        // combined when needed (see `crate::w_pay`). The page's own coin list (`notes`) is no longer the source.
        if let Some(reply) = whole_balance_start(&seed_addr, &to, amount, &req.memo, &pk_shield, &pk_encrypt) {
            return reply;
        }

        let fee = sigil_state::shielded::SHIELDED_FEE;
        let need = amount.saturating_add(fee);

        let mut ctx = SendCtx {
            pk_shield,
            pk_encrypt,
            amount,
            memo: req.memo.clone(),
            notes: req.notes.clone(),
        };

        // Does ONE existing note already cover this? (See the 1-in/2-out note in the module
        // docs — summing the notes is the wrong question and answering it that way is what
        // leaves a funded wallet permanently unable to pay.)
        let covered = req
            .notes
            .iter()
            .filter_map(|n| n.value.trim().parse::<u128>().ok())
            .any(|v| v >= need);

        let id = new_job_id(&seed_addr, &to, amount);
        let mut job = Job {
            stage: "waiting".into(),
            ..Default::default()
        };

        if covered {
            // Nothing to shield. The only latency is building + proving the STARK and
            // confirming it settled, so do it inline and hand back the real PAYMENT txid.
            match send_once(&ctx) {
                SendOutcome::Paid(txid) => {
                    job.stage = "paid".into();
                    job.txid = txid.clone();
                    job.attempts = 1;
                    job.mark_final();
                    put_job(&id, job);
                    return ok_json(serde_json::json!({
                        "ok": true, "stage": "paid", "job": id, "txid": txid,
                        "final": true,
                        "finality_basis": "single-producer block inclusion",
                        "note": "paid from a note that was already in your private balance",
                    }));
                }
                SendOutcome::Pending { nf, txid } => {
                    // Submitted; the block carrying the nullifier has not landed yet. Hand off
                    // to the patient watch and tell the caller to poll — never resend.
                    job.attempts = 1;
                    spawn_settlement_watch(id.clone(), nf, txid.clone(), job);
                    return ok_json(serde_json::json!({
                        "ok": true, "stage": "settling", "job": id, "txid": txid,
                        "note": "submitted from your private balance; awaiting the block that \
                                 carries it — poll /api/v1/pay/status, do not resend",
                    }));
                }
                SendOutcome::Terminal(e) => {
                    // The covering note was already spent (e.g. by another copy of this
                    // seed). Report it honestly instead of calling a doomed tx "paid".
                    job.stage = "failed".into();
                    job.error = Some(e.clone());
                    job.attempts = 1;
                    put_job(&id, job);
                    return ok_json(serde_json::json!({
                        "ok": false, "stage": "failed", "job": id, "error": e,
                    }));
                }
                SendOutcome::Retryable(e) => {
                    // A covering note exists but is not visible in the pool yet (it was
                    // shielded moments ago). Do NOT shield again — that would move a second
                    // helping of money into the pool for one payment. Wait for the one we
                    // already have.
                    job.error = Some(e);
                    spawn_payment_leg(id.clone(), ctx, job);
                    return ok_json(serde_json::json!({
                        "ok": true, "stage": "waiting", "job": id, "txid": serde_json::Value::Null,
                        "note": "your private balance covers this, but the note has not \
                                 appeared in the pool yet — waiting for it, no new funds moved",
                    }));
                }
            }
        }

        // ── Shield exactly ONE denomination that covers the payment ──────────────────
        let Some(denom) = smallest_denomination_at_least(need) else {
            return failed(
                "shield",
                format!("{need} is larger than the largest shield denomination"),
            );
        };
        match transparent_balance(&seed_addr) {
            Ok(bal) if bal < denom => {
                return failed(
                    "shield",
                    format!(
                        "this payment needs a single private note of {denom} base units \
                         (the next step up the ramp ladder from {need}); this wallet holds \
                         {bal}"
                    ),
                )
            }
            Ok(_) => {}
            Err(e) => return failed("shield", e),
        }

        let (_st, sbody) = crate::mine_local_api::handle(
            "/api/v1/mine-shield",
            &serde_json::json!({ "amount": denom.to_string() }).to_string(),
        );
        let sv: serde_json::Value = match serde_json::from_str(&sbody) {
            Ok(v) => v,
            Err(e) => return failed("shield", format!("bad local response: {e}")),
        };
        if sv.get("ok").and_then(|x| x.as_bool()) != Some(true) {
            return failed(
                "shield",
                sv.get("error")
                    .and_then(|x| x.as_str())
                    .unwrap_or("could not move funds into your private balance")
                    .to_string(),
            );
        }
        // `decompose` of an exact denomination is a single part, so `landed[0]` IS the note
        // this payment will spend. Assert that rather than assume it.
        let landed = sv.get("landed").and_then(|x| x.as_array()).cloned().unwrap_or_default();
        let Some(first) = landed.first() else {
            return failed("shield", "the node accepted no part of the shield");
        };
        let shield_txid = first.get("txid").and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let shield_index = first.get("index").and_then(|x| x.as_u64());
        let shield_value = first
            .get("value")
            .and_then(|x| x.as_u64())
            .map(|v| v.to_string())
            .unwrap_or_else(|| denom.to_string());

        if let (Some(index), Ok(value)) = (shield_index, shield_value.parse::<u128>()) {
            if value >= need {
                ctx.notes.push(CandidateNote {
                    index,
                    value: shield_value.clone(),
                    gen: first.get("generation").and_then(|x| x.as_str()).filter(|g| *g == "v7").map(String::from),
                });
            }
        }

        job.stage = "shielding".into();
        job.shield_txid = shield_txid.clone();
        job.shield_index = shield_index;
        job.shield_value = shield_value.clone();
        put_job(&id, job.clone());
        spawn_payment_leg(id.clone(), ctx, job);

        ok_json(serde_json::json!({
            "ok": true,
            "stage": "shielding",
            "job": id,
            // THE INSTANT TXID. Real, on-chain, checkable at /v1/transactions/<hash>. It is
            // the SHIELD, not the payment — `stage` says so and the wallet labels it so.
            "txid": shield_txid,
            "shield_txid": shield_txid,
            "shield_index": shield_index,
            "shield_value": shield_value,
            "note": "funds are moving into your private balance; the payment follows \
                     automatically — poll /api/v1/pay/status for its txid",
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10.4.39: `/w` redirects to the wallet page for the address the TUI handed over — and
    /// only a real 64-hex address ever reaches the Location header.
    /// Both /w tests set the process-wide SHORT_LINK_ADDR; tests run in parallel.
    static SHORT_LINK_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_short_wallet_link_redirects_to_this_nodes_address() {
        let _one_at_a_time = SHORT_LINK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::Read;
        use std::net::{TcpListener, TcpStream};
        let get = |addr_set: &str| -> String {
            remember_wallet_addr(addr_set);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let at = listener.local_addr().unwrap();
            let client = std::thread::spawn(move || {
                let mut s = TcpStream::connect(at).unwrap();
                s.write_all(b"GET /w?x=1 HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                out
            });
            let (mut conn, _) = listener.accept().unwrap();
            handle_conn(&mut conn, &PathBuf::from("/nonexistent-sigil-static"), None);
            drop(conn);
            client.join().unwrap()
        };
        let a = "ab".repeat(32);
        let r = get(&a);
        assert!(r.starts_with("HTTP/1.1 302 Found\r\n"), "{r}");
        assert!(r.contains(&format!("\r\nLocation: /?addr={a}\r\n")), "{r}");
        let r = get("not-an-address\r\nX-Evil: 1");
        assert!(r.contains("\r\nLocation: /\r\n") && !r.contains("X-Evil"), "{r}");
        let r = get("");
        assert!(r.contains("\r\nLocation: /\r\n"), "{r}");
    }

    /// 10.4.39: the [W] key's own check, against this server: it accepts the short link only
    /// when `/w` redirects to THIS node's address (another sigil-top on the port would not).
    #[test]
    fn the_w_key_accepts_the_short_link_only_from_a_server_that_knows_its_address() {
        let _one_at_a_time = SHORT_LINK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        use std::net::TcpListener;
        let serve_one = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let t = std::thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                handle_conn(&mut conn, &PathBuf::from("/nonexistent-sigil-static"), None);
            });
            (port, t)
        };
        let mine = "cd".repeat(32);
        remember_wallet_addr(&mine);
        let (port, t) = serve_one();
        assert!(crate::wallet_ui::short_link_answers(port, &mine));
        t.join().unwrap();
        let (port, t) = serve_one();
        assert!(!crate::wallet_ui::short_link_answers(port, &"ef".repeat(32)), "a server redirecting elsewhere is refused");
        t.join().unwrap();
        let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!crate::wallet_ui::short_link_answers(dead, &mine), "nothing listening → full link");
    }

    /// 2026-10-17: a private send's body (~210 KB) is read WHOLE — it used to be cut at the
    /// first 4 KiB read. Binary bytes survive untouched; a body shorter than its
    /// Content-Length is refused, never forwarded.
    #[test]
    fn a_large_or_binary_request_body_is_read_whole() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut body: Vec<u8> = b"SGP1".to_vec();
        body.extend((0..300_000u32).map(|i| (i % 251) as u8)); // binary, 0x00..0xFA
        let sent = body.clone();
        let w = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            let head = format!(
                "POST /v1/shielded_send/bin HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
                sent.len()
            );
            s.write_all(head.as_bytes()).unwrap();
            for chunk in sent.chunks(7_001) {
                s.write_all(chunk).unwrap(); // arrives in many reads
            }
        });
        let (mut conn, _) = listener.accept().unwrap();
        let (head, got) = read_http_request(&mut conn).unwrap().unwrap();
        w.join().unwrap();
        assert!(head.starts_with("POST /v1/shielded_send/bin "));
        assert_eq!(request_header(&head, "content-type").as_deref(), Some("application/octet-stream"));
        assert_eq!(got, body, "every byte, in order");

        // shorter than declared → refused
        let w = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(b"POST /x HTTP/1.1\r\nContent-Length: 100\r\n\r\nonly-this").unwrap();
        });
        let (mut conn, _) = listener.accept().unwrap();
        w.join().unwrap();
        assert_eq!(read_http_request(&mut conn), Err("400 Bad Request"));
    }
    #[test]
    fn dechunk_decodes_and_refuses_broken_frames() {
        assert_eq!(dechunk_body(b"1E1\r\n").is_none(), true);
        assert_eq!(dechunk_body(b"b\r\n{\"ok\":true}\r\n0\r\n\r\n").unwrap(), b"{\"ok\":true}");
        assert_eq!(dechunk_body(b"3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n").unwrap(), b"abcde");
        assert!(dechunk_body(b"{\"ok\":true}").is_none());
        assert!(dechunk_body(b"5\r\nab").is_none());
        assert!(is_chunked(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked"));
        assert!(!is_chunked(b"HTTP/1.1 200 OK\r\ncontent-length: 3"));
    }

    /// The [W] wallet's data path end to end: a node that answers chunked (sigil-api since
    /// 2026-09-14) must reach the browser as plain JSON with the node's status.
    #[test]
    fn proxy_relays_a_chunked_node_reply_as_plain_json() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = c.read(&mut buf);
            let json = br#"{"ok":true,"data":{"height":7,"net_hps":35079262.0}}"#;
            let mut resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n", json.len()).into_bytes();
            resp.extend_from_slice(json);
            resp.extend_from_slice(b"\r\n0\r\n\r\n");
            c.write_all(&resp).unwrap();
        });
        let (status, body, _) = proxy_api_to(&format!("http://127.0.0.1:{port}"), "GET", "/v1/mining/miners", b"", "application/json");
        t.join().unwrap();
        assert_eq!(status, "200 OK");
        let v: serde_json::Value = serde_json::from_slice(&body).expect("plain JSON, no chunk framing");
        assert_eq!(v["data"]["height"], 7);
    }

    #[test]
    fn declared_content_length_reads_the_header_case_insensitively() {
        assert_eq!(declared_content_length(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\ncontent-length: 42"), Some(42));
        assert_eq!(declared_content_length(b"HTTP/1.1 200 OK\r\nContent-Length:  7 "), Some(7));
        assert_eq!(declared_content_length(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked"), None);
        assert_eq!(declared_content_length(b"HTTP/1.1 200 OK\r\nContent-Length: nope"), None);
    }


    // ══ LOCAL SIGNER GUARD (2026-09-27) ═════════════════════════════════════════════

    fn post(host: &str, origin: Option<&str>) -> String {
        let o = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
        format!("POST /api/v1/pay HTTP/1.1\r\nHost: {host}\r\n{o}Content-Type: text/plain\r\n\r\n{{\"to\":\"x\",\"amount\":\"1\"}}")
    }

    #[test]
    fn a_foreign_page_cannot_drive_the_local_signer() {
        // The drive-by: a "simple" text/plain POST from an arbitrary site.
        assert!(refuse_local_signing(&post("127.0.0.1:9800", Some("https://evil.example"))).is_some());
        // DNS rebinding: attacker hostname resolved to loopback; Origin AND Host both fail.
        assert!(refuse_local_signing(&post("evil.example:9800", Some("http://evil.example:9800"))).is_some());
        // Rebinding with no Origin at all still fails on Host.
        assert!(refuse_local_signing(&post("evil.example:9800", None)).is_some());
        // Header-name case must not open a bypass.
        let shouty = "POST /api/v1/pay HTTP/1.1\r\nHOST: 127.0.0.1:9800\r\nORIGIN: https://evil.example\r\n\r\n{}";
        assert!(refuse_local_signing(shouty).is_some());
    }

    // ══ LOCAL SIGNER SESSION KEY (10.8.3, 2026-12-04) ═══════════════════════════════

    #[test]
    fn a_signing_request_needs_this_processes_key() {
        let k = signer_key();
        assert_eq!(k.len(), 64, "32 random bytes as hex");
        let base = "POST /api/v1/pay HTTP/1.1\r\nHost: 127.0.0.1:9800\r\n";
        // no key = the 10-18 hole (any local program, no Origin) -> refused now
        assert!(!carries_signer_key(&format!("{base}\r\n{{}}")));
        // a wrong key of the right length, and a truncated one
        let wrong: String = k.chars().map(|c| if c == '0' { '1' } else { '0' }).collect();
        assert!(!carries_signer_key(&format!("{base}X-Sigil-Signer: {wrong}\r\n\r\n{{}}")));
        assert!(!carries_signer_key(&format!("{base}X-Sigil-Signer: {}\r\n\r\n{{}}", &k[..63])));
        // the right key, any header-name case
        assert!(carries_signer_key(&format!("{base}X-Sigil-Signer: {k}\r\n\r\n{{}}")));
        assert!(carries_signer_key(&format!("{base}x-sigil-signer: {k}\r\n\r\n{{}}")));
        // the key lives in the request HEAD; a body that mentions it does not count
        assert!(!carries_signer_key(&format!("{base}\r\nX-Sigil-Signer: {k}")));
    }

    #[test]
    fn the_wallet_page_gets_the_key_first_and_only_on_loopback() {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><script>window.x=1</script></head><body></body></html>";
        let own = vec!["C4DFE8F9".repeat(8), "not-an-address\"<script>".into()];
        let out = String::from_utf8(inject_signer_key(html.as_bytes().to_vec(), "ab".repeat(32).as_str(), &own)).unwrap();
        assert!(out.contains(&format!("window.__SIGIL_OWN_WALLETS=[\"{}\"]", "c4dfe8f9".repeat(8))), "own wallets, lower-case, junk dropped");
        let key_at = out.find("X-Sigil-Signer").expect("script injected");
        assert!(key_at < out.find("window.x=1").unwrap(), "runs before the page's own scripts");
        assert!(out.contains(&"ab".repeat(32)));
        assert!(out.starts_with("<!doctype html><html><head><script>"));
        // no <head> at all: still first
        assert!(String::from_utf8(inject_signer_key(b"<p>x</p>".to_vec(), "k", &[])).unwrap().starts_with("<script>"));
        assert!(host_is_loopback("GET / HTTP/1.1\r\nHost: 127.0.0.1:9800\r\n\r\n"));
        assert!(host_is_loopback("GET / HTTP/1.1\r\nHost: localhost:9811\r\n\r\n"));
        assert!(host_is_loopback("GET / HTTP/1.1\r\nHost: [::1]:9800\r\n\r\n"));
        assert!(!host_is_loopback("GET / HTTP/1.1\r\nHost: evil.example:9800\r\n\r\n"), "DNS rebinding gets no key");
        assert!(!host_is_loopback("GET / HTTP/1.1\r\n\r\n"));
        assert!(is_wallet_page("sigil-wallet-tron.html") && is_wallet_page("sigil-wallet-tron-embedded.html"));
        assert!(!is_wallet_page("enter-sigil.html"));
    }

    #[test]
    fn the_real_callers_still_reach_the_local_signer() {
        assert_eq!(refuse_local_signing(&post("127.0.0.1:9800", Some("https://sigilgraph.org"))), None);
        assert_eq!(refuse_local_signing(&post("127.0.0.1:9800", Some("http://127.0.0.1:9800"))), None);
        assert_eq!(refuse_local_signing(&post("localhost:9800", Some("http://localhost:9800"))), None);
        assert_eq!(refuse_local_signing(&post("[::1]:9800", None)), None);
        // curl / the CLI: no Origin, loopback Host.
        assert_eq!(refuse_local_signing(&post("127.0.0.1:9800", None)), None);
    }

    // ══ ONE-ACTION SEND (/api/v1/pay) ═══════════════════════════════════════════════

    #[test]
    fn the_wallet_this_server_hands_out_carries_the_one_action_send() {
        let (body, ct) = embedded_surface("sigil-wallet-tron.html").expect("wallet served");
        let html = String::from_utf8(body).expect("wallet is utf-8");
        assert!(ct.starts_with("text/html"));
        // Injected exactly once — a second copy would re-override the override.
        assert_eq!(
            html.matches("__sigilOneActionSend").count(),
            2,
            "the guard flag should appear exactly twice (test + set), i.e. one injection"
        );
        assert!(html.contains("/api/v1/pay"), "the injected script must call /api/v1/pay");
        // And it must run AFTER the page's own scripts, or there is nothing to capture as
        // the fallback and a 404 would dead-end instead of falling back.
        let injected = html.find("__sigilOneActionSend").expect("injected");
        let close = html.rfind("</body>").expect("wallet has a </body>");
        assert!(injected < close, "the script must sit inside <body>");
        let unified = html
            .find("window.doUnifiedSend=async function")
            .expect("the page still defines its own doUnifiedSend");
        assert!(unified < injected, "the override must come after the definition it replaces");
    }

    #[test]
    fn injection_never_silently_drops_the_script() {
        // A page with no </body> at all still gets it, appended.
        let out = String::from_utf8(inject_one_action_send("<p>hi</p>")).unwrap();
        assert!(out.starts_with("<p>hi</p>"));
        assert!(out.contains("__sigilOneActionSend"));
        // A page WITH one gets it spliced before the LAST </body>.
        let out = String::from_utf8(inject_one_action_send("<body>x</body></html>")).unwrap();
        let i = out.find("__sigilOneActionSend").unwrap();
        let j = out.rfind("</body>").unwrap();
        assert!(i < j);
    }

    #[test]
    fn pay_paths_route_locally_and_nothing_else_does() {
        assert!(pay::is_local_path("/api/v1/pay"));
        // 2026-10-23: only state READS may come from your own node; sending, payment status, mining stay on the network
        assert!(own_node_may_answer("GET", "/api/v1/balance?wallet=ab"));
        assert!(own_node_may_answer("GET", "/v1/shielded/leaves?epoch=1&from=0"));
        assert!(!own_node_may_answer("POST", "/v1/shielded/anchor"), "never a write");
        for p in ["/v1/shielded_send", "/v1/transactions/abc", "/v1/mining/miners", "/v1/shielded/door", "/v1/balance/history", "/v1/search?q=x", "/v1/events"] {
            assert!(!own_node_may_answer("GET", p), "{p}");
        }
        assert!(pay::is_local_path("/api/v1/pay/status"));
        assert!(!pay::is_local_path("/api/v1/payload"));
        assert!(!pay::is_local_path("/api/v1/pay?x=1"));
        assert!(!pay::is_local_path("/v1/send"));
    }

    #[test]
    fn the_served_page_may_use_its_own_signer_on_any_loopback_port() {
        // 2026-10-13: same-origin (Origin == http://Host, loopback) is allowed on any port …
        let req = "POST /api/v1/mine-sign HTTP/1.1\r\nHost: 127.0.0.1:9811\r\nOrigin: http://127.0.0.1:9811\r\n\r\n";
        assert_eq!(refuse_local_signing(req), None);
        let req = "POST /api/v1/mine-sign HTTP/1.1\r\nHost: localhost:4242\r\nOrigin: http://localhost:4242\r\n\r\n";
        assert_eq!(refuse_local_signing(req), None);
        // … a foreign origin on that port is still refused, and so is a non-loopback host.
        let req = "POST /api/v1/mine-sign HTTP/1.1\r\nHost: 127.0.0.1:9811\r\nOrigin: http://evil.example:9811\r\n\r\n";
        assert_eq!(refuse_local_signing(req), Some("origin not allowed to use the local signer"));
        let req = "POST /api/v1/mine-sign HTTP/1.1\r\nHost: 10.0.0.5:9811\r\nOrigin: http://10.0.0.5:9811\r\n\r\n";
        assert!(refuse_local_signing(req).is_some());
        // the hosted wallet stays allowed on the canonical port
        let req = "POST /api/v1/mine-sign HTTP/1.1\r\nHost: 127.0.0.1:9800\r\nOrigin: https://sigilgraph.org\r\n\r\n";
        assert_eq!(refuse_local_signing(req), None);
        // Must not collide with the three signing endpoints it rides alongside.
        for p in ["/api/v1/mine-sign", "/api/v1/mine-shield", "/api/v1/mine-send-private"] {
            assert!(crate::mine_local_api::is_local_path(p));
            assert!(!pay::is_local_path(p));
        }
    }

    /// The rule that makes a payment possible at all: the spend circuit is 1-in/2-out, so
    /// ONE note must cover `amount + fee`. Shielding the shortfall (what the browser flow
    /// did) can leave a funded wallet permanently unable to pay.
    #[test]
    fn a_shield_is_sized_to_one_note_that_covers_the_whole_payment() {
        use pay::smallest_denomination_at_least as up;
        // An exact denomination is not rounded up past itself.
        assert_eq!(up(1), Some(1));
        assert_eq!(up(100), Some(100));
        assert_eq!(up(5_000_000_000), Some(5_000_000_000));
        // Anything between rungs takes the next rung, never the one below.
        assert_eq!(up(3), Some(5));
        assert_eq!(up(6), Some(10));
        assert_eq!(up(101), Some(200));
        // The ladder is 1/2/5 x 10^k, so overshoot is bounded at 2.5x — real, and change
        // comes straight back to the sender's own shielded balance.
        for need in [3u128, 7, 11, 23, 4_100, 999_999] {
            let d = up(need).expect("covered by the ladder");
            assert!(d >= need, "{d} must cover {need}");
            assert!(d * 2 <= need * 5, "{d} overshoots {need} by more than 2.5x");
            assert!(
                sigil_state::shielded::is_denomination(d),
                "{d} must be a legal ramp denomination"
            );
            // ...and it must decompose to exactly ONE note, or it is not one covering note.
            assert_eq!(sigil_state::shielded::decompose(d), Some(vec![d]));
        }
        // Above the ladder there is no single covering note, and we say so rather than
        // shielding something that cannot pay.
        assert_eq!(up(u128::MAX), None);
    }

    #[test]
    fn a_payment_needs_amount_plus_the_shielded_fee_not_just_the_amount() {
        let fee = sigil_state::shielded::SHIELDED_FEE;
        assert!(fee > 0, "this test is meaningless if the fee is free");
        // A note worth exactly the amount cannot pay it — the fee comes out of the same note.
        let amount = 100_000_000u128;
        let need = amount + fee;
        assert!(pay::smallest_denomination_at_least(need).unwrap() >= need);
    }

    #[test]
    fn addresses_are_validated_before_anything_is_signed_or_spent() {
        assert!(pay::is_hex64(&"a".repeat(64)));
        assert!(pay::is_hex64(&"0".repeat(64)));
        assert!(!pay::is_hex64(&"a".repeat(63)));
        assert!(!pay::is_hex64(&"a".repeat(65)));
        assert!(!pay::is_hex64(&"g".repeat(64)));
        assert!(!pay::is_hex64(""));
    }

    /// AVAILABILITY CONTRACT (same as `mine_local_api`'s): with no local seed this endpoint
    /// must answer 404, because that is what makes the injected script hand control back to
    /// the page's own flow instead of dead-ending.
    #[test]
    fn without_a_local_seed_pay_is_a_404_so_the_browser_falls_back() {
        // A real seed — in the environment OR (since 10.4.38) in this install's wallet file — means
        // this machine CAN pay; the 404 contract is for a machine that cannot.
        if std::env::var("SIGIL_MINE_SEED").is_ok() || crate::miner_seed().is_some() {
            return;
        }
        let (status, body) = pay::handle(
            "/api/v1/pay",
            &serde_json::json!({"to": "a".repeat(64), "amount": "1"}).to_string(),
        );
        assert_eq!(status, "404 Not Found");
        assert!(body.contains("SIGIL_MINE_SEED"), "the 404 must say why: {body}");
    }

    #[test]
    fn an_unknown_job_is_reported_not_invented() {
        let (status, body) = pay::handle(
            "/api/v1/pay/status",
            &serde_json::json!({"job": "deadbeefdeadbeef"}).to_string(),
        );
        assert_eq!(status, "200 OK");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ok"], serde_json::json!(false));
        assert!(pay::get_job("deadbeefdeadbeef").is_none());
    }

    #[test]
    fn segment_match_does_not_fire_on_a_name_that_merely_ends_the_same_way() {
        assert!(names("enter-sigil.html", "enter-sigil.html"));
        assert!(names("nested/dir/enter-sigil.html", "enter-sigil.html"));
        // The bug this guards: a `ends_with` without the separator check would serve the
        // built-in onboarding page for someone's unrelated `fake-enter-sigil.html`.
        assert!(!names("fake-enter-sigil.html", "enter-sigil.html"));
        assert!(!names("enter-sigil.htmlx", "enter-sigil.html"));
        assert!(!names("", "enter-sigil.html"));
    }

    #[test]
    fn every_built_in_surface_resolves_to_non_empty_bytes() {
        for name in [
            "sigil-wallet-codex.css",
            "sigil-wallet-tron.html",
            "enter-sigil.html",
            "sigil-explorer.html",
            "sigil-testnet.html",
            "assets/hero.css",
            "assets/hero.js",
            "vite-engine.html",
            "sigil-tron-p2p.js",
            "wasm/sigil_shield.js",
            "wasm/sigil_shield_bg.wasm",
            "sigil-netmap.js",
            "sigil-vm-os.js",
            "sigil-wallet-ops.js",
            "three/three.module.min.js",
            "three/three.core.min.js",
            "sigil-wallet-phrase.mjs",
            "wasm/sigil_wallet_phrase.wasm",
            "sigil-metamask.js",
            "wsigil-market.js",
            "exchange-v2/sigil-swap.js",
            "exchange-v2/sigil-swap.css",
            "exchange-v2/sigil-swap-networks.json",
        ] {
            let got = embedded_surface(name);
            assert!(got.is_some(), "{name} is not served from the binary");
            let (body, ct) = got.unwrap();
            assert!(!body.is_empty(), "{name} resolved to an empty body");
            assert!(!ct.is_empty(), "{name} has no content type");
        }
        assert!(embedded_surface("sigil-recent-blocks.json").is_none());
        assert!(embedded_surface("downloads/sigil-top-linux-x64").is_none());
    }

    /// 2026-11-19: every exchange script the wallet page asks for rides in the binary, and the swap window's
    /// network list answers as JSON with its default network present (the script refuses anything else, and a
    /// missing file 404s silently in [W] — the 2026-08-26 sigil-metamask.js lesson).
    #[test]
    fn swap_window_assets_match_what_the_wallet_page_loads() {
        let (page, _) = embedded_surface("sigil-wallet-tron.html").expect("wallet page");
        let page = String::from_utf8_lossy(&page);
        let mut seen = 0;
        for chunk in page.split("<script src=\"/exchange-v").skip(1) {
            let path = format!("exchange-v{}", chunk.split(['?', '"']).next().unwrap());
            assert!(embedded_surface(&path).is_some(), "the wallet page loads /{path}, which the binary does not serve");
            seen += 1;
        }
        assert!(seen >= 3, "expected the exchange scripts in the wallet page, found {seen}");
        assert!(page.contains("<script src=\"/exchange-v2/sigil-swap.js?"), "wallet page is not on the v2 swap window");
        let (json, ct) = embedded_surface("exchange-v2/sigil-swap-networks.json").unwrap();
        assert!(ct.starts_with("application/json"), "network list content type {ct}");
        let v: serde_json::Value = serde_json::from_slice(&json).expect("network list is JSON");
        let def = v["default"].as_str().expect("default network key");
        assert!(v["networks"].as_array().expect("networks").iter().any(|n| n["key"] == def), "default network {def} missing");
        assert!(embedded_surface("exchange-v2/sigil-swap.css").unwrap().1.starts_with("text/css"));
    }

    /// The regression this whole change exists to prevent: a stale wallet sitting in the
    /// static dir must NOT be able to shadow the one compiled into the binary.
    #[test]
    fn a_file_on_disk_cannot_shadow_the_built_in_wallet() {
        let dir = std::env::temp_dir().join(format!(
            "sigil-serve-precedence-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stale = b"<html>stale wallet from a week-old dist</html>";
        std::fs::write(dir.join("sigil-wallet-tron.html"), stale).unwrap();

        let (status, body, _ct) = serve_file(&dir, "sigil-wallet-tron.html");
        assert_eq!(status, "200 OK");
        assert_ne!(body.as_slice(), stale, "the disk copy shadowed the built-in wallet");
        assert_eq!(
            body,
            embedded_surface("sigil-wallet-tron.html").unwrap().0,
            "served bytes are not the built-in wallet"
        );

        // Anything that ISN'T a built-in surface must still come from disk, or a
        // deployment's own assets would disappear.
        std::fs::write(dir.join("sigil-tip.json"), b"{\"tip\":1}").unwrap();
        let (status, body, _) = serve_file(&dir, "sigil-tip.json");
        assert_eq!(status, "200 OK");
        assert_eq!(body, b"{\"tip\":1}");

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod payout_row_tests {
    /// Every script and stylesheet the [W] page loads from its own address must ride in the binary. A page edit that
    /// adds one without adding it here ships a button that does nothing (the QR scanner, 11-23).
    #[test]
    fn every_script_the_wallet_page_loads_is_in_the_binary() {
        let page = include_str!("../../../gui/sigil-wallet-tron-embedded.html");
        let mut seen = Vec::new();
        for (tag, attr) in [("<script", "src=\""), ("<link", "href=\"")] {
            for t in page.split(tag).skip(1) {
                let head = &t[..t.find('>').unwrap_or(t.len())];
                let Some(u) = head.split(attr).nth(1).and_then(|r| r.split('"').next()) else { continue };
                let file = u.split(['?', '#']).next().unwrap_or("");
                if u.contains("://") || u.starts_with("data:") || u.starts_with("//") { continue; }
                if ![".js", ".mjs", ".css", ".json"].iter().any(|e| file.ends_with(e)) { continue; }
                let safe = file.trim_start_matches("./").trim_start_matches('/').to_string();
                assert!(super::embedded_surface(&safe).is_some(), "{u}: the wallet page loads it, the binary does not serve it");
                seen.push(safe);
            }
        }
        assert!(seen.iter().any(|f| f == "send-v1/sigil-qrscan.js") && seen.len() >= 8, "{seen:?}");
        // loaded by the scanner itself, from beside it
        assert!(include_str!("../../../gui/sigil-qrscan.js").contains("new URL('jsQR-1.4.0.js', SELF)"));
        assert!(super::embedded_surface("send-v1/jsQR-1.4.0.js").is_some());
    }

    /// 2026-12-07: the explorer page (the wallet's search box and its Explorer view lead to it) and everything it loads
    /// from its own address ride in the binary; the old explorer name forwards a search or the wallet's own address
    /// to it; and neither page calls the `/api/v1/…` routes that died with g2. Those answered with a web page
    /// (HTTP 200), so nothing looked broken until someone searched.
    #[test]
    fn the_explorer_page_and_what_it_loads_are_in_the_binary() {
        let page = include_str!("../../../gui/sigil-testnet.html");
        let mut seen = Vec::new();
        for (tag, attr) in [("<script", "src=\""), ("<link", "href=\"")] {
            for t in page.split(tag).skip(1) {
                let head = &t[..t.find('>').unwrap_or(t.len())];
                let Some(u) = head.split(attr).nth(1).and_then(|r| r.split('"').next()) else { continue };
                let file = u.split(['?', '#']).next().unwrap_or("");
                if u.contains("://") || u.starts_with("data:") || u.starts_with("//") { continue; }
                if ![".js", ".mjs", ".css", ".json"].iter().any(|e| file.ends_with(e)) { continue; }
                let safe = file.trim_start_matches("./").trim_start_matches('/').to_string();
                assert!(super::embedded_surface(&safe).is_some(), "{u}: the explorer page loads it, the binary does not serve it");
                seen.push(safe);
            }
        }
        assert!(seen.iter().any(|f| f == "assets/hero.css") && seen.iter().any(|f| f == "assets/hero.js"), "{seen:?}");
        let (served, ct) = super::embedded_surface("sigil-testnet.html").expect("explorer page");
        assert!(ct.starts_with("text/html") && served == page.as_bytes());
        // the block feed it reads is relayed from the network, never built in
        assert!(page.contains("'/sigil-recent-blocks.json'") && super::is_feed_path("sigil-recent-blocks.json"));
        let forward = include_str!("../../../gui/sigil-explorer.html");
        assert!(forward.contains("'/sigil-testnet.html'") && forward.contains("'#q='") && forward.contains("'#wallet='"));
        assert!(!page.contains("'/api/") && !forward.contains("'/api/"), "an /api/v1 call is back in the explorer");
        // the wallet card's two state reads are ones your own node may answer
        assert!(super::own_node_may_answer("GET", "/v1/balance?wallet=00"));
        assert!(super::own_node_may_answer("GET", "/v1/shielded/address?wallet=00"));
        // and the wallet page still sends its search box and its Explorer view through the forward
        let wallet = include_str!("../../../gui/sigil-wallet-tron-embedded.html");
        assert!(wallet.contains("const EX_URL='/sigil-explorer.html'") && wallet.contains("'/sigil-explorer.html?q='"));
    }

    /// The [W] page's "Mining wallet" row must name the address rewards really go to. The page is edited often;
    /// if that row is reworded, this fails instead of the row quietly going back to the wrong wallet.
    #[test]
    fn the_wallet_page_names_the_payout_address() {
        let page = include_str!("../../../gui/sigil-wallet-tron-embedded.html");
        assert_eq!(page.matches(super::MINE_WALLET_ROW).count(), 1);
        let served = String::from_utf8(super::inject_one_action_send(page)).unwrap();
        assert!(served.contains("shortHex(mw.data&&(mw.data.payout||mw.data.mining_wallet))"));
        assert!(!served.contains(super::MINE_WALLET_ROW));
    }
}
