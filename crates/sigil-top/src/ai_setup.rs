//! ai_setup — make the [A]I tab work OUT OF THE BOX.
//!
//! Before this module the tab could only *detect* a local ollama and, failing
//! that, print "install ollama, pull qwen3:8b" and leave the user to it. Now the
//! tab bootstraps itself: install ollama if missing, start it if stopped, pull
//! the right Qwen model if absent — streaming progress into the chat transcript.
//!
//! # Trust model ("no malware in my house")
//!
//! Nothing here runs a byte it did not verify against a *flux-signed* manifest:
//!
//! 1. `sigil-ai-latest.json` (+ detached `.sig`) is fetched from the release
//!    base and verified with the SAME pinned Ed25519 key the auto-updater refuses
//!    to boot without (`release::RELEASE_SIGN_PUBKEY_HEX`). One trust root.
//! 2. The manifest names an installer per platform with its **SHA-256** (Ollama's
//!    own published checksum, so a human can cross-check it against
//!    github.com/ollama/ollama/releases) and its exact **byte size**.
//! 3. The download is hashed *while streaming*; a size or hash mismatch deletes
//!    the file and refuses to execute it. There is no env var that skips this.
//! 4. Model pulls go through ollama's own HTTP API (`/api/pull`) — the tag comes
//!    from the signed manifest, never from a string the model produced.
//!
//! Everything blocking runs on a background thread; the TUI drains `SetupEvent`s.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Progress lines land in the chat transcript; `Done` carries the model to select.
pub(crate) enum SetupEvent {
    Line(String),
    Done { model: String },
    Fail(String),
}

/// One platform's installer, as published in the signed manifest.
#[derive(Deserialize, Clone, Debug)]
pub(crate) struct Installer {
    pub url: String,
    /// Hex SHA-256 of the installer bytes (Ollama's own published checksum).
    pub sha256: String,
    pub size_bytes: u64,
    /// Extra args for the installer (Windows: `/VERYSILENT /NORESTART`).
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct AiManifest {
    #[serde(default)]
    pub ollama_version: String,
    pub default_model: String,
    #[serde(default)]
    pub fallback_model: Option<String>,
    /// One rung below `fallback_model`: what a phone (Termux) or a < 6 GB box pulls.
    /// Optional — an older manifest without it simply has no phone tier.
    #[serde(default)]
    pub small_model: Option<String>,
    /// The model LADDER, largest first (2026-09-06, sigil-top ≥ 8.0.6): the client takes
    /// the biggest rung its hardware fits and walks DOWN on any failure, so one signed
    /// list serves a 24 GB GPU (`qwen3.8:27b`), an 8 GB card or a strong CPU box
    /// (`qwen3.5:9b`), a laptop (`qwen3.5:4b`) and a phone (`qwen3.5:2b`). The three
    /// legacy fields above stay for older clients and are appended below the ladder as
    /// the last rungs (a `qwen3` tag still pulls on an ollama too old for `qwen3.5`).
    #[serde(default)]
    pub models: Vec<String>,
    /// aiSigned-20261217: models the list APPROVES without putting them on the ladder. With `model signed on`
    /// the user may choose one of these; auto-setup never picks one by itself, because it reads the ladder only.
    /// So a model can be allowed without becoming anybody's automatic choice. Clients older than this field
    /// ignore it.
    #[serde(default)]
    pub approved: Vec<String>,
    #[serde(default)]
    pub installers: std::collections::BTreeMap<String, Installer>,
}

/// The full ladder to try, largest first, duplicates removed: `models` as published,
/// then the legacy `default_model` / `fallback_model` / `small_model`.
pub(crate) fn ladder(m: &AiManifest) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let legacy = [Some(m.default_model.as_str()), m.fallback_model.as_deref(), m.small_model.as_deref()];
    for tag in m.models.iter().map(|s| s.as_str()).chain(legacy.into_iter().flatten()) {
        let t = tag.trim();
        if !t.is_empty() && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

pub(crate) const MANIFEST_NAME: &str = "sigil-ai-latest.json";

fn emit(tx: &Sender<SetupEvent>, s: impl Into<String>) {
    let _ = tx.send(SetupEvent::Line(s.into()));
}

fn client(total_secs: u64) -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(total_secs))
        .connect_timeout(Duration::from_secs(5))
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .user_agent(concat!("sigil-top/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

/// Which installer key this build wants from the manifest.
///
/// The architecture is part of the answer: before 2026-09-05 every non-Windows,
/// non-macOS build said `linux-x64`, so an ARM64 build (a phone under Termux, a
/// Raspberry Pi) would download and hash-verify 1.4 GB of x86 ollama and then fail
/// to execute it. Termux does not use the manifest at all (see `install_termux`).
pub(crate) fn target_key() -> &'static str {
    if cfg!(windows) {
        "windows-x64"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x64"
    }
}

/// Fetch + signature-verify the AI manifest. Fail-closed: an unsigned or
/// mis-signed manifest is an `Err`, never a default.
pub(crate) fn fetch_manifest(base: &str) -> Result<AiManifest, String> {
    let (body, sig) = crate::release::fetch_signed_text_and_sig(base, MANIFEST_NAME)?;
    let manifest = parse_manifest(&body)?;
    // aiSigned-20261217: keep the checked list with its signature, so `model signed on` can ask "is this model
    // on the signed list?" later without the network. Only a list that passed both checks is kept.
    crate::ai_guard::remember_list(&body, &sig);
    Ok(manifest)
}

pub(crate) fn parse_manifest(body: &str) -> Result<AiManifest, String> {
    let m: AiManifest =
        serde_json::from_str(body).map_err(|e| format!("{MANIFEST_NAME} malformed: {e}"))?;
    if m.default_model.trim().is_empty() {
        return Err(format!("{MANIFEST_NAME}: default_model is empty"));
    }
    for (k, i) in &m.installers {
        if i.sha256.len() != 64 || !i.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("{MANIFEST_NAME}: installer {k} has a malformed sha256"));
        }
        if i.size_bytes == 0 {
            return Err(format!("{MANIFEST_NAME}: installer {k} has size 0"));
        }
        if !i.url.starts_with("https://") {
            return Err(format!("{MANIFEST_NAME}: installer {k} url is not https"));
        }
    }
    Ok(m)
}

// ── locating / starting ollama ─────────────────────────────────────────────

/// Where an installed ollama binary lives on this platform, if we can find one.
pub(crate) fn ollama_binary() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if let Ok(la) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(&la).join("Programs").join("Ollama").join("ollama.exe"));
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(PathBuf::from(&pf).join("Ollama").join("ollama.exe"));
        }
    }
    #[cfg(not(windows))]
    {
        candidates.push(ollama_home().join("bin").join("ollama"));
        // Termux installs packages under its own prefix, never /usr.
        if let Ok(prefix) = std::env::var("PREFIX") {
            if !prefix.trim().is_empty() {
                candidates.push(PathBuf::from(prefix).join("bin").join("ollama"));
            }
        }
        candidates.push(PathBuf::from("/usr/local/bin/ollama"));
        candidates.push(PathBuf::from("/usr/bin/ollama"));
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    // Last resort: is it on PATH?
    let name = if cfg!(windows) { "ollama.exe" } else { "ollama" };
    if std::process::Command::new(name).arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        return Some(PathBuf::from(name));
    }
    None
}

/// Per-user dir we extract a Linux/macOS ollama into (never system-wide, never root).
#[cfg(not(windows))]
fn ollama_home() -> PathBuf {
    let base = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".local").join("share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("sigil-top").join("ollama")
}

/// Where `ollama serve`'s own output is captured. Without this the old code sent
/// stdout+stderr to /dev/null, so "never answered on :11434" was reported with
/// the reason (port already taken, missing library, bad permissions) thrown away.
pub(crate) fn serve_log_path() -> PathBuf {
    std::env::temp_dir().join("sigil-top-ollama-serve.log")
}

/// Last few non-empty lines of the serve log — the actual reason a start failed.
fn serve_log_tail(n: usize) -> String {
    let text = match std::fs::read_to_string(serve_log_path()) {
        Ok(t) => t,
        Err(_) => return String::new(),
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .map(|l| format!("      {}", l.chars().take(200).collect::<String>()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The model directory to hand a server we spawn: `SIGIL_OLLAMA_MODELS` first, else an
/// `OLLAMA_MODELS` already in our own environment (inherited anyway, but being explicit
/// makes the spawned server's configuration visible in the log rather than implicit).
pub(crate) fn model_dir_override() -> Option<String> {
    for k in ["SIGIL_OLLAMA_MODELS", "OLLAMA_MODELS"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return Some(v);
            }
        }
    }
    // Nothing configured. Pick a roomy directory AUTOMATICALLY rather than letting ollama
    // default to ~/.ollama/models on a root partition that may be nearly full — the failure
    // that produces is a half-written multi-GB blob and a wedged machine, which is far worse
    // than a slightly surprising path. Only override when the default is genuinely tight
    // AND a roomier candidate exists, so a normal machine keeps ollama's own convention.
    const NEED: u64 = 12 * 1024 * 1024 * 1024; // headroom for a ~9 GB model + slack
    let default_dir = dirs_home().join(".ollama").join("models");
    if free_bytes(&default_dir).unwrap_or(u64::MAX) >= NEED {
        return None;
    }
    for cand in ["/home/storage/ollama-models", "/home/ollama-models"] {
        let p = std::path::Path::new(cand);
        let probe = if p.exists() { p } else { p.parent().unwrap_or(p) };
        if probe.exists() && free_bytes(probe).unwrap_or(0) >= NEED {
            let _ = std::fs::create_dir_all(p);
            return Some(cand.to_string());
        }
    }
    None
}

/// This user's home, without pulling in a crate for it.
fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/root"))
}

/// Free bytes on the filesystem holding `path` (or its nearest existing ancestor).
/// `None` when it cannot be determined — callers must treat that as "do not act".
fn free_bytes(path: &std::path::Path) -> Option<u64> {
    crate::disk_guard::free_bytes(path) // one reader for the whole program; it also answers on Windows
}

/// Make ollama reachable, starting it if it is merely installed-and-stopped. Returns
/// `true` if it is up when we return.
///
/// # Why chat() calls this instead of printing advice
///
/// "ollama is installed but not running" was reported to the user as an error telling them
/// to press F5. That is a chore, not a diagnosis: the tab knows exactly what is wrong and
/// is holding the binary that fixes it. An [A]I tab that works "out of the box" cannot ask
/// the user to run a setup step the machine can perform itself in two seconds.
///
/// Deliberately does NOT install anything. Installing is a multi-GB, hash-verified,
/// consent-shaped action that belongs to `bootstrap` behind an explicit keypress; this
/// only starts something already present. If no binary exists we return false and the
/// caller's message stands.
pub(crate) fn ensure_running() -> bool {
    if crate::flux_moe::ollama_reachable() {
        return true;
    }
    let Some(bin) = ollama_binary() else { return false };
    let (tx, _rx) = std::sync::mpsc::channel();
    let _ = start_ollama(&bin, &tx);
    crate::flux_moe::ollama_reachable()
}

/// How `ollama serve` is started on Windows: CREATE_NO_WINDOW, and nothing else.
///
/// Ollama gets a console of its own that has no window, and every helper it starts (one per
/// graphics-card check, one per model) inherits that hidden console. It still outlives us: it is
/// not on our console, so closing sigil-top's window does not reach it.
///
/// hiddenConsole-20261221: until 10.8.11 this was CREATE_NO_WINDOW | DETACHED_PROCESS. Windows
/// IGNORES CREATE_NO_WINDOW when DETACHED_PROCESS is set, so Ollama ran with no console at all,
/// and a console program started by a process without a console gets a new VISIBLE window. Viktor
/// counted about ten terminal windows on opening sigil-top. Never add DETACHED_PROCESS (0x8) or
/// CREATE_NEW_CONSOLE (0x10) back here; the test below refuses both.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const OLLAMA_SERVE_FLAGS: u32 = 0x0800_0000;

/// Spawn `ollama serve` in the background and wait (≤45 s) for it to answer.
fn start_ollama(bin: &PathBuf, tx: &Sender<SetupEvent>) -> Result<(), String> {
    emit(tx, format!("  ▶ starting ollama ({})", bin.display()));
    let log = serve_log_path();
    // Capture the server's own words; a failed start must be diagnosable.
    let (out, err) = match std::fs::File::create(&log) {
        Ok(f) => match f.try_clone() {
            Ok(f2) => (std::process::Stdio::from(f), std::process::Stdio::from(f2)),
            Err(_) => (std::process::Stdio::null(), std::process::Stdio::null()),
        },
        Err(_) => (std::process::Stdio::null(), std::process::Stdio::null()),
    };
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("serve").stdin(std::process::Stdio::null()).stdout(out).stderr(err);
    // Where the models live. ollama defaults to ~/.ollama/models, which on this class of
    // box is the SMALL root partition — the same partition `preflight_disk` refuses to
    // fill. If the operator put the models somewhere roomy, the server has to be told, or
    // it starts cleanly and reports zero models: the most confusing possible outcome,
    // because everything looks healthy and nothing works.
    // aiOwnStore-20261212: sigil-top's own Ollama gets its own folder and port.
    if let Some(s) = crate::ai_store::active() {
        cmd.env("OLLAMA_MODELS", &s.dir).env("OLLAMA_HOST", format!("127.0.0.1:{}", s.port));
    } else if let Some(dir) = model_dir_override() {
        cmd.env("OLLAMA_MODELS", dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(OLLAMA_SERVE_FLAGS);
    }
    // The child outlives us on purpose; dropping the handle does not kill it.
    let mut child = cmd.spawn().map_err(|e| {
        format!("could not start ollama: {e}\n  The binary is at {} — check it is executable, or start it yourself with `ollama serve`.", bin.display())
    })?;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(45) {
        if crate::flux_moe::ollama_reachable() {
            // portable-20261220: name the server really started (sigil-top's own sits on its own port).
            emit(tx, format!("  ✓ ollama is up on {}", crate::flux_moe::ollama_base()));
            return Ok(());
        }
        // If it already exited, stop waiting 45 s for a corpse — report now.
        if let Ok(Some(status)) = child.try_wait() {
            let tail = serve_log_tail(6);
            return Err(format!(
                "ollama exited immediately ({status}).\n{}\n  Full log: {}\n  Most often :11434 is already taken by another ollama — check with `curl {}/api/version`.",
                if tail.is_empty() { "      (no output captured)".to_string() } else { tail },
                log.display(),
                crate::flux_moe::ollama_base()
            ));
        }
        std::thread::sleep(Duration::from_millis(750));
    }
    let tail = serve_log_tail(6);
    Err(format!(
        "ollama started but never answered on {} within 45 s.\n{}\n  Full log: {}\n  Try `ollama serve` in a terminal to see what it says.",
        crate::flux_moe::ollama_base(),
        if tail.is_empty() { "      (no output captured)".to_string() } else { tail },
        log.display()
    ))
}

// ── disk headroom ──────────────────────────────────────────────────────────

/// Where ollama keeps model blobs. Honours `OLLAMA_MODELS`, else the per-user
/// default. This matters: on a box whose HOME is on a small system partition, a
/// multi-GB pull can fill the root filesystem and take services down with it.
pub(crate) fn models_dir() -> PathBuf {
    if let Some(d) = std::env::var("OLLAMA_MODELS").ok().filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(d);
    }
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(".ollama").join("models")
}

/// Nearest ancestor of `p` that exists — you cannot stat free space on a path
/// that has not been created yet.
fn nearest_existing(p: &PathBuf) -> PathBuf {
    let mut cur = p.clone();
    loop {
        if cur.exists() {
            return cur;
        }
        match cur.parent() {
            Some(parent) => cur = parent.to_path_buf(),
            None => return std::env::temp_dir(),
        }
    }
}

/// Free bytes on the filesystem holding `p`. Best-effort and dependency-free:
/// `None` means "could not measure", which never blocks the pull.
pub(crate) fn free_disk_bytes(p: &PathBuf) -> Option<u64> {
    let dir = nearest_existing(p);
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("df").arg("-kP").arg(&dir).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        // "Filesystem 1024-blocks Used Available Capacity Mounted"
        let line = text.lines().nth(1)?;
        let avail_kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
        Some(avail_kb * 1024)
    }
    #[cfg(windows)]
    {
        let script = format!("(Get-Item -LiteralPath '{}').PSDrive.Free", dir.display());
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
}

const GIB: u64 = 1024 * 1024 * 1024;

/// Refuse a pull that would plainly not fit, BEFORE spending the download. The
/// message names the directory and the override, so the user can redirect the
/// pull to a bigger disk instead of being stuck.
fn check_disk_for(model: &str, tx: &Sender<SetupEvent>) -> Result<(), String> {
    let need = match crate::flux_moe::approx_model_bytes(model) {
        Some(n) => n,
        None => return Ok(()), // unknown size ⇒ do not guess, let ollama decide
    };
    check_disk_need(model, need, tx)
}

/// portable-20261220: the "models live beside the program" line is shown once per run, not on every model tried.
static SAID_BESIDE_PROGRAM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`check_disk_for`] with the bytes given (a repair needs the upload AND the repaired copy side by side).
fn check_disk_need(what: &str, need: u64, tx: &Sender<SetupEvent>) -> Result<(), String> {
    let model = what;
    // CHECK EVERY DIRECTORY THE BYTES COULD LAND IN, not just the one WE are configured for.
    //
    // A pull goes through ollama's HTTP API, so the weights land wherever the RUNNING SERVER
    // was configured — which is not necessarily where `models_dir()` points. On a box where
    // someone already started ollama against the default `~/.ollama/models` while sigil-top
    // has OLLAMA_MODELS aimed at a roomy disk, checking only our own value measures the roomy
    // disk, reports "plenty of space", and the pull then fills the small one anyway.
    //
    // That is worse than having no check at all: a safety check measuring the wrong
    // filesystem does not merely fail to help, it MANUFACTURES CONFIDENCE. ollama exposes no
    // endpoint reporting its model path, so the honest move is to require room in every
    // candidate and refuse if the tightest one cannot hold the model.
    let mut candidates = vec![models_dir()];
    let default_dir = dirs_home().join(".ollama").join("models");
    if !candidates.iter().any(|c| *c == default_dir) {
        candidates.push(default_dir);
    }
    // aiOwnStore-20261212: sigil-top's own Ollama writes exactly here, so this is the one place to measure.
    if let Some(s) = crate::ai_store::active() {
        // portable-20261220: say once, in plain words, that the models now live beside the program.
        if sigil_top_sync::portable::portable_root().is_some() && !SAID_BESIDE_PROGRAM.swap(true, std::sync::atomic::Ordering::Relaxed) {
            emit(tx, crate::ai_store::beside_program_text(&s.dir));
        }
        candidates = vec![s.dir];
    }
    // The tightest measurable candidate decides. Unmeasurable ones are skipped, never
    // treated as zero — an unknown must not block a legitimate pull.
    let (dir, free) = {
        let mut worst: Option<(PathBuf, u64)> = None;
        for c in candidates {
            if let Some(f) = free_disk_bytes(&c) {
                if worst.as_ref().map_or(true, |(_, wf)| f < *wf) {
                    worst = Some((c, f));
                }
            }
        }
        match worst {
            Some(w) => w,
            None => return Ok(()), // nothing measurable ⇒ never block
        }
    };
    emit(
        tx,
        format!(
            "  · model store {} — {:.1} GB free, {model} needs about {:.1} GB",
            dir.display(),
            free as f64 / GIB as f64,
            need as f64 / GIB as f64
        ),
    );
    // Keep a 2 GB cushion: a filesystem driven to 0 takes other services with it.
    if free < need + 2 * GIB {
        // aiOwnStore-20261212: no room where Ollama keeps models: use sigil-top's own Ollama on a drive with room,
        // instead of asking the user to set OLLAMA_MODELS and restart Ollama.
        if let Some(line) = crate::ai_store::move_for(need, &dir, free) {
            emit(tx, line);
            if !crate::flux_moe::ollama_reachable() {
                if let Some(bin) = ollama_binary() { start_ollama(&bin, tx)?; }
            }
            return Ok(());
        }
        return Err(format!(
            "not enough disk for {model}: {:.1} GB free at {}, need ~{:.1} GB plus headroom.\n  Either free space there, or point ollama at a bigger disk: set OLLAMA_MODELS=/path/with/room, restart ollama, press F5.\n  Or choose a smaller model: SIGIL_AI_MODEL=qwen3:0.6b then press F5.",
            free as f64 / GIB as f64,
            dir.display(),
            need as f64 / GIB as f64
        ));
    }
    Ok(())
}

// ── verified download + install ────────────────────────────────────────────

fn file_sha256(p: &PathBuf) -> Result<String, String> {
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Stream the installer to `dest`, hashing as it goes. Refuses (and deletes)
/// on ANY size or SHA-256 mismatch against the signed manifest.
fn download_verified(inst: &Installer, dest: &PathBuf, tx: &Sender<SetupEvent>) -> Result<(), String> {
    if let Ok(meta) = std::fs::metadata(dest) {
        if meta.len() == inst.size_bytes {
            emit(tx, "  · installer already on disk — re-verifying its SHA-256…");
            if file_sha256(dest)?.eq_ignore_ascii_case(&inst.sha256) {
                emit(tx, "  ✓ installer verified (cached)");
                return Ok(());
            }
            let _ = std::fs::remove_file(dest);
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    emit(tx, format!("  ⬇ downloading {} ({} MB) — verifying SHA-256 as it streams", inst.url, inst.size_bytes >> 20));
    let mut resp = client(3 * 3600)
        .get(&inst.url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("download failed: {e}"))?;
    let tmp = dest.with_extension("part");
    let mut f = std::fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut got: u64 = 0;
    let mut last_bucket: u64 = 0;
    // Every failure exit from this loop must delete `tmp`. Two branches used to
    // return through `?` without deleting (the read error and the write error),
    // unlike their siblings below — measured 2026-09-02 by severing the network
    // at 40.8 %: a 579,775,224-byte `.part` survived the failure. Not a safety
    // hole (only `dest` is ever executed, and `dest` is reached solely by the
    // rename after verification), but up to 1.4 GB was stranded in TMPDIR, AND
    // `bootstrap_inner`'s headroom check counts that leftover as used — so the
    // FIRST interrupted attempt could block its own retry on a tight disk.
    macro_rules! bail_rm {
        ($tmp:expr, $msg:expr) => {{
            let _ = std::fs::remove_file($tmp);
            return Err($msg);
        }};
    }
    loop {
        let n = match resp.read(&mut buf) {
            Ok(n) => n,
            Err(e) => { drop(f); bail_rm!(&tmp, format!("read: {e}")); }
        };
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > inst.size_bytes {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err("installer is LARGER than the signed manifest says — refusing".into());
        }
        if let Err(e) = f.write_all(&buf[..n]) {
            drop(f);
            bail_rm!(&tmp, format!("write: {e}"));
        }
        hasher.update(&buf[..n]);
        let bucket = got * 20 / inst.size_bytes.max(1); // every 5 %
        if bucket > last_bucket {
            last_bucket = bucket;
            emit(tx, format!("  ⬇ {} / {} MB  ({}%)", got >> 20, inst.size_bytes >> 20, bucket * 5));
        }
    }
    f.flush().map_err(|e| e.to_string())?;
    drop(f);
    if got != inst.size_bytes {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("size mismatch: got {got} bytes, manifest says {} — refusing", inst.size_bytes));
    }
    let hex_got = hex::encode(hasher.finalize());
    if !hex_got.eq_ignore_ascii_case(&inst.sha256) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "SHA-256 MISMATCH — refusing to run the installer\n  manifest {}\n  download {}\n  (download tampered, or the signed manifest is stale — nothing was executed)",
            inst.sha256, hex_got
        ));
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("rename: {e}"))?;
    emit(tx, "  ✓ SHA-256 and size match the flux-signed manifest");
    Ok(())
}

fn installer_dest(inst: &Installer) -> PathBuf {
    let name = inst.url.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("ollama-installer");
    std::env::temp_dir().join("sigil-top-ollama").join(name)
}

#[cfg(windows)]
fn run_installer(path: &PathBuf, args: &[String], tx: &Sender<SetupEvent>) -> Result<(), String> {
    emit(tx, "  ▶ running the verified Ollama installer silently — this takes a minute…");
    let status = std::process::Command::new(path)
        .args(args)
        .status()
        .map_err(|e| format!("could not launch installer: {e}"))?;
    if !status.success() {
        return Err(format!("installer exited with {status}"));
    }
    emit(tx, "  ✓ ollama installed");
    Ok(())
}

#[cfg(not(windows))]
fn run_installer(path: &PathBuf, _args: &[String], tx: &Sender<SetupEvent>) -> Result<(), String> {
    // Ollama ships Linux/macOS as a .tar.zst / .tgz. Extract into a PER-USER dir —
    // never `curl | sh`, never system-wide, never as root.
    let dir = ollama_home();
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    emit(tx, format!("  ▶ extracting into {}", dir.display()));
    let name = path.to_string_lossy();

    // ── zstd is decoded IN-PROCESS, not by shelling out to `tar --zstd` ────────
    //
    // Ollama ships Linux as `.tar.zst`, and `tar --zstd` execs a separate `zstd`
    // binary that bare ubuntu:24.04, debian:12 and most minimal/cloud/container
    // images DO NOT SHIP. Measured on a pristine ubuntu:24.04 (2026-09-02): the
    // user paid the full **1.42 GB** verified download and only then hit
    // `tar (child): zstd: Cannot exec` — a dead end at the most expensive
    // possible moment, in exactly the "works out of the box" scenario this path
    // exists to serve.
    //
    // `ruzstd` is a PURE-RUST decoder already in this crate's dependencies (it
    // decodes the sync wire), so the fix costs no new dependency and no C
    // toolchain — and it keeps the Windows cross-build mingw-clean. `tar` itself
    // is genuinely everywhere; `zstd` is not, so only the compression layer moves
    // in-process.
    let tar_path: PathBuf = if name.ends_with(".zst") {
        emit(tx, "  ▶ decompressing (in-process, no external zstd needed)…");
        let src = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut dec = ruzstd::StreamingDecoder::new(std::io::BufReader::new(src))
            .map_err(|e| format!("not a valid zstd stream: {e}"))?;
        let out = path.with_extension("tar");
        let mut w = std::io::BufWriter::new(
            std::fs::File::create(&out).map_err(|e| format!("create {}: {e}", out.display()))?,
        );
        std::io::copy(&mut dec, &mut w).map_err(|e| format!("zstd decode failed: {e}"))?;
        use std::io::Write;
        w.flush().map_err(|e| format!("flush {}: {e}", out.display()))?;
        out
    } else {
        path.clone()
    };

    // Capture tar's stderr rather than inheriting it: an inherited error prints
    // OVER the alt-screen and corrupts the TUI (observed with the zstd failure).
    let out = std::process::Command::new("tar")
        .arg("-xf").arg(&tar_path).arg("-C").arg(&dir)
        .output()
        .map_err(|e| format!("tar not runnable: {e}"))?;
    if tar_path != *path {
        let _ = std::fs::remove_file(&tar_path); // the decompressed copy is scratch
    }
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("tar exited with {}: {}", out.status, err.trim()));
    }
    emit(tx, "  ✓ ollama extracted");
    Ok(())
}

/// Termux (Android) cannot run Ollama's Linux tarball — that is glibc, Android is bionic
/// — but Termux's own repository packages ollama for aarch64. So on a phone the trusted
/// installer is the distribution's package manager, exactly as `apt` would be on Debian:
/// signed by Termux, resolved by `pkg`. Output is captured (an inherited stderr paints
/// over the alt-screen) and the tail is shown on failure so the user sees the real reason.
#[cfg(not(windows))]
fn install_termux(tx: &Sender<SetupEvent>) -> Result<(), String> {
    let prefix = std::env::var("PREFIX").unwrap_or_else(|_| "/data/data/com.termux/files/usr".to_string());
    let pkg = PathBuf::from(&prefix).join("bin").join("pkg");
    let pkg: PathBuf = if pkg.is_file() { pkg } else { PathBuf::from("pkg") };
    emit(tx, "  ▶ this is a phone under Termux — installing ollama from Termux's own package repo (`pkg install -y ollama`, a ~50 MB download)…");
    let out = std::process::Command::new(&pkg)
        .args(["install", "-y", "ollama"])
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("could not run `pkg` ({}): {e}\n  Run `pkg install ollama` in Termux yourself, then type `setup` here.", pkg.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let so = String::from_utf8_lossy(&out.stdout);
        let tail: Vec<&str> = err.lines().chain(so.lines()).filter(|l| !l.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(6)..].join("\n      ");
        return Err(format!(
            "`pkg install ollama` failed ({}).\n      {tail}\n  Fix: `pkg update` then `pkg install ollama` in Termux, and type `setup` here.",
            out.status
        ));
    }
    emit(tx, "  ✓ ollama installed by pkg");
    Ok(())
}

// ── model pull ─────────────────────────────────────────────────────────────

pub(crate) fn have_model(models: &[String], want: &str) -> bool {
    // ollama reports "qwen3:8b" for a pull of "qwen3:8b"; a bare "qwen3" pull shows as "qwen3:latest".
    let want_l = want.to_ascii_lowercase();
    models.iter().any(|m| {
        let m = m.to_ascii_lowercase();
        m == want_l || (!want_l.contains(':') && m == format!("{want_l}:latest"))
    })
}

/// Pull `model` through ollama's own API, streaming progress to the transcript.
pub(crate) fn pull_model(model: &str, tx: &Sender<SetupEvent>) -> Result<(), String> {
    // The mythos model is not pulled as published: it is built here from the upload (see MYTHOS).
    if model.eq_ignore_ascii_case(MYTHOS.target) {
        if !crate::flux_moe::ollama_is_local() {
            return Err(format!(
                "{} is built by repairing a download on the machine that runs ollama, and your ollama is not on this machine ({}). Run sigil-top there, or choose another model.",
                MYTHOS.target, crate::flux_moe::ollama_base()));
        }
        // The upload and the repaired copy sit side by side until the upload is removed: make room for both.
        let pull = |m: &str, tx: &Sender<SetupEvent>| {
            let need = crate::flux_moe::approx_model_bytes(MYTHOS.source).unwrap_or(0) + crate::flux_moe::approx_model_bytes(MYTHOS.target).unwrap_or(0);
            check_disk_need(&format!("{} (download + repair)", MYTHOS.target), need, tx)?;
            pull_model(m, tx)
        };
        return install_repaired_at(&crate::flux_moe::ollama_base(), &MYTHOS, tx, &pull);
    }
    // aiRegistry-20261205: ask Ollama's registry (where `ollama pull` downloads from) for the REAL size and the oldest
    // ollama that runs the model, before downloading. Without an answer the name rule guesses, as before.
    let reg = crate::flux_moe::registry_facts(model);
    match &reg {
        Some(f) => emit(tx, format!("  · Ollama's registry: {model} is a {:.1} GB download{}", f.bytes as f64 / 1e9,
            f.requires.as_ref().map(|r| format!(" and needs ollama {r} or newer")).unwrap_or_default())),
        None => emit(tx, format!("  · no answer from Ollama's registry for {model}; its size is a guess from the name")),
    }
    let need = crate::flux_moe::pre_pull_need(model, reg.as_ref(), crate::flux_moe::ollama_version().as_deref())?;
    // SIGIL_AI_MODEL=<this model> is the documented way to skip the memory check (model_too_big_text says so): honour it.
    let forced = matches!(crate::flux_moe::env_model_choice(), Some(t) if t.eq_ignore_ascii_case(model));
    if let (Some(n), Some(_), false) = (need, &reg, forced) {
        let (hw, free) = (crate::flux_moe::detect_hardware(), crate::flux_moe::free_ram_bytes());
        if crate::flux_moe::model_fit(Some(n), hw, free) == crate::flux_moe::ModelFit::TooBig {
            return Err(crate::flux_moe::model_too_big_text(model, n, hw, free));
        }
    }
    // Check the disk BEFORE downloading gigabytes onto a filesystem that cannot
    // hold them — a full root partition breaks far more than this tab.
    match need { Some(n) => check_disk_need(model, n, tx)?, None => check_disk_for(model, tx)? }
    emit(tx, format!("  ⬇ pulling model {model} (this is a multi-GB download; progress below)"));
    let url = format!("{}/api/pull", crate::flux_moe::ollama_base());
    let body = serde_json::json!({ "name": model, "stream": true });
    // Budget at 1 MB/s or 4 h, whichever is longer: 4 h flat cut gpt-oss:120b off on any line under ~40 Mbit/s.
    let budget = need.map_or(4 * 3600, |b| (b / 1_000_000).max(4 * 3600));
    let resp = client(budget)
        .post(&url)
        .json(&body)
        .send()
        .map_err(|e| format!("pull request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let detail = resp.text().unwrap_or_default();
        let short: String = detail.trim().chars().take(300).collect();
        return Err(format!("ollama pull {status}: {short}"));
    }
    // NDJSON: one {"status":..,"completed":..,"total":..} per line.
    let mut reader = std::io::BufReader::new(resp);
    let mut line = String::new();
    let mut last_bucket: u64 = u64::MAX;
    let mut last_status = String::new();
    use std::io::BufRead;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| format!("pull stream: {e}"))?;
        if n == 0 {
            break;
        }
        let v: serde_json::Value = match serde_json::from_str(line.trim()) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
            return Err(format!("ollama pull error: {err}"));
        }
        let st = v.get("status").and_then(|s| s.as_str()).unwrap_or("").to_string();
        let done = v.get("completed").and_then(|c| c.as_u64());
        let total = v.get("total").and_then(|t| t.as_u64());
        match (done, total) {
            (Some(d), Some(t)) if t > 0 => {
                let bucket = d * 20 / t;
                if bucket != last_bucket {
                    last_bucket = bucket;
                    emit(tx, format!("  ⬇ {}  {} / {} MB  ({}%)", st, d >> 20, t >> 20, bucket * 5));
                }
            }
            _ => {
                if st != last_status && !st.is_empty() {
                    last_status = st.clone();
                    emit(tx, format!("  · {st}"));
                }
            }
        }
        if st == "success" {
            emit(tx, format!("  ✓ model {model} ready"));
            return Ok(());
        }
    }
    // Stream ended without "success" — confirm via the tag list before failing.
    if have_model(&crate::flux_moe::list_models(), model) {
        emit(tx, format!("  ✓ model {model} ready"));
        Ok(())
    } else {
        Err("pull stream ended before ollama reported success".into())
    }
}

// ── A published model that needs a repair before ollama can run it (the mythos model) ─────────────────
//
// Measured 2026-11-26 (Epsilon, ollama 0.20.2): the upload `chatgpt1/qwythos-9b-claude-mythos-5-1m-abliterated`
// fails to load ("qwen3next: layer 32 missing attn_qkv/attn_gate") because it carries a multi-token-prediction
// layer ollama reads as an ordinary one, and its template is a bare `{{ .Prompt }}`, so ollama reports it as
// `completion` only: no chat roles, no tools. Built here instead: the upload minus that layer (gguf_repair),
// registered through ollama's own API with the Qwen 3.5 renderer/parser, which is what gives it `tools` and
// `thinking`. No temporary file: the repaired bytes stream straight into ollama's blob store.

/// How to turn a published upload into a model this ollama can run, with the chat format that gives it tools.
pub(crate) struct Recipe {
    pub(crate) source: &'static str,
    pub(crate) target: &'static str,
    /// The file name ollama records for the repaired weights (cosmetic; the digest is what counts).
    pub(crate) file_name: &'static str,
    pub(crate) renderer: &'static str,
    pub(crate) parser: &'static str,
    /// The sha256 the upload's file MUST have (security audit 11-26). The upload is pulled by a mutable tag that an
    /// unknown uploader can repoint at any time; a different file is refused before a byte of it is read, and a
    /// copy this run downloaded is deleted again. `None` only in tests.
    pub(crate) source_sha256: Option<&'static str>,
    /// The sha256 the repaired file MUST have: everything ollama will load is the exact file that was tested.
    pub(crate) target_sha256: Option<&'static str>,
}

/// The mythos model ([`crate::flux_moe::MYTHOS_TAG`]); same tag, file and format as the Flux cockpit's copy.
pub(crate) const MYTHOS: Recipe = Recipe {
    source: crate::flux_moe::MYTHOS_SOURCE,
    target: crate::flux_moe::MYTHOS_TAG,
    file_name: "qwythos-9b-nomtp.gguf",
    renderer: "qwen3.5",
    parser: "qwen3.5",
    // measured 2026-11-26 on Epsilon: the upload as pulled, and its repair (= the Flux cockpit's qwythos-9b:flux)
    source_sha256: Some("81607afaa304ed698ddd149b58db1242567d02797d103e4d74b56d7a5bdf5396"),
    target_sha256: Some("fa0ca6cdb85132d0c14db6ee090533cd24f04f25ef6efc1459ff10022bb212d8"),
};

/// Pure: the `/api/create` body. Sampling = the upload's own recommendation for Qwen 3.5.
pub(crate) fn create_body(r: &Recipe, digest: &str) -> serde_json::Value {
    let mut files = serde_json::Map::new();
    files.insert(r.file_name.to_string(), serde_json::Value::String(format!("sha256:{digest}")));
    serde_json::json!({
        "model": r.target, "files": files, "renderer": r.renderer, "parser": r.parser,
        "parameters": {"presence_penalty": 1.5, "temperature": 1, "top_k": 20, "top_p": 0.95},
        "stream": false,
    })
}

/// Pure: an ollama blob file name (`sha256-<64 hex>`) → its digest.
pub(crate) fn digest_of_blob_path(p: &std::path::Path) -> Option<String> {
    let hex = p.file_name()?.to_str()?.strip_prefix("sha256-")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

/// Where ollama keeps a model's weights (the `FROM` line of `/api/show`). The repair reads that file, so it
/// has to run on the machine that runs ollama.
fn model_file_at(http: &reqwest::blocking::Client, base: &str, model: &str) -> Result<PathBuf, String> {
    let v: serde_json::Value = http.post(format!("{base}/api/show")).json(&serde_json::json!({"model": model})).send()
        .and_then(|r| r.error_for_status()).map_err(|e| format!("ollama show {model}: {e}"))?
        .json().map_err(|e| format!("ollama show {model}: {e}"))?;
    let mf = v.get("modelfile").and_then(|m| m.as_str()).unwrap_or("");
    let from = mf.lines().find_map(|l| l.strip_prefix("FROM ")).map(str::trim)
        .ok_or_else(|| format!("ollama did not say where {model} is stored"))?;
    let path = PathBuf::from(from);
    if !path.is_file() {
        return Err(format!("ollama keeps {model} at {from}, which this program cannot read. The repair has to run on the machine that runs ollama ({base})."));
    }
    Ok(path)
}

fn blob_exists(http: &reqwest::blocking::Client, base: &str, digest: &str) -> bool {
    http.head(format!("{base}/api/blobs/sha256:{digest}")).send().map(|r| r.status().is_success()).unwrap_or(false)
}

/// Counts what reqwest reads, for "⬆ 25 %… 50 %…" lines.
struct Progress<R> { inner: R, done: u64, total: u64, shown: u64, tx: Sender<SetupEvent> }

impl<R: Read> Read for Progress<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        let pct = self.done * 100 / self.total.max(1);
        if pct / 25 > self.shown / 25 {
            self.shown = pct;
            let _ = self.tx.send(SetupEvent::Line(format!("  ⬆ {pct}% handed to ollama")));
        }
        Ok(n)
    }
}

/// Stream the repaired file into ollama's blob store. Ollama checks the bytes against the digest in the URL.
fn upload_blob(http: &reqwest::blocking::Client, base: &str, digest: &str, plan: &crate::gguf_repair::Plan,
               tx: &Sender<SetupEvent>) -> Result<(), String> {
    let reader = Progress { inner: plan.reader()?, done: 0, total: plan.out_len, shown: 0, tx: tx.clone() };
    let r = http.post(format!("{base}/api/blobs/sha256:{digest}"))
        .body(reqwest::blocking::Body::sized(reader, plan.out_len)).send()
        .map_err(|e| format!("handing the repaired file to ollama failed: {e}"))?;
    if !r.status().is_success() {
        let st = r.status();
        let t: String = r.text().unwrap_or_default().chars().take(200).collect();
        return Err(format!("ollama refused the repaired file ({st}): {t}"));
    }
    Ok(())
}

fn create_from_blob(http: &reqwest::blocking::Client, base: &str, r: &Recipe, digest: &str) -> Result<(), String> {
    let resp = http.post(format!("{base}/api/create")).json(&create_body(r, digest)).send()
        .map_err(|e| format!("ollama could not register {}: {e}", r.target))?;
    let st = resp.status();
    let t = resp.text().unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or(serde_json::Value::Null);
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        return Err(format!("ollama could not register {}: {e}", r.target));
    }
    if !st.is_success() || v.get("status").and_then(|s| s.as_str()) != Some("success") {
        return Err(format!("ollama could not register {} ({st}): {}", r.target, t.chars().take(200).collect::<String>()));
    }
    Ok(())
}

fn delete_model(http: &reqwest::blocking::Client, base: &str, model: &str) -> Result<(), String> {
    let r = http.delete(format!("{base}/api/delete")).json(&serde_json::json!({"model": model})).send().map_err(|e| e.to_string())?;
    if r.status().is_success() { Ok(()) } else { Err(format!("ollama answered {}", r.status())) }
}

/// Build `r.target` from the upload `r.source`: pull it (unless it is here), repair it if it carries an MTP
/// layer, register it with the chat format, prove ollama now reports `tools`, and remove the upload if this
/// run downloaded it. `pull` is [`pull_model`] (injected so the tests can use a stand-in ollama).
pub(crate) fn install_repaired_at(base: &str, r: &Recipe, tx: &Sender<SetupEvent>,
                                  pull: &dyn Fn(&str, &Sender<SetupEvent>) -> Result<(), String>) -> Result<(), String> {
    let http = client(3 * 3600);
    // Audit 11-26: list_models_at answers an empty list on ANY error, which read as "not here" and later deleted the
    // user's own copy. Ask strictly; no answer = no install.
    let tags: Vec<String> = http.get(format!("{base}/api/tags")).send().and_then(|r| r.error_for_status())
        .and_then(|r| r.json::<serde_json::Value>())
        .map_err(|e| format!("could not ask ollama which models it has ({e}); nothing was changed"))?
        .get("models").and_then(|m| m.as_array()).map(|a| a.iter()
            .filter_map(|m| m.get("name").or_else(|| m.get("model")).and_then(|n| n.as_str()).map(str::to_string)).collect())
        .ok_or("ollama's model list had an unexpected shape; nothing was changed")?;
    let pulled_here = !have_model(&tags, r.source);
    emit(tx, format!("  · {} is built here from the community upload {}: download → repair → register", r.target, r.source));
    if pulled_here {
        pull(r.source, tx)?;
    } else {
        emit(tx, format!("  ✓ the upload {} is already here", r.source));
    }
    let path = model_file_at(&http, base, r.source)?;
    if let Some(want) = r.source_sha256 {
        // ollama names a blob by the sha256 it verified while downloading it
        let got = digest_of_blob_path(&path).unwrap_or_default();
        if got != want {
            if pulled_here { let _ = delete_model(&http, base, r.source); }
            return Err(format!(
                "the upload {} is not the file this sigil-top was tested with (sha256 {}… instead of {}…). Its uploader can \
                 change it at any time, so it was not installed{}. An updated sigil-top will know the new file once it has been checked.",
                r.source, &got.get(..12).unwrap_or("?"), &want[..12], if pulled_here { " and the download was removed" } else { "" }));
        }
        emit(tx, format!("  ✓ the upload is the tested file (sha256 {}…)", &want[..12]));
    }
    let plan = crate::gguf_repair::Plan::inspect(&path)?;
    let (digest, repaired) = if plan.needs_repair() {
        emit(tx, format!(
            "  🔧 the upload declares {} layers; the last is a multi-token-prediction helper that ollama would read as an ordinary layer and refuse to load",
            plan.blocks));
        let plan = plan.drop_mtp()?;
        emit(tx, format!("  · copying it without blk.{} ({} tensors); every other byte unchanged → {:.2} GB",
                         plan.blocks - 1, plan.dropped.len(), plan.out_len as f64 / 1e9));
        if let Some(free) = path.parent().and_then(|d| free_disk_bytes(&d.to_path_buf())) {
            if free < plan.out_len + 2 * GIB {
                return Err(format!("not enough disk to repair {}: {:.1} GB free next to ollama's models ({}), need ~{:.1} GB plus headroom",
                                   r.target, free as f64 / GIB as f64, path.parent().map(|d| d.display().to_string()).unwrap_or_default(),
                                   plan.out_len as f64 / GIB as f64));
            }
        }
        let mut shown = 0u64;
        let digest = plan.sha256_hex(|done, total| {
            let pct = done * 100 / total.max(1);
            if pct / 25 > shown / 25 { shown = pct; emit(tx, format!("  · fingerprinting the repaired copy {pct}%")); }
        })?;
        if let Some(want) = r.target_sha256 {
            if digest != want {
                return Err(format!("the repaired copy is not the tested file (sha256 {}… instead of {}…); not installed", &digest[..12], &want[..12]));
            }
        }
        (digest, Some(plan))
    } else {
        emit(tx, "  · the upload needs no layer repair; registering it with the chat format");
        let d = digest_of_blob_path(&path).ok_or_else(|| format!("{} is not named like an ollama blob", path.display()))?;
        (d, None)
    };
    if let Some(plan) = &repaired {
        if blob_exists(&http, base, &digest) {
            emit(tx, "  ✓ ollama already holds this exact repaired file");
        } else {
            emit(tx, format!("  ⬆ handing the repaired copy to ollama ({:.1} GB, sha256 {}…)", plan.out_len as f64 / 1e9, &digest[..12]));
            upload_blob(&http, base, &digest, plan, tx)?;
        }
    }
    create_from_blob(&http, base, r, &digest)?;
    crate::flux_moe::forget_caps(r.target);
    let caps = crate::flux_moe::fetch_caps_at(&http, base, r.target);
    // delete only when ollama SAYS it has no tools; a failed question is not an answer (audit 11-26)
    if matches!(caps, crate::flux_moe::Caps::Known(_)) && !caps.has("tools") {
        let _ = delete_model(&http, base, r.target);
        return Err(format!(
            "ollama registered {} without the Qwen 3.5 chat format (it reports {caps:?}), so the model could not use tools. This ollama is probably too old for that format: update ollama and type `model mythos` again.",
            r.target));
    }
    if pulled_here {
        match delete_model(&http, base, r.source) {
            Ok(()) => emit(tx, format!("  · removed the unrepaired upload {} (it cannot run here)", r.source)),
            Err(e) => emit(tx, format!("  ⚠ could not remove the unrepaired upload {}: {e}", r.source)),
        }
    }
    emit(tx, format!("  ✓ model {} ready · tools ✓{}", r.target, if caps.has("thinking") { " · thinking ✓" } else { "" }));
    Ok(())
}

fn looks_like_memory_error(e: &str) -> bool {
    let l = e.to_ascii_lowercase();
    l.contains("memory") || l.contains("space") || l.contains("vram") || l.contains("ram")
}

// ── the bootstrap ──────────────────────────────────────────────────────────

/// The whole out-of-the-box flow. Runs on a background thread; every step
/// reports into `tx`. Ends with exactly one `Done` or `Fail`.
pub(crate) fn bootstrap(base: String, tx: Sender<SetupEvent>) {
    bootstrap_with(base, tx, false)
}

/// The start-up variant (2026-09-06): same steps, but a model that is already pulled is
/// taken as ready WITHOUT the load-and-answer smoke test — that test costs a multi-GB
/// model load, which is fine once when the tab is opened and wrong on every launch.
pub(crate) fn bootstrap_at_boot(base: String, tx: Sender<SetupEvent>) {
    bootstrap_with(base, tx, true)
}

fn bootstrap_with(base: String, tx: Sender<SetupEvent>, boot: bool) {
    // A panic here would drop the Sender without ever sending Done or Fail. The
    // TUI only clears `ai_setup_running` when it sees one of those, so the tab
    // would sit at "running" forever and F5 would silently do nothing — the
    // worst kind of dead end, because it looks like the key is broken. Catch it
    // and turn it into a Fail the user can act on.
    let guard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bootstrap_inner(&base, &tx, boot)));
    let r = match guard {
        Ok(r) => r,
        Err(p) => {
            let what = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            Err(format!("auto-setup crashed internally: {what}\n  This is a bug — please report it. You can still set up by hand: `ollama serve` then `ollama pull qwen3:4b`."))
        }
    };
    let _ = match r {
        Ok(model) => tx.send(SetupEvent::Done { model }),
        Err(e) => tx.send(SetupEvent::Fail(e)),
    };
}

/// Prove the chosen model actually LOADS and answers on this machine, before the
/// tab claims to be ready. Without this, "✓ flux-moe ready" was based only on the
/// download succeeding — and the first thing the user typed could still come back
/// as a 500 out-of-memory. This is also what makes the smaller-model fallback
/// reachable at all: a *pull* never fails for memory reasons, only a *load* does.
fn smoke_test(model: &str, tx: &Sender<SetupEvent>) -> Result<(), String> {
    emit(tx, format!("  · loading {model} to prove it runs here (first load reads several GB — can take a few minutes)"));
    let t0 = Instant::now();
    // A cold multi-GB load is the one step with no natural progress to report, and
    // a silent minute reads as a hang. Tick every 15 s so the tab visibly lives.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let beat = {
        let (done, tx, model) = (done.clone(), tx.clone(), model.to_string());
        std::thread::spawn(move || {
            let start = Instant::now();
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                if done.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let secs = start.elapsed().as_secs();
                if secs > 0 && secs % 15 == 0 {
                    let _ = tx.send(SetupEvent::Line(format!("    … still loading {model} ({secs}s)")));
                    std::thread::sleep(Duration::from_secs(1)); // don't re-fire inside the same second
                }
            }
        })
    };
    let result = crate::flux_moe::chat(model, &[], "Reply with the single word: READY", "");
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = beat.join();
    match result {
        Ok(reply) => {
            let peek: String = reply.chars().take(60).collect();
            emit(tx, format!("  ✓ {model} answered in {:.0}s — \"{}\"", t0.elapsed().as_secs_f64(), peek.replace('\n', " ")));
            // gpuLadder-20261220: if the graphics card needed a smaller window (or the processor), say so once, plainly.
            if let Some(note) = crate::flux_moe::GPU.note() {
                emit(tx, format!("  · {note}"));
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn bootstrap_inner(base: &str, tx: &Sender<SetupEvent>, boot: bool) -> Result<String, String> {
    emit(tx, if boot { "🧠 flux-moe — getting your local AI ready in the background…" } else { "🧠 flux-moe auto-setup — checking your local AI…" });

    // 0. What are we actually running on? The answer decides which model is a
    //    good idea, and it is shown so the choice is never mysterious.
    let hw = crate::flux_moe::detect_hardware();
    emit(tx, format!("  · this machine: {}", crate::flux_moe::describe_hardware(hw)));

    // 1. The signed manifest first: it tells us WHICH model is correct, and which
    //    installer is trusted. Fail-closed on signature; degrade only if ollama
    //    already has a model and the channel is merely unreachable.
    let manifest = match fetch_manifest(base) {
        Ok(m) => Some(m),
        Err(e) => {
            emit(tx, format!("  ⚠ AI manifest: {e}"));
            None
        }
    };

    // 2. ollama reachable? else installed-but-stopped? else install (verified).
    if !crate::flux_moe::ollama_reachable() {
        if let Some(bin) = ollama_binary() {
            emit(tx, "  · ollama is installed but not running");
            start_ollama(&bin, tx)?;
        } else if cfg!(not(windows)) && crate::flux_moe::is_termux() {
            #[cfg(not(windows))]
            install_termux(tx)?;
            let bin = ollama_binary().ok_or_else(|| {
                "pkg reported success but no ollama binary turned up under $PREFIX/bin.\n  Run `ollama serve` in another Termux session; if that works, type `setup` here.".to_string()
            })?;
            start_ollama(&bin, tx)?;
        } else {
            let m = manifest.as_ref().ok_or_else(|| {
                format!(
                    "ollama is not installed here, and the signed AI manifest could not be verified — so there is nothing safe to install from.\n  Check this machine's network/DNS, then press F5. Or install ollama yourself from https://ollama.com and press F5 (the manifest is only needed for the download, not for using an ollama you already trust).\n  Release channel tried: {base}"
                )
            })?;
            let key = target_key();
            let inst = m.installers.get(key).ok_or_else(|| {
                format!(
                    "the signed manifest has no ollama installer for {key}, so auto-install cannot proceed.\n  Install ollama by hand from https://ollama.com, then press F5."
                )
            })?;
            emit(tx, format!("  · ollama not found — installing v{} from the flux-signed manifest", m.ollama_version));
            let dest = installer_dest(inst);
            // The installer itself needs room too, on whatever temp dir we use.
            if let Some(free) = free_disk_bytes(&dest) {
                if free < inst.size_bytes + GIB {
                    return Err(format!(
                        "not enough disk to download the ollama installer: {:.1} GB free at {}, need {:.1} GB.\n  Free some space (or set TMPDIR to a bigger disk) and press F5.",
                        free as f64 / GIB as f64,
                        dest.parent().unwrap_or(&dest).display(),
                        inst.size_bytes as f64 / GIB as f64
                    ));
                }
            }
            download_verified(inst, &dest, tx)?;
            run_installer(&dest, &inst.args, tx)?;
            // The Windows installer launches the app (which serves :11434); give it a
            // moment, then fall back to starting the binary ourselves.
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(20) && !crate::flux_moe::ollama_reachable() {
                std::thread::sleep(Duration::from_millis(750));
            }
            if !crate::flux_moe::ollama_reachable() {
                let bin = ollama_binary().ok_or_else(|| {
                    "the installer finished but no ollama binary turned up in any known location.\n  Open a terminal and run `ollama serve`; if that works, press F5 here.".to_string()
                })?;
                start_ollama(&bin, tx)?;
            }
        }
    } else {
        emit(tx, "  ✓ ollama is running");
    }
    // portable-20261220: say once, in plain words, where the models live — whether or not the model's size is known
    // (an unknown size skips the disk check, and with it any other place this could be said).
    if let Some(s) = crate::ai_store::active() {
        if sigil_top_sync::portable::portable_root().is_some() && !SAID_BESIDE_PROGRAM.swap(true, std::sync::atomic::Ordering::Relaxed) {
            emit(tx, crate::ai_store::beside_program_text(&s.dir));
        }
    }

    // 2b. Version drift is a silent source of confusing model errors: an ollama
    //     older than the manifest's may not know a model tag the manifest names.
    //     Warn — never fail — because a working older ollama is still working.
    if let (Some(running), Some(m)) = (crate::flux_moe::ollama_version(), manifest.as_ref()) {
        emit(tx, format!("  · ollama {running} (the signed manifest was written against {})", m.ollama_version));
        if !m.ollama_version.is_empty() && version_older(&running, &m.ollama_version) {
            emit(
                tx,
                format!(
                    "  ⚠ your ollama ({running}) predates the manifest's ({}). Newer model tags may fail to pull or load. \
                     Upgrade from https://ollama.com if a model refuses to run.",
                    m.ollama_version
                ),
            );
        }
    }

    // 3. The right model FOR THIS MACHINE.
    let models = crate::flux_moe::list_models();
    let m = match &manifest {
        Some(m) => m,
        None => {
            // No signed guidance. A model the user chose and already has needs none.
            if let Some((tag, _)) = crate::flux_moe::explicit_model_choice() {
                if have_model(&models, &tag) {
                    emit(tx, format!("  ⚠ AI manifest unavailable; using your chosen model {tag}"));
                    return Ok(tag);
                }
            }
            // If the user already has a model, use it — but say so.
            return match models.first().cloned() {
                Some(m) => {
                    emit(tx, format!("  ⚠ using your existing model {m} (manifest unavailable, no pull attempted)"));
                    Ok(m)
                }
                None => Err(format!(
                    "ollama is running but has no models, and the signed manifest is unavailable so there is no trusted tag to pull.\n  Check network access to {base} and press F5 — or pull one yourself: `ollama pull qwen3:4b`, then press F5."
                )),
            };
        }
    };

    // 3b. The ladder: every rung the signed manifest offers, largest first, then the
    //     legacy triple. Take the best fit for this machine and walk DOWN on failure.
    let rungs = ladder(m);
    let (want, why) = crate::flux_moe::pick_from_ladder(&rungs, hw);
    emit(tx, format!("  · model choice: {why}"));

    if have_model(&models, &want) {
        emit(tx, format!("  ✓ model {want} already pulled"));
        if boot {
            // Proven on an earlier run; do not pay a multi-GB load on every launch to say so.
            return Ok(want);
        }
        // Still prove it loads before promising the user it works.
        return match smoke_test(&want, tx) {
            Ok(()) => Ok(want),
            Err(e) => {
                emit(tx, format!("  ⚠ {want} is present but did not run: {e}"));
                hint_load_failure(&want, &e, tx);
                walk_down(&rungs, &want, &models, tx, e)
            }
        };
    }

    match pull_model(&want, tx) {
        Ok(()) => match smoke_test(&want, tx) {
            Ok(()) => Ok(want),
            Err(e) => {
                emit(tx, format!("  ⚠ {want} downloaded but would not run: {e}"));
                hint_load_failure(&want, &e, tx);
                walk_down(&rungs, &want, &models, tx, e)
            }
        },
        Err(e) => walk_down(&rungs, &want, &models, tx, e),
    }
}

/// aiMedgemma-20261212: the plain-words reason under a model that would not open (see `flux_moe::load_failure_hint`).
fn hint_load_failure(model: &str, err: &str, tx: &Sender<SetupEvent>) {
    let family = crate::flux_moe::model_family(model);
    if let Some(h) = crate::flux_moe::load_failure_hint(model, err, family.as_deref(), crate::flux_moe::ollama_version().as_deref()) {
        emit(tx, format!("  💡 {h}"));
    }
}

/// One place for "the model we wanted did not work out": every smaller rung of the
/// ladder in turn (an ollama too old for a `qwen3.5` tag reaches the `qwen3` rungs this
/// way), then any model the user already has, and only then give up — with a message
/// that always names a next action.
fn walk_down(
    rungs: &[String],
    failed: &str,
    have: &[String],
    tx: &Sender<SetupEvent>,
    err: String,
) -> Result<String, String> {
    // Rungs BELOW the one that failed; a forced SIGIL_AI_MODEL is not on the ladder, so
    // then the whole ladder is fair game.
    let below: Vec<&String> = match rungs.iter().position(|r| r == failed) {
        Some(i) => rungs[i + 1..].iter().collect(),
        None => rungs.iter().collect(),
    };
    for fb in below {
        if fb == failed {
            continue;
        }
        emit(tx, format!("  · trying the smaller {fb}"));
        let pulled = if have_model(have, fb) { Ok(()) } else { pull_model(fb, tx) };
        match pulled {
            Ok(()) => match smoke_test(fb, tx) {
                Ok(()) => return Ok(fb.clone()),
                // portable-20261220: say WHY (out of memory, too old an Ollama …), not just that it failed.
                Err(e) => emit(tx, format!("  ⚠ {fb} did not run here either: {}", e.lines().next().unwrap_or("no reason given"))),
            },
            Err(e) => emit(tx, format!("  ⚠ {fb}: {}", e.lines().next().unwrap_or("pull failed"))),
        }
    }
    // Anything the user already has, rather than leaving the tab unusable.
    for existing in have {
        if existing != failed && !rungs.iter().any(|r| r == existing) && smoke_test(existing, tx).is_ok() {
            emit(tx, format!("  ⚠ falling back to your existing model {existing}"));
            return Ok(existing.clone());
        }
    }
    // Genuinely stuck — say what failed AND what to try.
    let hint = if looks_like_memory_error(&err) {
        "This machine ran out of memory for every model tried. `ollama pull qwen3.5:0.8b` is the smallest useful one; then set SIGIL_AI_MODEL=qwen3.5:0.8b and type `setup` in the AI tab."
    } else {
        "Nothing on the ladder ran here. Try a small model by hand: `ollama pull qwen3.5:0.8b`, then SIGIL_AI_MODEL=qwen3.5:0.8b and type `setup` in the AI tab."
    };
    Err(format!("{err}\n  {hint}"))
}

pub(crate) fn version_older(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect()
    }
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (pa.get(i).copied().unwrap_or(0), pb.get(i).copied().unwrap_or(0));
        if x != y {
            return x < y;
        }
    }
    false
}

#[cfg(test)]
mod repair_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Fake {
        tags: Vec<String>,
        source_file: String,
        caps_after_create: Vec<String>,
        blobs: Vec<String>,
        created: Option<serde_json::Value>,
        deleted: Vec<String>,
        log: Vec<String>,
    }

    /// A stand-in ollama: tags, show, blob HEAD/POST (checks the sha256 like ollama does), create, delete.
    fn fake_ollama(state: Arc<Mutex<Fake>>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut c) = conn else { continue };
                let mut rd = BufReader::new(c.try_clone().unwrap());
                let mut first = String::new();
                if rd.read_line(&mut first).is_err() { continue; }
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if rd.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" { break; }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") { len = v.trim().parse().unwrap_or(0); }
                }
                let mut body = vec![0u8; len];
                rd.read_exact(&mut body).unwrap();
                let mut it = first.split_whitespace();
                let (method, path) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                let j: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
                let mut st = state.lock().unwrap();
                st.log.push(format!("{method} {path}"));
                let (code, out) = match (method.as_str(), path.as_str()) {
                    ("GET", "/api/tags") => (200, serde_json::json!({"models": st.tags.iter().map(|t| serde_json::json!({"name": t})).collect::<Vec<_>>()}).to_string()),
                    ("POST", "/api/show") => {
                        let m = j["model"].as_str().unwrap_or("");
                        if m == MYTHOS.source { (200, serde_json::json!({"modelfile": format!("# x\nFROM {}\nTEMPLATE {{{{ .Prompt }}}}\n", st.source_file), "capabilities": ["completion"]}).to_string()) }
                        else if m == MYTHOS.target && st.created.is_some() { (200, serde_json::json!({"capabilities": st.caps_after_create}).to_string()) }
                        else { (404, r#"{"error":"model not found"}"#.to_string()) }
                    }
                    ("HEAD", p) if p.starts_with("/api/blobs/") => (if st.blobs.iter().any(|b| p.ends_with(b.as_str())) { 200 } else { 404 }, String::new()),
                    ("POST", p) if p.starts_with("/api/blobs/sha256:") => {
                        let want = p.trim_start_matches("/api/blobs/sha256:").to_string();
                        let got: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
                        if got == want { st.blobs.push(want); (201, String::new()) } else { (400, r#"{"error":"digest mismatch"}"#.to_string()) }
                    }
                    ("POST", "/api/create") => { st.created = Some(j.clone()); (200, r#"{"status":"success"}"#.to_string()) }
                    ("DELETE", "/api/delete") => { let m = j["model"].as_str().unwrap_or("").to_string(); st.tags.retain(|t| *t != m); st.deleted.push(m); (200, String::new()) }
                    _ => (404, "{}".to_string()),
                };
                drop(st);
                let head = format!("HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len());
                let _ = c.write_all(head.as_bytes());
                if method != "HEAD" { let _ = c.write_all(out.as_bytes()); }
            }
        });
        base
    }

    fn upload_file(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("sigil-mythos-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("sha256-0000000000000000000000000000000000000000000000000000000000000000");
        std::fs::write(&p, crate::gguf_repair::test_gguf("qwen35", 1)).unwrap();
        p.display().to_string()
    }

    fn expected_digest(path: &str) -> String {
        let plan = crate::gguf_repair::Plan::inspect(std::path::Path::new(path)).unwrap().drop_mtp().unwrap();
        let mut v = Vec::new();
        plan.reader().unwrap().read_to_end(&mut v).unwrap();
        Sha256::digest(&v).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The real recipe minus the sha256 pins (the stand-in's file is a tiny test GGUF).
    const UNPINNED: Recipe = Recipe { source_sha256: None, target_sha256: None, ..MYTHOS };

    #[test]
    fn a_changed_upload_is_refused_before_it_is_read_and_the_download_removed() {
        let file = upload_file("changed");
        let state = Arc::new(Mutex::new(Fake { source_file: file, caps_after_create: vec!["tools".into()], ..Default::default() }));
        let base = fake_ollama(state.clone());
        let (tx, _rx) = std::sync::mpsc::channel();
        let s2 = state.clone();
        let pull = move |m: &str, _: &Sender<SetupEvent>| { s2.lock().unwrap().tags.push(m.to_string()); Ok(()) };
        let e = install_repaired_at(&base, &MYTHOS, &tx, &pull).unwrap_err();
        assert!(e.contains("not the file this sigil-top was tested with"), "{e}");
        let st = state.lock().unwrap();
        assert!(st.created.is_none() && st.blobs.is_empty(), "nothing registered, nothing uploaded");
        assert_eq!(st.deleted, vec![MYTHOS.source.to_string()], "the download is removed");
    }

    #[test]
    fn mythos_is_pulled_repaired_registered_with_tools_and_the_upload_removed() {
        let file = upload_file("full");
        let state = Arc::new(Mutex::new(Fake { source_file: file.clone(), caps_after_create: vec!["completion".into(), "tools".into(), "thinking".into()], ..Default::default() }));
        let base = fake_ollama(state.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let pulled = Arc::new(Mutex::new(Vec::<String>::new()));
        let (p2, s2) = (pulled.clone(), state.clone());
        let pull = move |m: &str, _: &Sender<SetupEvent>| { p2.lock().unwrap().push(m.to_string()); s2.lock().unwrap().tags.push(m.to_string()); Ok(()) };
        install_repaired_at(&base, &UNPINNED, &tx, &pull).expect("install");
        let lines: Vec<String> = rx.try_iter().filter_map(|e| if let SetupEvent::Line(l) = e { Some(l) } else { None }).collect();
        let st = state.lock().unwrap();
        assert_eq!(*pulled.lock().unwrap(), vec![MYTHOS.source.to_string()], "the upload is pulled once");
        let digest = expected_digest(&file);
        assert_eq!(st.blobs, vec![digest.clone()], "the repaired bytes reached the blob store under their own digest");
        let created = st.created.as_ref().unwrap();
        assert_eq!(created["model"], MYTHOS.target);
        assert_eq!(created["files"][MYTHOS.file_name], format!("sha256:{digest}"));
        assert_eq!((created["renderer"].as_str(), created["parser"].as_str()), (Some("qwen3.5"), Some("qwen3.5")));
        assert_eq!(st.deleted, vec![MYTHOS.source.to_string()], "the unrepaired upload pulled by this run is removed");
        assert!(lines.iter().any(|l| l.contains("ready · tools ✓ · thinking ✓")), "{lines:#?}");
    }

    #[test]
    fn an_upload_already_here_is_kept_and_an_existing_blob_is_not_sent_again() {
        let file = upload_file("kept");
        let digest = expected_digest(&file);
        let state = Arc::new(Mutex::new(Fake { tags: vec![MYTHOS.source.to_string()], source_file: file, caps_after_create: vec!["completion".into(), "tools".into()], blobs: vec![digest], ..Default::default() }));
        let base = fake_ollama(state.clone());
        let (tx, _rx) = std::sync::mpsc::channel();
        let pull = |_: &str, _: &Sender<SetupEvent>| -> Result<(), String> { panic!("must not pull what is already here") };
        install_repaired_at(&base, &UNPINNED, &tx, &pull).expect("install");
        let st = state.lock().unwrap();
        assert!(st.deleted.is_empty(), "the user's own download is not removed");
        assert!(!st.log.iter().any(|l| l.starts_with("POST /api/blobs/")), "no second upload: {:?}", st.log);
        assert!(st.created.is_some());
    }

    #[test]
    fn an_ollama_that_cannot_give_it_tools_is_an_error_and_leaves_no_half_model() {
        let file = upload_file("old");
        let state = Arc::new(Mutex::new(Fake { tags: vec![MYTHOS.source.to_string()], source_file: file, caps_after_create: vec!["completion".into()], ..Default::default() }));
        let base = fake_ollama(state.clone());
        let (tx, _rx) = std::sync::mpsc::channel();
        let pull = |_: &str, _: &Sender<SetupEvent>| -> Result<(), String> { Ok(()) };
        let e = install_repaired_at(&base, &UNPINNED, &tx, &pull).unwrap_err();
        assert!(e.contains("too old") && e.contains("could not use tools"), "{e}");
        assert_eq!(state.lock().unwrap().deleted, vec![MYTHOS.target.to_string()], "the tool-less copy is removed again");
    }

    #[test]
    fn a_model_without_tools_is_named_not_hidden() {
        let n = crate::ai_tools::no_tools_notice("chatgpt1/x:latest", r#"{"error":"registry.ollama.ai/chatgpt1/x:latest does not support tools"}"#);
        assert!(n.contains("cannot use the SIGIL tools (registry.ollama.ai/chatgpt1/x:latest does not support tools)") && n.contains("`model qwen3.5:9b` can use the tools.") && !n.contains("mythos"), "{n}");
        assert!(crate::ai_tools::no_tools_notice("m", "not json").contains("(not json)"));
    }

    /// Against the REAL local ollama (opt-in: `SIGIL_REAL_OLLAMA=http://127.0.0.1:11434`, the upload must be pulled):
    /// builds the mythos model under a throwaway tag, proves ollama reports tools + thinking, removes the tag.
    #[test]
    #[ignore]
    fn real_ollama_builds_mythos_under_a_test_tag() {
        let base = std::env::var("SIGIL_REAL_OLLAMA").expect("SIGIL_REAL_OLLAMA");
        let r = Recipe { target: "qwythos-9b:sigil-e2e", ..MYTHOS };
        let (tx, rx) = std::sync::mpsc::channel();
        let pull = |_: &str, _: &Sender<SetupEvent>| -> Result<(), String> { panic!("the upload must already be pulled for this test") };
        let res = install_repaired_at(&base, &r, &tx, &pull);
        let lines: Vec<String> = rx.try_iter().filter_map(|e| if let SetupEvent::Line(l) = e { Some(l) } else { None }).collect();
        for l in &lines { eprintln!("{l}"); }
        let http = client(60);
        let caps = crate::flux_moe::fetch_caps_at(&http, &base, r.target);
        let _ = delete_model(&http, &base, r.target);
        res.expect("install");
        assert!(caps.has("tools") && caps.has("thinking"), "{caps:?}");
        assert!(crate::flux_moe::list_models_at(&base).iter().any(|m| m == MYTHOS.source), "an upload this run did not pull is kept");
    }

    /// The real ollama takes the repaired stream as a blob and agrees on its digest (opt-in, as above). Leaves one
    /// tiny unreferenced blob, which ollama prunes at its next start.
    #[test]
    #[ignore]
    fn real_ollama_accepts_the_streamed_repair_as_a_blob() {
        let base = std::env::var("SIGIL_REAL_OLLAMA").expect("SIGIL_REAL_OLLAMA");
        let file = upload_file("realblob");
        let plan = crate::gguf_repair::Plan::inspect(std::path::Path::new(&file)).unwrap().drop_mtp().unwrap();
        let digest = plan.sha256_hex(|_, _| {}).unwrap();
        let http = client(60);
        let (tx, _rx) = std::sync::mpsc::channel();
        upload_blob(&http, &base, &digest, &plan, &tx).expect("upload");
        assert!(blob_exists(&http, &base, &digest), "ollama holds sha256:{digest}");
    }

    #[test]
    fn the_ability_line_and_tool_names_follow_the_granted_scopes() {
        use crate::ai_tools::Scope;
        use crate::flux_moe::{abilities_line, tool_names_text, Caps};
        let all = [Scope::Network, Scope::Wallet, Scope::Payments, Scope::Actions];
        let mythos = Caps::Known(vec!["completion".into(), "tools".into(), "thinking".into()]);
        let l = abilities_line(&mythos, &all);
        assert!(l.contains("MCP tools ✓ it can call 11 SIGIL tools (5 network · 2 wallet · 1 payment · 3 actions you confirm)") && l.contains("thinks before it answers"), "{l}");
        let upload = Caps::Known(vec!["completion".into()]);
        assert!(abilities_line(&upload, &all).contains("no tool support"), "the unrepaired upload cannot use tools");
        // a model off this device gets only the network scope by default
        assert!(abilities_line(&mythos, &[Scope::Network]).contains("it can call 5 SIGIL tools (5 network)"));
        assert!(abilities_line(&Caps::Checking, &all).contains("checking"));
        let names = tool_names_text(&all);
        assert!(names.starts_with("balance · network status · pools") && names.contains("propose private send") && names.ends_with("stop mining"), "{names}");
        assert!(!tool_names_text(&[Scope::Network]).contains("balance"), "wallet tools are not offered off-device");
    }

    #[test]
    fn the_context_window_fits_the_prompt_in_8k_steps() {
        use crate::flux_moe::num_ctx_for;
        assert_eq!(num_ctx_for(0), 8192, "never below 8192");
        assert_eq!(num_ctx_for(12_000), 8192, "~4k tokens + 4k headroom");
        assert_eq!(num_ctx_for(13_000), 16384);
        // the AI tab today: ~11 KB of skills + system text + 11 tools ≈ 20 KB → 16k, not ollama's 4096 default
        assert_eq!(num_ctx_for(20_000), 16384);
        assert_eq!(num_ctx_for(10_000_000), 32768, "capped");
    }

    #[test]
    fn the_model_sees_the_conversation_not_sigil_tops_own_notices() {
        use crate::flux_moe::conversation_only;
        let a = |s: &str| ("assistant".to_string(), s.to_string());
        let u = |s: &str| ("user".to_string(), s.to_string());
        // the transcript of the 11-26 run, in shape
        let t = vec![
            a("🔏 skills loaded (flux-signed, blake3-verified): sigil-trading, sigil-whitepaper"),
            a("· skill not loaded here — slagteren (audience: operator)"),
            u("model"), a("Models flux-moe can use (48 cores):\n 1. gpt-oss:120b · needs ~62 GB"),
            u("model mythos"), a("Switching to qwythos-9b:flux. Loading it to prove it runs here."),
            a("  · model choice: qwythos-9b:flux"), a("  ✓ qwythos-9b:flux answered in 22s — \"READY\""),
            a("✓ flux-moe ready on qwythos-9b:flux — ask me about mining"),
            u("what is a note?"), a("A note is like a sealed envelope with an amount inside."),
            u("model qwen3:1.7b"), a("`qwen3:1.7b` is not on this machine yet. It is a ~1 GB download.\nType yes to download it. Anything else cancels."), u("no"), a("Cancelled. Nothing was downloaded."),
            u("and the fee?"), a("The fee is paid by the sender."),
        ];
        assert_eq!(conversation_only(&t), vec![u("what is a note?"), a("A note is like a sealed envelope with an amount inside."),
                                               u("and the fee?"), a("The fee is paid by the sender.")]);
    }

    #[test]
    fn the_honesty_rule_sends_live_numbers_to_the_tools() {
        let p = crate::flux_moe::system_prompt();
        assert!(p.contains("call the matching SIGIL tool when you have one"), "the pre-tools rule said 'say which screen shows it' and fought the tools");
        assert!(p.contains("Never invent balances, prices, hashrates, heights or amounts"));
    }

    #[test]
    fn terminal_text_carries_no_control_sequences() {
        use crate::flux_moe::sanitize_for_terminal as s;
        let osc52 = "pay \u{1b}]52;c;cWVua2M=\u{07}now";
        assert!(!s(osc52).chars().any(|c| c == '\u{1b}' || c == '\u{07}'), "OSC 52 clipboard write removed");
        assert!(!s("a\rb\u{1b}[1A\u{9b}31m").chars().any(|c| c.is_control()), "CR, cursor-up, C1 CSI removed");
        assert!(!s("addr \u{202E}1234").contains('\u{202E}'), "bidi override removed");
        assert_eq!(s("plain text, 26,000,065 · ✓ 🔧"), "plain text, 26,000,065 · ✓ 🔧", "ordinary text untouched");
    }

    #[test]
    fn a_payment_proposal_must_use_the_users_own_address_and_amount() {
        use crate::ai_tools::proposal_matches_user as m;
        let addr = "9f2c".repeat(16);
        let said = vec![format!("send 2,5 SIGIL to {addr} please")];
        assert!(m(&addr, 2.5, &said).is_ok());
        assert!(m(&addr.to_uppercase(), 2.5, &said).is_ok(), "case of hex does not matter");
        assert!(m(&"7c1e".repeat(16), 2.5, &said).unwrap_err().contains("address was not typed"), "an injected address is refused");
        assert!(m(&addr, 250.0, &said).unwrap_err().contains("amount was not typed"), "an inflated amount is refused");
        assert!(m(&addr, 2.5, &[]).is_err());
        assert!(crate::ai_tools::is_known_tool("sigil_network_status") && !crate::ai_tools::is_known_tool("sigil_balance\u{1b}]52;c;x\u{7}"));
    }

    #[test]
    fn a_yes_to_the_model_is_conversation_a_yes_to_sigil_top_is_not() {
        use crate::flux_moe::conversation_only;
        let a = |s: &str| ("assistant".to_string(), s.to_string());
        let u = |s: &str| ("user".to_string(), s.to_string());
        let t = vec![u("explain notes"), a("A note is a sealed envelope. Shall I explain spending one?"), u("yes"), a("Spending opens it…"),
                     u("model qwen3:1.7b"), a("`qwen3:1.7b` is not on this machine yet. Type yes to download it."), u("no"), a("Cancelled. Nothing was downloaded.")];
        assert_eq!(conversation_only(&t), vec![u("explain notes"), a("A note is a sealed envelope. Shall I explain spending one?"), u("yes"), a("Spending opens it…")]);
    }

    #[test]
    fn blob_names_and_the_create_body() {
        let d = "fa0ca6cdb85132d0c14db6ee090533cd24f04f25ef6efc1459ff10022bb212d8";
        assert_eq!(digest_of_blob_path(std::path::Path::new(&format!("/m/blobs/sha256-{d}"))).as_deref(), Some(d));
        assert_eq!(digest_of_blob_path(std::path::Path::new("/m/blobs/model.gguf")), None);
        let b = create_body(&MYTHOS, d);
        assert_eq!(b["parameters"]["top_k"], 20);
        assert_eq!(b["stream"], false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{
      "ollama_version": "0.33.2",
      "default_model": "qwen3:8b",
      "fallback_model": "qwen3:4b",
      "installers": {
        "windows-x64": { "url": "https://github.com/ollama/ollama/releases/download/v0.33.2/OllamaSetup.exe",
                         "sha256": "5a91c1cf92480e28a84cd99e437219be719df5a50d5fa0fd5fe5b5c4a122f506",
                         "size_bytes": 1565765264, "args": ["/VERYSILENT", "/NORESTART"] }
      }
    }"#;

    #[test]
    fn manifest_parses_and_gates() {
        let m = parse_manifest(GOOD).expect("good manifest");
        assert_eq!(m.default_model, "qwen3:8b");
        assert_eq!(m.fallback_model.as_deref(), Some("qwen3:4b"));
        let w = m.installers.get("windows-x64").unwrap();
        assert_eq!(w.args, vec!["/VERYSILENT", "/NORESTART"]);
        assert_eq!(w.size_bytes, 1_565_765_264);
    }

    #[test]
    fn manifest_rejects_bad_sha_and_http() {
        let bad_sha = GOOD.replace("5a91c1cf", "zz91c1cf");
        assert!(parse_manifest(&bad_sha).is_err());
        let http = GOOD.replace("https://", "http://");
        assert!(parse_manifest(&http).unwrap_err().contains("not https"));
        let empty = GOOD.replace("\"qwen3:8b\"", "\"\"");
        assert!(parse_manifest(&empty).unwrap_err().contains("default_model"));
    }

    #[test]
    fn target_key_names_the_architecture_it_was_built_for() {
        let k = target_key();
        if cfg!(windows) {
            assert_eq!(k, "windows-x64");
        } else if cfg!(target_os = "macos") {
            assert_eq!(k, "macos");
        } else if cfg!(target_arch = "aarch64") {
            assert_eq!(k, "linux-arm64", "an ARM build must never ask for the x86 tarball");
        } else {
            assert_eq!(k, "linux-x64");
        }
    }

    #[test]
    fn manifest_small_model_is_optional() {
        let m = parse_manifest(GOOD).expect("good manifest");
        assert_eq!(m.small_model, None, "old manifests carry no phone tier");
        let with = GOOD.replace("\"fallback_model\": \"qwen3:4b\",", "\"fallback_model\": \"qwen3:4b\", \"small_model\": \"qwen3:1.7b\",");
        let m2 = parse_manifest(&with).expect("manifest with small_model");
        assert_eq!(m2.small_model.as_deref(), Some("qwen3:1.7b"));
    }

    #[test]
    fn have_model_handles_latest_alias() {
        let m = vec!["qwen3:8b".to_string(), "llama3:latest".to_string()];
        assert!(have_model(&m, "qwen3:8b"));
        assert!(have_model(&m, "llama3"));
        assert!(!have_model(&m, "qwen3:4b"));
    }

    #[test]
    fn download_refuses_size_and_hash_mismatch() {
        // A tiny local "installer" served from a file:// is not fetchable by reqwest,
        // so exercise the post-download gate directly: hash of the wrong bytes ≠ manifest.
        let dir = std::env::temp_dir().join(format!("sigil-top-aitest-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("x.bin");
        std::fs::write(&p, b"hello").unwrap();
        let got = file_sha256(&p).unwrap();
        assert_eq!(got, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        let inst = Installer { url: "https://x/y".into(), sha256: "00".repeat(32), size_bytes: 5, args: vec![] };
        // size matches, hash does not → cached-path re-verify must reject and delete.
        let (tx, _rx) = std::sync::mpsc::channel();
        let r = download_verified(&inst, &p, &tx);
        assert!(r.is_err(), "must not accept a hash mismatch");
        assert!(!p.exists(), "mismatched file must be deleted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_compare_is_numeric_and_junk_proof() {
        assert!(version_older("0.20.2", "0.33.2"), "this box's real drift must be detected");
        assert!(!version_older("0.33.2", "0.33.2"));
        assert!(!version_older("1.0.0", "0.33.2"), "1.0 is NEWER than 0.33 — no string compare");
        assert!(version_older("0.9.0", "0.10.0"), "0.9 < 0.10 numerically");
        assert!(!version_older("garbage", "also-garbage"));
    }

    #[test]
    fn models_dir_honours_the_override() {
        std::env::set_var("OLLAMA_MODELS", "/somewhere/big");
        assert_eq!(models_dir(), PathBuf::from("/somewhere/big"));
        std::env::remove_var("OLLAMA_MODELS");
        // Default must land under the user's home, never a hard-coded root path.
        let d = models_dir();
        assert!(d.ends_with("models"), "{d:?}");
    }

    #[test]
    fn nearest_existing_walks_up_to_something_real() {
        let deep = std::env::temp_dir().join("no").join("such").join("dir").join("at").join("all");
        let found = nearest_existing(&deep);
        assert!(found.exists(), "must resolve to a real dir, got {found:?}");
    }

    #[test]
    fn free_disk_is_measurable_here() {
        // Best-effort by contract, but on this platform it should actually work —
        // and it must be a plausible number, not 0.
        let f = free_disk_bytes(&std::env::temp_dir());
        if let Some(bytes) = f {
            assert!(bytes > 0, "free space must be positive when measurable");
        }
    }

    #[test]
    fn serve_log_tail_is_safe_when_absent() {
        // No log yet must yield "", not a panic — this runs inside error paths.
        let _ = std::fs::remove_file(serve_log_path());
        assert_eq!(serve_log_tail(5), "");
    }

    #[test]
    fn memory_error_heuristic() {
        assert!(looks_like_memory_error("model requires more system memory (8.2 GiB) than is available"));
        assert!(!looks_like_memory_error("pull model manifest: file does not exist"));
    }
    #[test]
    fn ensure_running_restarts_a_stopped_ollama() {
        if std::env::var("SIGIL_OLLAMA_LIVE").is_err() {
            eprintln!("skipped (set SIGIL_OLLAMA_LIVE=1 to run)");
            return;
        }
        assert!(
            !crate::flux_moe::ollama_reachable(),
            "precondition: this test requires ollama to be STOPPED"
        );
        assert!(super::ensure_running(), "ensure_running failed to start a stopped ollama");
        assert!(crate::flux_moe::ollama_reachable(), "ollama still unreachable after ensure_running");
    }

    /// hiddenConsole-20261221: Ollama must get a console WITHOUT a window, never "no console at all".
    #[test]
    fn ollama_is_started_with_a_hidden_console_not_without_one() {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let f = super::OLLAMA_SERVE_FLAGS;
        assert_ne!(f & CREATE_NO_WINDOW, 0, "without this Ollama shares or opens a console window");
        assert_eq!(f & DETACHED_PROCESS, 0, "Windows ignores CREATE_NO_WINDOW beside DETACHED_PROCESS: Ollama's helpers each open a window");
        assert_eq!(f & CREATE_NEW_CONSOLE, 0, "that opens a visible window for Ollama itself");
    }
    #[test]
    fn manifest_ladder_parses_and_orders() {
        let with = GOOD.replace(
            "\"fallback_model\": \"qwen3:4b\",",
            "\"fallback_model\": \"qwen3:4b\", \"small_model\": \"qwen3:1.7b\", \"models\": [\"qwen3.8:27b\", \"qwen3.5:9b\", \" qwen3.5:4b \", \"qwen3.5:9b\", \"\"],",
        );
        let m = parse_manifest(&with).expect("ladder manifest parses");
        assert_eq!(m.models.len(), 5);
        // largest first, blanks and duplicates gone, legacy triple appended last
        assert_eq!(
            ladder(&m),
            vec!["qwen3.8:27b", "qwen3.5:9b", "qwen3.5:4b", "qwen3:8b", "qwen3:4b", "qwen3:1.7b"]
        );
        // an old manifest without `models` is just the legacy triple
        let m = parse_manifest(GOOD).expect("legacy manifest parses");
        assert!(m.models.is_empty());
        assert_eq!(ladder(&m), vec!["qwen3:8b", "qwen3:4b"]);
    }

}
