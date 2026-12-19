// LANE-U: extracted from main.rs (pure move, no behavior change).
// `use super::*` reaches main.rs's private helpers/consts/App — the heroes.rs pattern.
#![allow(clippy::too_many_lines)]
use super::*;

pub(crate) fn local_wallet_url() -> String {
    if let Ok(u) = std::env::var("FLUX_WALLET_URL") { if !u.is_empty() { return u; } }
    "http://localhost:9800/".into()
}

/// Headless fallback for [W]. `http://localhost:9800/` (what [W] shows when it
/// can't open a browser) is meaningless off this box — a copy-paste into a
/// browser on any OTHER machine just points that machine at itself. That's
/// the literal Linux/SSH-terminal bug: the message technically appears, but
/// the link it gives never works remotely (operator report, 2026-08-19).
///
/// Point at the SAME tron wallet UI, hosted publicly, with this node's
/// mining address pre-filled via `?addr=` — the wallet page's own gate
/// (`gui/sigil-wallet-tron-embedded.html`, ~line 290) already treats a valid
/// `?addr=` as "view this address", no login step, before falling back to
/// its localStorage-remembered wallet. That link now works from ANY device,
/// ANY browser, the moment it's opened.
///
/// This carries NO secret. `?addr=` is [`crate::miner_wallet`]'s PUBLIC
/// address — never a private key or recovery phrase. This app never lets a
/// signing key leave the browser that generated it (checked: the wallet
/// mnemonic lives only in that browser's `localStorage`, and this Rust
/// process never touches it at all — `SIGIL_MINE_SEED`, if set, is a
/// SEPARATE mining-auth signing key, deliberately env-only/never-persisted,
/// and is NOT threaded into this URL). So Send/Bridge/Swap on the far end
/// still prompt for the recovery phrase on demand, exactly like every other
/// flow in this wallet already does — this link only pre-authenticates the
/// READ side (balance, mining status, activity), which needs no secret at
/// all to be correct and safe to hand out.
pub(crate) fn headless_wallet_view_url() -> String {
    // 2026-08-20: was fluxapp.xyz — that apex's q-flux vhost proxies /v1 (and
    // /api/v1) to the dead sigil-rpcd (:8099), confirmed live (curl returns
    // 502 Bad Gateway on /v1/balance). This wallet page fetches same-origin
    // (const NODE=''), so opening it from fluxapp.xyz silently shows a wrong
    // balance rather than erroring loudly — exactly what an operator hit.
    // sigilgraph.org's vhost is the one proxying to the real sigil-api
    // (:18181); confirmed live (real balance returned, not a 502/404).
    let base = std::env::var("SIGIL_TRON_WALLET_URL").ok().filter(|u| !u.is_empty())
        .unwrap_or_else(|| "https://sigilgraph.org/sigil-wallet-tron-embedded.html".into());
    format!("{base}?addr={}", crate::miner_wallet())
}

/// When `SIGIL_MINE_SEED` is set, the LOCAL `:9800` server — not the remote
/// `sigilgraph.org` fallback above — can sign Send/Shield/Swap/Bridge with
/// zero recovery-phrase prompts (see main.rs's zero-prompt wiring, 2026-08-26).
/// A headless (SSH, no DISPLAY) session can still reach that exact server:
/// `:9800` binds `127.0.0.1` only, deliberately, because it holds a signing
/// key — so the way in is an SSH local port-forward, never exposing the port
/// itself. The tunnel is offered only when a seed is configured: without one there
/// would be nothing zero-prompt to tunnel to, and offering the tunnel would just
/// relocate the same recovery-phrase prompt to a different browser tab.
///
/// 12-19 (Viktor: "i find it hard to get access to my mining rewards"): the old one-line hint
/// ("zero-prompt signing is running locally — from your OWN device: ssh -L 9800:…") sat above a
/// clickable read-only link, said nothing about spending, and its port 9800 is the one a
/// sigil-top on the user's OWN computer already holds — so the tunnel either failed to open or
/// landed in that other wallet. [`remote_wallet_toast`] replaces it.
pub(crate) const TUNNEL_LOCAL_PORT: u16 = 9810;

/// The [W] message when no browser can be opened here (SSH / terminal only). PURE, so the
/// tests need no environment: everything it reads is passed in.
///
/// * `has_key` — this computer holds the key for `addr` ([`crate::miner_seed`] is set), so the
///   local wallet server can spend for it. Only then is the tunnel offered: without a key there
///   is nothing on this side that could sign.
/// * `ssh_connection` — the `SSH_CONNECTION` value, `"<client ip> <client port> <server ip>
///   <server port>"`. Fields 3 and 4 are the address and port this session came in on, so the
///   printed command is the one that reaches THIS computer. The client's own address (field 1)
///   is never printed.
/// * `short_ok` — this server answers `/w` (see [`short_link_works`]); else the full `/?addr=`.
///
/// Order, for a person reading it once: what to do to spend (the command alone on its row, so
/// the terminal never wraps it in the middle), what then to open, and the read-only link last.
pub(crate) fn remote_wallet_toast(
    has_key: bool,
    user: &str,
    ssh_connection: Option<&str>,
    short_ok: bool,
    addr: &str,
    view_url: &str,
) -> String {
    let view = format!("👁 read-only view (anyone can open it, nobody can spend from it): {view_url}");
    if !has_key {
        return format!("{view}\nThis computer holds no key for that address: spend from the wallet that has its recovery words.");
    }
    let mut fields = ssh_connection.unwrap_or_default().split_whitespace().skip(2);
    let host = fields.next().unwrap_or("<this computer's address>");
    let port = match fields.next() {
        Some(p) if p != "22" && p.bytes().all(|b| b.is_ascii_digit()) => format!("-p {p} "),
        _ => String::new(),
    };
    let local = TUNNEL_LOCAL_PORT;
    let open = if short_ok { format!("http://localhost:{local}/w") } else { format!("http://localhost:{local}/?addr={addr}") };
    format!(
        "💰 To spend from your own browser, run this in a NEW window on YOUR computer:\n\
         ssh {port}-L {local}:localhost:{WALLET_PORT} {user}@{host}\n\
         keep it open, then open {open} : your full wallet, signed here, no recovery words.\n\
         {view}"
    )
}

/// [`remote_wallet_toast`] for this process: reads the key, the user and the SSH session here.
pub(crate) fn remote_wallet_toast_here(short_ok: bool) -> String {
    let user = std::env::var("USER").ok()
        .or_else(|| std::env::var("LOGNAME").ok())
        .unwrap_or_else(|| "<user>".into());
    let ssh = std::env::var("SSH_CONNECTION").ok();
    remote_wallet_toast(
        crate::miner_seed().is_some(),
        &user,
        ssh.as_deref(),
        short_ok,
        &crate::miner_wallet(),
        &headless_wallet_view_url(),
    )
}

/// 10.4.39: the short form of the [W] link — `http://localhost:9800/w`, 23 characters. The
/// full one (`/?addr=` + a 64-hex address, ~110 characters) was cut at the terminal's edge.
pub(crate) fn short_wallet_link() -> String {
    format!("http://localhost:{WALLET_PORT}/w")
}

/// A `/w` reply head that redirects to the wallet page for `addr`.
fn redirects_to(head: &str, addr: &str) -> bool {
    head.starts_with("HTTP/1.1 302") && head.contains(&format!("\r\nLocation: /?addr={addr}\r\n"))
}

/// True when the server holding :9800 answers `/w` with THIS node's address — i.e. it is this
/// binary's server. An older sigil-top (or a second copy) holding the port would answer 404 or
/// send the browser elsewhere, and then the toast must show the full link instead.
pub(crate) fn short_link_works(addr: &str) -> bool {
    short_link_answers(WALLET_PORT, addr)
}

/// [`short_link_works`] against any local port (tests run a real server on an ephemeral one).
pub(crate) fn short_link_answers(port: u16, addr: &str) -> bool {
    use std::io::{Read, Write};
    let sa = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&sa, std::time::Duration::from_millis(300)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(500)));
    if s.write_all(b"GET /w HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let _ = (&mut s).take(4096).read_to_end(&mut buf);
    redirects_to(&String::from_utf8_lossy(&buf), addr)
}

/// The link the [W] toast shows: the short one when this server answers it, else `full`.
pub(crate) fn shown_wallet_link(full: &str) -> String {
    if short_link_works(&crate::miner_wallet()) {
        short_wallet_link()
    } else {
        full.to_string()
    }
}

pub(crate) fn dirs_next() -> Option<std::path::PathBuf> {
    if cfg!(windows) {
        std::env::var("APPDATA").ok().map(std::path::PathBuf::from)
    } else {
        std::env::var("HOME").ok().map(|h| std::path::PathBuf::from(h).join(".config"))
    }
}

/// The hosted SIGIL wallet that [L]/[W] open. Override with SIGIL_WALLET_URL.
///
/// 2026-08-26: repointed off `fluxapp.xyz` to `sigilgraph.org` — operator
/// instruction ("we are using sigilgraph.org not fluxapp"), and the routing
/// backs it up. `fluxapp.xyz`'s q-flux vhost still proxies BOTH `/api` and
/// `/v1` to the long-dead sigil-rpcd (`127.0.0.1:8099`); confirmed live this
/// session, every one of those paths returns 502 Bad Gateway. The wallet page
/// fetches same-origin (`const NODE=''`), so served from that apex its balance,
/// mining and activity panels all fail. `sigilgraph.org` is the vhost proxying
/// to the real `sigil-api` (`:18181`) — verified live returning real JSON.
///
/// Target the Tron page directly rather than `/sigil-wallet/`: on fluxapp that
/// path was only ever a redirect stub INTO `sigil-wallet-tron.html`, and on
/// sigilgraph.org it has no file at all (spa_fallback serves the landing page,
/// 3.7 KB of the wrong HTML). This is the same file `headless_wallet_view_url`
/// already uses, so [L]/[W]/[T]/[B] now all land on ONE wallet — the one that
/// actually carries the Recent Activity modal.
pub(crate) fn official_wallet_url() -> String {
    std::env::var("SIGIL_WALLET_URL").ok().filter(|u| !u.is_empty())
        .unwrap_or_else(|| "https://sigilgraph.org/sigil-wallet-tron-embedded.html".into())
}

/// True if there's no local GUI to open a browser into (headless box / SSH / proxmox
/// console). On Linux that's no DISPLAY and no WAYLAND_DISPLAY.
pub(crate) fn is_headless() -> bool {
    #[cfg(target_os = "linux")]
    { std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() }
    #[cfg(not(target_os = "linux"))]
    { false }
}

/// Best-effort open a URL in the local browser. Returns false if we're headless
/// (no GUI) — the caller then shows the link for the operator to copy instead.
pub(crate) fn open_browser(url: &str) -> bool {
    if is_headless() { return false; }
    let url = url.to_string();
    thread::spawn(move || {
        #[cfg(target_os = "linux")]
        { let _ = Command::new("xdg-open").arg(&url).spawn(); }
        #[cfg(target_os = "macos")]
        { let _ = Command::new("open").arg(&url).spawn(); }
        #[cfg(target_os = "windows")]
        { let _ = Command::new("cmd").args(["/c", "start", &url]).spawn(); }
    });
    true
}

/// The port the embedded wallet server binds. Kept next to [`local_wallet_url`]
/// so the probe and the URL can never drift apart.
pub(crate) const WALLET_PORT: u16 = 9800;

/// True if something is accepting connections on the local wallet port. Cheap
/// (300 ms connect timeout) so it is safe on a keypress path.
pub(crate) fn wallet_server_alive() -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], WALLET_PORT));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// Browsers we know how to put into private/incognito mode, in the order we try
/// them. Each entry is `(binary, private-mode flag)`; a `spawn` of a missing
/// binary fails with `ENOENT`, which is what makes this list a cheap probe.
#[cfg(target_os = "linux")]
const PRIVATE_BROWSERS: &[(&str, &str)] = &[
    ("firefox", "--private-window"),
    ("firefox-esr", "--private-window"),
    ("brave-browser", "--incognito"),
    ("google-chrome", "--incognito"),
    ("chromium", "--incognito"),
    ("chromium-browser", "--incognito"),
    ("microsoft-edge", "--inprivate"),
    ("vivaldi", "--incognito"),
];

/// macOS: `open -na <app> --args <flag> <url>`. `open` exits non-zero when the
/// app is not installed, so we can check `status()` instead of probing binaries.
#[cfg(target_os = "macos")]
const PRIVATE_BROWSERS_MAC: &[(&str, &str)] = &[
    ("Firefox", "--private-window"),
    ("Brave Browser", "--incognito"),
    ("Google Chrome", "--incognito"),
    ("Microsoft Edge", "--inprivate"),
];

#[cfg(any(target_os = "windows", test))]
const PRIVATE_BROWSERS_WIN: &[(&str, &str)] = &[
    ("chrome", "--incognito"),
    ("msedge", "--inprivate"),
    ("brave", "--incognito"),
    ("firefox", "-private-window"),
];

/// Which of [`PRIVATE_BROWSERS_WIN`] a Windows URL-handler ProgId belongs to
/// (`ChromeHTML`, `MSEdgeHTM`, `BraveHTML`, `FirefoxURL-308046B0AF4A39CB`, …).
#[cfg(any(target_os = "windows", test))]
fn windows_browser_for_progid(progid: &str) -> Option<&'static str> {
    let p = progid.to_ascii_lowercase();
    if p.contains("chrome") { Some("chrome") }
    else if p.contains("msedge") || p.contains("edge") { Some("msedge") }
    else if p.contains("brave") { Some("brave") }
    else if p.contains("firefox") { Some("firefox") }
    else { None }
}

/// Where each known browser installs on Windows, relative to `%ProgramFiles%`,
/// `%ProgramFiles(x86)%` and `%LOCALAPPDATA%`.
#[cfg(any(target_os = "windows", test))]
fn windows_browser_relpaths(bin: &str) -> &'static [&'static str] {
    match bin {
        "chrome" => &[r"Google\Chrome\Application\chrome.exe"],
        "msedge" => &[r"Microsoft\Edge\Application\msedge.exe"],
        "brave" => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
        "firefox" => &[r"Mozilla Firefox\firefox.exe"],
        _ => &[],
    }
}

/// Installed browsers as `(exe, private flag)`, the user's default (per the registry's
/// http UserChoice) first. Only paths that exist — so every entry can actually start.
#[cfg(target_os = "windows")]
fn windows_installed_browsers() -> Vec<(std::path::PathBuf, &'static str)> {
    let default = Command::new("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\http\UserChoice", "/v", "ProgId"])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .find(|l| l.contains("ProgId"))
                .and_then(|l| l.split_whitespace().last().map(str::to_string))
        })
        .and_then(|id| windows_browser_for_progid(&id));
    let roots: Vec<std::path::PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(|v| std::env::var_os(v).map(std::path::PathBuf::from))
        .collect();
    let mut order: Vec<&(&str, &str)> = PRIVATE_BROWSERS_WIN.iter().collect();
    if let Some(d) = default {
        order.sort_by_key(|(bin, _)| *bin != d);
    }
    let mut out = Vec::new();
    for (bin, flag) in order {
        for rel in windows_browser_relpaths(bin) {
            if let Some(exe) = roots.iter().map(|r| r.join(rel)).find(|p| p.is_file()) {
                out.push((exe, *flag));
                break;
            }
        }
    }
    out
}

/// Open a URL in a **private / incognito** window.
///
/// [`open_browser`] hands the URL to the desktop's default handler, which always
/// reuses an ordinary window: logged-in session, saved cookies, entry in
/// history. The wallet is a money surface, so `w` (and the other wallet-UI
/// shortcuts) go through here instead — a private window starts from a clean
/// cookie jar and leaves no logged-in wallet tab behind on a shared machine.
///
/// Best-effort by design: we try the known browsers in order and fall back to
/// [`open_browser`] if none of them is installed, because an ordinary tab beats
/// no tab. Overrides, for anyone whose browser we guess wrong:
///
/// * `SIGIL_BROWSER=<binary|path>` plus optional `SIGIL_BROWSER_PRIVATE_FLAG=<flag>`
///   — try this first, ahead of the built-in list.
/// * `SIGIL_BROWSER_PRIVATE=0` — opt out entirely and use the default handler.
///
/// Returns `false` only when there is no GUI at all (see [`is_headless`]), which
/// keeps the same contract as [`open_browser`]: the caller prints a copyable
/// link instead. A `true` return means "we had a display and tried", not "a
/// window definitely appeared" — the default handler has never told us that
/// either.
pub(crate) fn open_browser_private(url: &str) -> bool {
    if is_headless() {
        return false;
    }
    if std::env::var("SIGIL_BROWSER_PRIVATE").as_deref() == Ok("0") {
        return open_browser(url);
    }
    let url = url.to_string();
    thread::spawn(move || {
        // 1) Operator override, if set.
        if let Ok(bin) = std::env::var("SIGIL_BROWSER") {
            if !bin.trim().is_empty() {
                let flag = std::env::var("SIGIL_BROWSER_PRIVATE_FLAG")
                    .unwrap_or_else(|_| "--private-window".to_string());
                let mut cmd = Command::new(bin.trim());
                if !flag.trim().is_empty() {
                    cmd.arg(flag.trim());
                }
                if cmd.arg(&url).spawn().is_ok() {
                    return;
                }
            }
        }
        // 2) The user's ACTUAL default browser, in private mode, before our list
        //    order gets an opinion. `xdg-settings` reports e.g. "firefox.desktop";
        //    match its stem against the table so we pass the right flag.
        #[cfg(target_os = "linux")]
        {
            if let Ok(out) = Command::new("xdg-settings")
                .args(["get", "default-web-browser"])
                .output()
            {
                let desktop = String::from_utf8_lossy(&out.stdout).trim().to_lowercase();
                if !desktop.is_empty() {
                    let stem = desktop.trim_end_matches(".desktop");
                    if let Some((bin, flag)) = PRIVATE_BROWSERS
                        .iter()
                        .find(|(bin, _)| stem.contains(bin) || bin.contains(stem))
                    {
                        if Command::new(bin).arg(flag).arg(&url).spawn().is_ok() {
                            return;
                        }
                    }
                }
            }
        }
        // 3) Known browsers, private flag first.
        #[cfg(target_os = "linux")]
        {
            for (bin, flag) in PRIVATE_BROWSERS {
                if Command::new(bin).arg(flag).arg(&url).spawn().is_ok() {
                    return;
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            for (app, flag) in PRIVATE_BROWSERS_MAC {
                let ok = Command::new("open")
                    .args(["-na", app, "--args", flag, &url])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if ok {
                    return;
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            // 2026-10-09 (Viktor, Windows, v10.4.19: "[W] used to open the browser, now it only
            // shows the link"). The old second loop ran `cmd /c start "" chrome --incognito <url>`
            // and returned on success — but what succeeds there is starting `cmd`, ALWAYS, whether
            // or not Chrome is installed. Without Chrome, Windows could not find it and nothing
            // opened, and the loop never reached Edge/Firefox or the default handler. Spawn the
            // real executable instead (a missing one fails, so the next is tried), the user's
            // default browser first.
            for (exe, flag) in windows_installed_browsers() {
                if Command::new(&exe).arg(flag).arg(&url).spawn().is_ok() {
                    return;
                }
            }
        }
        // 4) Nothing recognised — an ordinary tab beats no tab.
        #[cfg(target_os = "linux")]
        {
            let _ = Command::new("xdg-open").arg(&url).spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = Command::new("open").arg(&url).spawn();
        }
        #[cfg(target_os = "windows")]
        {
            let _ = Command::new("cmd").args(["/c", "start", "", &url]).spawn();
        }
    });
    true
}

/// Enable/disable launch-at-login (Windows HKCU\…\Run). `Err` (no-op) on other platforms.
#[cfg(windows)]
pub(crate) fn autostart_set(enable: bool) -> Result<(), String> {
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let out = if enable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let val = format!("\"{}\"", exe.to_string_lossy());
        Command::new("reg").args(["add", KEY, "/v", "SigilTop", "/t", "REG_SZ", "/d", &val, "/f"]).output()
    } else {
        Command::new("reg").args(["delete", KEY, "/v", "SigilTop", "/f"]).output()
    };
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(not(windows))]
pub(crate) fn autostart_set(_enable: bool) -> Result<(), String> { Err("launch-at-login is Windows-only".into()) }

#[cfg(windows)]
pub(crate) fn autostart_enabled() -> bool {
    Command::new("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "SigilTop"])
        .output().map(|o| o.status.success()).unwrap_or(false)
}

#[cfg(not(windows))]
pub(crate) fn autostart_enabled() -> bool { false }

/// Spawn the Windows system-tray helper for this running node (Open Wallet / Open Block Explorer
/// / Start-at-login / Quit). Hidden PowerShell process, fully detached; it auto-exits when this
/// process dies. No-op off Windows and best-effort (any failure is swallowed — the node runs on).
#[cfg(windows)]
pub(crate) fn spawn_system_tray() {
    use std::io::Write;
    let pid = std::process::id().to_string();
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let script = include_str!("../assets/sigil-tray.ps1");
    let path = std::env::temp_dir().join("sigil-top-tray.ps1");
    if std::fs::File::create(&path).and_then(|mut f| f.write_all(script.as_bytes())).is_err() { return; }
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&path)
        .args(["-NodePid", &pid, "-ExePath", &exe])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(not(windows))]
pub(crate) fn spawn_system_tray() {}

/// Keep only safe chars so a flux:// URL can't inject shell metacharacters.
pub(crate) fn flux_safe_arg(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || "._-/".contains(*c)).collect()
}

/// Ensure the :9800 wallet server is up (spawn a detached `serve` if not), open `path`.
pub(crate) fn flux_open_local(path: &str) {
    let up = "127.0.0.1:9800".parse::<std::net::SocketAddr>().ok()
        .and_then(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(350)).ok())
        .is_some();
    if !up {
        if let Ok(exe) = std::env::current_exe() {
            let _ = Command::new(&exe).arg("serve")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            thread::sleep(Duration::from_millis(900));
        }
    }
    open_browser_private(&format!("http://localhost:9800{path}"));
    thread::sleep(Duration::from_millis(500)); // let the browser launch before exit
}

/// Run `cmd` in a VISIBLE terminal (cross-platform) — so a flux:// URL can't run
/// fluxc commands behind the user's back.
pub(crate) fn flux_run_terminal(cmd: &str) {
    #[cfg(target_os = "linux")]
    {
        let hold = format!("{cmd}; echo; echo '[flux:// done — press enter]'; read _");
        for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xfce4-terminal", "alacritty", "kitty", "xterm"] {
            let ok = match term {
                "gnome-terminal" | "xfce4-terminal" => Command::new(term).args(["--", "sh", "-c", &hold]).spawn().is_ok(),
                _ => Command::new(term).args(["-e", "sh", "-c", &hold]).spawn().is_ok(),
            };
            if ok { return; }
        }
    }
    #[cfg(target_os = "macos")]
    { let _ = Command::new("osascript").args(["-e", &format!("tell app \"Terminal\" to do script \"{cmd}\"")]).spawn(); }
    #[cfg(target_os = "windows")]
    { let _ = Command::new("cmd").args(["/c", "start", "cmd", "/k", cmd]).spawn(); }
}

/// Dispatch a flux:// URL.
pub(crate) fn flux_open(raw: &str) {
    // Debounce: if flux-open fired in the last 1.2s, ignore this one. Stops a tab
    // storm if the browser/OS invokes the handler repeatedly for a single action.
    {
        let stamp = std::env::temp_dir().join("sigil-flux-open.ts");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        if let Ok(prev) = std::fs::read_to_string(&stamp) {
            if let Ok(p) = prev.trim().parse::<u128>() {
                if now.saturating_sub(p) < 1200 { return; }
            }
        }
        let _ = std::fs::write(&stamp, now.to_string());
    }
    let rest = raw.trim().trim_start_matches("flux://").trim_start_matches("flux:").trim_start_matches('/');
    let (head, tail) = match rest.split_once('/') { Some((a, b)) => (a, b), None => (rest, "") };
    let head = head.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let arg = flux_safe_arg(tail.split(['?', '#']).next().unwrap_or(""));
    match head.as_str() {
        "" | "wallet" | "tron" | "w" => flux_open_local("/"),
        "enter" | "enter-sigil" | "new" | "onboard" | "login" => flux_open_local("/enter-sigil.html"),
        "engine" | "vite" | "vite-engine" => flux_open_local("/vite-engine.html"),
        // content-addressed fetch (the existing flux:// meaning in flux-fleet)
        "b3" => flux_run_terminal(&format!("flux-fleet get flux://b3/{arg}")),
        // fluxc command surface — visible terminal, whitelisted verbs only
        "build" | "dev" | "serve" | "test" | "stats" | "watch" | "plan" | "mcp" | "quick" | "self" | "run" => {
            let c = if arg.is_empty() { format!("fluxc {head}") } else { format!("fluxc {head} {arg}") };
            flux_run_terminal(&c);
        }
        // anything else → try a served page (graceful 404 if absent)
        other => flux_open_local(&format!("/{}.html", flux_safe_arg(other))),
    }
}

/// Register flux:// → this binary as the OS URL-scheme handler.
pub(crate) fn flux_register_scheme() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.to_string_lossy().to_string();
    #[cfg(target_os = "linux")]
    {
        let home = std::env::var("HOME").map_err(|_| "no $HOME".to_string())?;
        let apps = format!("{home}/.local/share/applications");
        std::fs::create_dir_all(&apps).map_err(|e| e.to_string())?;
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=Flux URL Handler\nComment=Open flux:// links (wallet, fluxc commands)\nExec={exe} flux-open %u\nTerminal=false\nNoDisplay=true\nStartupNotify=false\nMimeType=x-scheme-handler/flux;\n"
        );
        std::fs::write(format!("{apps}/flux-url-handler.desktop"), desktop).map_err(|e| e.to_string())?;
        let _ = Command::new("xdg-mime").args(["default", "flux-url-handler.desktop", "x-scheme-handler/flux"]).status();
        let _ = Command::new("update-desktop-database").arg(&apps).status();
        println!("  ✓ flux:// registered. Try typing  flux://wallet  in your browser.");
    }
    #[cfg(target_os = "windows")]
    {
        let cmd = format!("\"{exe}\" flux-open \"%1\"");
        let _ = Command::new("reg").args(["add", "HKCU\\Software\\Classes\\flux", "/ve", "/d", "URL:Flux Protocol", "/f"]).status();
        let _ = Command::new("reg").args(["add", "HKCU\\Software\\Classes\\flux", "/v", "URL Protocol", "/d", "", "/f"]).status();
        let _ = Command::new("reg").args(["add", "HKCU\\Software\\Classes\\flux\\shell\\open\\command", "/ve", "/d", &cmd, "/f"]).status();
        println!("  flux:// registered. Try: flux://wallet");
    }
    #[cfg(target_os = "macos")]
    {
        let _ = &exe;
        println!("  flux:// on macOS needs an .app bundle (manual) — open http://localhost:9800/ meanwhile.");
    }
    Ok(())
}

pub(crate) fn flux_unregister_scheme() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    { if let Ok(h) = std::env::var("HOME") { let _ = std::fs::remove_file(format!("{h}/.local/share/applications/flux-url-handler.desktop")); } }
    #[cfg(target_os = "windows")]
    { let _ = Command::new("reg").args(["delete", "HKCU\\Software\\Classes\\flux", "/f"]).status(); }
    println!("  flux:// handler removed.");
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// SIGIL_BROWSER_PRIVATE=0 is the operator's way to keep the wallet in an
    /// ORDINARY browser window (so the wallet's own "remember my unlock"
    /// storage survives across [W] presses) instead of a fresh, storage-wiped
    /// private window every time. Proves the actual shipped branch: with the
    /// override set, open_browser_private() calls the same code path as
    /// plain open_browser() (xdg-open, no incognito flag) — never even
    /// consulting the incognito-capable browser list.
    #[test]
    fn browser_private_opt_out_reaches_the_plain_opener() {
        let dir = std::env::temp_dir().join(format!(
            "sigil-browser-private-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("invoked.txt");
        // A fake `xdg-open` that records exactly what it was called with —
        // shadows the real one via PATH so no actual browser needs to exist.
        let fake_xdg_open = dir.join("xdg-open");
        std::fs::write(&fake_xdg_open, format!(
            "#!/bin/sh\necho \"$@\" > {}\n", marker.display()
        )).unwrap();
        let mut perms = std::fs::metadata(&fake_xdg_open).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(&fake_xdg_open, perms).unwrap();

        let prior_path = std::env::var("PATH").unwrap_or_default();
        let prior_display = std::env::var("DISPLAY").ok();
        let prior_wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let prior_flag = std::env::var("SIGIL_BROWSER_PRIVATE").ok();
        std::env::set_var("PATH", format!("{}:{prior_path}", dir.display()));
        std::env::set_var("DISPLAY", ":99"); // defeat is_headless() — a display IS present
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::set_var("SIGIL_BROWSER_PRIVATE", "0");

        let opened = open_browser_private("https://example.invalid/?addr=test");
        // Poll for the fake xdg-open to run (it writes `marker`) instead of a fixed
        // sleep — robust under heavy parallel test load, where the spawned opener
        // thread may not be scheduled within a fixed 300ms window (a timing flake).
        // Once the marker exists the subprocess has already read PATH + run, so it's
        // then safe to restore the env.
        let mut recorded = None;
        for _ in 0..300 {
            if let Ok(s) = std::fs::read_to_string(&marker) {
                recorded = Some(s);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // Restore env, before any assertion can panic and skip it.
        std::env::set_var("PATH", prior_path);
        match prior_display { Some(v) => std::env::set_var("DISPLAY", v), None => std::env::remove_var("DISPLAY") }
        match prior_wayland { Some(v) => std::env::set_var("WAYLAND_DISPLAY", v), None => std::env::remove_var("WAYLAND_DISPLAY") }
        match prior_flag { Some(v) => std::env::set_var("SIGIL_BROWSER_PRIVATE", v), None => std::env::remove_var("SIGIL_BROWSER_PRIVATE") }

        assert!(opened, "a display was present, so this must report true (attempted)");
        let recorded = recorded
            .unwrap_or_else(|| panic!("fake xdg-open was never invoked within ~3s — SIGIL_BROWSER_PRIVATE=0 did not reach the plain opener"));
        assert_eq!(recorded.trim(), "https://example.invalid/?addr=test",
            "xdg-open must receive exactly the URL, no --incognito/--private-window flag");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod windows_browser_tests {
    #[test]
    fn windows_default_browser_progids_map_to_known_browsers() {
        assert_eq!(super::windows_browser_for_progid("ChromeHTML"), Some("chrome"));
        assert_eq!(super::windows_browser_for_progid("MSEdgeHTM"), Some("msedge"));
        assert_eq!(super::windows_browser_for_progid("BraveHTML"), Some("brave"));
        assert_eq!(super::windows_browser_for_progid("FirefoxURL-308046B0AF4A39CB"), Some("firefox"));
        assert_eq!(super::windows_browser_for_progid("OperaStable"), None);
        for (bin, _) in super::PRIVATE_BROWSERS_WIN {
            assert!(!super::windows_browser_relpaths(bin).is_empty(), "{bin} has no install path");
        }
    }

    // ── [W] over SSH (12-19): the way to SPEND comes first, ready to copy ──────────────────────
    const ADDR: &str = "c4dfe8f9844c82678e942cbd58ebb560f28d3643cfe4375ee3401199dbc0ff07";
    const VIEW: &str = "https://sigilgraph.org/sigil-wallet-tron-embedded.html?addr=c4dfe8f9844c82678e942cbd58ebb560f28d3643cfe4375ee3401199dbc0ff07";

    #[test]
    fn remote_w_leads_with_a_tunnel_on_9810_to_this_computer() {
        let t = super::remote_wallet_toast(true, "root", Some("203.0.113.7 51234 89.149.241.126 22"), true, ADDR, VIEW);
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].contains("To spend"), "first line must say how to spend: {t}");
        assert_eq!(lines[1], "ssh -L 9810:localhost:9800 root@89.149.241.126", "the command alone on its line: {t}");
        assert!(lines[2].contains("http://localhost:9810/w"), "{t}");
        assert!(lines.last().unwrap().contains(VIEW) && lines.last().unwrap().contains("nobody can spend"), "read-only link last: {t}");
        assert!(!lines[..3].iter().any(|l| l.contains(VIEW)), "the read-only link must not come first: {t}");
        assert!(!t.contains("203.0.113.7"), "the user's own address is never printed: {t}");
        // the local port is never 9800: a sigil-top on the user's own computer already holds it
        assert!(!t.contains("-L 9800:"), "{t}");
    }

    #[test]
    fn remote_w_names_a_non_standard_ssh_port_and_falls_back_to_the_full_link() {
        let t = super::remote_wallet_toast(true, "viktor", Some("203.0.113.7 51234 199.19.76.102 2222"), false, ADDR, VIEW);
        assert!(t.contains("\nssh -p 2222 -L 9810:localhost:9800 viktor@199.19.76.102\n"), "{t}");
        assert!(t.contains(&format!("http://localhost:9810/?addr={ADDR}")), "{t}");
        // a malformed port field is ignored rather than pasted into a command
        let t = super::remote_wallet_toast(true, "viktor", Some("a b 10.0.0.1 22;rm"), true, ADDR, VIEW);
        assert!(t.contains("\nssh -L 9810:localhost:9800 viktor@10.0.0.1\n"), "{t}");
    }

    #[test]
    fn remote_w_without_a_key_offers_no_tunnel() {
        let t = super::remote_wallet_toast(false, "root", Some("203.0.113.7 51234 89.149.241.126 22"), true, ADDR, VIEW);
        assert!(!t.contains("ssh "), "nothing here could sign, so no tunnel: {t}");
        assert!(t.contains(VIEW) && t.contains("nobody can spend") && t.contains("no key"), "{t}");
        // no SSH session at all (a local console without a display): a placeholder, never a wrong address
        let t = super::remote_wallet_toast(true, "root", None, true, ADDR, VIEW);
        assert!(t.contains("root@<this computer's address>"), "{t}");
    }

    /// The footer shows at most `TOAST_MAX_ROWS` rows: the whole message must fit on an ordinary
    /// 100-column terminal, and the command must stay on ONE row so a copy takes all of it.
    #[test]
    fn remote_w_fits_the_footer_and_never_splits_the_command() {
        let t = super::remote_wallet_toast(true, "root", Some("203.0.113.7 51234 89.149.241.126 22"), true, ADDR, VIEW);
        let rows = crate::tabs_ui::wrap_toast(&t, 100);
        assert!(rows.len() <= crate::tabs_ui::TOAST_MAX_ROWS && !rows.last().unwrap().ends_with('…'), "{rows:#?}");
        assert!(rows.iter().any(|r| r.trim() == "ssh -L 9810:localhost:9800 root@89.149.241.126"), "{rows:#?}");
        assert!(rows.iter().any(|r| r.contains("https://sigilgraph.org/")), "the read-only link is still shown: {rows:#?}");
    }
}
