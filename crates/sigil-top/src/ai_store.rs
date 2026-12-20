//! ai_store — sigil-top's own model folder, chosen by itself when Ollama's folder is too full (aiOwnStore-20261212).
//!
//! Viktor 2026-12-12, running sigil-top from a roomy E: drive on Windows: MedGemma "says out of C space", and on the
//! fix (set OLLAMA_MODELS, quit Ollama from the tray, start it again): "i dont like the solution.. it should be easier
//! because most users dont know about that". Ollama keeps its models in ONE folder for the whole machine (on Windows
//! `%USERPROFILE%\.ollama\models`, on C:), wherever sigil-top runs from, and the Windows tray app is already running, so
//! sigil-top cannot point it somewhere else.
//!
//! So when a download does not fit there, sigil-top runs ITS OWN Ollama server (the same installed program, a second
//! process on a quiet loopback port) with its models in a `sigil-ai-models` folder on the first place that has room:
//! the folder sigil-top runs from, then the drive with the node's data, then any other drive. The choice is remembered
//! (`ai-ollama-store` in sigil-top's home), and from then on the AI tab talks to that server. The user's own Ollama and
//! its models are never touched, nothing system-wide changes, and `SIGIL_OLLAMA` set by the user still wins.

use std::path::{Path, PathBuf};

const FILE: &str = "ai-ollama-store";
/// The folder sigil-top makes for its models.
pub(crate) const DIR_NAME: &str = "sigil-ai-models";
/// The port tried first for sigil-top's own Ollama (Ollama's own is 11434; 11435–11441 are taken on Epsilon).
const PREFERRED_PORT: u16 = 11471;
const GIB: u64 = 1024 * 1024 * 1024;
/// Room kept free after a download, as the disk check already does for Ollama's own folder.
pub(crate) const HEADROOM: u64 = 2 * GIB;

/// sigil-top's own Ollama: where its models live and the loopback port it listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnStore {
    pub dir: PathBuf,
    pub port: u16,
}

impl OwnStore {
    pub(crate) fn base_url(&self) -> String { format!("http://127.0.0.1:{}", self.port) }
}

/// Pure: the remembered choice, two lines (`dir`, `port`). Anything else is ignored.
pub(crate) fn parse(text: &str) -> Option<OwnStore> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let dir = PathBuf::from(lines.next()?);
    let port: u16 = lines.next()?.parse().ok()?;
    (port >= 1024 && dir.is_absolute()).then_some(OwnStore { dir, port })
}

fn file_in(home: &Path) -> PathBuf { home.join(FILE) }

pub(crate) fn load_in(home: &Path) -> Option<OwnStore> { parse(&std::fs::read_to_string(file_in(home)).ok()?) }

pub(crate) fn save_in(home: &Path, s: &OwnStore) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| format!("could not make {}: {e}", home.display()))?;
    let path = file_in(home);
    let tmp = home.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, format!("{}\n{}\n", s.dir.display(), s.port)).map_err(|e| format!("could not save {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("could not save {}: {e}", path.display()))
}

/// portable-20261220 (10.8.11): when the node's data lives beside the program (`sigil_top_sync::portable`), the AI
/// models live there too — ALWAYS, not only when Ollama's own folder is full (decided with Viktor 12-12) — served by
/// sigil-top's own Ollama: `<data>/ai-models`, its port remembered in `<data>/ai-ollama-port`.
pub(crate) const PORTABLE_MODELS: &str = "ai-models";
const PORT_FILE: &str = "ai-ollama-port";

/// Pure: a remembered port, if it is one of ours (not a system port).
pub(crate) fn parse_port(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|p| *p >= 1024)
}

/// The store beside the program: the folder is made, the port is read back or chosen once and written down.
pub(crate) fn portable_store(root: &Path) -> Option<OwnStore> {
    let dir = root.join(PORTABLE_MODELS);
    std::fs::create_dir_all(&dir).ok()?;
    let file = root.join(PORT_FILE);
    let port = match std::fs::read_to_string(&file).ok().and_then(|t| parse_port(&t)) {
        Some(p) => p,
        None => {
            let p = free_port()?;
            let tmp = root.join(format!("{PORT_FILE}.tmp"));
            std::fs::write(&tmp, format!("{p}\n")).ok()?;
            std::fs::rename(&tmp, &file).ok()?;
            p
        }
    };
    Some(OwnStore { dir, port })
}

/// sigil-top's own Ollama store, unless the user points the AI at an Ollama of their choosing (`SIGIL_OLLAMA`):
/// beside the program when the node's data is there (10.8.11), else the one remembered after a full disk (12-12).
pub(crate) fn active() -> Option<OwnStore> {
    if std::env::var("SIGIL_OLLAMA").ok().is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    if let Some(root) = sigil_top_sync::portable::portable_root() {
        if let Some(s) = portable_store(&root) {
            return Some(s);
        }
    }
    load_in(&crate::flux_moe::top_home_dir())
}

/// Where the AI models would live, WITHOUT making a folder or choosing a port (for `sigil-top where`):
/// (folder, port if already chosen). None = the user's Ollama keeps them in its own folder.
pub(crate) fn peek() -> Option<(PathBuf, Option<u16>)> {
    if std::env::var("SIGIL_OLLAMA").ok().is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    if let Some(root) = sigil_top_sync::portable::portable_root() {
        let port = std::fs::read_to_string(root.join(PORT_FILE)).ok().and_then(|t| parse_port(&t));
        return Some((root.join(PORTABLE_MODELS), port));
    }
    load_in(&crate::flux_moe::top_home_dir()).map(|s| (s.dir, Some(s.port)))
}

/// Pure: the line the AI tab shows once when the models live beside the program.
pub(crate) fn beside_program_text(dir: &Path) -> String {
    format!(
        "  📦 sigil-top keeps its AI models beside the program, in {}, with its own Ollama. \
         Models your other Ollama already has stay where they are.",
        dir.display()
    )
}

/// Where to look for room, in order of preference: next to the program, next to the node's data, then (Windows) every
/// other drive and (Linux) the big-disk folders this code already knew. Duplicates removed.
pub(crate) fn candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| { if !out.contains(&p) { out.push(p); } };
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        push(dir.join(DIR_NAME));
    }
    // The node's data: where its block store REALLY lives (a link is followed), as the disk guard measures it.
    let store = plain(&crate::disk_guard::store_location(&sigil_top_sync::sigil_top_db_path()));
    if let Some(parent) = store.parent() {
        push(parent.join(DIR_NAME));
    }
    #[cfg(windows)]
    for letter in b'C'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", letter as char));
        if root.exists() { push(root.join(DIR_NAME)); }
    }
    #[cfg(not(windows))]
    for p in ["/home/storage/ollama-models", "/home/ollama-models"] {
        push(PathBuf::from(p));
    }
    out
}

/// Pure: Windows answers `canonicalize` as `\\?\C:\…`; give Ollama the plain drive path (a `\\?\UNC\` share stays).
pub(crate) fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") && rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p.to_path_buf(),
    }
}

/// Pure: the first candidate (in preference order) that holds `need` plus headroom. `None` free = cannot measure = skip.
pub(crate) fn pick(cands: &[(PathBuf, Option<u64>)], need: u64) -> Option<(PathBuf, u64)> {
    cands.iter().find_map(|(p, free)| match free {
        Some(f) if *f >= need.saturating_add(HEADROOM) => Some((p.clone(), *f)),
        _ => None,
    })
}

/// A loopback port nothing listens on: the preferred one if free, else one the system hands out.
fn free_port() -> Option<u16> {
    if std::net::TcpListener::bind(("127.0.0.1", PREFERRED_PORT)).is_ok() {
        return Some(PREFERRED_PORT);
    }
    std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?.local_addr().ok().map(|a| a.port())
}

/// Pure: the line the AI tab shows when sigil-top moves its models.
pub(crate) fn moved_text(tight: &Path, tight_free: u64, dir: &Path, free: u64) -> String {
    format!(
        "  📦 {} has only {:.1} GB free, so sigil-top now keeps its AI models in {} ({:.0} GB free), with its own Ollama. \
         Nothing to set up; your other Ollama models stay where they are.",
        tight.display(), tight_free as f64 / GIB as f64, dir.display(), free as f64 / GIB as f64
    )
}

/// The disk check found no room where Ollama keeps models. Set up sigil-top's own store on the first place with room and
/// return the line to show, or None when there is no such place (or it cannot be done here: the Ollama is not on this
/// machine, its program cannot be found, or the user chose an Ollama with `SIGIL_OLLAMA`).
pub(crate) fn move_for(need: u64, tight: &Path, tight_free: u64) -> Option<String> {
    if std::env::var("SIGIL_OLLAMA").ok().is_some_and(|v| !v.trim().is_empty()) || !crate::flux_moe::ollama_is_local() {
        return None;
    }
    // portable-20261220: the models already live beside the program; a full drive there is reported plainly,
    // never answered by quietly moving them to some other drive the user did not start sigil-top from.
    if sigil_top_sync::portable::portable_root().is_some() {
        return None;
    }
    crate::ai_setup::ollama_binary()?;
    let current = active().map(|s| s.dir);
    let measured: Vec<(PathBuf, Option<u64>)> = candidates().into_iter()
        .filter(|c| Some(c) != current.as_ref())
        .map(|c| { let f = crate::ai_setup::free_disk_bytes(&c); (c, f) })
        .collect();
    // Try in order; a folder that cannot be made (no write access) is skipped.
    let mut rest = measured;
    while let Some((dir, free)) = pick(&rest, need) {
        rest.retain(|(p, _)| *p != dir);
        if std::fs::create_dir_all(&dir).is_err() { continue; }
        let port = free_port()?;
        let store = OwnStore { dir: dir.clone(), port };
        save_in(&crate::flux_moe::top_home_dir(), &store).ok()?;
        return Some(moved_text(tight, tight_free, &dir, free));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remembered_choice_round_trips_and_junk_is_ignored() {
        let home = std::env::temp_dir().join(format!("sigil-ai-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let s = OwnStore { dir: std::env::temp_dir().join(DIR_NAME), port: 11471 };
        save_in(&home, &s).unwrap();
        assert_eq!(load_in(&home), Some(s.clone()));
        assert_eq!(s.base_url(), "http://127.0.0.1:11471");
        assert_eq!(parse("relative/dir\n11471\n"), None, "a relative folder is not trusted");
        assert_eq!(parse("/x\n80\n"), None, "a low port is not ours");
        assert_eq!(parse("/x\nnot a port\n"), None);
        assert_eq!(parse(""), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_first_place_with_room_wins_in_preference_order() {
        let c = |p: &str, gib: Option<u64>| (PathBuf::from(p), gib.map(|g| g * GIB));
        let need = 7 * GIB;
        // next to the program has room: it wins even though another drive has more
        let cands = [c("/exe/sigil-ai-models", Some(400)), c("/data/sigil-ai-models", Some(900))];
        assert_eq!(pick(&cands, need).unwrap().0, PathBuf::from("/exe/sigil-ai-models"));
        // too tight next to the program (need + 2 GiB headroom) → the next one
        let cands = [c("/exe/sigil-ai-models", Some(8)), c("/data/sigil-ai-models", Some(900))];
        assert_eq!(pick(&cands, need).unwrap().0, PathBuf::from("/data/sigil-ai-models"));
        // exactly need + headroom fits
        assert!(pick(&[c("/e", Some(9))], need).is_some());
        // unmeasurable places are skipped, never assumed roomy
        assert!(pick(&[c("/e", None)], need).is_none());
        assert!(pick(&[], need).is_none());
    }

    #[test]
    fn a_remembered_port_is_read_back_and_a_junk_one_is_not() {
        assert_eq!(parse_port("11471\n"), Some(11471));
        assert_eq!(parse_port(" 40123 "), Some(40123));
        assert_eq!(parse_port("80"), None, "a system port is not ours");
        assert_eq!(parse_port("x"), None);
        assert_eq!(parse_port(""), None);
    }

    #[test]
    fn the_store_beside_the_program_is_made_once_and_keeps_its_port() {
        let root = std::env::temp_dir().join(format!("sigil-portable-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let a = portable_store(&root).expect("a store is made");
        assert_eq!(a.dir, root.join(PORTABLE_MODELS));
        assert!(a.dir.is_dir(), "the models folder exists before Ollama is pointed at it");
        let b = portable_store(&root).expect("and read back");
        assert_eq!(a, b, "the same port on every run, so a running own Ollama is found again");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_beside_program_line_says_where_and_that_nothing_else_moves() {
        let t = beside_program_text(Path::new("E:\\sigil\\sigil-top-data\\ai-models"));
        assert!(t.contains("beside the program") && t.contains("sigil-top-data") && t.contains("stay where they are"), "{t}");
    }

    #[test]
    fn a_windows_verbatim_path_is_made_plain() {
        assert_eq!(plain(Path::new(r"\\?\E:\sigil\sigil-top-blocks.db")), PathBuf::from(r"E:\sigil\sigil-top-blocks.db"));
        assert_eq!(plain(Path::new(r"\\?\UNC\srv\share\x")), PathBuf::from(r"\\?\UNC\srv\share\x"));
        assert_eq!(plain(Path::new("/home/storage/x")), PathBuf::from("/home/storage/x"));
    }

    #[test]
    fn the_line_names_both_places_in_plain_words() {
        let t = moved_text(Path::new("C:\\Users\\v\\.ollama\\models"), 3 * GIB + GIB / 10, Path::new("E:\\sigil\\sigil-ai-models"), 912 * GIB);
        assert!(t.contains("has only 3.1 GB free") && t.contains("E:\\sigil\\sigil-ai-models (912 GB free)") && t.contains("Nothing to set up"), "{t}");
    }
}
