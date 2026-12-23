// LANE-U item 3: UI heroes/cards extracted from main.rs (pure move, no behavior change).
// A child module so `use super::*` reaches main.rs's private helpers/consts/App.
#![allow(clippy::too_many_lines)]
use super::*;

/// LANE-B v0.50: the SIGIL rune drawing itself line-by-line then fading — a floating
/// overlay band, NOT a fullscreen splash. The envelope (draw-on → hold → fade) is
/// driven by ELAPSED TIME, not raw frame count, so it looks identical at the 33 ms
/// (*nix) and 66 ms (legacy-conhost Windows) render cadences. CP437-safe by
/// construction: only light box-drawing (┌─┐│└┘├┤┬┴) + block elements (█▓▒░) +
/// ASCII, every string also run through `sa()` and the global ascii pass as a
/// belt-and-suspenders. Never reads input; the event loop is untouched.
pub(crate) fn draw_rune_band(f: &mut Frame, app: &App, area: Rect, start: Instant, until: Instant) {
    // The sigil itself — pure CP437-safe glyphs.
    const RUNE: [&str; 7] = [
        "    ┌───────┴───────┐    ",
        "    │  ░▒▓█████▓▒░  │    ",
        "    ├──┐  ▓███▓  ┌──┤    ",
        "    │  └──┐███┌──┘  │    ",
        "    ├──┘  ▒███▒  └──┤    ",
        "    │  ░▒▓█████▓▒░  │    ",
        "    └───────┬───────┘    ",
    ];
    let n = RUNE.len();

    // ── time envelope ────────────────────────────────────────────────────────
    let total = until.saturating_duration_since(start).as_secs_f64().max(0.001);
    let progress = (Instant::now().saturating_duration_since(start).as_secs_f64() / total)
        .clamp(0.0, 1.0);
    // draw-on over the first 40% (top→bottom), full hold to 72%, then fade out.
    let revealed = if progress >= 0.40 { n }
        else { (((progress / 0.40) * n as f64).ceil() as usize).clamp(1, n) };
    let glyph_col = if progress < 0.72 {
        C_VBRIGHT
    } else {
        // lerp brand-violet → obsidian so the rune dissolves into the background.
        let fde = ((progress - 0.72) / 0.28).clamp(0.0, 1.0);
        let lerp = |a: u32, b: u32| (a as f64 * (1.0 - fde) + b as f64 * fde) as u8;
        Color::Rgb(lerp(0xc8, 0x10), lerp(0xb6, 0x10), lerp(0xff, 0x1e))
    };

    // ── content: a version/alive banner line + the revealed rune lines ─────────
    let update_avail = version_gt(&app.latest, VERSION);
    let pulse = ["░", "▒", "▓", "█", "▓", "▒"][(app.rune_frame as usize) % 6];
    let mut lines: Vec<Line> = Vec::with_capacity(n + 1);
    if update_avail {
        lines.push(Line::from(vec![
            Span::styled(sa(format!("{pulse} ")), Style::default().fg(C_GOLD)),
            Span::styled("SIGIL ", Style::default().fg(C_VBRIGHT).add_modifier(Modifier::BOLD)),
            Span::styled(sa(format!("⬆ v{} ", app.latest)),
                Style::default().fg(C_NEON_GOLD).add_modifier(Modifier::BOLD)),
            Span::styled(sa("— [U]"), Style::default().fg(C_GOLD)),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::styled(sa(format!("{pulse} ")), Style::default().fg(C_DIM)),
            Span::styled("SIGIL", Style::default().fg(C_VBRIGHT).add_modifier(Modifier::BOLD)),
            Span::styled("  still alive", Style::default().fg(C_DIM)),
        ]));
    }
    for (i, art) in RUNE.iter().enumerate() {
        if i < revealed {
            lines.push(Line::from(Span::styled(sa(*art),
                Style::default().fg(glyph_col).add_modifier(Modifier::BOLD))));
        } else {
            lines.push(Line::from(""));
        }
    }

    // ── floating band geometry — centered, upper portion, never full screen ────
    let bw = 40u16.min(area.width.max(1));
    let bh = ((n as u16) + 3).min(area.height.max(1)); // banner + rune + 2 border
    let bx = area.x + area.width.saturating_sub(bw) / 2;
    let by = area.y + area.height.saturating_sub(bh) / 4;
    let band = Rect { x: bx, y: by, width: bw, height: bh };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(if ui_ascii() { BorderType::Plain } else { BorderType::Rounded })
        .border_style(Style::default().fg(glyph_col))
        .style(Style::default().bg(C_BG));
    f.render_widget(Clear, band); // float above whatever tab is live
    f.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .block(block),
        band,
    );
}

/// LANE-U v0.67: the first-launch welcome modal — a centered card with a bold SIGIL emblem and a
/// GIANT M prompt to start mining. CP437-safe by construction: only full-block (█) + light-box glyphs
/// (the operator console renders nothing fancier), every string also run through `sa()`.
pub(crate) fn draw_welcome_modal(f: &mut Frame, area: Rect) {
    let w: u16 = 60.min(area.width.saturating_sub(2));
    let h: u16 = 22.min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let modal = Rect { x, y, width: w, height: h };
    f.render_widget(Clear, modal); // punch a hole over the dashboard

    let g = |t: &str, c: Color| Line::from(Span::styled(sa(t), Style::default().fg(c).add_modifier(Modifier::BOLD)));
    let mut lines: Vec<Line> = vec![
        Line::from(""),
        // SIGIL emblem — a full-block diamond (CP437-safe)
        g("        ███        ", C_NEON_CYAN),
        g("      ███████      ", C_NEON_CYAN),
        g("    ███████████    ", C_VBRIGHT),
        g("      ███████      ", C_NEON_PINK),
        g("        ███        ", C_NEON_PINK),
        g("      S I G I L      ", C_NEON_CYAN),
        Line::from(""),
        // GIANT M (full-block) beside the call-to-action label
        g("   █     █   start", C_NEON_GOLD),
        g("   ██   ██   earning", C_NEON_GOLD),
        g("   █ █ █ █   SIGIL", C_NEON_GOLD),
        g("   █  █  █   on this", C_NEON_GOLD),
        g("   █     █   computer", C_NEON_GOLD),
        Line::from(""),
        Line::from(vec![
            Span::styled(sa("  press "), Style::default().fg(C_DIM)),
            Span::styled(" M ", Style::default().bg(C_NEON_GOLD).fg(C_BG).add_modifier(Modifier::BOLD)),
            Span::styled(sa(" to start mining — "), Style::default().fg(C_NEON_GREEN).add_modifier(Modifier::BOLD)),
            Span::styled(sa("your node starts by itself"), Style::default().fg(C_DIM)),
        ]),
        Line::from(vec![
            Span::styled(sa("  press "), Style::default().fg(C_DIM)),
            Span::styled(" P ", Style::default().bg(C_NEON_GOLD).fg(C_BG).add_modifier(Modifier::BOLD)),
            Span::styled(sa(" to choose the wallet your coins go to"), Style::default().fg(C_DIM)),
        ]),
        Line::from(Span::styled(sa("        any other key to skip"), Style::default().fg(C_DIM))),
    ];
    lines.truncate(h.saturating_sub(2) as usize);
    let card = card_block(" ◇ WELCOME TO SIGIL", C_NEON_CYAN)
        .border_style(Style::default().fg(C_NEON_CYAN))
        .style(Style::default().bg(C_BG));
    f.render_widget(
        Paragraph::new(lines).alignment(ratatui::layout::Alignment::Center).block(card),
        modal,
    );
}

/// v7.1.28: live WAL-replay progress while the block store opens — a floating overlay
/// (same pattern as the welcome modal / rune band above) so a large archive shows REAL
/// movement instead of the old static "still opening (compaction) — press again" toast,
/// which looked identical whether the open was 1% or 99% done. Draws only while
/// `app.open_progress` reports work actually in flight (`total > 0` and not yet
/// finished) — a fresh/small store with no WAL to replay opens instantly and this never
/// flashes at all.
pub(crate) fn draw_store_open_overlay(f: &mut Frame, app: &App, area: Rect) {
    let (consumed, total, finished) = app.open_progress.snapshot();
    if finished || total == 0 {
        return;
    }
    let pct = ((consumed as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
    let w: u16 = 56.min(area.width.saturating_sub(2));
    let h: u16 = 5.min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let modal = Rect { x, y, width: w, height: h };
    f.render_widget(Clear, modal); // punch a hole over the dashboard, same as the welcome modal

    let card = card_block(" \u{23f3} OPENING BLOCK STORE", C_NEON_GOLD)
        .border_style(Style::default().fg(C_NEON_GOLD))
        .style(Style::default().bg(C_BG));
    let inner = card.inner(modal);
    f.render_widget(card, modal);

    let [label_area, gauge_area, hint_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            sa(&format!(
                "replaying write-ahead log \u{2014} {} / {}",
                human_bytes(consumed),
                human_bytes(total)
            )),
            Style::default().fg(C_DIM),
        ))),
        label_area,
    );
    f.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(C_NEON_GOLD).bg(C_BG))
            .ratio(pct / 100.0)
            .label(format!("{pct:.0}%")),
        gauge_area,
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            sa("large archives take real time \u{2014} the mesh is already dialing in the background"),
            Style::default().fg(C_DIM),
        ))),
        hint_area,
    );
}

/// The original node dashboard, now the [1] Node tab body.
pub(crate) fn draw_node_body(f: &mut Frame, app: &App, body_area: ratatui::layout::Rect) {
    let body_h = Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)])
        .spacing(1)  // v0.33.2: breathing room so the two columns don't fuse at the border
        .split(body_area);
    let (left_area, right_area) = (body_h[0], body_h[1]);

    let left_v = Layout::vertical([
        Constraint::Length(6), // Node
        Constraint::Length(6), // StateRoots
        Constraint::Length(6), // DATA INTEGRITY (2026-09-17: our hash vs the network's, exact)
        Constraint::Length(6), // Network (L-F 0.77.5: supply + produced blocks + SIGIL/s)
        Constraint::Length(9), // Kristensen K-gauge
        Constraint::Min(0),    // spacer (v0.36.1: MINING promoted to a top hero band)
    ])
    .split(left_area);

    f.render_widget(render_node_card(app), left_v[0]);
    f.render_widget(render_state_roots(app), left_v[1]);
    f.render_widget(crate::integrity_ui::render_card(app), left_v[2]);
    f.render_widget(render_supply(app), left_v[3]);
    f.render_widget(crate::kgauge_ui::render_kgauge_card(app), left_v[4]);

    // 2026-09-17 (Viktor): the CORTEX MCP card is gone. It showed a hardcoded agent registry
    // ("top DeepSeek V4 Pro") and ran a workspace optimizer against a path that only exists
    // on the build box — nothing a node operator can use, and it read as "SIGIL is coded by
    // DeepSeek". The rows go to the block stream.
    let right_v = Layout::vertical([Constraint::Length(5), Constraint::Length(5), Constraint::Min(0)])
        .spacing(1)
        .split(right_area);
    f.render_widget(render_security(app), right_v[0]);
    f.render_widget(render_fleet_card(app), right_v[1]);
    f.render_widget(render_block_stream(app), right_v[2]);
}

/// v0.33.2 BOLD NEON card: rounded obsidian card with a bright neon title chip glowing in
/// the accent color, and a border tinted toward the accent instead of flat grey. The title
/// is a filled chip (` ◆ NODE `) so it reads as a label, not glued to the corner.
pub(crate) fn card_block(title: &str, color: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        // v0.33.5: light box-drawing (┌─┐│└┘) IS in CP437 → renders on classic raster conhost;
        // heavy/rounded corners are NOT and showed as `?`. Use Plain on ascii consoles, Rounded
        // on rich terminals (Windows Terminal / VS Code / *nix) where it's prettier.
        .border_type(if ui_ascii() { BorderType::Plain } else { BorderType::Rounded })
        .padding(Padding::horizontal(1))
        .title(Line::from(vec![
            Span::styled(format!("{} ", title.trim_start()),
                Style::default().bg(color).fg(C_BG).add_modifier(Modifier::BOLD)),
        ]))
        .border_style(Style::default().fg(color))
        .style(Style::default().bg(C_BG))
}

pub(crate) fn render_header(app: &App) -> Paragraph<'static> {
    let live = app.online;
    // v0.33.2: loud neon brand block + a filled status banner pill.
    let status = if live { banner("◆ LIVE", C_NEON_GREEN) } else { banner("✕ OFFLINE", C_NEON_PINK) };
    let update = if version_gt(&app.latest, VERSION) {
        Span::styled(format!("   ⬆ UPDATE v{} [U]", app.latest),
            Style::default().fg(C_NEON_GOLD).add_modifier(Modifier::BOLD))
    } else {
        Span::raw("")
    };
    let line = Line::from(vec![
        Span::styled(" ◇ SIGIL ", Style::default().bg(C_NEON_CYAN).fg(C_BG_HEAD).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" v{}", VERSION), Style::default().fg(C_NEON_CYAN).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {}", short_rev()), Style::default().fg(C_INK)),
        Span::styled(format!(" · {} ", app.st.network), Style::default().fg(C_DIM)),
        status,
        Span::styled("  uptime ", Style::default().fg(C_DIM)),
        Span::styled(fmt_uptime(app.st.uptime_secs), Style::default().fg(C_CYAN)),
        Span::styled("  ·  net height ", Style::default().fg(C_DIM)),
        val(group(app.target_height)),
        update,
    ]);
    Paragraph::new(line).style(Style::default().bg(C_BG_HEAD))
}

pub(crate) fn render_node_card(app: &App) -> Paragraph<'static> {
    let st = &app.st;
    let producer = if st.producer.is_empty() { "—".to_string() } else { st.producer.clone() };
    let lines = vec![
        Line::from(vec![
            dim("height  "), Span::styled(group(st.height), Style::default().fg(C_GOLD).add_modifier(Modifier::BOLD)),
            dim("   peers "), Span::styled(group(st.peers), Style::default().fg(if st.peers > 0 { C_NEON_GREEN } else { C_RED }).add_modifier(Modifier::BOLD)),
        ]),
        // v5.0.0 camera tag: SIGIL's PoW is BLAKE4 (Viktor's fn) — unmistakable filled chip
        // right under the height line. NEVER labeled BLAKE3 on screen.
        Line::from(vec![
            Span::styled(" BLAKE4 PoW ", Style::default().bg(C_NEON_PINK).fg(C_BG).add_modifier(Modifier::BOLD)),
            dim("  "), Span::styled("⚡ succinct-sync", Style::default().fg(C_NEON_CYAN).add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![ dim("producer "), Span::styled(producer, Style::default().fg(C_CYAN)) ]),
        Line::from(vec![
            dim("reward  "), Span::styled(reward_text(st.reward_sig), Style::default().fg(C_GREEN)), dim(" SIGIL/blk"),
            dim("   uptime "), Span::raw(fmt_uptime(st.uptime_secs)),
        ]),
    ];
    Paragraph::new(lines).block(card_block(" ◆ NODE", C_NEON_GREEN))
}

pub(crate) fn render_state_roots(app: &App) -> Paragraph<'static> {
    let (badge, lat_str) = match &app.verify {
        Some(v) if v.ok => (
            Span::styled(" VERIFIED ", Style::default().bg(C_GREEN).fg(Color::Rgb(0x0a,0x0a,0x14)).add_modifier(Modifier::BOLD)),
            format!(" BLAKE4 · {}µs", v.latency_us),
        ),
        Some(_) => (Span::styled(" FAILED ", Style::default().bg(C_RED).fg(Color::Rgb(0x0a,0x0a,0x14)).add_modifier(Modifier::BOLD)), String::new()),
        None => (Span::styled(" WAITING ", Style::default().bg(C_DIM).fg(Color::Rgb(0x0a,0x0a,0x14))), String::new()),
    };
    let (wallet, dex, event, contract) = if let Some(t) = app.st.tip.as_ref() {
        (short_hex(&t.roots.wallet_state_root), short_hex(&t.roots.dex_state_root),
         short_hex(&t.roots.event_log_root), short_hex(&t.roots.contract_state_root))
    } else { ("—".into(), "—".into(), "—".into(), "—".into()) };
    // 2026-09-25: the FIFTH root. `pool*` = live from /v1/integrity, not yet in the header
    // (below the 27,000,000 gate); `pool` = committed. Both are the same 32 bytes the
    // producer will sign at the gate — see integrity_ui for the equal-height comparison.
    let mut l1 = vec![badge, Span::styled(lat_str, Style::default().fg(C_DIM))];
    if let Some(e) = crate::integrity_ui::snapshot().pool_epsilon {
        let short = hex::decode(&e.root).map(|b| short_hex(&b)).unwrap_or_else(|_| "—".into());
        l1.push(dim(if e.in_header { "  pool " } else { "  pool* " }));
        l1.push(Span::raw(short));
    }
    let lines = vec![
        Line::from(l1),
        Line::from(vec![ dim("wallet "), Span::raw(wallet), dim("  dex "), Span::raw(dex) ]),
        Line::from(vec![ dim("events "), Span::raw(event), dim("  contract "), Span::raw(contract) ]),
    ];
    Paragraph::new(lines).block(card_block(" ◈ STATE ROOTS", C_GOLD))
}

pub(crate) fn render_supply(app: &App) -> Paragraph<'static> {
    let supply = app.st.native_supply;
    let frac = if MAX_SUPPLY_BASE > 0 { (supply as f64 / MAX_SUPPLY_BASE as f64).clamp(0.0, 1.0) } else { 0.0 };
    // L-F 0.77.5: restore the NETWORK stats that vanished with the v0.64.2
    // ONE-GRAPH cut (it pointed "network graph: Node tab [1]" at a tab that
    // never got them). Produced blocks = chain height; emission = bps × the
    // feed's live per-block reward (fractional after halvings — NEVER a
    // hardcoded 5, see sigil-emission block_reward_time). reward_sig == 0.0
    // means an old feed → show blk/s but keep emit honest with "—".
    let bps = app.st.blocks_per_sec.max(0.0);
    let height = app.st.tip.as_ref().map(|t| t.height).filter(|h| *h > 0).unwrap_or(app.st.height);
    let reward = app.st.reward_sig;
    let emit_line = if bps > 0.0 && reward > 0.0 {
        Line::from(vec![
            dim("emit "),
            Span::styled(format!("{:.1} SIGIL/s", bps * reward), Style::default().fg(C_NEON_CYAN).add_modifier(Modifier::BOLD)),
            dim(format!("   reward {} SIGIL/blk", fmt_reward(reward))),
        ])
    } else if bps > 0.0 {
        Line::from(vec![dim("emit "), Span::styled("—", Style::default().fg(C_DIM)), dim("  (feed carries no reward yet)")])
    } else {
        Line::from(vec![dim("emit "), Span::styled("0 SIGIL/s", Style::default().fg(C_DIM)), dim("  · no block production seen")])
    };
    let lines = vec![
        Line::from(vec![
            val(fmt_supply(supply)),
            dim(" / 21,000,000   "),
            Span::styled(format!("{:.2}%", frac * 100.0), Style::default().fg(C_NEON_CYAN).add_modifier(Modifier::BOLD)),
        ]),
        Line::from(neon_bar(frac, 34, C_NEON_GOLD)),
        Line::from(vec![
            dim("produced "),
            Span::styled(group(height), Style::default().fg(C_GOLD).add_modifier(Modifier::BOLD)),
            dim(" blocks   "),
            Span::styled(format!("{:.0} blk/s", bps), Style::default().fg(C_VBRIGHT).add_modifier(Modifier::BOLD)),
        ]),
        emit_line,
    ];
    Paragraph::new(lines).block(card_block(" ⬣ NETWORK · SUPPLY", C_NEON_GOLD))
}

/// L-F: reward formatting — whole numbers print bare ("5"), fractional halved
/// rewards keep their precision ("2.5", "1.25").
fn fmt_reward(r: f64) -> String {
    if (r.fract()).abs() < f64::EPSILON { format!("{:.0}", r) } else { format!("{}", r) }
}

/// The MEASURED reward per block from the feed (supply delta ÷ height delta), or "—" before the
/// feed has one. Was a hardcoded "5" until 2026-10-19 (real g3 value ≈ 0.01).
pub(crate) fn reward_text(r: f64) -> String {
    if r > 0.0 { fmt_reward(r) } else { "—".to_string() }
}





pub(crate) fn render_security(app: &App) -> Paragraph<'static> {
    let k = app.eclipse_k;
    let agreed = app.eclipse_sources.iter().filter(|(_, b)| *b).count();
    let total = app.eclipse_sources.len().max(1);
    // v0.7.5: Real SQIsign status from tip verification
    let pq = app.verify.as_ref().map(|v| v.sqisign_available).unwrap_or(false);
    let sig_verified = app.verify.as_ref().map(|v| v.ok).unwrap_or(false);
    let sig_line = if sig_verified && pq {
        Line::from(vec![
            dim("sig "), Span::styled("SQIsign ✓", Style::default().fg(C_GREEN).add_modifier(Modifier::BOLD)),
            dim("  "), Span::styled("PQ-verified · 177B", Style::default().fg(C_VBRIGHT)),
        ])
    } else if sig_verified {
        Line::from(vec![
            dim("sig "), Span::styled("BLAKE4 ✓", Style::default().fg(C_GREEN).add_modifier(Modifier::BOLD)),
            dim("  "), Span::styled(if pq { "SQIsign ready" } else { "SQIsign gated" }, Style::default().fg(C_DIM)),
        ])
    } else if app.verify.is_some() {
        Line::from(vec![
            dim("sig "), Span::styled("FAILED", Style::default().fg(C_RED).add_modifier(Modifier::BOLD)),
            dim("  "), Span::styled("tip verification failed", Style::default().fg(C_RED)),
        ])
    } else {
        Line::from(vec![
            dim("sig "), Span::styled("waiting", Style::default().fg(C_DIM)),
            dim("  "), Span::styled("no tip received yet", Style::default().fg(C_DIM)),
        ])
    };
    // v0.7.5: Real eclipse probability — computed from actual K, not hardcoded 0.30
    let p_eclipse = if k > 0 { 0.30_f64.powi(k as i32) } else { 1.0 };
    let eclipse_line = if k > 0 {
        Line::from(vec![
            dim("eclipse "), Span::styled(format!("K={}", k), Style::default().fg(C_VBRIGHT).add_modifier(Modifier::BOLD)),
            dim("  agree "), Span::styled(format!("{}/{}", agreed, total),
                Style::default().fg(if agreed >= k as usize { C_GREEN } else if agreed > 0 { C_GOLD } else { C_RED })),
            dim(format!("  P={:.1e}", p_eclipse)),
        ])
    } else {
        Line::from(vec![
            dim("eclipse "), Span::styled("K=0", Style::default().fg(C_RED).add_modifier(Modifier::BOLD)),
            dim("  "), Span::styled("no independent sources — measuring…", Style::default().fg(C_DIM)),
        ])
    };
    let lines = vec![
        eclipse_line,
        sig_line,
        Line::from(vec![
            dim("verify "), Span::styled(format!("{}µs", app.sync_us), Style::default().fg(C_CYAN)),
            dim(if sig_verified { "  ✓ tip proven" } else { "  awaiting proof" }),
        ]),
    ];
    Paragraph::new(lines).block(card_block(" ✶ SECURITY", C_VBRIGHT))
}
