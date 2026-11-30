//! [X] — open SIGIL Glass, the native window onto the node, from the terminal.
//!
//! A key press plays a short animation over the dashboard (dust gathers into a pane of
//! glass, a light runs across it, its name appears) and starts the `sigil-glass` program
//! while it plays. The animation is a pure function of the terminal's size and of time
//! (`scene`), so it is tested without a terminal; `draw` only paints what `scene` says.
//!
//! SIGIL Glass is a separate program, found next to `sigil-top` (see `candidates`). When
//! it is not there, the key fetches it once from the release channel into `~/.sigil-top/bin`
//! — named in the SIGNED manifest, checked against its BLAKE3 there before it is written,
//! by the same code that checks a sigil-top update — and then opens it. When that cannot
//! be done the key says why and nothing is animated: no promise of a window that will not
//! come.

use super::*;
use std::path::{Path, PathBuf};

/// How long the animation plays.
pub(crate) const DURATION: Duration = Duration::from_millis(1700);
/// The program is started at this point of the animation, so the window arrives as it ends.
const SPAWN_AT: f32 = 0.55;

pub(crate) struct Launch {
    started: Instant,
    bin: PathBuf,
    endpoint: String,
    spawned: bool,
}

impl Launch {
    fn progress(&self) -> f32 {
        (self.started.elapsed().as_secs_f32() / DURATION.as_secs_f32()).clamp(0.0, 1.0)
    }
}

// ── finding and starting the program ────────────────────────────────────────

fn program_name() -> &'static str {
    if cfg!(windows) { "sigil-glass.exe" } else { "sigil-glass" }
}

/// Where SIGIL Glass may be, most specific first: the operator's own choice, beside this
/// program (how a release ships it), sigil-top's own folder, the place a person installs it
/// by itself on Windows (`programs` is the per-user programs folder,
/// `%LOCALAPPDATA%\Programs`), then anywhere on PATH.
fn candidates(chosen: Option<PathBuf>, this_exe: Option<PathBuf>, home: Option<PathBuf>, programs: Option<PathBuf>, path: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let name = program_name();
    let mut out = Vec::new();
    out.extend(chosen);
    if let Some(dir) = this_exe.as_deref().and_then(Path::parent) {
        out.push(dir.join(name));
    }
    if let Some(h) = home {
        out.push(h.join(".sigil-top").join("bin").join(name));
    }
    // 2026-11-30: a SIGIL Glass installed on its own (with its desktop and Start-menu
    // shortcuts) sits here, and [X] did not look: it said "not installed" and went to fetch
    // a second copy, on a machine that had one.
    if let Some(p) = programs {
        out.push(p.join("SIGIL Glass").join(name));
    }
    if let Some(p) = path {
        out.extend(std::env::split_paths(&p).map(|d| d.join(name)));
    }
    out
}

pub(crate) fn find_binary() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let programs = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs"));
    candidates(std::env::var_os("SIGIL_GLASS_BIN").map(PathBuf::from), std::env::current_exe().ok(), home, programs, std::env::var_os("PATH"))
        .into_iter()
        .find(|p| p.is_file())
}

/// The manifest key of the SIGIL Glass build for this machine, if one is built for it.
fn glass_target() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("glass-linux-x64")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("glass-windows-x64")
    } else {
        None
    }
}

/// sigil-top's own folder for programs it fetched (one of the places `candidates` looks).
fn own_bin_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(|h| PathBuf::from(h).join(".sigil-top").join("bin"))
}

/// This machine's SIGIL Glass, as the release manifest names it. Pure.
fn pick(rel: &Release, key: Option<&str>) -> Result<Target, String> {
    let key = key.ok_or("there is no SIGIL Glass build for this kind of machine")?;
    let t = rel
        .targets
        .get(key)
        .filter(|t| !t.url.is_empty())
        .ok_or_else(|| format!("release v{} does not carry SIGIL Glass ({key})", rel.version))?;
    Ok(Target { url: t.url.clone(), blake3_hex: t.blake3_hex.clone(), size_bytes: t.size_bytes })
}

/// Write the (already verified) program into `dir` under its name: to a file beside it
/// first, then renamed over it, so a half-written program is never the one that is found.
fn install(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dest = dir.join(program_name());
    let part = dir.join(format!("{}.part", program_name()));
    std::fs::write(&part, bytes).map_err(|e| format!("{}: {e}", part.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", part.display()))?;
    }
    std::fs::rename(&part, &dest).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}: {e}", dest.display())
    })?;
    Ok(dest)
}

/// Fetch SIGIL Glass from the release channel and install it. The manifest's signature is
/// checked by `fetch_latest`; the program's bytes are checked against the manifest's
/// BLAKE3 by `verify_download` before anything is written. Runs on its own thread.
fn fetch_and_install(dir: &Path) -> Result<PathBuf, String> {
    let rel = fetch_latest().map_err(|e| format!("the release channel did not answer: {e}"))?;
    let t = pick(&rel, glass_target())?;
    let active = ACTIVE_BASE.load(std::sync::atomic::Ordering::Relaxed);
    let mut last = String::from("no download attempted");
    for url in crate::self_update::candidate_urls(&t.url, active, CHANNEL_BASES) {
        match fetch_binary_reqwest(&url).and_then(|b| crate::self_update::verify_download(&b, &t).map(|_| b)) {
            Ok(bytes) => return install(dir, &bytes),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Start the window as a program of its own: it outlives this terminal, and nothing it
/// prints lands on the dashboard.
fn spawn(bin: &Path, endpoint: &str) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    // --from-top: the window opens on the pane this animation ends on, and grows out of it
    // (a SIGIL Glass from before that flag takes no notice of it, and simply opens).
    cmd.arg("--endpoint").arg(endpoint).arg("--from-top").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: closing this console does not close the window.
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
    // Nobody waits for it; this only keeps a finished window from lingering as a zombie.
    let _ = thread::Builder::new().name("sigil-glass-wait".into()).spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The [X] key.
pub(crate) fn press(app: &mut App) {
    if app.glass.is_some() || app.glass_fetch.is_some() {
        return;
    }
    if is_headless() {
        app.toast = "✗ SIGIL Glass is a window, and this session has no screen to open it on".into();
        app.toast_sticky = true;
        return;
    }
    match find_binary() {
        Some(bin) => app.glass = Some(Launch { started: Instant::now(), bin, endpoint: crate::top_core::money_node_url(), spawned: false }),
        None => {
            // Not on this machine yet: fetch it once, on a thread of its own; `tick` opens it when it is here.
            let Some(dir) = own_bin_dir() else {
                app.toast = "✗ SIGIL Glass is not installed, and there is no home folder to fetch it into (or set SIGIL_GLASS_BIN)".into();
                app.toast_sticky = true;
                return;
            };
            let (tx, rx) = std::sync::mpsc::channel();
            let started = thread::Builder::new().name("sigil-glass-fetch".into()).spawn(move || {
                let _ = tx.send(fetch_and_install(&dir));
            });
            if started.is_err() {
                app.toast = "✗ SIGIL Glass could not be fetched — no thread to do it on".into();
                app.toast_sticky = true;
                return;
            }
            app.glass_fetch = Some(rx);
            app.toast = "◆ fetching SIGIL Glass — once, about 25 MB, checked against the signed release…".into();
            app.toast_sticky = true;
        }
    }
}

/// Once per turn of the loop: start the program when the animation gets there, and end
/// the animation when it is over.
pub(crate) fn tick(app: &mut App) {
    // A fetch started by [X]: when it is done, open what it brought, or say why it brought nothing.
    if let Some(got) = app.glass_fetch.as_ref().map(|rx| rx.try_recv()) {
        use std::sync::mpsc::TryRecvError;
        match got {
            Ok(Ok(bin)) => {
                app.glass_fetch = None;
                app.toast_sticky = false;
                app.glass = Some(Launch { started: Instant::now(), bin, endpoint: crate::top_core::money_node_url(), spawned: false });
            }
            Ok(Err(e)) => {
                app.glass_fetch = None;
                app.toast = format!("✗ SIGIL Glass could not be fetched — {e}").into();
                app.toast_sticky = true;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                app.glass_fetch = None;
                app.toast = "✗ SIGIL Glass could not be fetched — the fetch stopped without an answer".into();
                app.toast_sticky = true;
            }
        }
    }
    let Some(g) = app.glass.as_mut() else { return };
    let t = g.progress();
    if t >= SPAWN_AT && !g.spawned {
        g.spawned = true;
        match spawn(&g.bin, &g.endpoint) {
            Ok(()) => {
                app.toast = "◆ SIGIL Glass is opening".into();
                app.toast_sticky = false;
            }
            Err(e) => {
                app.toast = format!("✗ SIGIL Glass did not start — {e}").into();
                app.toast_sticky = true;
                app.glass = None;
                return;
            }
        }
    }
    if t >= 1.0 {
        app.glass = None;
    }
}

// ── the animation ───────────────────────────────────────────────────────────

/// What a cell of the animation is, which decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    /// Dust on its way to the pane.
    Dust,
    /// The pane's edge, once drawn.
    Edge,
    /// The edge where it is being drawn right now.
    Lead,
    /// The inside of the pane (cleared, so it reads as glass).
    Pane,
    /// The light running across the pane.
    Shine,
    Title,
    Sub,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    pub x: u16,
    pub y: u16,
    pub ch: char,
    pub tone: Tone,
}

const TITLE: &str = "S I G I L   G L A S S";
const SUB: &str = "a window onto your node";
const DUST: usize = 90;

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// A number 0..1 that is always the same for the same `n` (the dust needs no randomness
/// source, and the same press always looks the same).
fn scatter(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x % 10_000) as f32 / 10_000.0
}

/// The pane: (left, top, width, height), centred, or None when the terminal is too small
/// for one.
fn pane(w: u16, h: u16) -> Option<(u16, u16, u16, u16)> {
    if w < 16 || h < 7 {
        return None;
    }
    let pw = (w - 6).min(58).max(12);
    let ph = (h - 2).min(11).max(5);
    Some(((w - pw) / 2, (h - ph) / 2, pw, ph))
}

/// The pane's edge, cell by cell, in the order it is drawn: from the middle of the top
/// both ways round, meeting at the middle of the bottom.
fn edge(l: u16, t: u16, pw: u16, ph: u16) -> Vec<(u16, u16, char)> {
    let (r, b) = (l + pw - 1, t + ph - 1);
    let mut ring: Vec<(u16, u16, char)> = Vec::new();
    for x in l..=r {
        ring.push((x, t, if x == l { '╭' } else if x == r { '╮' } else { '─' }));
    }
    for y in t + 1..b {
        ring.push((r, y, '│'));
    }
    for x in (l..=r).rev() {
        ring.push((x, b, if x == l { '╰' } else if x == r { '╯' } else { '─' }));
    }
    for y in (t + 1..b).rev() {
        ring.push((l, y, '│'));
    }
    // Start at the middle of the top, and take the cells alternately clockwise and
    // counter-clockwise from there.
    let start = (pw / 2) as usize;
    let n = ring.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let step = (i + 1) / 2;
        let at = if i % 2 == 0 { (start + step) % n } else { (start + n - step) % n };
        out.push(ring[at]);
    }
    out.dedup();
    out
}

/// Everything the animation shows at `t` (0 = the key was just pressed, 1 = over) on a
/// terminal of `w` × `h` cells. Later marks are drawn over earlier ones.
pub(crate) fn scene(w: u16, h: u16, t: f32) -> Vec<Mark> {
    let t = t.clamp(0.0, 1.0);
    let Some((l, top, pw, ph)) = pane(w, h) else { return Vec::new() };
    let ring = edge(l, top, pw, ph);
    let mut out = Vec::new();

    // The pane's inside, cleared from the moment the edge starts to draw.
    let drawn = (((t - 0.38) / 0.34).clamp(0.0, 1.0) * ring.len() as f32).round() as usize;
    if drawn > 0 {
        for y in top + 1..top + ph - 1 {
            for x in l + 1..l + pw - 1 {
                out.push(Mark { x, y, ch: ' ', tone: Tone::Pane });
            }
        }
    }

    // A light running across the pane, top-left to bottom-right — a bright leading band and a
    // fainter second glint a few cells behind it, so the glass catches the light twice.
    if (0.55..0.95).contains(&t) {
        let sweep = (t - 0.55) / 0.40 * (pw as f32 + ph as f32 * 2.0);
        for y in top + 1..top + ph - 1 {
            for x in l + 1..l + pw - 1 {
                // d is how far ahead of the light this cell is; the light has passed where d < 0
                let d = (x - l) as f32 + (y - top) as f32 * 2.0 - sweep;
                let ch = if (-1.0..1.0).contains(&d) { '▒' }       // the bright edge
                    else if (-3.0..3.0).contains(&d) { '░' }        // its soft halo
                    else if (-8.0..-5.0).contains(&d) { '░' }       // the trailing glint
                    else { continue };
                out.push(Mark { x, y, ch, tone: Tone::Shine });
            }
        }
    }

    // Dust winding in: each grain starts somewhere on the screen and curves to its place on
    // the edge along an arc (not a straight line), so the cloud swirls inward — the pane
    // forming the way the window it hands off to forms, out of a vortex.
    if t < 0.62 {
        let fly = ease(t / 0.52);
        for i in 0..DUST {
            let n = i as u32;
            let (sx, sy) = (scatter(n * 3 + 1) * (w - 1) as f32, scatter(n * 3 + 2) * (h - 1) as f32);
            let (tx, ty, _) = ring[(scatter(n * 3 + 3) * (ring.len() - 1) as f32) as usize];
            // Grains leave one after the other, so the cloud streams instead of jumping.
            let own = ((fly * 1.35) - scatter(n * 7 + 5) * 0.35).clamp(0.0, 1.0);
            let (dx, dy) = (tx as f32 - sx, ty as f32 - sy);
            // A sideways bow that is nothing at the ends and widest mid-flight: the path arcs.
            let bow = own * (1.0 - own) * 4.0;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let side = if scatter(n * 11 + 3) > 0.5 { 1.0 } else { -1.0 };
            let amp = (3.0 + scatter(n * 13 + 7) * 9.0) * side;
            // perpendicular to travel; halved vertically since a cell is about twice as tall as wide
            let fx = (sx + dx * own - dy / len * amp * bow).round();
            let fy = (sy + dy * own + dx / len * amp * bow * 0.5).round();
            // At t=0 the bow is 0, so every grain sits at its on-screen start; in flight a grain
            // the arc carries off the screen is simply not drawn there (the rounded cell is
            // what is checked, so nothing ever lands on w or h).
            if fx < 0.0 || fy < 0.0 || fx >= w as f32 || fy >= h as f32 {
                continue;
            }
            let ch = if own > 0.92 { '◆' } else if own > 0.55 { '✦' } else { '·' };
            out.push(Mark { x: fx as u16, y: fy as u16, ch, tone: Tone::Dust });
        }
    }

    // The edge, as far as it is drawn; its newest cells are the bright ones.
    for (i, &(x, y, ch)) in ring.iter().take(drawn).enumerate() {
        let tone = if drawn < ring.len() && i + 4 >= drawn { Tone::Lead } else { Tone::Edge };
        out.push(Mark { x, y, ch, tone });
    }

    // Its name, letter by letter, then a line under it.
    let mid = top + ph / 2;
    if t > 0.66 && (pw as usize) > TITLE.chars().count() + 2 {
        let shown = (((t - 0.66) / 0.22).clamp(0.0, 1.0) * TITLE.chars().count() as f32).ceil() as usize;
        let x0 = l + (pw - TITLE.chars().count() as u16) / 2;
        for (i, ch) in TITLE.chars().take(shown).enumerate() {
            out.push(Mark { x: x0 + i as u16, y: mid.saturating_sub(1).max(top + 1), ch, tone: Tone::Title });
        }
    }
    if t > 0.84 && (pw as usize) > SUB.chars().count() + 2 && ph >= 7 {
        let x0 = l + (pw - SUB.chars().count() as u16) / 2;
        for (i, ch) in SUB.chars().enumerate() {
            out.push(Mark { x: x0 + i as u16, y: mid + 1, ch, tone: Tone::Sub });
        }
    }
    out
}

/// Paint the animation over the frame that was just drawn.
pub(crate) fn draw(f: &mut Frame, g: &Launch) {
    let area = f.area();
    let t = g.progress();
    let marks = scene(area.width, area.height, t);
    let buf = f.buffer_mut();
    let (bw, bh) = (buf.area.width, buf.area.height);
    // The dashboard steps back while the pane is on: its text dims, nothing is erased.
    if t > 0.04 {
        for cell in buf.content.iter_mut() {
            cell.set_fg(C_INK);
        }
    }
    for m in marks {
        if m.x >= bw || m.y >= bh {
            continue;
        }
        let cell = &mut buf.content[(m.y as usize) * bw as usize + m.x as usize];
        let style = match m.tone {
            Tone::Dust => Style::default().fg(C_VIOLET),
            Tone::Edge => Style::default().fg(C_VBRIGHT),
            Tone::Lead => Style::default().fg(C_GOLD).add_modifier(Modifier::BOLD),
            Tone::Pane => Style::default().bg(C_BG_HEAD),
            Tone::Shine => Style::default().fg(C_VIOLET).bg(C_BG_HEAD),
            Tone::Title => Style::default().fg(C_GOLD).bg(C_BG_HEAD).add_modifier(Modifier::BOLD),
            Tone::Sub => Style::default().fg(C_DIM).bg(C_BG_HEAD),
        };
        let mut s = [0u8; 4];
        cell.set_symbol(m.ch.encode_utf8(&mut s));
        cell.set_style(style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_looked_for_where_a_release_puts_it() {
        let name = program_name();
        let got = candidates(
            Some(PathBuf::from("/chosen/glass")),
            Some(PathBuf::from("/opt/sigil/sigil-top")),
            Some(PathBuf::from("/home/v")),
            Some(PathBuf::from("/local/Programs")),
            Some(std::env::join_paths([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap()),
        );
        assert_eq!(
            got,
            vec![
                PathBuf::from("/chosen/glass"),
                PathBuf::from("/opt/sigil").join(name),
                PathBuf::from("/home/v").join(".sigil-top").join("bin").join(name),
                PathBuf::from("/local/Programs").join("SIGIL Glass").join(name),
                PathBuf::from("/usr/bin").join(name),
                PathBuf::from("/bin").join(name),
            ],
            "the operator's choice, beside sigil-top, sigil-top's own folder, where it is installed by itself, then PATH"
        );
        assert!(candidates(None, None, None, None, None).is_empty());
    }

    #[test]
    fn glass_is_taken_from_the_manifest_for_this_machine_or_refused() {
        let j = r#"{"version":"10.9.0","targets":{
            "linux-x64":       {"url":"https://x/sigil-top-v10.9.0-linux-x64","blake3_hex":"aa","size_bytes":1},
            "glass-linux-x64": {"url":"https://x/sigil-glass-v10.9.0-linux-x64","proof_url":"https://x/p","blake3_hex":"bb","size_bytes":7}}}"#;
        let rel: Release = serde_json::from_str(j).unwrap();
        let t = pick(&rel, Some("glass-linux-x64")).unwrap();
        assert_eq!((t.url.as_str(), t.blake3_hex.as_str(), t.size_bytes), ("https://x/sigil-glass-v10.9.0-linux-x64", "bb", 7));
        // A release without it, and a machine nothing is built for: said, never guessed.
        assert!(pick(&rel, Some("glass-windows-x64")).err().unwrap().contains("does not carry SIGIL Glass"));
        assert!(pick(&rel, None).err().unwrap().contains("no SIGIL Glass build"));
        // sigil-top's own entry is never mistaken for it.
        assert_ne!(t.url, rel.targets["linux-x64"].url);
        // What is fetched passes the same gate as an update: the manifest's hash and size, or nothing is written.
        let bytes = b"glass";
        let named = Target { url: "u".into(), blake3_hex: blake3::hash(bytes).to_hex().to_string(), size_bytes: 5 };
        assert!(crate::self_update::verify_download(bytes, &named).is_ok());
        assert!(crate::self_update::verify_download(b"glasz", &named).is_err(), "other bytes");
        assert!(crate::self_update::verify_download(b"glass!", &named).is_err(), "other size");
        assert!(crate::self_update::verify_download(bytes, &Target { url: "u".into(), blake3_hex: String::new(), size_bytes: 5 }).is_err(), "no hash named");
    }

    #[test]
    fn the_fetched_program_lands_whole_under_its_name() {
        let dir = std::env::temp_dir().join(format!("sigil-glass-install-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join(".sigil-top").join("bin");
        let got = install(&bin, b"abc").unwrap();
        assert_eq!(got, bin.join(program_name()));
        assert_eq!(std::fs::read(&got).unwrap(), b"abc");
        assert!(!bin.join(format!("{}.part", program_name())).exists(), "nothing half-written is left");
        // A second fetch replaces the first.
        install(&bin, b"abcd").unwrap();
        assert_eq!(std::fs::read(&got).unwrap(), b"abcd");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&got).unwrap().permissions().mode() & 0o111, 0o111, "it can be run");
        }
        // And it is where [X] looks.
        assert_eq!(candidates(None, None, Some(dir.clone()), None, None), vec![got.clone()], "with `dir` as the home folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_animation_stays_on_any_screen() {
        for (w, h) in [(0u16, 0u16), (1, 1), (15, 6), (16, 7), (20, 8), (40, 12), (80, 24), (120, 40), (250, 70)] {
            for step in 0..=40 {
                let t = step as f32 / 40.0;
                for m in scene(w, h, t) {
                    assert!(m.x < w && m.y < h, "{m:?} is off a {w}x{h} screen at t={t}");
                }
            }
        }
        assert!(scene(15, 6, 0.5).is_empty(), "too small for a pane: nothing is drawn (the program still opens)");
        assert_eq!(scene(80, 24, 0.37), scene(80, 24, 0.37), "the same moment always looks the same");
    }

    #[test]
    fn dust_becomes_a_pane_with_its_name_on_it() {
        let (w, h) = (80u16, 24u16);
        let count = |t: f32, tone: Tone| scene(w, h, t).iter().filter(|m| m.tone == tone).count();
        // The start: only dust, all of it.
        assert_eq!(count(0.0, Tone::Dust), DUST);
        assert_eq!(count(0.0, Tone::Edge) + count(0.0, Tone::Lead) + count(0.0, Tone::Title), 0);
        // Half-way: the edge is being drawn, with a bright leading end, and the dust is still arriving.
        assert!(count(0.5, Tone::Lead) > 0 && count(0.5, Tone::Edge) > 0 && count(0.5, Tone::Dust) > 0);
        assert_eq!(count(0.5, Tone::Title), 0);
        // The light crosses the pane after the edge is closed.
        assert!(count(0.75, Tone::Shine) > 0);
        // The end: no dust, the whole edge, the name and the line under it.
        let last = scene(w, h, 1.0);
        let (_, _, pw, ph) = pane(w, h).unwrap();
        assert_eq!(count(1.0, Tone::Dust) + count(1.0, Tone::Lead) + count(1.0, Tone::Shine), 0);
        assert_eq!(count(1.0, Tone::Edge), 2 * (pw as usize + ph as usize) - 4, "every cell of the edge, once");
        let text = |tone: Tone| last.iter().filter(|m| m.tone == tone).map(|m| m.ch).collect::<String>();
        assert_eq!((text(Tone::Title), text(Tone::Sub)), (TITLE.to_string(), SUB.to_string()));
        // The name sits inside the pane, on one row, in reading order.
        let title: Vec<&Mark> = last.iter().filter(|m| m.tone == Tone::Title).collect();
        assert!(title.windows(2).all(|p| p[1].x == p[0].x + 1 && p[1].y == p[0].y));
        // The edge is a closed box: four corners, where they belong.
        let (l, top, _, _) = pane(w, h).unwrap();
        let at = |x: u16, y: u16| last.iter().rev().find(|m| m.x == x && m.y == y).map(|m| m.ch);
        assert_eq!((at(l, top), at(l + pw - 1, top), at(l, top + ph - 1), at(l + pw - 1, top + ph - 1)), (Some('╭'), Some('╮'), Some('╰'), Some('╯')));
    }

    #[test]
    fn a_small_terminal_gets_a_small_pane_without_what_does_not_fit() {
        // 20 columns: the pane fits, its name does not, and nothing is cut in half.
        let last = scene(20, 8, 1.0);
        assert!(last.iter().any(|m| m.tone == Tone::Edge));
        assert!(!last.iter().any(|m| m.tone == Tone::Title || m.tone == Tone::Sub));
    }
}
