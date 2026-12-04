//! [E] — this computer's miner name (10.8.3, 2026-12-04; Viktor: "also make it so i can edit the miners name").
//!
//! Every mining request carries a name (`&rig=` on the challenge), and the network shows it beside the coins it
//! credits ("Mining credit · cs30067.seedhost-3760220"). Until now that name was the computer's hostname plus the
//! process number: it changed at every start and could not be chosen. Now the owner names the miner:
//!   * in the screen: [E] on the Mining tab, type the name, Enter (an empty name goes back to automatic);
//!   * from a shell: `sigil-top miner-name` shows it, `sigil-top miner-name <name>` sets it, `--reset` clears it.
//! The name is kept in `<home>/.flux/sigil-mine-rig-name` and used from the next mining request, no restart.
//! `SIGIL_RIG_ID` in the environment still wins (an operator naming a farm). Letters, digits, `.`, `-` and `+` are
//! kept, anything else becomes `-`, at most 24 characters: the rule the pool already enforces, so a chosen name is
//! never refused. One name per mining computer: two miners with one name share the pool's per-miner difficulty state.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::console_glyphs::sa;
use crate::heroes::card_block;
use crate::tabs_ui::dim;
use crate::App;
use crate::{C_BG, C_NEON_CYAN, C_NEON_GOLD, C_NEON_GREEN};

const INPUT_MAX: usize = 60;

// ── where it is kept ─────────────────────────────────────────────────────────────────────

pub(crate) fn path_in(home: &str) -> String {
    format!("{home}/.flux/sigil-mine-rig-name")
}

/// The name chosen on this install, cleaned by the pool's rule (a damaged or empty file counts as none).
pub(crate) fn load_in(home: &str) -> Option<String> {
    let t = std::fs::read_to_string(path_in(home)).ok()?;
    flux_miner::client::clean_rig_name(&t)
}

/// Save a name (`None` = back to automatic). Written beside, then renamed into place. Returns what will be used.
pub(crate) fn save_in(home: &str, name: Option<&str>) -> Result<Option<String>, String> {
    let p = path_in(home);
    let clean = name.and_then(flux_miner::client::clean_rig_name);
    match &clean {
        None => {
            if std::path::Path::new(&p).exists() {
                std::fs::remove_file(&p).map_err(|e| format!("could not remove {p}: {e}"))?;
            }
        }
        Some(n) => {
            if let Some(dir) = std::path::Path::new(&p).parent() { let _ = std::fs::create_dir_all(dir); }
            let tmp = format!("{p}.tmp");
            std::fs::write(&tmp, format!("{n}\n")).map_err(|e| format!("could not write {tmp}: {e}"))?;
            std::fs::rename(&tmp, &p).map_err(|e| format!("could not save {p}: {e}"))?;
        }
    }
    Ok(clean)
}

/// Load the saved name into the miner. Called once at start (before any mining) and after every change.
pub(crate) fn apply_saved() {
    flux_miner::client::set_rig_name(load_in(&crate::flux_home()).as_deref());
}

/// The name mining requests carry right now.
pub(crate) fn current() -> String {
    flux_miner::client::rig_id()
}

/// Where the current name comes from, in words.
pub(crate) fn source_text() -> &'static str {
    if std::env::var("SIGIL_RIG_ID").ok().and_then(|v| flux_miner::client::clean_rig_name(&v)).is_some() {
        "set by SIGIL_RIG_ID in the environment"
    } else if load_in(&crate::flux_home()).is_some() {
        "chosen on this computer"
    } else {
        "automatic: computer name + process number"
    }
}

/// `sigil-top miner-name [NAME | --reset]`.
pub(crate) fn run_cli(args: &[String]) {
    let home = crate::flux_home();
    match args.first().map(|s| s.as_str()) {
        None => {
            apply_saved();
            println!("miner name: {}  ({})", current(), source_text());
        }
        Some("--reset") | Some("reset") => match save_in(&home, None) {
            Ok(_) => { apply_saved(); println!("✓ miner name is automatic again: {}", current()); }
            Err(e) => { eprintln!("✗ {e}"); std::process::exit(1); }
        },
        Some(_) => {
            let raw = args.join(" ");
            match save_in(&home, Some(&raw)) {
                Ok(Some(n)) => {
                    apply_saved();
                    println!("✓ miner name saved: {n}");
                    if n != raw.trim() { println!("  (only letters, digits, . - + are kept, at most 24; you typed \"{}\")", raw.trim()); }
                    if std::env::var("SIGIL_RIG_ID").is_ok() { println!("  note: SIGIL_RIG_ID is set in your environment and still wins: {}", current()); }
                    println!("  a running sigil-top uses it after [E] or its next start; each mining computer needs its own name");
                }
                Ok(None) => { eprintln!("✗ \"{}\" has no usable characters (letters, digits, . - +)", raw.trim()); std::process::exit(1); }
                Err(e) => { eprintln!("✗ {e}"); std::process::exit(1); }
            }
        }
    }
}

// ── the [E] box ──────────────────────────────────────────────────────────────────────────

pub(crate) struct RigNameUi {
    pub(crate) input: String,
    pub(crate) note: Option<String>,
}

pub(crate) fn open(app: &mut App) {
    app.rig_ui = Some(RigNameUi { input: String::new(), note: None });
}

/// One key while the box is open.
pub(crate) fn on_key(app: &mut App, k: KeyEvent) {
    let Some(ui) = app.rig_ui.as_mut() else { return };
    match k.code {
        KeyCode::Esc => { app.rig_ui = None; }
        KeyCode::Enter => {
            let typed = ui.input.trim().to_string();
            let res = if typed.is_empty() { save_in(&crate::flux_home(), None) } else { save_in(&crate::flux_home(), Some(&typed)) };
            match res {
                Ok(saved) => {
                    apply_saved();
                    app.toast = match saved {
                        Some(n) => format!("✓ this miner is now called {n} — the next mining request carries it"),
                        None if typed.is_empty() => format!("✓ miner name is automatic again: {}", current()),
                        None => { ui.note = Some("no usable characters: use letters, digits, . - +".into()); return; }
                    }.into();
                    app.toast_sticky = false;
                    app.rig_ui = None;
                }
                Err(e) => { ui.note = Some(e); }
            }
        }
        KeyCode::Backspace => { ui.input.pop(); ui.note = None; }
        KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => { ui.input.clear(); }
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
            if ui.input.chars().count() < INPUT_MAX { ui.input.push(c); ui.note = None; }
        }
        _ => {}
    }
}

/// The text of the box (pure, so a test reads what a user reads).
pub(crate) fn lines_for(ui: &RigNameUi, now: &str, source: &str) -> Vec<Line<'static>> {
    let preview = flux_miner::client::clean_rig_name(&ui.input);
    let mut out = vec![
        Line::from(vec![dim(" now  "), Span::styled(sa(now.to_string()), Style::default().fg(C_NEON_GREEN).add_modifier(Modifier::BOLD)), dim(&format!("  ({source})"))]),
        Line::from(""),
        Line::from(vec![dim(" new  "), Span::styled(sa(format!("{}▏", ui.input)), Style::default().fg(C_NEON_GOLD).add_modifier(Modifier::BOLD))]),
    ];
    match (&preview, ui.input.trim().is_empty()) {
        (_, true) => out.push(Line::from(dim(" Enter with an empty box = automatic again (computer name + process number)"))),
        (Some(p), false) if p != ui.input.trim() => out.push(Line::from(vec![dim(" will be saved as "), Span::styled(sa(p.clone()), Style::default().fg(C_NEON_CYAN))])),
        (None, false) => out.push(Line::from(Span::styled(" no usable characters yet", Style::default().fg(C_NEON_GOLD)))),
        _ => out.push(Line::from("")),
    }
    if let Some(n) = &ui.note { out.push(Line::from(Span::styled(sa(format!(" {n}")), Style::default().fg(C_NEON_GOLD)))); }
    out.push(Line::from(""));
    out.push(Line::from(dim(" The network shows this name beside the coins your miner earns.")));
    out.push(Line::from(dim(" Letters, digits, . - +  ·  at most 24  ·  one name per mining computer")));
    out.push(Line::from(vec![Span::styled(" Enter", Style::default().fg(C_NEON_GOLD)), dim(" save   "), Span::styled("Esc", Style::default().fg(C_NEON_GOLD)), dim(" cancel   "), Span::styled("Ctrl+U", Style::default().fg(C_NEON_GOLD)), dim(" clear")]));
    out
}

/// Draw the box on top of everything, when it is open.
pub(crate) fn draw(f: &mut Frame, app: &App, area: Rect) {
    let Some(ui) = app.rig_ui.as_ref() else { return };
    let lines = lines_for(ui, &current(), source_text());
    let w = 76u16.min(area.width.saturating_sub(2)).max(20.min(area.width));
    let h = (lines.len() as u16 + 2).min(area.height);
    let modal = Rect { x: area.x + area.width.saturating_sub(w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h };
    f.render_widget(Clear, modal);
    let card = card_block(" ⛏ NAME THIS MINER", C_NEON_GOLD).border_style(Style::default().fg(C_NEON_GOLD)).style(Style::default().bg(C_BG));
    f.render_widget(Paragraph::new(lines).block(card), modal);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_home(tag: &str) -> String {
        let d = std::env::temp_dir().join(format!("sigil-rigname-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn a_chosen_name_is_saved_cleaned_and_reset() {
        let h = tmp_home("save");
        assert_eq!(load_in(&h), None, "nothing chosen yet");
        assert_eq!(save_in(&h, Some("Viktor rig #1")).unwrap(), Some("Viktor-rig--1".into()), "the pool's rule, applied before saving");
        assert_eq!(load_in(&h), Some("Viktor-rig--1".into()));
        assert_eq!(save_in(&h, Some("epsilon.48core")).unwrap(), Some("epsilon.48core".into()));
        assert_eq!(load_in(&h), Some("epsilon.48core".into()));
        assert_eq!(save_in(&h, None).unwrap(), None);
        assert_eq!(load_in(&h), None, "reset removes the file");
        assert!(!std::path::Path::new(&path_in(&h)).exists());
        assert_eq!(save_in(&h, Some("   ")).unwrap(), None, "nothing usable = automatic, never an empty name");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_damaged_file_counts_as_no_name() {
        let h = tmp_home("damaged");
        std::fs::create_dir_all(format!("{h}/.flux")).unwrap();
        std::fs::write(path_in(&h), "\"{}\"\n").unwrap();
        assert_eq!(load_in(&h), None);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn the_box_says_what_will_be_saved() {
        let text = |ui: &RigNameUi| lines_for(ui, "cs30067.seedhost-3760220", "automatic: computer name + process number")
            .iter().map(|l| l.spans.iter().map(|s| s.content.to_string()).collect::<String>()).collect::<Vec<_>>().join("\n");
        let t = text(&RigNameUi { input: String::new(), note: None });
        assert!(t.contains("cs30067.seedhost-3760220") && t.contains("automatic again"));
        let t = text(&RigNameUi { input: "my rig".into(), note: None });
        assert!(t.contains("will be saved as my-rig"), "{t}");
        let t = text(&RigNameUi { input: "epsilon".into(), note: None });
        assert!(!t.contains("will be saved as"), "a clean name needs no preview: {t}");
        let t = text(&RigNameUi { input: "###".into(), note: None });
        assert!(t.contains("no usable characters"));
    }
}
