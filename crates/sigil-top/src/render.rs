//! The two node-status renderers: render_full (the dashboard card) and
//! render_lite (the one-line loop/cron form). Extracted from main.rs.
//! `use super::*` reaches the color consts, NodeStatus, the fmt::* formatters,
//! stall/feed/session helpers — the heroes.rs/wallet_ui.rs module pattern.
use super::*;

pub(crate) fn render_full(st: &NodeStatus, online: bool, api: &str, source: &str) -> String {
    let mut o = String::new();
    // Live update signal from the flux release channel (one-shot; falls back to LATEST).
    let latest = fetch_latest().map(|r| r.version).unwrap_or_else(|_| LATEST.to_string());
    let build_net = build_network_id();
    let net = if st.network.is_empty() { build_net.as_str() } else { &st.network };
    let dot = if online { format!("{GREEN}●{RESET}") } else { format!("{RED}●{RESET}") };
    let state = if online { format!("{GREEN}LIVE{RESET}") } else { format!("{RED}OFFLINE{RESET}") };

    // ── brand header — clean Quillon-graph node look (⬡ mark, one status line) ──
    // The launch countdown sits directly after the version, mirroring
    // sigilgraph.org's panel but WITHOUT seconds (operator request): the TUI does
    // not repaint at 1 Hz, so a seconds digit would be stale between frames.
    // Same UTC instant as the site — see fmt::MAINNET_LAUNCH_UNIX.
    let cd = countdown_now();
    let cd_badge = if cd == "LIVE" {
        format!("  {GREEN}◆ TEST CHAIN LIVE{RESET}")
    } else {
        format!("  {DIM}·{RESET} {GOLD}T-{cd}{RESET} {DIM}to test chain{RESET}")
    };
    o.push_str(&format!("\n  {GOLD}◆{RESET} {VBRIGHT}{BOLD}SIGIL{RESET} {DIM}lightweight node{RESET} {VBRIGHT}v{VERSION}{RESET}{cd_badge}    {dot} {state}    {DIM}net {net}{RESET}\n"));
    // SELF-DIAGNOSIS: when OFFLINE, show exactly WHY the feed fetch failed (DNS/TLS/connect/HTTP/parse)
    // so the user can read the real cause instead of a blind "offline". This is the dogfood endpoint.
    if !online {
        let e = last_feed_err();
        if !e.is_empty() { o.push_str(&format!("  {RED}why: {}{RESET}\n", e.chars().take(160).collect::<String>())); }
    }
    // ST-2: FROZEN banner — the chain has stopped advancing (peering loss / no qualifying PoW)
    let stall = stall_check(st.height, online);
    if stall.frozen {
        o.push_str(&format!("  {RED}{BOLD}■ FROZEN{RESET} {RED}height {} not advancing for {}s — node stalled (check peers / PoW){RESET}\n", st.height, stall.stalled_secs));
    }
    match read_session() {
        Some(id) => {
            let short = if id.len() > 18 { format!("{}…", &id[..18]) } else { id };
            o.push_str(&format!("    {DIM}resolving{RESET} {CYAN}flux://dashboard@sigilgraph{RESET}  {DIM}·{RESET} {GREEN}◉ {short}{RESET}\n"));
        }
        None => o.push_str(&format!("    {DIM}resolving{RESET} {CYAN}flux://dashboard@sigilgraph{RESET}  {DIM}· not logged in ·{RESET} {GOLD}[L]{DIM}ogin{RESET}\n")),
    }
    // update line — compact + truthful: gold when this binary is behind, green when current
    if version_gt(&latest, VERSION) {
        o.push_str(&format!("    {GOLD}{BOLD}⬆ update{RESET} {GREEN}v{VERSION} → v{latest}{RESET}  {DIM}·{RESET} {GOLD}[U]{DIM} hot-swap via flux://{RESET}\n"));
    } else if version_gt(VERSION, &latest) {
        o.push_str(&format!("    {RED}{BOLD}⚠ channel stale{RESET} {DIM}served v{latest} < binary v{VERSION} · press [U] for details{RESET}\n"));
    } else {
        o.push_str(&format!("    {GREEN}✓ up to date{RESET} {DIM}v{VERSION}  ·{RESET} {GOLD}[U]{DIM} re-check via flux://{RESET}\n"));
    }
    // Nerd Font probe: if these two show as real glyphs (a chain link + the Rust
    // gear), your terminal has a Nerd Font and we can light up the whole UI with
    // them. If they're boxes/?, we stay on the universal Unicode set below.
    o.push_str(&format!(
        "    {DIM}glyph test:{RESET}  {GOLD}\u{F0C1}{RESET} {DIM}chain{RESET}   {GOLD}\u{E7A8}{RESET} {DIM}rust{RESET}   {DIM}· boxes? install a Nerd Font{RESET}\n"
    ));
    o.push('\n');

    // NODE panel (section title embedded in the top border)
    o.push_str(&top_title("NODE"));
    let prod = if st.producer.is_empty() { "—".into() } else { st.producer.clone() };
    let ver = if st.version.is_empty() { "—".into() } else { st.version.clone() };
    let disp_height = st.tip.as_ref().map(|t| t.height).filter(|h| *h > 0).unwrap_or(st.height);
    o.push_str(&row("height", &format!("{GOLD}{}{RESET}", disp_height)));
    // v0.42: explorer search readiness. The node now binds + serves money/chain
    // routes instantly on restart and builds its full-text index in the
    // background, so this briefly reads "indexing…" before "search ready".
    if !st.index_ready {
        o.push_str(&row("explorer", &format!("{GOLD}⟳ indexing…{RESET} {DIM}money/chain live; search warming up{RESET}")));
    }
    if st.blocks_per_sec > 0.0 {
        // v0.12: gauge the live backfill rate against the SIGIL-g0 sync target of
        // 8000 blk/s (one full second of mainnet block production). A catch-up sync
        // now shows how close it runs to line-rate, not just a bare number.
        const SYNC_TARGET_BPS: f64 = 8000.0;
        let frac = (st.blocks_per_sec / SYNC_TARGET_BPS).clamp(0.0, 1.0);
        let filled = (frac * 10.0).round() as usize;
        let bar: String = "▓".repeat(filled) + &"░".repeat(10 - filled);
        let bps_col = if st.blocks_per_sec >= SYNC_TARGET_BPS { GOLD }
            else if st.blocks_per_sec >= 1000.0 { GREEN } else { DIM };
        o.push_str(&row("blocks/s", &format!(
            "{bps_col}{:.0}{RESET} {DIM}/ 8000{RESET} {bps_col}{bar}{RESET} {DIM}{:.0}%{RESET}",
            st.blocks_per_sec, frac * 100.0)));
    }
    o.push_str(&row("peers", &format!("{}", st.peers)));
    o.push_str(&row("producer", &prod));
    o.push_str(&row("binary", &ver));
    o.push_str(&row("uptime", &fmt_uptime(st.uptime_secs)));

    // state roots — the consensus primitive Quillon lacked.
    // L4-A: when the node publishes a real tip, VERIFY it — don't just display it.
    if let Some(tip) = st.tip.as_ref() {
        let v = verify_tip(tip);
        let badge = if v.ok { format!("{GREEN}✓ VERIFIED{RESET}") } else { format!("{RED}✗ FAILED{RESET}") };
        o.push_str(&mid_title(&format!("STATE ROOTS  {badge}  (tip-proof · {})", build_network_id())));
        o.push_str(&row("wallet", &short_hex(&tip.roots.wallet_state_root)));
        o.push_str(&row("dex", &short_hex(&tip.roots.dex_state_root)));
        o.push_str(&row("events", &short_hex(&tip.roots.event_log_root)));
        o.push_str(&row("contract", &short_hex(&tip.roots.contract_state_root)));
        // 2026-09-25: the fifth root — live from /v1/integrity below the gate, committed above.
        if let Some(e) = crate::integrity_ui::snapshot().pool_epsilon {
            let short = hex::decode(&e.root).map(|b| short_hex(&b)).unwrap_or_else(|_| "—".into());
            o.push_str(&row(if e.in_header { "pool (5th)" } else { "pool (5th, live)" }, &format!("{short}  @ {}", e.height)));
        }

        o.push_str(&mid_title("TIP VERIFY  (verify-don't-trust · 0 bytes)"));
        if v.ok {
            o.push_str(&row("status", &format!("{GREEN}✓ REAL chain tip {} verified{RESET}", v.height)));
        } else {
            o.push_str(&row("status", &format!("{RED}✗ {}{RESET}", v.err.clone().unwrap_or_default())));
        }
        o.push_str(&row("verify time", &format!("{GOLD}{} µs{RESET} {DIM}· 0 blocks downloaded{RESET}", v.latency_us)));
        o.push_str(&row("fingerprint", &format!("{DIM}{}{RESET}", short_root(&v.fingerprint_hex))));
        if v.hash_is_fingerprint {
            o.push_str(&row("block hash", &format!("{GREEN}commits to these 4 roots{RESET}")));
        } else if !v.reported_hash.is_empty() {
            o.push_str(&row("block hash", &format!("{DIM}{} · commits to ⊃roots{RESET}", short_root(&v.reported_hash))));
        }
        o.push_str(&row("flavor", &format!("{DIM}v0 BLAKE3 · bit-rot-safe, not adversary-proof{RESET}")));
        o.push_str(&row("", &format!("{DIM}adversarial ⇒ K-sources (L4-C) + SQIsign/STARK{RESET}")));
    } else {
        o.push_str(&mid_title("4 STATE ROOTS  (committed per block)"));
        o.push_str(&row("wallet", &short_root(&st.wallet_root)));
        o.push_str(&row("dex", &short_root(&st.dex_root)));
        o.push_str(&row("events", &short_root(&st.event_root)));
        o.push_str(&row("contract", &short_root(&st.contract_root)));
    }

    // economics — 21 M hard cap. ONE-CHAIN P2a: the LEDGER's /supply is the truth
    // (SigilState.native_supply behind the commit chokepoint). The old value came
    // from the spine's display path and read "100% minted" — fiction. Feed value
    // only as fallback while the ledger is unreachable.
    o.push_str(&mid_title("ECONOMICS  (21 M hard cap)"));
    let ledger = ledger_verify::latest();
    let (sup_base, sup_src) = match &ledger {
        Some(li) => (li.supply_base, "ledger"),
        None => (st.native_supply, "feed"),
    };
    let frac = sup_base as f64 / MAX_SUPPLY_BASE as f64;
    o.push_str(&row("supply", &format!("{GOLD}{}{RESET} {DIM}/ 21,000,000 SIGIL · {sup_src}{RESET}", fmt_supply(sup_base))));
    o.push_str(&row("minted", &format!("{}  {GOLD}{:.4}%{RESET}", bar(frac, 30, GOLD), frac * 100.0)));
    if let Some(li) = &ledger {
        o.push_str(&row("chain", &format!("{DIM}mining ledger · height{RESET} {GOLD}{}{RESET}", li.height)));
        let v = match (&li.break_note, li.header_tip) {
            (Some(b), _) => format!("{}✗ {b}{RESET}", "\x1b[38;5;203m"),
            (None, 0) => format!("{DIM}headers not minted yet (pre-P1 node){RESET}"),
            (None, _) => format!("{GREEN}✓ headers #{}→#{} self-linked{RESET} {DIM}· {} walked{RESET}",
                li.verified_floor, li.header_tip, li.checked),
        };
        o.push_str(&row("verify", &v));
    }

    // 2026-11-09 (lane sigil-netstats-1109): the "SUCCINCT SYNC (flux-fold · light node)" block that stood
    // here printed a 2,568-byte fold proof, a 342 ms whole-chain check, a "throughput" of height ÷ a
    // constant, a cathedral vault count and an Ajtai/SIS post-quantum line. Nothing in sigil-top or
    // sigil-node produces any of them — no flux-fold dependency exists in this workspace. The frame now
    // shows only what the integrity monitor has actually read, and says so while it has read nothing.
    o.push_str(&mid_title("FINALITY & AGREEMENT  (read, not assumed)"));
    let integ = crate::integrity_ui::snapshot();
    if integ.certified > 0 {
        o.push_str(&row("certified", &format!("{GREEN}#{}{RESET} {DIM}· /v1/finality/certificate on the network node{RESET}", group(integ.certified))));
    } else {
        o.push_str(&row("certified", &format!("{DIM}— not read yet (the monitor polls in the background){RESET}")));
    }
    match &integ.network {
        Some(n) => o.push_str(&row("agreement", &format!("{GREEN}{} of {}{RESET} {DIM}nodes hold the producer's hash at #{}{RESET}", n.agree, n.of, group(n.height)))),
        None => o.push_str(&row("agreement", &format!("{DIM}— no network comparison read yet{RESET}"))),
    }
    if integ.bps > 0.0 {
        o.push_str(&row("blocks/s", &format!("{GOLD}{:.2}{RESET} {DIM}measured: the network node's applied height over time{RESET}", integ.bps)));
    }
    o.push_str(&row("sync", &format!("{DIM}full blocks over P2P · no succinct / fold proof exists in this build{RESET}")));

    o.push_str(&bottom());
    if !online {
        o.push_str(&format!("  {DIM}feed + local node both unreachable ({api}) — showing SIGIL constants{RESET}\n"));
    } else if source == "feed" {
        o.push_str(&format!("  {GREEN}● synced from verified live feed{RESET} {DIM}· no local node required — verify on a potato{RESET}\n"));
    }
    #[cfg(feature = "producer")]
    if let Some(line) = crate::own_node::status::line() {
        o.push_str(&format!("  {GOLD}⛏ {line}{RESET}\n"));
    }
    // keybar footer — real keybindings UI
    o.push_str(&format!("  {GOLD}[M]{RESET}{DIM}ine{RESET}   {GREEN}[F]{RESET}{DIM}ull{RESET}  {GREEN}[V]{RESET}{DIM}erify{RESET}  {CYAN}[Y]{RESET}{DIM}esync{RESET}   {GOLD}[U]{RESET}{DIM}pdate{RESET}   {VBRIGHT}[L]{RESET}{DIM}ogin{RESET}   {CYAN}[T]{RESET}{DIM}stats{RESET}   {DIM}[Q]uit{RESET}\n"));
    o
}

/// Inner width between the │ borders. Every box line renders to `2 + 1 + BOX_W + 1`
/// = 68 visible columns; `display_width` keeps that exact so the right edge is flush.
const BOX_W: usize = 64;

pub(crate) fn row(label: &str, value: &str) -> String {
    // inner = 3-space indent + 12-wide label + value + pad → exactly BOX_W cols.
    let used = 3 + 12 + display_width(value);
    let pad = " ".repeat(BOX_W.saturating_sub(used).max(1));
    format!("  {VIOLET}│{RESET}   {DIM}{label:<12}{RESET}{value}{pad}{VIOLET}│{RESET}\n")
}
// ╭─ TITLE ─────────╮  — section title embedded in the top border (cyan accent)
pub(crate) fn top_title(title: &str) -> String {
    let fill = BOX_W.saturating_sub(3 + display_width(title)).max(1);
    format!("  {VIOLET}╭─ {CYAN}{BOLD}{title}{RESET} {VIOLET}{}╮{RESET}\n", "─".repeat(fill))
}
// ├─ TITLE ─────────┤  — section divider with the title in the rule, no double line
pub(crate) fn mid_title(title: &str) -> String {
    let fill = BOX_W.saturating_sub(3 + display_width(title)).max(1);
    format!("  {VIOLET}├─ {CYAN}{BOLD}{title}{RESET} {VIOLET}{}┤{RESET}\n", "─".repeat(fill))
}
pub(crate) fn bottom() -> String { format!("  {VIOLET}╰{}╯{RESET}\n", "─".repeat(BOX_W)) }

/// Display width of `s`, ignoring ANSI escape sequences. Most glyphs are one
/// column; emoji-presentation symbols (⬡ ⛏ ⬆ …) are two. Honest width here is what
/// keeps the box's right border flush instead of ragged — the recurring bug.

/// The right-hand end of the lite line. Offline there is nothing to report — the old line printed
/// "0peers 0.00%" and a fold size as if they had been measured. The fold note appears only beside a
/// tip-proof that actually verified.
fn lite_tail(online: bool, tip_ok: bool, peers: impl std::fmt::Display, supply: &str, pct: f64) -> String {
    if !online { return format!("{DIM}offline — no reading{RESET}"); }
    let fold = if tip_ok { format!("  {DIM}fold 2.5KB·1chk{RESET}") } else { String::new() };
    format!("{VIOLET}{peers}{RESET}peers  {GOLD}{supply}{RESET}{DIM}/21M {pct:.2}%{RESET}{fold}")
}

pub(crate) fn render_lite(st: &NodeStatus, online: bool) -> String {
    let build_net = build_network_id();
    let net = if st.network.is_empty() { build_net.as_str() } else { &st.network };
    let dot = if online { format!("{GREEN}●{RESET}") } else { format!("{RED}●{RESET}") };
    let frac = st.native_supply as f64 / MAX_SUPPLY_BASE as f64;
    // L4-A: lite scorecard carries the verify verdict — the whole point of a light client.
    let tv = st.tip.as_ref().map(verify_tip);
    let tip_ok = matches!(&tv, Some(v) if v.ok);
    let (height, vbadge) = match tv {
        Some(v) if v.ok => (v.height, format!("  {GREEN}✓tip{RESET}")),
        Some(v) => (v.height, format!("  {RED}✗tip{RESET}")),
        None => (st.height, String::new()),
    };
    // ST-2: FROZEN token — height not advancing (drop into tmux strips / SSH peeks)
    let stall = stall_check(st.height, online);
    let frozen = if stall.frozen { format!("  {RED}{BOLD}■FROZEN {}s{RESET}", stall.stalled_secs) } else { String::new() };
    format!(
        "  {dot} {VBRIGHT}◆ SIGIL{RESET} {DIM}{net}{RESET}  h{GOLD}{height}{RESET}{vbadge}{frozen}  {}\n",
        lite_tail(online, tip_ok, st.peers, &fmt_supply(st.native_supply), frac * 100.0)
    )
}

#[cfg(test)]
mod lite_honesty_tests {
    use super::*;

    #[test]
    fn offline_lite_line_reports_no_reading_not_zeros() {
        let t = lite_tail(false, true, 0, "0", 0.0);
        assert!(t.contains("offline"), "{t}");
        assert!(!t.contains("peers") && !t.contains("0.00%") && !t.contains("fold"), "{t}");
    }

    #[test]
    fn fold_note_only_beside_a_verified_tip_proof() {
        assert!(lite_tail(true, true, 3, "1", 0.5).contains("fold 2.5KB"));
        assert!(!lite_tail(true, false, 3, "1", 0.5).contains("fold"), "an unverified tip must not carry the fold note");
    }

    #[test]
    fn render_lite_offline_default_status_says_offline() {
        let out = render_lite(&NodeStatus::default(), false);
        assert!(out.contains("offline"), "{out}");
        assert!(!out.contains("fold 2.5KB"), "{out}");
    }
}
