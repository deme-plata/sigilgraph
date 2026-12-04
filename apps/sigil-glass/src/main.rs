//! SIGIL Glass — a native window onto a SIGIL node.
//!
//! It looks, and only looks: the chain's height and seal, its heartbeat, supply,
//! hashrate, the shielded pool, the peers — read from a node's `/v1` API. It holds no
//! key and signs nothing; sending lives in the wallet.
//!
//!   sigil-glass                         open the window (finds a node by itself)
//!   sigil-glass --endpoint URL          ask this node
//!   sigil-glass --witness URL           cross-check against this second node
//!   sigil-glass --page N                start on page N (1 Overview … 6 Wallet)
//!   sigil-glass --size WxH              open at this window size, e.g. 1280x800
//!   sigil-glass --android               open with the Android panel showing (A in the window)
//!   sigil-glass --from-top              arrive with the animation sigil-top's [X] ends on
//!   sigil-glass --install-shortcut      add SIGIL Glass to the desktop / app menu
//!   sigil-glass --shot FILE [--wait S]  render one picture of the window and exit
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod android;
mod api;
mod feed;
#[cfg(windows)]
mod glassy;
mod shortcut;
mod view;

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

/// What Ctrl+K offers: (id, what it does, a hint). Ids 0–5 are the pages.
const COMMANDS: &[(i32, &str, &str)] = &[
    (0, "Go to Overview", "1"),
    (1, "Go to Chain", "2"),
    (2, "Go to Privacy", "3"),
    (3, "Go to Network", "4"),
    (4, "Go to Mining", "5"),
    (5, "Go to Wallet", "6"),
    (10, "Copy the tip height", ""),
    (11, "Copy the order hash", ""),
    (12, "Copy the sealed block's hash", ""),
    (20, "Hide or show addresses", "M"),
    (21, "Open the wallet", ""),
    (22, "Add a desktop shortcut", ""),
    (23, "Show the Android wallet app (QR code)", "A"),
    (30, "Ask the node on this machine", "127.0.0.1:18181"),
    (31, "Ask the public node", "sigilgraph.org"),
    (40, "Show the keys & clicks", "?"),
];

fn commands(query: &str) -> Vec<Command> {
    let q = query.trim().to_lowercase();
    COMMANDS
        .iter()
        .filter(|(_, label, hint)| q.split_whitespace().all(|w| label.to_lowercase().contains(w) || hint.to_lowercase().contains(w)))
        .take(8)
        .map(|&(id, label, hint)| Command { id, label: label.into(), hint: hint.into() })
        .collect()
}

/// Would a window whose top-left is at (x, y) be usable on a desktop spanning (sx, sy, sw, sh)?
/// Yes if its top edge is on the desktop and its left edge is far enough from the right edge that
/// the title bar can be grabbed. This is what keeps a saved place from opening off every screen
/// (e.g. after a monitor is unplugged), where the window could not be seen or moved.
fn on_screen(x: i32, y: i32, (sx, sy, sw, sh): (i32, i32, i32, i32)) -> bool {
    let grab = 90; // leave at least this much of the title bar reachable
    sw > 0 && sh > 0 && x >= sx && x <= sx + sw - grab && y >= sy && y <= sy + sh - 40
}

/// The rectangle that spans every monitor, in physical pixels. On Windows this is the real
/// virtual screen; elsewhere a generous span (the window manager handles placement there).
#[cfg(windows)]
fn desktop_bounds() -> (i32, i32, i32, i32) {
    #[link(name = "user32")]
    extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
    }
    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    }
}
#[cfg(not(windows))]
fn desktop_bounds() -> (i32, i32, i32, i32) {
    (-32000, -32000, 64000, 64000)
}

/// Put what the release channel said about the phone app on the panel. The QR code is set
/// only for a notice that verified (android::Look::Verified); a problem clears it.
fn show_android(ui: &App, look: android::Look) {
    let d = ui.global::<Feed>();
    match look {
        android::Look::Verified(r) => {
            d.set_android_version(r.version.clone().into());
            d.set_android_code(r.version_code.to_string().into());
            d.set_android_size(android::size(r.size).into());
            d.set_android_needs(android::needs(r.min_sdk).into());
            d.set_android_sha(r.sha256.clone().into());
            d.set_android_notes(r.notes.clone().into());
            match android::qr_pixels(&r.url, 6) {
                Some((side, px)) => {
                    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&px, side, side);
                    d.set_android_qr(slint::Image::from_rgba8(buf));
                    d.set_android_url(r.url.into());
                    d.set_android_state(2);
                }
                None => {
                    d.set_android_qr(slint::Image::default());
                    d.set_android_problem("The link is too long to draw as a QR code.".into());
                    d.set_android_state(3);
                }
            }
        }
        android::Look::Problem(p) => {
            d.set_android_qr(slint::Image::default());
            d.set_android_url("".into());
            d.set_android_problem(p.into());
            d.set_android_state(3);
        }
    }
}

/// Put one round's answers on the window.
fn show(ui: &App, f: feed::Frame, last_sealed: &std::cell::Cell<u64>, clock: Instant) {
    let d = ui.global::<Feed>();
    d.set_online(f.online);
    d.set_endpoint(f.endpoint.into());
    d.set_remote(f.remote);
    d.set_problem(f.problem.into());
    if !f.online {
        return; // keep the last good numbers on screen; the sentence says what is wrong
    }
    if !f.network.is_empty() {
        d.set_network(f.network.into());
    }
    d.set_height(f.height.into());
    d.set_sealed_height(f.sealed_height.into());
    d.set_gap(f.gap.into());
    d.set_pace(f.pace.into());
    d.set_sentence(f.sentence.into());
    d.set_gate(f.gate.into());
    d.set_seal_known(f.seal_known);
    d.set_peers_known(f.peers_known);
    d.set_first_answer(f.first);
    d.set_answer_at(f.read_at);
    d.set_miners_known(f.miners_known);
    d.set_committee(f.committee);
    d.set_quorum(f.quorum);
    d.set_votes(f.votes);
    d.set_order_hash(f.order_hash.into());
    d.set_spine_hash(f.spine_hash.into());
    if f.sealed_n > last_sealed.get() {
        last_sealed.set(f.sealed_n);
        d.set_sealed_at(clock.elapsed().as_secs_f32());
    }
    let sealed = f.sealed_n;
    d.set_cells(model(
        f.cells
            .into_iter()
            .map(|c| CellRow {
                col: c.col as i32,
                lane: c.lane as i32,
                height: view::int(c.height).into(),
                hash: c.hash.into(),
                producer: c.producer.into(),
                blue: c.blue,
                merges: c.merges as i32,
                hue: c.hue,
                sealed: c.height <= sealed,
            })
            .collect(),
    ));
    d.set_lanes(f.lanes);
    d.set_producers(f.producers);
    d.set_roots(model(f.roots.into_iter().map(|(name, value, empty)| RootRow { name: name.into(), value: value.into(), empty }).collect()));
    if !f.supply.is_empty() {
        d.set_supply(f.supply.into());
        d.set_cap(f.cap.into());
        d.set_minted(f.minted);
        d.set_minted_pct(f.minted_pct.into());
        d.set_supply_open(f.supply_open.into());
        d.set_supply_shielded(f.supply_shielded.into());
        d.set_pool_share(f.pool_share);
        d.set_pool_share_pct(f.pool_share_pct.into());
        d.set_since_minted(f.since_minted.into());
    }
    if !f.since_blocks.is_empty() {
        d.set_since_blocks(f.since_blocks.into());
    }
    d.set_hashrate(f.hashrate.into());
    d.set_hashrate_unit(f.hashrate_unit.into());
    d.set_hash_bars(model(f.hash_bars));
    d.set_hash_notes(model(f.hash_notes.into_iter().map(SharedString::from).collect()));
    d.set_hash_axis(model(f.hash_axis.into_iter().map(SharedString::from).collect()));
    d.set_hash_low(f.hash_low.into());
    d.set_hash_high(f.hash_high.into());
    d.set_live_miners(f.live_miners);
    d.set_shares(f.shares.into());
    d.set_blocks_mined(f.blocks_mined.into());
    d.set_rejects(f.rejects.into());
    d.set_reject_rate(f.reject_rate.into());
    d.set_miners(model(
        f.miners
            .into_iter()
            .map(|m| MinerRow { wallet: m.wallet.into(), full: m.full.into(), rig: m.rig.into(), name: m.name.into(), key: m.key.into(), named: m.named, rate: m.rate.into(), unit: m.unit.into(), share: m.share, kind: m.kind.into(), shielded: m.shielded, seen: m.seen.into() })
            .collect(),
    ));
    d.set_shielded(f.shielded);
    d.set_shielded_pct(f.shielded_pct.into());
    d.set_shield_keys(f.shield_keys.into());
    d.set_notes_total(f.notes_total.into());
    d.set_notes_unspent(f.notes_unspent.into());
    d.set_spent_share(f.spent_share);
    d.set_crowd_unit(f.crowd_unit.into());
    d.set_nullifiers(f.nullifiers.into());
    d.set_locked(f.locked.into());
    d.set_epochs(model(f.epochs.into_iter().map(|e| EpochRow { epoch: e.epoch, notes: e.notes.into(), fill: e.fill, anchor: e.anchor.into(), open: e.open }).collect()));
    d.set_peers(model(
        f.peers
            .into_iter()
            .map(|p| PeerRow { id: p.id.into(), place: p.place.into(), seen: p.seen.into(), fresh: p.fresh, height: p.height.into(), behind: p.behind.into(), progress: p.progress, angle: p.angle, orbit: p.orbit })
            .collect(),
    ));
    d.set_peer_count(f.peer_count);
    d.set_synced_peers(f.synced_peers);
    d.set_mesh(f.mesh.into());
    d.set_node_id(f.node_id.into());
    d.set_witness(f.witness);
    d.set_witness_title(f.witness_title.into());
    d.set_witness_detail(f.witness_detail.into());
    d.set_witness_host(f.witness_host.into());
    d.set_limits(model(f.limits.into_iter().map(SharedString::from).collect()));
    if let Some((state, balance, note)) = f.watched {
        d.set_watch_state(state);
        d.set_watch_balance(balance.into());
        d.set_watch_note(note.into());
    }
}

/// Take the picture `--shot` asked for, and end the program. Now and then a picture comes
/// out as one flat colour — seen on Windows, about 1 in 16, with the window minimised and
/// nothing reported: the window was not drawn when it was read. Such a picture is not
/// written as if it were one; the window is drawn again and the picture retaken, up to
/// `left` times, and if it is still flat it is written with a note saying so.
fn shoot(weak: slint::Weak<App>, out: String, left: u32) {
    let Some(ui) = weak.upgrade() else {
        let _ = slint::quit_event_loop();
        return;
    };
    match ui.window().take_snapshot() {
        Ok(b) if left > 0 && view::flat(b.as_bytes()) => {
            eprintln!("the picture came out blank; drawing again");
            ui.window().request_redraw();
            slint::Timer::single_shot(Duration::from_millis(400), move || shoot(weak, out, left - 1));
            return;
        }
        Ok(b) => match save_png(&b, &out) {
            Ok(()) if view::flat(b.as_bytes()) => eprintln!("picture written to {out} — blank: the window would not draw"),
            Ok(()) => eprintln!("picture written to {out}"),
            Err(e) => eprintln!("no picture: {e}"),
        },
        Err(e) => eprintln!("no picture: {e}"),
    }
    let _ = slint::quit_event_loop();
}

fn save_png(buf: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, path: &str) -> Result<(), String> {
    let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    let mut enc = png::Encoder::new(file, buf.width(), buf.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().map_err(|e| e.to_string())?.write_image_data(buf.as_bytes()).map_err(|e| e.to_string())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--install-shortcut") {
        match shortcut::install() {
            Ok(made) => println!("{made}"),
            Err(e) => {
                eprintln!("could not add the shortcut: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("SIGIL Glass {} — a window onto a SIGIL node\n\n  sigil-glass [--endpoint URL] [--witness URL] [--page 1-6] [--size WxH] [--android]\n  sigil-glass --install-shortcut\n  sigil-glass --shot FILE [--wait SECONDS]", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let ui = App::new()?;
    let clock = Instant::now();
    let shared = Arc::new(feed::Shared::default());
    {
        let mut cfg = feed::Config::load();
        if let Some(e) = arg(&args, "--endpoint").or_else(|| std::env::var("SIGIL_GLASS_NODE").ok()) {
            cfg.endpoint = e;
        }
        if let Some(w) = arg(&args, "--witness") {
            cfg.witness = w;
        }
        let d = ui.global::<Feed>();
        d.set_version(env!("CARGO_PKG_VERSION").into());
        d.set_mask(cfg.mask);
        // Open at the size the window was last left at (unless a size is given on the line).
        if arg(&args, "--size").is_none() && cfg.win_w >= 600.0 && cfg.win_h >= 400.0 {
            ui.window().set_size(slint::LogicalSize::new(cfg.win_w, cfg.win_h));
        }
        // Open where it was last left — but only if that place still lands on a screen, so the
        // window never opens somewhere it cannot be seen (e.g. after a monitor is unplugged).
        if arg(&args, "--size").is_none() && cfg.win_placed && on_screen(cfg.win_x, cfg.win_y, desktop_bounds()) {
            ui.window().set_position(slint::PhysicalPosition::new(cfg.win_x, cfg.win_y));
        }
        // Open on the page the window was last on (unless a page is given on the line).
        if arg(&args, "--page").is_none() && cfg.page >= 0 && cfg.page <= 5 {
            ui.set_page(cfg.page);
        }
        d.set_watch_address(cfg.watch.clone().into());
        // Ask about the watched address straight away, so its holdings show on open —
        // not just the address sitting in the field with the "paste an address" hint.
        if !cfg.watch.trim().is_empty() {
            d.set_watch_state(1);
            d.set_watch_note("Asking the node…".into());
            *shared.watch.lock().unwrap() = Some(cfg.watch.clone());
        }
        d.set_commands(model(commands("")));
        *shared.cfg.lock().unwrap() = cfg;
        shared.generation.store(1, Ordering::Release);
    }
    if let Some(p) = arg(&args, "--page").and_then(|p| p.parse::<i32>().ok()) {
        ui.set_page((p - 1).clamp(0, 5));
    }
    // --size WxH: open at this size (in the window's own units), e.g. --size 1120x720.
    if let Some((w, h)) = arg(&args, "--size").and_then(|s| {
        let (w, h) = s.split_once(['x', 'X'])?;
        Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
    }) {
        ui.window().set_size(slint::LogicalSize::new(w, h));
    }
    // --from-top: opened by [X] in sigil-top — arrive the way its animation left off.
    if args.iter().any(|a| a == "--from-top") {
        ui.set_arrive(true);
    }
    // --arrive-frac F: pin the arrival at one frame (for a picture of it); implies the arrival.
    if let Some(f) = arg(&args, "--arrive-frac").and_then(|v| v.parse::<f32>().ok()) {
        ui.set_arrive(true);
        ui.global::<Feed>().set_arrive_frac(f);
    }
    // --keys: start with the list of keys shown (the same list `?` opens).
    if args.iter().any(|a| a == "--keys") {
        ui.set_help(true);
    }

    let toast = {
        let weak = ui.as_weak();
        move |text: &str| {
            if let Some(ui) = weak.upgrade() {
                let d = ui.global::<Feed>();
                d.set_toast(text.into());
                d.set_toast_at(clock.elapsed().as_secs_f32());
            }
        }
    };

    // The asking happens on other threads; each round lands here as one frame.
    {
        let weak = ui.as_weak();
        feed::run(shared.clone(), clock, move |frame| {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                thread_local!(static LAST_SEALED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
                if let Some(ui) = weak.upgrade() {
                    LAST_SEALED.with(|last| show(&ui, frame, last, clock));
                }
            });
        });
    }

    // The clock everything that moves reads, and the heartbeat four times a second.
    let ticker = slint::Timer::default();
    {
        let (weak, shared) = (ui.as_weak(), shared.clone());
        let mut n = 0u32;
        ticker.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
            let Some(ui) = weak.upgrade() else { return };
            let d = ui.global::<Feed>();
            d.set_now(clock.elapsed().as_secs_f32());
            n += 1;
            // The arrival (--from-top) counts from when the window is really there: the
            // second turn of this clock, not the moment the program started, which on a
            // slow start would have the animation over before anything was on screen.
            if n == 2 {
                d.set_arrive_at(clock.elapsed().as_secs_f32());
            }
            // Once the arrival has played out (~1.8 s after it began), mark it done. Until now
            // only a key or a click set this, so if nothing was touched it stayed "not done"
            // forever and the skip logic ate the next key pressed. The frac >= 0 guard leaves a
            // pinned debug frame (--arrive-frac) on screen.
            if ui.get_arrive() && !ui.get_arrival_done() && d.get_arrive_frac() < 0.0 {
                let at = d.get_arrive_at();
                if at >= 0.0 && clock.elapsed().as_secs_f32() - at >= 1.8 {
                    ui.set_arrival_done(true);
                }
            }
            // How long the window has been open is counted here, by the clock — not taken
            // from the answers, which against a slow node come half a minute apart.
            if n % 15 == 1 {
                d.set_since_time(match clock.elapsed().as_secs() {
                    0..=1 => "a moment".into(),
                    s => view::ago(s).into(),
                });
                // Remember the window's size, so it opens this big next time.
                let w = ui.window();
                let scale = w.scale_factor().max(0.1);
                let sz = w.size();
                if sz.width > 0 {
                    let mut cfg = shared.cfg.lock().unwrap();
                    cfg.win_w = sz.width as f32 / scale;
                    cfg.win_h = sz.height as f32 / scale;
                    // remember the page too, so it reopens where it was left
                    cfg.page = ui.get_page();
                    // and where the window sits, in physical pixels, so it reopens in place
                    let pos = w.position();
                    cfg.win_x = pos.x;
                    cfg.win_y = pos.y;
                    cfg.win_placed = true;
                }
            }
            if n % 8 == 0 {
                let p = shared.pulse.lock().unwrap();
                let node_now = (feed::now_ms() as i64 - p.1).max(0) as u64;
                d.set_beats(model(p.0.beats(node_now)));
                d.set_beats_heard(p.0.heard(node_now));
            }
        });
    }

    let d = ui.global::<Feed>();
    {
        let (weak, toast) = (ui.as_weak(), toast.clone());
        d.on_copy(move |s| {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_to_clipboard(s);
                ui.invoke_focus_keys();
                toast("Copied");
            }
        });
    }
    {
        let (weak, shared) = (ui.as_weak(), shared.clone());
        d.on_watch(move |addr| {
            let addr = addr.trim().to_string();
            if addr.is_empty() {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                let d = ui.global::<Feed>();
                d.set_watch_state(1);
                d.set_watch_note("Asking the node…".into());
            }
            let mut cfg = shared.cfg.lock().unwrap();
            cfg.watch = addr.clone();
            cfg.save();
            *shared.watch.lock().unwrap() = Some(addr);
        });
    }
    // Edit on the Mining page: the reader's own name for a miner. Kept in the settings, and
    // put on the rows that are on screen at once — the node's next answer may be a while.
    {
        let (weak, shared, toast) = (ui.as_weak(), shared.clone(), toast.clone());
        d.on_rename(move |key, typed| {
            let own = view::clean_label(&typed);
            {
                let mut cfg = shared.cfg.lock().unwrap();
                match &own {
                    Some(name) => cfg.names.insert(key.to_string(), name.clone()),
                    None => cfg.names.remove(key.as_str()),
                };
                cfg.save();
            }
            if let Some(ui) = weak.upgrade() {
                let rows = ui.global::<Feed>().get_miners();
                for i in 0..rows.row_count() {
                    if let Some(mut row) = rows.row_data(i).filter(|r| r.key == key) {
                        row.named = own.is_some();
                        row.name = own.clone().map(Into::into).unwrap_or_else(|| row.rig.clone());
                        rows.set_row_data(i, row);
                    }
                }
            }
            toast(if own.is_some() { "Name kept on this computer" } else { "Back to the name the miner reports" });
        });
    }
    let point_at = {
        let (shared, toast) = (shared.clone(), toast.clone());
        move |endpoint: Option<String>, witness: Option<String>| {
            let mut cfg = shared.cfg.lock().unwrap();
            if let Some(e) = endpoint {
                cfg.endpoint = e.trim().to_string();
                // A host as it is shown ("127.0.0.1:18181") is a node on plain http.
                if !cfg.endpoint.is_empty() && !cfg.endpoint.contains("://") {
                    cfg.endpoint = format!("http://{}", cfg.endpoint);
                }
            }
            if let Some(w) = witness {
                cfg.witness = w.trim().to_string();
                if !cfg.witness.is_empty() && !cfg.witness.contains("://") {
                    cfg.witness = format!("https://{}", cfg.witness);
                }
            }
            cfg.save();
            shared.generation.fetch_add(1, Ordering::AcqRel);
            toast("Asking there now");
        }
    };
    {
        let p = point_at.clone();
        d.on_set_endpoint(move |e| p(Some(e.to_string()), None));
        let p = point_at.clone();
        d.on_set_witness(move |w| p(None, Some(w.to_string())));
    }
    let open_wallet = {
        let toast = toast.clone();
        move || {
            // The wallet on this machine when sigil-top is running, else the public one.
            let local = api::Client::new(feed::SIGIL_TOP).health().is_ok();
            let url = if local { "http://localhost:9800/" } else { "https://sigilgraph.org/" };
            match shortcut::open_in_browser(url) {
                Ok(()) => toast(if local { "Opening the wallet on this machine" } else { "Opening the wallet at sigilgraph.org" }),
                Err(e) => toast(&format!("Could not open a browser: {e}")),
            }
        }
    };
    let add_shortcut = {
        let toast = toast.clone();
        move || match shortcut::install() {
            Ok(made) => toast(&made),
            Err(e) => toast(&format!("Could not add the shortcut: {e}")),
        }
    };
    d.on_open_wallet(open_wallet.clone());
    // A, the Wallet page's button, Ctrl K, --android: open the panel and ask the release
    // channel off the UI thread. One question at a time; each opening asks again (two small files).
    {
        let weak = ui.as_weak();
        let busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        d.on_android_show(move || {
            let Some(ui) = weak.upgrade() else { return };
            let d = ui.global::<Feed>();
            d.set_android_open(true);
            if busy.swap(true, Ordering::AcqRel) {
                return;
            }
            if d.get_android_state() != 2 {
                d.set_android_state(1);
            }
            let (weak, busy) = (weak.clone(), busy.clone());
            std::thread::spawn(move || {
                let look = android::look();
                let _ = slint::invoke_from_event_loop(move || {
                    busy.store(false, Ordering::Release);
                    if let Some(ui) = weak.upgrade() {
                        show_android(&ui, look);
                    }
                });
            });
        });
    }
    d.on_add_shortcut(add_shortcut.clone());
    {
        let weak = ui.as_weak();
        d.on_palette_query(move |q| {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Feed>().set_commands(model(commands(&q)));
            }
        });
    }
    {
        let (weak, shared, toast) = (ui.as_weak(), shared.clone(), toast.clone());
        d.on_palette_run(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let latest = shared.latest.lock().unwrap().clone();
            let copy = |s: String| {
                ui.invoke_to_clipboard(s.into());
                toast("Copied");
            };
            match id {
                0..=5 => ui.set_page(id),
                10 => copy(latest.height.to_string()),
                11 => copy(latest.order_hash),
                12 => copy(latest.spine_hash),
                20 => {
                    let d = ui.global::<Feed>();
                    d.set_mask(!d.get_mask());
                }
                21 => open_wallet(),
                22 => add_shortcut(),
                30 => point_at(Some(feed::OWN_NODE.into()), None),
                31 => point_at(Some(feed::PUBLIC_NODE.into()), None),
                23 => ui.global::<Feed>().invoke_android_show(),
                40 => ui.set_help(true),
                _ => {}
            }
        });
    }

    // --android: open with the Android panel showing (also for a --shot of it).
    if args.iter().any(|a| a == "--android") {
        ui.global::<Feed>().invoke_android_show();
    }

    // One picture of the window, for looking at it without a screen.
    if let Some(out) = arg(&args, "--shot") {
        let wait = arg(&args, "--wait").and_then(|w| w.parse::<f64>().ok()).unwrap_or(6.0);
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_secs_f64(wait), move || shoot(weak, out, 3));
    }

    // Opening the window is worth a flourish every time, not only from the terminal: the
    // arrival plays on any normal start. Not during a page picture (a --shot that is not
    // --from-top / --arrive-frac), so those stay clean.
    if arg(&args, "--shot").is_none() {
        ui.set_arrive(true);
    }

    ui.invoke_focus_keys();
    ui.show()?;
    // The window exists now: make it a pane of glass (Windows 11 acrylic; a no-op elsewhere).
    #[cfg(windows)]
    glassy::make_glass(ui.window());
    slint::run_event_loop()?;

    // Remember how the window was left.
    let mut cfg = shared.cfg.lock().unwrap();
    cfg.mask = ui.global::<Feed>().get_mask();
    cfg.save();
    let _ = ui.global::<Feed>().get_cells().row_count(); // keeps `Model` in use on every platform
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_window_place_is_kept_only_while_it_is_reachable() {
        // one monitor at 0,0 sized 1920x1080
        let one = (0, 0, 1920, 1080);
        assert!(on_screen(100, 100, one), "a normal spot is fine");
        assert!(on_screen(0, 0, one), "the very corner is fine");
        assert!(!on_screen(1900, 100, one), "too far right to grab the title bar");
        assert!(!on_screen(100, 1070, one), "title bar below the screen");
        assert!(!on_screen(-50, 100, one), "left of the screen");
        assert!(!on_screen(100, -10, one), "above the screen");
        // a second monitor to the left (negative x) is still a screen
        let two = (-1920, 0, 3840, 1080);
        assert!(on_screen(-1800, 100, two), "on the left monitor");
        assert!(!on_screen(-5000, 100, two), "off every monitor (unplugged)");
        // no desktop at all
        assert!(!on_screen(0, 0, (0, 0, 0, 0)));
    }

    #[test]
    fn the_palette_finds_things_by_a_few_letters() {
        assert_eq!(commands("").len(), 8, "the first eight when nothing is typed");
        let labels = |q: &str| commands(q).into_iter().map(|c| c.label.to_string()).collect::<Vec<_>>();
        assert_eq!(labels("priv"), ["Go to Privacy"]);
        assert_eq!(labels("copy hash"), ["Copy the order hash", "Copy the sealed block's hash"]);
        assert_eq!(labels("sigilgraph"), ["Ask the public node"], "found by its hint too");
        assert_eq!(labels("HIDE"), ["Hide or show addresses"]);
        assert_eq!(labels("clicks"), ["Show the keys & clicks"]);
        assert!(labels("zzz").is_empty());
        let mut ids: Vec<i32> = COMMANDS.iter().map(|c| c.0).collect();
        ids.dedup();
        assert_eq!(ids.len(), COMMANDS.len(), "no id twice");
    }
}
