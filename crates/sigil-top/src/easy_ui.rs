//! The simple start (Viktor 2026-12-23: "its too difficult and cumbersome to even get access to features like
//! mining rewards").
//!
//! A newcomer used to meet three wallet questions, a welcome card naming the wrong key, thirteen shortcuts, and no
//! mining until they found [M]. Now: one question before the screen (`wallet_phrase::first_run_choice`), then ONE
//! screen — what you have, whether you are earning, and Enter to use the coins. The 12 words are asked for when the
//! first coins arrive, and the reminder stays until one word has been typed back.
//!
//! Only a fresh install starts here. An install without the file below keeps the full screens; [H] opens this one.
//!
//! `<home>/.flux/sigil-easy`, one `name=value` per line:
//!   view=simple|full       which screen opens
//!   mine=on|off            start mining when the program opens — "on" only after the person said yes
//!   words=<address>        the wallet whose 12 words were written down (another wallet asks again)

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::console_glyphs::sa;
use crate::heroes::card_block;
use crate::mining_ui::fmt_glyphs;
use crate::tabs_ui::{dim, wrap_toast};
use crate::{App, C_BG, C_DIM, C_GOLD, C_NEON_CYAN, C_NEON_GOLD, C_NEON_GREEN, C_RED, C_VBRIGHT};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Saved {
    pub simple: bool,
    pub mine: bool,
    pub words_for: String,
}

pub(crate) fn path_in(home: &str) -> String { format!("{home}/.flux/sigil-easy") }

pub(crate) fn load_in(home: &str) -> Saved {
    let mut s = Saved::default();
    for l in std::fs::read_to_string(path_in(home)).unwrap_or_default().lines() {
        match l.trim().split_once('=') {
            Some(("view", v)) => s.simple = v == "simple",
            Some(("mine", v)) => s.mine = v == "on",
            Some(("words", v)) => s.words_for = v.to_string(),
            _ => {}
        }
    }
    s
}

/// Written beside, then renamed into place: a crash never leaves half a file.
pub(crate) fn save_in(home: &str, s: &Saved) -> std::io::Result<()> {
    std::fs::create_dir_all(format!("{home}/.flux"))?;
    let (p, tmp) = (path_in(home), format!("{}.new", path_in(home)));
    std::fs::write(&tmp, format!("view={}\nmine={}\nwords={}\n",
        if s.simple { "simple" } else { "full" }, if s.mine { "on" } else { "off" }, s.words_for))?;
    std::fs::rename(&tmp, &p)
}

/// Half the processor, at least one core: the computer stays pleasant to use.
pub(crate) fn gentle_threads(cores: usize) -> usize { (cores / 2).max(1) }

/// The "write down your 12 words" window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Words {
    Show,
    /// asking for word number `n` (counted from 1)
    Check { n: usize, typed: String, wrong: bool },
}

pub(crate) struct Easy {
    pub on: bool,
    pub saved: Saved,
    pub show_toast: bool,
    pub words: Option<Words>,
}

impl Easy {
    pub(crate) fn load() -> Easy {
        let saved = load_in(&crate::flux_home());
        Easy { on: saved.simple, saved, show_toast: false, words: None }
    }
    fn store(&self) {
        if let Err(e) = save_in(&crate::flux_home(), &self.saved) {
            crate::boot_trace(&format!("simple start: could not save its settings: {e}"));
        }
    }
}

/// The words sigil-top keeps for this computer's own wallet, without the storage marker.
fn kept_words() -> Option<String> {
    #[cfg(feature = "shield-register")]
    {
        let p = crate::wallet_phrase::stored_phrase_in(&crate::flux_home())?;
        let w = crate::wallet_phrase::v3_words(&p).map(str::to_string).unwrap_or(p);
        return (w.split_whitespace().count() >= 6).then_some(w);
    }
    #[allow(unreachable_code)]
    None
}

/// At start: the person said yes to earning, so mining begins — gently — without another key.
pub(crate) fn start(app: &mut App) {
    if !app.easy.on { return; }
    app.welcome_until = None;
    if app.easy.saved.mine && !app.mining { set_mining(app, true); }
}

fn set_mining(app: &mut App, on: bool) {
    if on && std::env::var_os("SIGIL_MINE_THREADS").is_none() {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        std::env::set_var("SIGIL_MINE_THREADS", gentle_threads(cores).to_string());
    }
    if app.mining != on {
        let tab = app.tab;
        app.toggle_engine_mining();
        app.tab = tab;
    }
    app.easy.saved.mine = on;
}

/// [H] on the full screens.
pub(crate) fn open(app: &mut App) {
    app.easy.on = true;
    app.easy.saved.simple = true;
    app.easy.show_toast = false;
    // Somebody already mining keeps mining at the strength they chose.
    app.easy.saved.mine = app.mining;
    app.easy.store();
}

/// What the main loop does with a key while the simple screen is open.
#[derive(Debug, PartialEq)]
pub(crate) enum Next { Done, Pass(KeyCode) }

pub(crate) fn on_key(app: &mut App, k: KeyEvent) -> Next {
    if app.easy.words.is_some() {
        words_key(app, k.code);
        return Next::Done;
    }
    app.easy.show_toast = false;
    match k.code {
        KeyCode::Enter | KeyCode::Char('w') | KeyCode::Char('W') => {
            app.easy.show_toast = true;
            Next::Pass(KeyCode::Char('w'))
        }
        KeyCode::Char('m') | KeyCode::Char('M') => {
            let on = !app.mining;
            set_mining(app, on);
            app.easy.store();
            Next::Done
        }
        KeyCode::Char('s') | KeyCode::Char('S') => {
            if kept_words().is_some() { app.easy.words = Some(Words::Show); }
            Next::Done
        }
        KeyCode::Char('d') | KeyCode::Char('D') => {
            app.easy.on = false;
            app.easy.saved.simple = false;
            app.easy.store();
            app.toast = "All the details. Press H to come back to the simple screen.".into();
            app.toast_sticky = false;
            Next::Done
        }
        KeyCode::Char('u') | KeyCode::Char('U') => { app.easy.show_toast = true; Next::Pass(k.code) }
        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('p') | KeyCode::Char('P') => Next::Pass(k.code),
        _ => Next::Done, // a stray key does nothing here
    }
}

fn words_key(app: &mut App, code: KeyCode) {
    let Some(words) = kept_words() else { app.easy.words = None; return };
    let step = app.easy.words.take();
    let (next, done) = words_step(step.unwrap_or(Words::Show), code, &words, pick_word(&words));
    app.easy.words = next;
    if done {
        app.easy.saved.words_for = crate::miner_wallet();
        app.easy.store();
        app.toast = "✓ Your words are saved. They open this wallet on sigilgraph.org and in the phone app.".into();
        app.toast_sticky = false;
        app.easy.show_toast = true;
    }
}

/// Which word to ask for: changes from time to time, never the first (people copy that one even when they skip the rest).
fn pick_word(words: &str) -> usize {
    let n = words.split_whitespace().count().max(2);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as usize).unwrap_or(0);
    2 + t % (n - 1)
}

/// One key in the words window (pure). Returns the next step and whether the words are now confirmed.
fn words_step(step: Words, code: KeyCode, words: &str, ask: usize) -> (Option<Words>, bool) {
    match (step, code) {
        (Words::Show, KeyCode::Esc) => (None, false),
        (Words::Show, KeyCode::Enter) => (Some(Words::Check { n: ask, typed: String::new(), wrong: false }), false),
        (Words::Show, _) => (Some(Words::Show), false),
        (Words::Check { .. }, KeyCode::Esc) => (Some(Words::Show), false),
        (Words::Check { n, typed, .. }, KeyCode::Enter) => {
            let right = words.split_whitespace().nth(n - 1).is_some_and(|w| w.eq_ignore_ascii_case(typed.trim()));
            if right { (None, true) } else { (Some(Words::Check { n, typed: String::new(), wrong: true }), false) }
        }
        (Words::Check { n, mut typed, wrong }, KeyCode::Backspace) => { typed.pop(); (Some(Words::Check { n, typed, wrong }), false) }
        (Words::Check { n, mut typed, .. }, KeyCode::Char(c)) if typed.chars().count() < 24 => {
            typed.push(c);
            (Some(Words::Check { n, typed, wrong: false }), false)
        }
        (s, _) => (Some(s), false),
    }
}

// ── what the screen says ─────────────────────────────────────────────────────────────────

/// Everything the screen shows, gathered once so the text itself is testable.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    pub coins: Option<u128>,
    /// set when the coins go to a wallet whose key is somewhere else
    pub elsewhere: Option<String>,
    pub mining: bool,
    pub hps: f64,
    pub accepted: u64,
    pub trouble: Option<String>,
    /// (blocks checked, blocks on the network) of the node on this computer
    pub node: Option<(u64, u64)>,
    pub online: bool,
    pub words_kept: bool,
    pub words_saved: bool,
    pub update: Option<String>,
}

fn facts(app: &App) -> Facts {
    let m = app.mine_stats.lock().unwrap_or_else(|p| p.into_inner());
    #[cfg(feature = "shield-register")]
    let private = crate::shield_setup::latest_shielded().map(|s| s.balance);
    #[cfg(not(feature = "shield-register"))]
    let private: Option<u128> = None;
    let public = (app.wallet_balance > 0 || crate::ai_tools::polled_balance().is_some()).then_some(app.wallet_balance);
    Facts {
        coins: match (public, private) { (None, None) => None, (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)) },
        elsewhere: crate::payout::chosen().map(|a| crate::payout::short(&a)),
        mining: app.mining,
        hps: m.hashrate,
        accepted: m.shares_ok,
        trouble: if m.connected { None } else { m.last_err.clone() },
        node: crate::forge_ui::node_progress().map(|(h, net, _, _)| (h, network_tip(h, net, app.target_height.max(app.st.height)))),
        online: app.online,
        words_kept: kept_words().is_some(),
        words_saved: app.easy.saved.words_for == crate::miner_wallet(),
        update: crate::version_gt(&app.latest, crate::VERSION).then(|| app.latest.clone()),
    }
}

fn bold(t: impl Into<String>, c: Color) -> Span<'static> {
    Span::styled(sa(t.into()), Style::default().fg(c).add_modifier(Modifier::BOLD))
}
fn plain(t: impl Into<String>, c: Color) -> Span<'static> { Span::styled(sa(t.into()), Style::default().fg(c)) }
fn key_line(k: &str, what: &str, strong: bool) -> Line<'static> {
    Line::from(vec![
        Span::styled(sa(format!(" {k:^5} ")), Style::default().bg(if strong { C_NEON_GOLD } else { C_DIM }).fg(C_BG).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        if strong { bold(what, C_NEON_GOLD) } else { plain(what, C_VBRIGHT) },
    ])
}

fn speed(hps: f64) -> String {
    if hps >= 1e6 { format!("{:.1} million tries a second", hps / 1e6) }
    else if hps >= 1e3 { format!("{:.0} thousand tries a second", hps / 1e3) }
    else { format!("{hps:.0} tries a second") }
}

/// The network's height, or 0 = not known yet. `node_progress` answers the node's OWN height when it has heard no
/// other, and a first cut of this screen then told a copy at 0.7 % that it was up to date (measured 2026-12-23).
fn network_tip(own: u64, heard: u64, feed: u64) -> u64 {
    feed.max(if heard > own { heard } else { 0 })
}

fn node_text(node: Option<(u64, u64)>, online: bool) -> (String, Color) {
    match node {
        Some((h, net)) if net > 0 && h + 768 >= net => ("Your copy of the chain is up to date.".into(), C_NEON_GREEN),
        Some((h, net)) if net > 0 && h > 0 => {
            // never "100 %" before it is
            (format!("Getting your own copy of the chain: {} %. You can earn meanwhile.", (h as u128 * 100 / net as u128).min(99)), C_GOLD)
        }
        Some(_) => ("Getting your own copy of the chain. You can earn meanwhile.".into(), C_GOLD),
        None if online => ("Connected to the SIGIL network.".into(), C_NEON_GREEN),
        None => ("Looking for the SIGIL network…".into(), C_GOLD),
    }
}

pub(crate) fn lines_for(x: &Facts) -> Vec<Line<'static>> {
    let has_coins = x.coins.is_some_and(|c| c > 0);
    let mut out = vec![Line::from("")];
    match &x.elsewhere {
        Some(a) => {
            out.push(Line::from(dim("YOUR COINS GO TO")));
            out.push(Line::from(bold(a.clone(), C_NEON_CYAN)));
            out.push(Line::from(dim("Open that wallet, in the phone app or on sigilgraph.org, to see them.")));
        }
        None => {
            out.push(Line::from(dim("YOU HAVE")));
            out.push(match x.coins {
                Some(c) => Line::from(bold(format!("{} SIGIL", fmt_glyphs(c, 4)), C_NEON_GREEN)),
                None => Line::from(plain("counting your coins…", C_GOLD)),
            });
            if x.coins == Some(0) {
                out.push(Line::from(dim(if x.mining { "Your first coins show up here by themselves." } else { "Start earning, and your first coins show up here." })));
            }
        }
    }
    out.push(Line::from(""));
    out.push(match (x.mining, &x.trouble) {
        (false, _) => Line::from(plain("○ Not earning right now.", C_DIM)),
        (true, Some(_)) => Line::from(plain("● Trying to reach the network. Earning starts when it answers.", C_GOLD)),
        (true, None) if x.accepted == 0 => Line::from(plain("● Starting up…", C_GOLD)),
        (true, None) => Line::from(vec![bold("● Earning SIGIL", C_NEON_GREEN), dim(&format!("   {}", speed(x.hps)))]),
    });
    let (t, c) = node_text(x.node, x.online);
    out.push(Line::from(plain(format!("● {t}"), c)));
    out.push(Line::from(""));
    if x.words_kept && !x.words_saved && has_coins && x.elsewhere.is_none() {
        out.push(Line::from(bold("You have coins now. Write down your 12 words, so you never lose them.", C_NEON_GOLD)));
        out.push(key_line("S", "Save my 12 words (one minute)", true));
        out.push(Line::from(""));
    }
    if x.elsewhere.is_none() { out.push(key_line("Enter", "See and use my coins", true)); }
    out.push(key_line("M", if x.mining { "Pause earning" } else { "Start earning" }, !x.mining));
    if x.words_kept && x.elsewhere.is_none() && (x.words_saved || !has_coins) {
        out.push(key_line("S", if x.words_saved { "Show my 12 words again" } else { "Save my 12 words" }, false));
    }
    if let Some(v) = &x.update { out.push(key_line("U", &format!("Update to version {v}"), true)); }
    out.push(key_line("D", "All the details, for the curious", false));
    out.push(key_line("Q", "Close (earning stops too)", false));
    out
}

fn words_lines(step: &Words, words: &str) -> Vec<Line<'static>> {
    let mut out = vec![Line::from("")];
    match step {
        Words::Show => {
            out.push(Line::from(plain("Write these words on paper, in this order.", C_VBRIGHT)));
            out.push(Line::from(""));
            let w: Vec<&str> = words.split_whitespace().collect();
            for (i, row) in w.chunks(3).enumerate() {
                out.push(Line::from(row.iter().enumerate().flat_map(|(j, w)| {
                    [dim(&format!("{:>3}. ", i * 3 + j + 1)), bold(format!("{w:<12}"), C_NEON_GREEN)]
                }).collect::<Vec<_>>()));
            }
            out.push(Line::from(""));
            out.push(Line::from(plain("They are the key to your coins. If this computer breaks,", C_VBRIGHT)));
            out.push(Line::from(plain("they bring your wallet back on sigilgraph.org or your phone.", C_VBRIGHT)));
            out.push(Line::from(plain("Anyone who sees them can take the coins. Never share them.", C_RED)));
            out.push(Line::from(""));
            out.push(key_line("Enter", "I wrote them down", true));
            out.push(key_line("Esc", "Later", false));
        }
        Words::Check { n, typed, wrong } => {
            out.push(Line::from(vec![plain("A quick check: what is ", C_VBRIGHT), bold(format!("word number {n}"), C_NEON_GOLD), plain("?", C_VBRIGHT)]));
            out.push(Line::from(""));
            out.push(Line::from(vec![bold(" > ", C_NEON_GOLD), bold(typed.clone(), C_NEON_GREEN), bold("█", C_NEON_GOLD)]));
            out.push(Line::from(""));
            out.push(if *wrong { Line::from(plain("Not that one. Look at your paper and try again.", C_GOLD)) } else { Line::from("") });
            out.push(Line::from(""));
            out.push(key_line("Enter", "Check", true));
            out.push(key_line("Esc", "Show me the words again", false));
        }
    }
    out
}

/// The whole simple screen. The payout and other windows still open on top of it.
pub(crate) fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    f.render_widget(Clear, area);
    f.render_widget(ratatui::widgets::Block::default().style(Style::default().bg(C_BG)), area);
    let (title, lines) = match (&app.easy.words, kept_words()) {
        (Some(step), Some(w)) => (" YOUR 12 WORDS", words_lines(step, &w)),
        _ => (" SIGIL", lines_for(&facts(app))),
    };
    let w = 76u16.min(area.width);
    let mut lines = lines;
    if app.easy.show_toast && app.easy.words.is_none() {
        lines.push(Line::from(""));
        lines.extend(wrap_toast(&app.toast, w.saturating_sub(4) as usize).into_iter().map(|r| Line::from(plain(r, C_GOLD))));
    }
    let h = (lines.len() as u16 + 3).min(area.height);
    let card = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    f.render_widget(Paragraph::new(lines).block(card_block(title, C_NEON_CYAN).style(Style::default().bg(C_BG))), card);
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima";

    fn text(l: &[Line]) -> String {
        l.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn an_install_without_the_file_keeps_the_full_screens_and_never_mines_by_itself() {
        let d = tempdir("none");
        assert_eq!(load_in(&d), Saved { simple: false, mine: false, words_for: String::new() });
    }

    #[test]
    fn the_choice_survives_a_restart() {
        let d = tempdir("round");
        let s = Saved { simple: true, mine: true, words_for: "ab".repeat(32) };
        save_in(&d, &s).unwrap();
        assert_eq!(load_in(&d), s);
        let off = Saved { mine: false, ..s };
        save_in(&d, &off).unwrap();
        assert_eq!(load_in(&d), off);
    }

    #[test]
    fn words_count_as_saved_only_after_the_right_word() {
        let show = words_step(Words::Show, KeyCode::Enter, W, 3).0.unwrap();
        assert_eq!(show, Words::Check { n: 3, typed: String::new(), wrong: false });
        // an empty answer and a wrong word both stay
        assert_eq!(words_step(show.clone(), KeyCode::Enter, W, 9), (Some(Words::Check { n: 3, typed: String::new(), wrong: true }), false));
        assert!(!words_step(Words::Check { n: 3, typed: "delta".into(), wrong: false }, KeyCode::Enter, W, 9).1);
        assert_eq!(words_step(Words::Check { n: 3, typed: " Charlie ".into(), wrong: false }, KeyCode::Enter, W, 9), (None, true));
        // leaving never counts
        assert_eq!(words_step(Words::Show, KeyCode::Esc, W, 3), (None, false));
        assert_eq!(words_step(show, KeyCode::Esc, W, 3), (Some(Words::Show), false));
        for _ in 0..50 { assert!((2..=12).contains(&pick_word(W))); }
    }

    #[test]
    fn the_reminder_waits_for_coins_and_stops_when_saved() {
        let mut x = Facts { coins: Some(0), mining: true, words_kept: true, online: true, ..Default::default() };
        assert!(!text(&lines_for(&x)).contains("You have coins now"));
        x.coins = Some(5_000_000_000);
        let t = text(&lines_for(&x));
        assert!(t.contains("You have coins now") && t.contains("0.5000 SIGIL"), "{t}");
        x.words_saved = true;
        assert!(!text(&lines_for(&x)).contains("You have coins now"));
    }

    #[test]
    fn it_never_claims_more_than_is_true() {
        let mut x = Facts { mining: true, ..Default::default() };
        let t = text(&lines_for(&x));
        assert!(t.contains("counting your coins") && !t.contains("0.0000"), "an unread balance is not zero: {t}");
        assert!(!t.contains("Earning SIGIL"), "nothing accepted yet: {t}");
        x.accepted = 1;
        assert!(text(&lines_for(&x)).contains("Earning SIGIL"));
        x.trouble = Some("timeout".into());
        assert!(!text(&lines_for(&x)).contains("Earning SIGIL"));
        assert!(node_text(Some((999_000, 1_000_000)), true).0.contains("99 %"));
        assert!(node_text(Some((999_500, 1_000_000)), true).0.contains("up to date"));
        // coins that go elsewhere: no balance and no words for a wallet this computer cannot open
        x.elsewhere = Some("4f2cabcd…9ab1ef".into());
        x.words_kept = true;
        x.coins = Some(7);
        let t = text(&lines_for(&x));
        assert!(!t.contains("YOU HAVE") && !t.contains("12 words") && !t.contains("use my coins"), "{t}");
    }

    #[test]
    fn a_new_copy_never_calls_itself_up_to_date() {
        let say = |own, heard, feed| node_text(Some((own, network_tip(own, heard, feed))), true).0;
        assert!(!say(324_609, 324_609, 0).contains("up to date"), "it has only its own height to go by");
        assert!(say(324_609, 324_609, 44_942_557).contains(": 0 %"));
        assert!(say(44_942_500, 44_942_500, 44_942_557).contains("up to date"));
    }

    #[test]
    fn gentle_is_half_and_never_nothing() {
        assert_eq!((gentle_threads(1), gentle_threads(2), gentle_threads(8), gentle_threads(0)), (1, 1, 4, 1));
    }

    fn tempdir(tag: &str) -> String {
        let d = std::env::temp_dir().join(format!("sigil-easy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    }
}
