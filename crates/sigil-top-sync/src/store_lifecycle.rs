//! Light-client block-store lifecycle: where it lives, resetting it on a network-id
//! change, healing a wedged store, and the light-boot size guards. Extracted from
//! main.rs (into sigil-top-sync on 2026-10-07).
use super::*;
use sigil_top_base::boot_trace;
use std::fs;

/// Cross-platform persistent path for the light client's block store. Windows has no
/// /tmp or /dev/shm (the old hardcoded paths), so the store never persisted there →
/// re-sync from 0 every launch. Prefer a per-user dir; override with SIGIL_TOP_DB.
pub fn sigil_top_db_path() -> String {
    if let Ok(p) = std::env::var("SIGIL_TOP_DB") {
        if !p.trim().is_empty() { return p; }
    }
    // portable-20261220 (10.8.11): beside the program when `portable` says so (the node's chain folder follows,
    // own_node::default_data_dir is this file's folder); the old per-user place otherwise.
    if let Some(root) = crate::portable::portable_root() {
        return root.join("sigil-top-blocks.db").to_string_lossy().into_owned();
    }
    crate::portable::old_db_path()
}

/// PERMANENT self-heal: a store belonging to a DIFFERENT CHAIN is cleared automatically.
///
/// # The failure this ends
///
/// Every header carries `sigil_header::NETWORK_ID`, and `precheck` refuses any header
/// whose id is not the one this binary was built with. When the network was cut over from
/// `sigil-g0` to `sigil-g1`, every existing client woke up holding a database full of
/// perfectly valid `sigil-g0` blocks and started rejecting **its own block 0**:
///
/// ```text
///   ⛓ INTEGRITY BROKEN — h=0: precheck failed:
///      wrong network id: expected [..115,45,103,49..] ("sigil-g1"),
///                             got [..115,45,103,48..] ("sigil-g0")
///   ✗ SPINE BREAK — STUCK   0.0%   rate 0 blk/s   eta —
/// ```
///
/// That is a permanent deadlock, and nothing in the sync loop can escape it: retrying an
/// honest peer harder cannot make a g0 block legal on g1, so the progress bar sits at 0.0%
/// forever. The user's only recourse was to know, unprompted, to delete a database file
/// they were never told about.
///
/// # Why this one is unconditional, unlike [`heal_wedged_store_once`]
///
/// That heal is a ONE-SHOT keyed to a marker string, because "this store might be wedged"
/// is a guess and wiping a healthy archive is expensive. A network-id mismatch is not a
/// guess — it is a proof. Blocks from another chain can never become valid here no matter
/// how long we wait, so clearing them is provably the only recovery, and it should work
/// every time it is needed rather than once per hand-bumped constant. This makes reset
/// work out of the box, permanently, for every future genesis change.
///
/// The chain a store belongs to is recorded in a `.netid` sidecar written on first launch.
/// A store with no sidecar predates this check and cannot be attributed to any chain, so
/// it is cleared once and re-synced — the same cost as the cutover already imposed.
/// The chain id this binary was COMPILED for, as text.
///
/// The TUI used to hard-code `"sigil-g0"` as its placeholder, so after the cutover it
/// cheerfully displayed `sigil-g0` while refusing every g0 block for not being g1 — the
/// header contradicting the error two lines below it. A label that can disagree with the
/// binary is worse than no label.
pub fn build_network_id() -> String {
    String::from_utf8_lossy(&sigil_header::NETWORK_ID).trim().to_string()
}

/// A verify break proved the store holds blocks from ANOTHER chain (`wrong network id`) although its `.netid`
/// sidecar claimed this one — e.g. a database copied from another machine or written by an older build. The boot-time
/// reset trusts that sidecar, so nothing ever cleared it and the client sat at "SPINE BREAK — STUCK" for good.
/// Invalidate the sidecar: the NEXT launch's `reset_store_on_network_change` then clears the store and re-syncs.
/// (Deleting a store that is open right now is not safe, so this only marks it.)
pub fn mark_store_foreign(path: &str) {
    let _ = std::fs::write(format!("{path}.netid"), "foreign-chain-detected");
}

/// Restart ourselves once to let the boot reset clear a store just marked foreign? Only from the interactive screen
/// (`in_tui`: its start-up path runs the reset; headless `full-sync` opens the store directly and would not clear it),
/// only for the wrong-chain break, and never twice in one process chain (`already_restarted`), so a store that is
/// still foreign after a clean start cannot make sigil-top restart forever.
pub fn should_self_restart(in_tui: bool, already_restarted: bool, reason: &str) -> bool {
    in_tui && !already_restarted && is_foreign_chain_break(reason)
}

/// True when a verify-break reason is the "store from another chain" case.
pub fn is_foreign_chain_break(reason: &str) -> bool {
    reason.contains("wrong network id")
}

pub fn reset_store_on_network_change(path: &str) {
    let current = String::from_utf8_lossy(&sigil_header::NETWORK_ID).trim().to_string();
    let netid_path = format!("{path}.netid");
    let prev = std::fs::read_to_string(&netid_path).ok().map(|s| s.trim().to_string());
    let reason = match &prev {
        // Same chain — leave the archive completely alone. This is the normal path and it
        // must stay cheap: one small file read per launch.
        Some(p) if *p == current => return,
        Some(p) => format!("network changed: store holds '{p}', this build is '{current}'"),
        None => format!("store predates the network-id marker; cannot prove it is '{current}'"),
    };
    // A store that does not exist yet needs no reset — just record the chain it will hold.
    let exists = std::path::Path::new(path).exists();
    if exists {
        // sigil-g3 (2026-10-19): MOVED ASIDE, not deleted — the old chain's archive belongs to
        // the user (Viktor's node held a 12 GB, 44 M-block g2 store). The REAL location is used:
        // when the path is a symlink into a big array, the old store is renamed THERE and the new
        // one grows there too, never beside the link on a small root disk (2026-10-16: a store
        // re-created on / filled it twice in one night).
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
        let label = match &prev {
            Some(p) if p.starts_with("sigil-") => p.clone(),
            Some(_) => "foreign".to_string(),
            None => "pre-netid".to_string(),
        };
        let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "sigil-top-blocks.db".into());
        let mut kept = real.with_file_name(format!("{name}.{label}"));
        if kept.exists() {
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            kept = real.with_file_name(format!("{name}.{label}-{ts}"));
        }
        let was_dir = real.is_dir();
        match std::fs::rename(&real, &kept) {
            Ok(()) => {
                for sfx in ["-wal", "-shm", ".wal", ".shm"] {
                    let _ = std::fs::rename(format!("{}{sfx}", real.display()), format!("{}{sfx}", kept.display()));
                }
                // A symlinked path must not dangle: the store engine creates its directory at
                // `path`, and through a dangling link that fails.
                if was_dir {
                    let _ = std::fs::create_dir_all(&real);
                }
                eprintln!(
                    "  ⛓ RESET: {reason} — the old chain's store is KEPT as {} (delete it when you no longer need it); syncing this chain from genesis.",
                    kept.display()
                );
            }
            Err(e) => {
                // Cannot move it (permissions, a read-only parent): the pre-g3 behaviour, so the
                // node is never stuck on another chain's blocks.
                eprintln!("  ⛓ RESET: {reason} — could not move the old store aside ({e}); clearing it and re-syncing from genesis.");
                let _ = std::fs::remove_dir_all(path);
                let _ = std::fs::remove_file(path);
                for sfx in ["-wal", "-shm", ".wal", ".shm"] {
                    let _ = std::fs::remove_file(format!("{path}{sfx}"));
                }
            }
        }
        // The one-shot heal marker refers to a store that is no longer at this path. Dropping it
        // keeps the two mechanisms from disagreeing about what is on disk.
        let _ = std::fs::remove_file(format!("{path}.healver"));
    }
    let _ = std::fs::write(&netid_path, &current);
    boot_trace(&format!("network-id reset: {reason} (store existed: {exists}) — now on '{current}'"));
}

/// v7.0.7 ONE-TIME store heal, RE-ARMED 2026-08-24 (see below). Stores built by the
/// v7.0.3–7.0.5 sync FRONTIER-STALL bug wedge at a chunk boundary (a Fatal parent-linkage
/// break — the operator's h≈393,265 "SPINE BREAK — STUCK") and do NOT self-heal in place:
/// a later fetch-ordering fix only prevents NEW wedges, it can't repair an already-corrupt
/// on-disk chain. So on the FIRST launch of a build carrying a given `HEAL_MARKER`, delete
/// the store once; the sync then rebuilds it clean. A tiny `.healver` marker next to the
/// store records that THIS marker's heal ran, so later launches skip it (never a repeat
/// wipe for the same marker). A store that was already clean simply re-syncs once — a
/// testnet-acceptable one-time cost, and the ONLY way to make "press U and it just works"
/// true for every node already carrying a wedged store.
///
/// **RE-ARMED 2026-08-24** (bumped `v7.1.49` → `v7.1.75`): the marker is a ONE-SHOT per
/// exact string, not a permanent "this class of bug can never recur" guarantee — any store
/// that already consumed the v7.1.49 heal (i.e. every node that's launched at least once
/// since that release) is now IMMUNE to a repeat wipe even if it picks up a NEW wedge from
/// a DIFFERENT bug, because `heal_wedged_store_once` only compares the marker file's
/// content to the CURRENT constant. Confirmed this actually happened: live-reproduced on
/// Epsilon (2026-08-24) against a shared root-owned store that HAD already been healed
/// under the old marker — a background reconciliation pass hit hundreds of consecutive
/// `[store] rejected height-index fork overwrite` entries in the h≈1.6–2.0M range (two
/// completely different, uncorrelated hashes for the same height, `existing=` vs
/// `incoming=`), with the sync frontier frozen and the live fetch loop timing out on 71%
/// of requests — the exact "SPINE BREAK — STUCK" signature, just at a different height and
/// from whichever of the many uncommitted skeleton/backfill passes (see
/// `project_sigil_sync_index_vs_body_gap_2026_08_18` memory — VCATCH v1/v2, the
/// height-1-index-conflict finding, several NOT-yet-fully-landed attempts) wrote a
/// conflicting entry into that store at some point after v7.1.49 shipped. The store's own
/// conflict-rejection logic (`block_store.rs::put_blocks_batch` — correctly refusing to
/// let ANY later response silently overwrite an already-indexed height, which is real
/// anti-fork protection) cannot distinguish "a malicious/forked peer" from "our own local
/// store wrote something wrong, once, from an in-development code path" — so once a bad
/// entry lands, by ANY mechanism, ever, the spine wedges at that exact height PERMANENTLY
/// and no amount of retrying a healthy, honest peer can ever recover it. This is NOT a fix
/// for whatever wrote the bad entry in the first place (that remains open — the skeleton/
/// backfill code has had multiple actively-evolving, sometimes-uncommitted-and-broken
/// attempts across the v7.1.30–v7.1.74 range; see the memory file above for the specifics
/// not yet fully closed) — it is the same "clear the landmine" recovery this project has
/// already shipped once, re-armed so it fires again for stores that picked up NEW damage
/// since the last time.
pub fn heal_wedged_store_once(path: &str) {
    // RE-ARMED 2026-08-27 (v7.1.75 -> v7.2.5). The marker is a ONE-SHOT per exact string,
    // so every store that has launched since v7.1.75 is immune to a repeat wipe even when
    // it picks up NEW damage — which is exactly what happened. Live: an operator's client
    // sat with `verified 30,250` while `fetched-to` ran to 120,000, across several restarts
    // and four releases. Honest headers for `30,250..40,250` arrived and completed in ~2 s
    // every time, and the store refused to splice them: a poisoned local seam that no
    // amount of refetching can repair, because the bad block is OURS.
    //
    // The bounded in-run self-heal (`rollback_frontier(4096)`, 3 attempts behind a 45 s
    // watchdog) only covers damage within ~12k blocks of the frontier. This covers the case
    // where it is deeper, or where the wedge survives restarts. The store re-syncs clean —
    // at the rates these clients reach that is a couple of minutes.
    const HEAL_MARKER: &str = "frontier-stall-heal-v7.2.5";
    let marker = format!("{path}.healver");
    if std::fs::read_to_string(&marker).map(|s| s.trim() == HEAL_MARKER).unwrap_or(false) {
        return; // already healed under THIS marker on a prior launch — leave the store alone
    }
    // The store may be a flux-db DIRECTORY or a file, plus WAL/SHM sidecars — clear them all.
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
    for sfx in ["-wal", "-shm", ".wal", ".shm"] {
        let _ = std::fs::remove_file(format!("{path}{sfx}"));
    }
    let _ = std::fs::write(&marker, HEAL_MARKER);
    boot_trace(&format!(
        "v7.1.75 one-time heal: cleared possibly-wedged store {path} (re-armed frontier-stall heal) — re-syncing from genesis"
    ));
}

pub fn light_boot_store_limit_bytes() -> u64 {
    if let Ok(raw) = std::env::var("SIGIL_TOP_BOOT_STORE_LIMIT_MB") {
        if let Ok(mb) = raw.trim().parse::<u64>() {
            return if mb == 0 { u64::MAX } else { mb.saturating_mul(1024 * 1024) };
        }
    }
    // v7.0.12: was 512 MiB (Windows) / 1.5 GiB (Linux) — FAR too low. A full-archive store is
    // several GB, so it ALWAYS exceeded the cap → the dashboard booted on a throwaway VOLATILE
    // store every launch → the sync NEVER persisted and re-synced from 0 on every update ("doesn't
    // resume"). 64 GiB opens the REAL persistent store for any realistic archive; the 20s
    // open-timeout still catches a genuinely-stuck open, and SIGIL_TOP_BOOT_STORE_LIMIT_MB=0
    // disables the cap entirely.
    64u64 * 1024 * 1024 * 1024
}

pub fn dir_size_capped(path: &str, cap: u64) -> std::io::Result<u64> {
    let root = std::path::Path::new(path);
    if !root.exists() {
        return Ok(0);
    }
    let meta = fs::metadata(root)?;
    if meta.is_file() {
        return Ok(meta.len());
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
                if total > cap {
                    return Ok(total);
                }
            }
        }
    }
    Ok(total)
}

pub fn oversized_store_for_light_boot(path: &str, want_sync: bool) -> Option<u64> {
    if want_sync || std::env::var("SIGIL_TOP_FORCE_STORE").is_ok() {
        return None;
    }
    let cap = light_boot_store_limit_bytes();
    if cap == u64::MAX {
        return None;
    }
    match dir_size_capped(path, cap) {
        Ok(bytes) if bytes > cap => Some(bytes),
        Ok(_) => None,
        Err(e) => {
            boot_trace(&format!("store size preflight failed for {path}: {e}"));
            None
        }
    }
}

/// Where a fallback store goes when the primary can't be opened: BESIDE the primary's real
/// location (symlinks resolved), as `<primary file name>.<kind>`, never in the system temp
/// dir. 10.4.36, after 2026-10-16: the temp fallback put a fresh full-chain re-sync on
/// Epsilon's 40 GB root disk (the primary was a symlink into the 80 TB array) and filled it
/// twice in one night; it also shared `/tmp/sigil-top-blocks.db` with an unrelated
/// sigil-top. Beside the primary, a fallback lives on the disk the user chose for blocks.
pub(crate) fn fallback_store_path(db_path: &str, kind: &str) -> std::path::PathBuf {
    let primary = std::path::Path::new(db_path);
    let real = std::fs::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sigil-top-blocks.db".to_string());
    let dir = real
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    dir.join(format!("{name}.{kind}"))
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut n = bytes as f64;
    let mut unit = 0usize;
    while n >= 1024.0 && unit + 1 < UNITS.len() {
        n /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{n:.1} {}", UNITS[unit])
    }
}

/// Open the light client's block store, healing/resetting as needed and falling
/// back through temp → volatile stores if the primary can't open. Extracted from
/// main.rs alongside the reset/heal/size-guard helpers it drives. Always marks the
/// `OpenProgress` finished on every exit path.
pub fn open_store_with_fallbacks(
    db_path: &str,
    want_sync: bool,
    progress: std::sync::Arc<block_store::OpenProgress>,
) -> Result<(block_store::BlockStore, Option<String>), String> {
    // Guarantee `finished` flips on EVERY exit path (Ok, an early Err, or the fallthrough
    // Ok at the bottom) without threading a mark_finished() call into each of this
    // function's several `return`s — the light-boot/oversized-store shortcut in particular
    // never touches `open_with_timeout_and_progress` at all, so nothing else would mark it.
    let result = open_store_with_fallbacks_inner(db_path, want_sync, progress.clone());
    progress.mark_finished();
    result
}

fn open_store_with_fallbacks_inner(
    db_path: &str,
    want_sync: bool,
    progress: std::sync::Arc<block_store::OpenProgress>,
) -> Result<(block_store::BlockStore, Option<String>), String> {
    // v7.0.7: heal a store wedged by the v7.0.3–7.0.5 frontier-stall bug (one-time, marked).
    reset_store_on_network_change(db_path);
    heal_wedged_store_once(db_path);
    let oversized_primary = oversized_store_for_light_boot(db_path, want_sync);
    boot_trace(&format!("opening block store path={db_path} mode=background want_sync={want_sync}"));
    let mut note: Option<String> = None;
    let mut store = if let Some(bytes) = oversized_primary {
        let volatile = std::env::temp_dir()
            .join(format!("sigil-top-light-{}.db", std::process::id()));
        let volatile_s = volatile.to_string_lossy().into_owned();
        boot_trace(&format!(
            "primary block store is {} bytes; skipping open and using volatile {volatile_s}",
            bytes
        ));
        match block_store::BlockStore::open(&volatile_s) {
            Ok(s) => {
                note = Some(format!(
                    "⚠ local store is {} on disk; dashboard started on a fresh light store. Use --sync or SIGIL_TOP_FORCE_STORE=1 to reopen it.",
                    human_bytes(bytes)
                ));
                s
            }
            Err(e) => return Err(format!("volatile block store unavailable after skipping oversized primary: {e}")),
        }
    } else {
        // v6→v7.0.19: a HANG opening the primary (foreign format) falls back after the
        // watchdog; 180s default so a legitimate multi-minute compaction isn't mistaken
        // for a hang (the v7.0.19 "sync reset to 0" incident).
        // v7.0.23 SIZE-AWARE: 180s was STILL too short once a real archive grew to ~14M
        // blocks — the watchdog abandoned a multi-GB store mid-open and silently restarted
        // the sync from genesis on an empty temp store (the operator's "spine reset to
        // 240k" incident). A fixed timeout can never scale with store size, so: a LARGE
        // store (>256 MB — hours of sync investment) is NEVER abandoned; we wait as long
        // as it takes (the engine's "opening local block store — mesh already dialing"
        // status + the dial-while-opening mesh make the wait visible and productive).
        // The 180s fallback remains only for SMALL stores, where a foreign/corrupt hang
        // is the likelier explanation and a re-sync is cheap.
        let open_timeout = std::env::var("SIGIL_TOP_OPEN_TIMEOUT_SECS")
            .ok().and_then(|v| v.parse::<u64>().ok())
            .unwrap_or_else(|| {
                const BIG_STORE_BYTES: u64 = 256 * 1024 * 1024;
                match dir_size_capped(db_path, BIG_STORE_BYTES) {
                    Ok(bytes) if bytes > BIG_STORE_BYTES => {
                        boot_trace(&format!("store is >{} bytes — open watchdog DISABLED (never abandon a big archive)", BIG_STORE_BYTES));
                        // wait for the open, however long — this also switches off the
                        // block store's own no-progress check (10.4.36)
                        block_store::OPEN_NEVER_ABANDON
                    }
                    _ => 180,
                }
            });
        match block_store::BlockStore::open_with_timeout_and_progress(db_path, open_timeout, Some(progress.clone())) {
            Ok(s) => s,
            Err(primary) => {
                boot_trace(&format!("primary store open failed/hung: {primary}"));
                let temp_path = fallback_store_path(db_path, "fallback");
                boot_trace(&format!("fallback store path={}", temp_path.display()));
                match block_store::BlockStore::open_with_timeout(temp_path.to_string_lossy().as_ref(), open_timeout) {
                    Ok(s) => {
                        note = Some(format!("⚠ primary block store unavailable ({primary}); using temp store"));
                        s
                    }
                    Err(temp_err) => {
                        let volatile = fallback_store_path(db_path, &format!("volatile-{}", std::process::id()));
                        match block_store::BlockStore::open_with_timeout(volatile.to_string_lossy().as_ref(), open_timeout) {
                            Ok(s) => {
                                note = Some(format!("⚠ block store fallback is volatile ({primary}; temp: {temp_err})"));
                                s
                            }
                            Err(volatile_err) => {
                                return Err(format!(
                                    "block store unavailable: primary={primary}; temp={temp_err}; volatile={volatile_err}"
                                ));
                            }
                        }
                    }
                }
            }
        }
    };
    boot_trace(&format!("block store opened best={} synced={} verified={}",
        store.best_height(), store.synced_to(), store.verified_to()));

    // v0.7.1/v0.56: aether shard bootstrap — Epsilon-server path, silently skipped elsewhere.
    let aether_dir = std::env::var("SIGIL_AETHER_DIR")
        .unwrap_or_else(|_| "/opt/orobit/sigil-data/db-epsilon/aether".to_string());
    if std::path::Path::new(&aether_dir).is_dir() {
        match block_store::sync_aether_to_fluxdb(&mut store, &aether_dir) {
            Ok(n) if n > 0 => {
                if note.is_none() {
                    note = Some(format!("⬇ Synced {n} blocks → flux-db (height {})", store.best_height()));
                }
            }
            Err(e) => crate::tlog!("[aether] {e}"),
            _ => {}
        }
    }
    Ok((store, note))
}

#[cfg(test)]
mod foreign_store_tests {
    use super::*;

    #[test]
    fn the_break_reason_is_recognised_and_ordinary_breaks_are_not() {
        assert!(is_foreign_chain_break("precheck failed: wrong network id: expected [115], got [116]"));
        assert!(!is_foreign_chain_break("parent linkage: hash mismatch"));
    }

    #[test]
    fn self_restart_is_interactive_only_wrong_chain_only_and_once() {
        let r = "precheck failed: wrong network id: expected [1], got [2]";
        assert!(should_self_restart(true, false, r));
        assert!(!should_self_restart(false, false, r), "headless full-sync must not restart");
        assert!(!should_self_restart(true, true, r), "never a second restart — no loops");
        assert!(!should_self_restart(true, false, "parent linkage: hash mismatch"), "ordinary corruption is not this case");
    }

    #[test]
    fn a_marked_store_is_cleared_on_the_next_launch_and_stamped_with_this_chain() {
        let dir = std::env::temp_dir().join(format!("sigil-foreign-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("blocks.db");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("data"), b"blocks of another chain").unwrap();
        let path = store.to_string_lossy().to_string();
        let current = String::from_utf8_lossy(&sigil_header::NETWORK_ID).trim().to_string();
        // the sidecar claims THIS chain (so the boot check alone would leave the store alone)…
        std::fs::write(format!("{path}.netid"), &current).unwrap();
        reset_store_on_network_change(&path);
        assert!(store.exists(), "a store that matches its sidecar is left completely alone");
        // …until a verify break proves otherwise:
        mark_store_foreign(&path);
        reset_store_on_network_change(&path);
        // sigil-g3: moved aside (never deleted), and an empty store directory is ready at `path`
        let kept = dir.join("blocks.db.foreign");
        assert_eq!(std::fs::read(kept.join("data")).unwrap(), b"blocks of another chain", "the old store is kept, intact");
        assert!(store.is_dir() && std::fs::read_dir(&store).unwrap().next().is_none(), "a fresh, empty store dir");
        assert_eq!(std::fs::read_to_string(format!("{path}.netid")).unwrap().trim(), current);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// sigil-g3 (2026-10-19): a chain reset keeps the old chain's store, named after it, at its
    /// REAL location — through a symlink (Viktor's node: ~/sigil-top-blocks.db -> the 80 TB
    /// array), the link keeps pointing where it did, so the new store grows on the array too.
    #[cfg(unix)]
    #[test]
    fn a_chain_reset_keeps_the_old_store_beside_its_real_location() {
        let base = std::env::temp_dir().join(format!("sigil-reset-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (array, home) = (base.join("array"), base.join("home"));
        std::fs::create_dir_all(array.join("sigil-top-blocks.db")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(array.join("sigil-top-blocks.db").join("data"), b"g2 blocks").unwrap();
        let link = home.join("sigil-top-blocks.db");
        std::os::unix::fs::symlink(array.join("sigil-top-blocks.db"), &link).unwrap();
        let path = link.to_string_lossy().to_string();
        std::fs::write(format!("{path}.netid"), "sigil-g2").unwrap();
        reset_store_on_network_change(&path);
        let current = String::from_utf8_lossy(&sigil_header::NETWORK_ID).trim().to_string();
        if current == "sigil-g2" {
            // same chain: untouched
            assert_eq!(std::fs::read(array.join("sigil-top-blocks.db").join("data")).unwrap(), b"g2 blocks");
        } else {
            let real_array = std::fs::canonicalize(&array).unwrap();
            assert_eq!(std::fs::read(real_array.join("sigil-top-blocks.db.sigil-g2").join("data")).unwrap(), b"g2 blocks", "kept, on the array");
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is still a link");
            assert_eq!(std::fs::canonicalize(&link).unwrap(), real_array.join("sigil-top-blocks.db"), "pointing where it did");
            assert!(!home.join("sigil-top-blocks.db.sigil-g2").exists(), "nothing landed beside the link on the small disk");
            assert_eq!(std::fs::read_to_string(format!("{path}.netid")).unwrap().trim(), current);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 10.4.36: a fallback store lands beside the primary's REAL location, never in the
    /// system temp dir — on 2026-10-16 the primary was a symlink from the small root disk
    /// into the big array, and the temp fallback filled the root disk.
    #[test]
    fn a_fallback_store_sits_beside_the_real_primary_not_in_temp() {
        let dir = std::env::temp_dir().join(format!("sigil-top-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let array = dir.join("array");
        let home = dir.join("home");
        std::fs::create_dir_all(array.join("sigil-top-blocks.db")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let link = home.join("sigil-top-blocks.db");
        std::os::unix::fs::symlink(array.join("sigil-top-blocks.db"), &link).unwrap();

        let fb = fallback_store_path(link.to_str().unwrap(), "fallback");
        let real_array = std::fs::canonicalize(&array).unwrap();
        assert_eq!(fb, real_array.join("sigil-top-blocks.db.fallback"));
        assert!(!fb.starts_with(std::fs::canonicalize(&home).unwrap()));

        // a primary that does not exist yet: beside the path as given
        let fresh = fallback_store_path(home.join("new.db").to_str().unwrap(), "volatile-7");
        assert_eq!(fresh, home.join("new.db.volatile-7"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_big_store_open_is_never_abandoned() {
        // the value sigil-top passes for a store over 256 MB is the block store's own
        // never-abandon marker, which also switches off its no-progress check
        assert!(block_store::OPEN_NEVER_ABANDON >= u64::MAX / 4);
        let dir = std::env::temp_dir().join(format!("sigil-top-patient-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("s.db");
        let s = block_store::BlockStore::open_with_timeout_and_progress(
            p.to_str().unwrap(),
            block_store::OPEN_NEVER_ABANDON,
            Some(block_store::OpenProgress::new()),
        );
        assert!(s.is_ok());
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
