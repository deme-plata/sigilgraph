//! portable — keep sigil-top's node data beside the program (portable-20261220, sigil-top 10.8.11).
//!
//! Viktor, 2026-12-12 and again 2026-12-20, running sigil-top from a roomy E: drive on Windows: the AI download went to
//! C: and failed for lack of space — "would be cool if the node used the folder it was started from". Decided 12-12:
//! when sigil-top runs from a folder, the node's CHAIN and the AI MODELS live next to the program; the WALLET stays in
//! the user folder (the same wallet from any folder); an existing chain elsewhere is left untouched.
//!
//! The rule, in order (first match wins):
//!   1. `SIGIL_PORTABLE=0`                      → never (the old places, as before 10.8.11).
//!   2. `SIGIL_TOP_DATA=<dir>`                  → exactly that folder (the user's own choice).
//!   3. set up by hand (`SIGIL_TOP_HOME`, or an operator's `SIGIL_DB_PATH` that sigil-top did not fill in itself)
//!                                              → never: an operator's layout is never moved.
//!   4. `<program folder>/sigil-top-data` already exists → that folder (a decision once made stays made).
//!   5. the program sits in a system or temporary folder (Program Files, /usr, /opt, /tmp, %TEMP% …) → never.
//!   6. a chain already exists at the old place ON THE SAME DRIVE as the program → keep it there (moving within one
//!      drive gains no room and would cost a fresh sync; this keeps every server and same-drive user as they are).
//!   7. otherwise → `<program folder>/sigil-top-data`, if it can be created there (a read-only folder → never).
//! (`SIGIL_TOP_DB`, the light store's own path, is checked by `sigil_top_db_path` before any of this.)
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The folder sigil-top makes beside itself.
pub const DATA_DIR_NAME: &str = "sigil-top-data";

/// Why the data lives where it does — shown by `sigil-top where`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    SwitchedOff,
    UserChose,
    SetUpByHand,
    AlreadyBesideProgram,
    SystemFolder,
    ChainOnSameDrive,
    BesideProgram,
    NotWritable,
    NoProgramPath,
}

impl Reason {
    pub fn plain(&self) -> &'static str {
        match self {
            Reason::SwitchedOff => "SIGIL_PORTABLE=0 keeps the data in your user folder",
            Reason::UserChose => "you chose this folder with SIGIL_TOP_DATA",
            Reason::SetUpByHand => "this node is set up by hand (SIGIL_TOP_HOME or SIGIL_DB_PATH), so nothing is moved",
            Reason::AlreadyBesideProgram => "the data already lives beside the program",
            Reason::SystemFolder => "the program sits in a system or temporary folder, so the data stays in your user folder",
            Reason::ChainOnSameDrive => "your chain already lives on the same drive as the program, so it stays where it is",
            Reason::BesideProgram => "the data lives beside the program, on the drive you started it from",
            Reason::NotWritable => "the program's folder cannot be written to, so the data stays in your user folder",
            Reason::NoProgramPath => "the program's own folder could not be found, so the data stays in your user folder",
        }
    }
}

/// Everything the decision looks at, gathered from the machine by [`gather`]. Pure data, so every case is testable.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub portable_off: bool,
    pub user_choice: Option<PathBuf>,
    pub set_up_by_hand: bool,
    pub program_dir: Option<PathBuf>,
    pub beside_exists: bool,
    pub program_in_system_folder: bool,
    pub old_chain_exists: bool,
    pub old_chain_same_drive: bool,
}

/// What the decision needs done: `Some(folder)` = keep the data in that folder (create it if missing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub folder: Option<PathBuf>,
    pub reason: Reason,
}

/// Pure: the rule above. Rule 7's "can it be created" is the caller's job ([`decide_here`]).
pub fn decide(i: &Inputs) -> Decision {
    let none = |reason| Decision { folder: None, reason };
    if i.portable_off { return none(Reason::SwitchedOff); }
    if let Some(dir) = &i.user_choice { return Decision { folder: Some(dir.clone()), reason: Reason::UserChose }; }
    if i.set_up_by_hand { return none(Reason::SetUpByHand); }
    let Some(prog) = &i.program_dir else { return none(Reason::NoProgramPath) };
    let beside = prog.join(DATA_DIR_NAME);
    if i.beside_exists { return Decision { folder: Some(beside), reason: Reason::AlreadyBesideProgram }; }
    if i.program_in_system_folder { return none(Reason::SystemFolder); }
    if i.old_chain_exists && i.old_chain_same_drive { return none(Reason::ChainOnSameDrive); }
    Decision { folder: Some(beside), reason: Reason::BesideProgram }
}

/// Pure: is `dir` inside one of `roots` (case-insensitive on Windows-style paths)?
pub fn is_inside(dir: &Path, roots: &[PathBuf]) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if s.len() >= 2 && s.as_bytes()[1] == b':' { s.to_ascii_lowercase() } else { s }
    };
    let d = norm(dir);
    roots.iter().map(|r| norm(r)).filter(|r| !r.is_empty()).any(|r| d == r || d.starts_with(&format!("{r}/")))
}

/// System and temporary folders of this machine: data is never put beside a program installed there.
pub fn system_folders() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for k in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "SystemRoot", "windir", "ProgramData", "TEMP", "TMP"] {
            if let Ok(p) = std::env::var(k) { if !p.trim().is_empty() { v.push(PathBuf::from(p)); } }
        }
    } else {
        for p in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/opt", "/snap", "/nix", "/etc", "/var/lib", "/tmp", "/var/tmp",
                  "/dev/shm", "/run", "/System", "/Library", "/Applications"] {
            v.push(PathBuf::from(p));
        }
    }
    v.push(std::env::temp_dir());
    v
}

/// The light store's path before 10.8.11 — and still the place whenever the data is not beside the program.
pub fn old_db_path() -> String {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("HOME"))
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    format!("{}/sigil-top-blocks.db", base.trim_end_matches(['/', '\\']))
}

/// The nearest folder of `p` that exists (a path that does not exist yet is judged by where it would be made).
fn nearest_existing(p: &Path) -> Option<PathBuf> {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if c.exists() { return Some(c.to_path_buf()); }
        cur = c.parent();
    }
    None
}

/// Pure (Windows form): the drive of a path, lower-case (`c:`), or a `\\server\share` root; None for a relative path.
pub fn drive_of(p: &Path) -> Option<String> {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    if s.len() >= 2 && s.as_bytes()[1] == b':' { return Some(s[..2].to_ascii_lowercase()); }
    if let Some(rest) = s.strip_prefix(r"UNC\").or_else(|| s.strip_prefix(r"\\")) {
        let mut parts = rest.split('\\').filter(|x| !x.is_empty());
        if let (Some(a), Some(b)) = (parts.next(), parts.next()) { return Some(format!(r"\\{a}\{b}").to_ascii_lowercase()); }
    }
    None
}

/// Do two paths live on the same drive (Windows) / the same filesystem (elsewhere)? Unknown = false.
pub fn same_drive(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (nearest_existing(a).and_then(|x| x.metadata().ok()), nearest_existing(b).and_then(|x| x.metadata().ok())) {
            (Some(x), Some(y)) => x.dev() == y.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let full = |p: &Path| nearest_existing(p).and_then(|x| std::fs::canonicalize(x).ok()).unwrap_or_else(|| p.to_path_buf());
        match (drive_of(&full(a)), drive_of(&full(b))) { (Some(x), Some(y)) => x == y, _ => false }
    }
}

/// An operator's SIGIL_DB_PATH (not one sigil-top filled in for its own node and listed in SIGIL_TOP_FILLED).
fn operator_db_path() -> bool {
    let set = std::env::var("SIGIL_DB_PATH").is_ok_and(|v| !v.trim().is_empty());
    let ours = std::env::var("SIGIL_TOP_FILLED").is_ok_and(|l| l.split(',').any(|k| k == "SIGIL_DB_PATH"));
    set && !ours
}

/// The program's own folder, in plain form (no Windows `\\?\` prefix).
pub fn program_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent()?.to_path_buf();
    let s = dir.to_string_lossy();
    Some(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") && rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => dir,
    })
}

/// Gather the inputs from this machine.
pub fn gather() -> Inputs {
    let nonempty = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let program_dir = program_dir();
    let old_db = PathBuf::from(old_db_path());
    let old_node = old_db.with_file_name(format!("sigil-top-node-{}", sigil_header::NETWORK_ID_STR));
    let old_chain_exists = old_db.exists() || old_node.exists();
    Inputs {
        portable_off: nonempty("SIGIL_PORTABLE").is_some_and(|v| matches!(v.trim(), "0" | "off" | "no" | "false")),
        user_choice: nonempty("SIGIL_TOP_DATA").map(PathBuf::from),
        set_up_by_hand: nonempty("SIGIL_TOP_HOME").is_some() || operator_db_path(),
        beside_exists: program_dir.as_ref().is_some_and(|d| d.join(DATA_DIR_NAME).is_dir()),
        program_in_system_folder: program_dir.as_ref().is_some_and(|d| is_inside(d, &system_folders())),
        old_chain_same_drive: old_chain_exists && program_dir.as_ref().is_some_and(|d| same_drive(&old_db, d)),
        old_chain_exists,
        program_dir,
    }
}

/// The decision for this machine, with rule 7's check done: the folder is created, or the answer becomes "not writable".
pub fn decide_here() -> Decision {
    let d = decide(&gather());
    match &d.folder {
        Some(f) if std::fs::create_dir_all(f).is_err() => {
            Decision { folder: None, reason: if d.reason == Reason::UserChose { Reason::UserChose } else { Reason::NotWritable } }
        }
        _ => d,
    }
}

/// The decision, made once per run (the folder must not change under a running node).
pub fn decision() -> &'static Decision {
    static D: OnceLock<Decision> = OnceLock::new();
    D.get_or_init(decide_here)
}

/// The data folder beside the program (or the user's SIGIL_TOP_DATA), when the data lives there.
pub fn portable_root() -> Option<PathBuf> {
    decision().folder.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Inputs {
        Inputs { program_dir: Some(PathBuf::from("/e/sigil")), ..Default::default() }
    }

    #[test]
    fn a_fresh_install_keeps_its_data_beside_the_program() {
        let d = decide(&base());
        assert_eq!(d.folder, Some(PathBuf::from("/e/sigil/sigil-top-data")));
        assert_eq!(d.reason, Reason::BesideProgram);
    }

    #[test]
    fn a_chain_on_another_drive_is_left_alone_and_a_fresh_node_starts_beside_the_program() {
        // Viktor's PC: the chain in %LOCALAPPDATA% on C:, the program on E:
        let i = Inputs { old_chain_exists: true, old_chain_same_drive: false, ..base() };
        assert_eq!(decide(&i).folder, Some(PathBuf::from("/e/sigil/sigil-top-data")));
    }

    #[test]
    fn a_chain_on_the_same_drive_stays_where_it_is() {
        // every server and same-drive user: nothing moves, no fresh sync after an update
        let i = Inputs { old_chain_exists: true, old_chain_same_drive: true, ..base() };
        assert_eq!(decide(&i), Decision { folder: None, reason: Reason::ChainOnSameDrive });
    }

    #[test]
    fn a_decision_once_made_stays_made() {
        // the folder exists beside the program: used even if a chain now also sits on the same drive elsewhere
        let i = Inputs { beside_exists: true, old_chain_exists: true, old_chain_same_drive: true, ..base() };
        assert_eq!(decide(&i).reason, Reason::AlreadyBesideProgram);
    }

    #[test]
    fn system_folders_switches_and_hand_setups_win_in_that_order() {
        assert_eq!(decide(&Inputs { program_in_system_folder: true, ..base() }).reason, Reason::SystemFolder);
        assert_eq!(decide(&Inputs { set_up_by_hand: true, beside_exists: true, ..base() }).reason, Reason::SetUpByHand);
        let chose = Inputs { user_choice: Some(PathBuf::from("/x/data")), set_up_by_hand: true, ..base() };
        assert_eq!(decide(&chose).folder, Some(PathBuf::from("/x/data")), "SIGIL_TOP_DATA is the user's explicit choice");
        let off = Inputs { portable_off: true, user_choice: Some(PathBuf::from("/x")), beside_exists: true, ..base() };
        assert_eq!(decide(&off), Decision { folder: None, reason: Reason::SwitchedOff });
        assert_eq!(decide(&Inputs::default()).reason, Reason::NoProgramPath);
    }

    #[test]
    fn system_folders_match_whole_path_parts_and_windows_case() {
        let roots = vec![PathBuf::from(r"C:\Program Files"), PathBuf::from("/opt")];
        assert!(is_inside(Path::new(r"c:\program files\SIGIL"), &roots));
        assert!(is_inside(Path::new("/opt/sigil"), &roots));
        assert!(is_inside(Path::new("/opt"), &roots));
        assert!(!is_inside(Path::new("/optional/sigil"), &roots), "a prefix of a NAME is not a parent folder");
        assert!(!is_inside(Path::new(r"E:\sigil"), &roots));
        assert!(!is_inside(Path::new("/home/v/sigil"), &[PathBuf::new()]), "an empty root matches nothing");
    }

    #[test]
    fn drives_are_read_from_windows_paths() {
        assert_eq!(drive_of(Path::new(r"C:\Users\v\AppData\Local\sigil-top-blocks.db")).as_deref(), Some("c:"));
        assert_eq!(drive_of(Path::new(r"\\?\E:\sigil")).as_deref(), Some("e:"));
        assert_eq!(drive_of(Path::new("e:/sigil")).as_deref(), Some("e:"));
        assert_eq!(drive_of(Path::new(r"\\nas\share\sigil")).as_deref(), Some(r"\\nas\share"));
        assert_eq!(drive_of(Path::new(r"\\?\UNC\nas\share\sigil")).as_deref(), Some(r"\\nas\share"));
        assert_eq!(drive_of(Path::new("relative/dir")), None);
    }

    #[cfg(unix)]
    #[test]
    fn same_drive_compares_filesystems_and_judges_a_missing_path_by_its_parent() {
        let here = std::env::temp_dir();
        assert!(same_drive(&here, &here.join("does-not-exist-yet").join("x")));
    }

    #[test]
    fn every_reason_reads_as_a_plain_sentence() {
        for r in [Reason::SwitchedOff, Reason::UserChose, Reason::SetUpByHand, Reason::AlreadyBesideProgram, Reason::SystemFolder,
                  Reason::ChainOnSameDrive, Reason::BesideProgram, Reason::NotWritable, Reason::NoProgramPath] {
            let s = r.plain();
            assert!(s.len() > 20 && !s.contains("TODO"), "{s}");
        }
    }
}
