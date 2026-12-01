//! From what the node said to what the window shows: words, numbers, shapes.
//! Nothing here touches the network or the screen, so all of it is tested.

use std::collections::{BTreeMap, VecDeque};

use crate::api::{self, GLYPHS_PER_SIGIL};

// ── words and numbers ───────────────────────────────────────────────────────

/// 26990792 → "26,990,792".
pub fn int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Glyphs as SIGIL with `decimals` places: 1237497879235388 → "123,749.79".
pub fn sigil(glyphs: f64, decimals: usize) -> String {
    let v = glyphs / GLYPHS_PER_SIGIL;
    let scale = 10f64.powi(decimals as i32);
    let r = (v * scale).round() / scale;
    let whole = r.trunc() as u64;
    if decimals == 0 {
        return int(whole);
    }
    let frac = ((r - r.trunc()) * scale).round() as u64;
    format!("{}.{:0width$}", int(whole), frac, width = decimals)
}

/// A hashrate as a number and its unit: 174556981 → ("174.6", "MH/s").
pub fn hps(v: f64) -> (String, &'static str) {
    const UNITS: [&str; 6] = ["H/s", "kH/s", "MH/s", "GH/s", "TH/s", "PH/s"];
    let mut x = v.max(0.0);
    let mut u = 0;
    while x >= 1000.0 && u + 1 < UNITS.len() {
        x /= 1000.0;
        u += 1;
    }
    let text = if x >= 100.0 || u == 0 { format!("{x:.0}") } else if x >= 10.0 { format!("{x:.1}") } else { format!("{x:.2}") };
    (text, UNITS[u])
}

/// How long ago, in the fewest words: 0 → "now", 42 → "42 s", 600 → "10 min", 7200 → "2 h".
pub fn ago(secs: u64) -> String {
    match secs {
        0..=1 => "now".into(),
        2..=119 => format!("{secs} s"),
        120..=7199 => format!("{} min", secs / 60),
        7200..=172_799 => format!("{} h", secs / 3600),
        _ => format!("{} d", secs / 86_400),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Places on one ring (degrees), moved apart just enough that no two are closer than
/// `min_gap`. A peer's place comes from its name, so two can land on top of each other;
/// this nudges only those, and leaves every other one where it was. When the ring is too
/// full for the gap, they are spaced evenly instead. Same input, same answer.
pub fn spread(angles: &[f32], min_gap: f32) -> Vec<f32> {
    let n = angles.len();
    if n < 2 {
        return angles.to_vec();
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| angles[a].total_cmp(&angles[b]).then(a.cmp(&b)));
    let mut a: Vec<f32> = order.iter().map(|&i| angles[i]).collect();
    if n as f32 * min_gap >= 360.0 {
        let (start, step) = (a[0], 360.0 / n as f32);
        for (k, v) in a.iter_mut().enumerate() {
            *v = start + step * k as f32;
        }
    } else {
        for _ in 0..400 {
            let mut moved = false;
            for k in 0..n {
                let j = (k + 1) % n;
                let gap = if j == 0 { a[0] + 360.0 - a[k] } else { a[j] - a[k] };
                if gap < min_gap - 0.01 {
                    let push = (min_gap - gap) / 2.0;
                    a[k] -= push;
                    a[j] += push;
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
    }
    let mut out = vec![0.0; n];
    for (k, &i) in order.iter().enumerate() {
        out[i] = a[k].rem_euclid(360.0);
    }
    out
}

#[cfg(test)]
mod spread_tests {
    use super::spread;

    fn least_gap(a: &[f32]) -> f32 {
        let mut s = a.to_vec();
        s.sort_by(|x, y| x.total_cmp(y));
        let mut least = s[0] + 360.0 - s[s.len() - 1];
        for w in s.windows(2) {
            least = least.min(w[1] - w[0]);
        }
        least
    }

    #[test]
    fn close_ones_are_moved_apart_and_far_ones_are_left() {
        let out = spread(&[10.0, 200.0, 13.0], 18.0);
        assert!(least_gap(&out) >= 17.9, "{out:?}");
        assert_eq!(out[1], 200.0);
        // moved by the same amount each way, and still in the same order
        assert!((out[0] - 2.5).abs() < 0.1 && (out[2] - 20.5).abs() < 0.1, "{out:?}");
    }

    #[test]
    fn works_across_zero_and_in_a_crowd() {
        assert!(least_gap(&spread(&[359.0, 1.0], 18.0)) >= 17.9);
        assert!(least_gap(&spread(&[5.0, 6.0, 7.0, 8.0, 20.0, 21.0, 300.0], 18.0)) >= 17.8);
        // too many for the gap: evenly round the ring
        let full = spread(&[0.0; 30], 18.0);
        assert!((least_gap(&full) - 12.0).abs() < 0.1, "{full:?}");
        assert_eq!(spread(&[42.0], 18.0), vec![42.0]);
    }
}

/// "4c022768f29f…c09791d1": enough of a hash to tell two apart at a glance.
pub fn short(s: &str, head: usize, tail: usize) -> String {
    if s.chars().count() <= head + tail + 1 {
        return s.to_string();
    }
    let h: String = s.chars().take(head).collect();
    let t: String = s.chars().skip(s.chars().count() - tail).collect();
    format!("{h}…{t}")
}

/// A percentage for people: 100 → "100", 0.589 → "0.59", 6.94 → "6.9".
pub fn pct(v: f64) -> String {
    if v >= 99.95 || v == 0.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else if v >= 1.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

/// Where a peer is, from its address, in a word: this machine, a private network, the internet.
pub fn place(multiaddr: &str) -> &'static str {
    let ip = multiaddr.split('/').nth(2).unwrap_or("");
    if ip == "127.0.0.1" || ip == "::1" {
        // the node's, not the reader's: the window may be looking through a node far away
        "the node's machine"
    } else if ip.starts_with("10.") || ip.starts_with("192.168.") || (ip.starts_with("172.") && ip.split('.').nth(1).and_then(|o| o.parse::<u8>().ok()).is_some_and(|o| (16..32).contains(&o))) {
        "private network"
    } else if ip.is_empty() {
        "unknown"
    } else {
        "internet"
    }
}

/// All SIGIL ever minted, from the two places it can be. The node's `native_supply` is
/// only what is held in the open; what sits in the shielded pool comes on top, and the
/// 21M cap is on the two together (`sigil-state/src/shielded.rs`). Returns glyphs
/// minted, the part of the cap that is (0..1), and the part of the minted that is
/// shielded (0..1).
pub fn issued(open: f64, shielded: f64, cap: f64) -> (f64, f64, f64) {
    let total = open.max(0.0) + shielded.max(0.0);
    let of_cap = if cap > 0.0 { (total / cap).clamp(0.0, 1.0) } else { 0.0 };
    let hidden = if total > 0.0 { shielded.max(0.0) / total } else { 0.0 };
    (total, of_cap, hidden)
}

// ── the rhythm of the chain ─────────────────────────────────────────────────

/// Blocks per second, from heights seen over time: steady enough to read, quick enough to follow.
#[derive(Default)]
pub struct Rate {
    seen: VecDeque<(f64, u64)>,
}

impl Rate {
    /// Note `height` at `t` seconds; returns blocks per second over the last ~20 s.
    pub fn push(&mut self, t: f64, height: u64) -> f64 {
        if self.seen.back().is_some_and(|&(_, h)| height < h) {
            self.seen.clear(); // another node, or a reset: start over
        }
        self.seen.push_back((t, height));
        while self.seen.len() > 2 && t - self.seen[0].0 > 20.0 {
            self.seen.pop_front();
        }
        let (t0, h0) = self.seen[0];
        if t - t0 < 0.5 {
            return 0.0;
        }
        (height - h0) as f64 / (t - t0)
    }

    /// Whether there is a pace to speak of yet: two looks, at least half a second apart.
    /// Before that the 0 that `push` returns is "not measured", not "no blocks".
    pub fn measured(&self) -> bool {
        match (self.seen.front(), self.seen.back()) {
            (Some(first), Some(last)) => last.0 - first.0 >= 0.5,
            _ => false,
        }
    }
}

/// The chain's heartbeat: how many blocks arrived in each of the last `BEATS` slices of
/// `SLICE_MS`, newest last. Fed from the node's event stream, where every block has its
/// own time.
pub const BEATS: usize = 96;
pub const SLICE_MS: u64 = 250;

#[derive(Default)]
pub struct Pulse {
    /// (slice number, blocks in it), oldest first.
    slices: VecDeque<(u64, u32)>,
    last_height: u64,
}

impl Pulse {
    pub fn tip(&mut self, height: u64, ts_ms: u64) {
        if height <= self.last_height {
            return; // the same block told twice
        }
        self.last_height = height;
        let slice = ts_ms / SLICE_MS;
        match self.slices.back_mut() {
            Some((s, n)) if *s == slice => *n += 1,
            _ => self.slices.push_back((slice, 1)),
        }
        while self.slices.len() > BEATS * 2 {
            self.slices.pop_front();
        }
    }

    /// Whether any block was heard of in the stretch `beats` shows. False with a node that
    /// does not send its blocks as they arrive: a flat line then means "not told", not
    /// "no blocks", and the window must not draw it as a heartbeat.
    pub fn heard(&self, now_ms: u64) -> bool {
        let first = (now_ms / SLICE_MS).saturating_sub(BEATS as u64 - 1);
        self.slices.back().is_some_and(|&(s, _)| s >= first)
    }

    /// The last `BEATS` slices up to `now_ms`, as heights 0..1 (1 = the busiest slice shown).
    pub fn beats(&self, now_ms: u64) -> Vec<f32> {
        let last = now_ms / SLICE_MS;
        let first = last.saturating_sub(BEATS as u64 - 1);
        let mut out = vec![0u32; BEATS];
        for &(s, n) in &self.slices {
            if s >= first && s <= last {
                out[(s - first) as usize] = n;
            }
        }
        let top = out.iter().copied().max().unwrap_or(0).max(1) as f32;
        out.into_iter().map(|n| n as f32 / top).collect()
    }
}

// ── shapes ──────────────────────────────────────────────────────────────────

/// `values` as bars 0..1 for a chart `n` bars wide (each bar the mean of its share of the
/// values), with the lowest and highest value shown. The floor is a little under the
/// lowest value, so a steady series still has a visible shape instead of a full block.
pub fn bars(values: &[f64], n: usize) -> (Vec<f32>, f64, f64) {
    if values.is_empty() || n == 0 {
        return (Vec::new(), 0.0, 0.0);
    }
    let n = n.min(values.len());
    let means: Vec<f64> = (0..n)
        .map(|i| {
            let (a, b) = (i * values.len() / n, ((i + 1) * values.len() / n).max(i * values.len() / n + 1));
            values[a..b].iter().sum::<f64>() / (b - a) as f64
        })
        .collect();
    let (lo, hi) = means.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    let floor = if hi > lo { (lo - (hi - lo) * 0.35).max(0.0) } else { lo * 0.5 };
    let span = (hi - floor).max(f64::MIN_POSITIVE);
    (means.iter().map(|v| ((v - floor) / span).clamp(0.04, 1.0) as f32).collect(), lo, hi)
}

/// What each bar of [`bars`] stands for, in words: its mean value with its unit, and how
/// long before `now` its newest reading was taken ("now", "40 min", "3 h"). `points` are
/// (unix time, value), oldest first; the time may be in seconds or milliseconds. The bars
/// are cut exactly as `bars` cuts them, so note `i` belongs to bar `i`.
pub fn bar_notes(points: &[(u64, f64)], n: usize, now: u64) -> Vec<(String, String)> {
    if points.is_empty() || n == 0 {
        return Vec::new();
    }
    let n = n.min(points.len());
    (0..n)
        .map(|i| {
            let (a, b) = (i * points.len() / n, ((i + 1) * points.len() / n).max(i * points.len() / n + 1));
            let mean = points[a..b].iter().map(|p| p.1).sum::<f64>() / (b - a) as f64;
            let at = points[b - 1].0;
            let at = if at > 100_000_000_000 { at / 1000 } else { at };
            let (v, unit) = hps(mean);
            (format!("{v} {unit}"), ago(now.saturating_sub(at)))
        })
        .collect()
}

/// A block as the chain view draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// Column from the left (oldest shown = 0) and lane (0 = the spine).
    pub col: usize,
    pub lane: usize,
    pub height: u64,
    pub hash: String,
    pub producer: String,
    pub blue: bool,
    pub merges: usize,
    /// 0..1, the same for every block of one producer: its colour.
    pub hue: f32,
}

/// The last `cols` heights as columns. One block per height is the spine (lane 0);
/// further blocks at the same height — a real braid — take the lanes below it.
pub fn weave(blocks: &[api::Block], cols: usize) -> Vec<Cell> {
    let mut by_height: BTreeMap<u64, Vec<&api::Block>> = BTreeMap::new();
    for b in blocks {
        by_height.entry(b.height).or_default().push(b);
    }
    let heights: Vec<u64> = by_height.keys().rev().take(cols).rev().copied().collect();
    let mut out = Vec::new();
    for (col, h) in heights.iter().enumerate() {
        let mut here = by_height[h].clone();
        // Blue first, then by hash: the same blocks always land in the same lanes.
        here.sort_by(|a, b| b.is_blue.cmp(&a.is_blue).then(a.hash.cmp(&b.hash)));
        for (lane, b) in here.into_iter().enumerate() {
            let hue = b.producer.iter().take(4).fold(0u32, |a, &x| a.wrapping_mul(31).wrapping_add(x as u32)) % 360;
            out.push(Cell {
                col,
                lane,
                height: b.height,
                hash: hex(&b.hash),
                producer: hex(&b.producer),
                blue: b.is_blue,
                merges: b.merge_parents.len(),
                hue: hue as f32 / 360.0,
            });
        }
    }
    out
}

// ── the second witness ──────────────────────────────────────────────────────

/// Do two nodes tell the same history?
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// No second node to ask.
    Alone,
    /// The second node cannot be reached, so nothing is cross-checking the first right now.
    Unreachable(String),
    /// Not comparable yet (no answer from one side, or their heights are far apart).
    Waiting(String),
    /// Same commitment to the order of blocks; `exact` when the very same height was
    /// seen on both with the same block.
    Agree { height: u64, exact: bool },
    /// Different, and it stayed different: one of them is on another history.
    Disagree { height: u64, ours: String, theirs: String },
}

/// Compares what two nodes certify. A node's `order_hash` commits to the order of all
/// blocks up to a point and changes only every so often, so two honest nodes show the
/// same one although they are never asked at the same height. A difference right at such
/// a change is time passing, not a fork: only one that persists counts.
#[derive(Default)]
pub struct Witness {
    ours: BTreeMap<u64, String>,
    theirs: BTreeMap<u64, String>,
    last_ours: Option<(u64, String)>,
    last_theirs: Option<(u64, String)>,
    differing: u32,
}

/// Heights further apart than this are not compared (one node is behind, not lying).
const NEAR: u64 = 2_000;
/// So many differing looks in a row before it is called a disagreement.
const PERSIST: u32 = 6;

impl Witness {
    pub fn ours(&mut self, c: &api::Certificate) {
        self.ours.insert(c.height, c.spine_block_hash.clone());
        self.last_ours = Some((c.height, c.order_hash.clone()));
        trim(&mut self.ours);
    }

    pub fn theirs(&mut self, c: &api::Certificate) {
        self.theirs.insert(c.height, c.spine_block_hash.clone());
        self.last_theirs = Some((c.height, c.order_hash.clone()));
        trim(&mut self.theirs);
    }

    /// Call once per look (after both sides were asked).
    pub fn verdict(&mut self) -> Verdict {
        let (Some((ha, oa)), Some((hb, ob))) = (&self.last_ours, &self.last_theirs) else {
            return Verdict::Waiting("waiting for both nodes to answer".into());
        };
        // The strongest evidence: the very same height seen on both sides.
        let same = self.ours.iter().rev().find_map(|(h, a)| self.theirs.get(h).map(|b| (*h, a, b)));
        if let Some((h, a, b)) = same {
            if a != b {
                return Verdict::Disagree { height: h, ours: a.clone(), theirs: b.clone() };
            }
        }
        if ha.abs_diff(*hb) > NEAR {
            self.differing = 0;
            return Verdict::Waiting(format!("the other node is {} blocks {}", int(ha.abs_diff(*hb)), if hb < ha { "behind" } else { "ahead" }));
        }
        if oa == ob {
            self.differing = 0;
            return Verdict::Agree { height: (*ha).min(*hb), exact: same.is_some() };
        }
        self.differing += 1;
        if self.differing >= PERSIST {
            Verdict::Disagree { height: (*ha).min(*hb), ours: oa.clone(), theirs: ob.clone() }
        } else {
            Verdict::Waiting("the order commitment is changing — looking again".into())
        }
    }
}

fn trim(m: &mut BTreeMap<u64, String>) {
    while m.len() > 512 {
        let first = *m.keys().next().unwrap();
        m.remove(&first);
    }
}

/// Which miner a name of the reader's own belongs to: the address it is paid to, and the
/// name it reports (one address can run several machines).
pub fn label_key(wallet: &str, rig: &str) -> String {
    if rig.is_empty() {
        wallet.to_string()
    } else {
        format!("{wallet}/{rig}")
    }
}

/// A name as typed, made fit to keep: line breaks and other control characters become
/// spaces, runs of spaces become one, the ends are trimmed, and it is cut at 40 characters.
/// `None` when nothing is left — which means "no name of my own; show what the miner reports".
pub fn clean_label(typed: &str) -> Option<String> {
    let one_line: String = typed.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let spaced = one_line.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = spaced.chars().take(40).collect();
    let cut = cut.trim().to_string();
    (!cut.is_empty()).then_some(cut)
}

#[cfg(test)]
mod label_tests {
    use super::{clean_label, label_key};

    #[test]
    fn a_name_of_ones_own_is_kept_tidy_and_an_empty_one_is_none() {
        assert_eq!(clean_label("  the rig\tin the  attic\r\n"), Some("the rig in the attic".to_string()));
        assert_eq!(clean_label("Søren's 5090 ⛏"), Some("Søren's 5090 ⛏".to_string()), "not only ASCII");
        assert_eq!(clean_label("   \n "), None);
        assert_eq!(clean_label(""), None);
        assert_eq!(clean_label(&"x".repeat(100)).map(|s| s.chars().count()), Some(40));
    }

    #[test]
    fn a_name_belongs_to_one_machine_of_one_address() {
        assert_eq!(label_key("60ab", "rig-1"), "60ab/rig-1");
        assert_ne!(label_key("60ab", "rig-1"), label_key("60ab", "rig-2"));
        assert_eq!(label_key("60ab", ""), "60ab");
    }
}

/// Whether a picture (4 bytes a pixel) is one flat colour throughout — a window that was
/// not drawn, not a picture of anything.
pub fn flat(pixels: &[u8]) -> bool {
    pixels.len() >= 4 && pixels.chunks_exact(4).all(|p| p == &pixels[..4])
}

#[cfg(test)]
mod flat_tests {
    #[test]
    fn a_flat_picture_is_told_from_a_drawn_one() {
        assert!(super::flat(&[255, 255, 255, 255, 255, 255, 255, 255]));
        assert!(!super::flat(&[255, 255, 255, 255, 12, 10, 20, 255]));
        assert!(!super::flat(&[]), "no picture at all is not a flat one");
    }
}

/// How many blocks the seal is behind the tip, when the seal was read `lag` seconds after
/// the tip. Read close together, it is the difference. Read further apart (a slow node),
/// the chain moved on in between by about `rate × lag` blocks: the tip is taken to be that
/// much higher by the time the seal was read. Without a pace to allow for that the answer
/// is `None` — not known yet — instead of a number that is mostly the node's slowness.
pub fn seal_gap(tip: u64, sealed: u64, lag: f64, rate: Option<f64>) -> Option<u64> {
    if lag < 0.75 {
        return Some(tip.saturating_sub(sealed));
    }
    let tip_then = tip as f64 + (rate? * lag).max(0.0);
    Some((tip_then - sealed as f64).round().max(0.0) as u64)
}

// ── one honest sentence ─────────────────────────────────────────────────────

/// What is true right now, in one line a person can read.
///
/// `seal` is (blocks behind, how, signers). A part is `None` when the node did not answer
/// it: that part is then left unsaid, and the line ends by saying so — a missing answer
/// must never read as "no peers" or "sealed millions of blocks behind".
pub fn sentence(rate: Option<f64>, seal: Option<(Option<u64>, &str, u64)>, peers: Option<u64>, shielded_pct: Option<f64>) -> String {
    let mut parts = vec![match rate {
        // one look at the height is not a pace: nothing is said about blocks arriving or not
        None => "the pace not measured yet".to_string(),
        Some(rate) if rate >= 0.05 => format!("{rate:.1} blocks a second"),
        Some(_) => "no new blocks right now".to_string(),
    }];
    let all = seal.is_some() && peers.is_some() && shielded_pct.is_some();
    if let Some((gap, gate, committee)) = seal {
        let seal = match gap {
            None => "sealed".to_string(), // how far behind is not measured yet: not said
            Some(0) => "sealed at the tip".to_string(),
            Some(1) => "sealed one block behind".to_string(),
            Some(n) => format!("sealed {} blocks behind", int(n)),
        };
        let by = if committee <= 1 || gate == "solo" { " by a single signer".to_string() } else { format!(" by {committee} signers") };
        parts.push(format!("{seal}{by}"));
    }
    if let Some(peers) = peers {
        parts.push(match peers {
            0 => "no peers".to_string(),
            1 => "1 peer".to_string(),
            n => format!("{n} peers"),
        });
    }
    if let Some(p) = shielded_pct {
        parts.push(format!("{} % of the hashrate shielded", pct(p)));
    }
    if !all {
        parts.push("the rest the node did not answer".to_string());
    }
    format!("{}.", parts.join(", "))
}

/// What a careful person should know before trusting the numbers: the limits, plainly.
pub fn limits(committee: u64, gate: &str, producers: usize, witness: &Verdict, endpoint_is_remote: bool) -> Vec<String> {
    let mut out = Vec::new();
    if committee <= 1 || gate == "solo" {
        out.push("Finality is signed by one key. A sealed block here means the producer says so — not that a committee agreed.".to_string());
    }
    if producers <= 1 {
        out.push("Every recent block came from one producer. The chain is a line, not yet a braid of several.".to_string());
    }
    match witness {
        Verdict::Alone => out.push("Only one node is being asked. Add a second one to cross-check what it says.".to_string()),
        Verdict::Agree { .. } => out.push("Two nodes agree — but if both follow the same producer, that shows they are in sync, not that they are independent.".to_string()),
        _ => {}
    }
    if endpoint_is_remote {
        out.push("You are looking through someone else's node. Run your own (sigil-top) to see for yourself.".to_string());
    }
    out.push("Shielded amounts and owners cannot be seen from here, by design: only how many notes exist and how many were spent.".to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{parse, Block, Certificate, HashPoint, Recent};

    #[test]
    fn numbers_read_like_numbers() {
        assert_eq!((int(0), int(999), int(1000), int(26_990_792)), ("0".into(), "999".into(), "1,000".into(), "26,990,792".into()));
        assert_eq!(sigil(1_237_497_879_235_388.0, 2), "123,749.79");
        assert_eq!(sigil(28_765_200_947.0, 4), "2.8765");
        assert_eq!(sigil(2.1e17, 0), "21,000,000");
        assert_eq!(sigil(9_999_999_999.0, 2), "1.00", "rounds up into the next whole");
        assert_eq!(hps(174_556_981.0), ("175".to_string(), "MH/s"));
        assert_eq!(hps(34_600_000.0), ("34.6".to_string(), "MH/s"));
        assert_eq!(hps(1_500.0), ("1.50".to_string(), "kH/s"));
        assert_eq!(hps(0.0), ("0".to_string(), "H/s"));
        assert_eq!((ago(0), ago(42), ago(175), ago(7200), ago(200_000)), ("now".into(), "42 s".into(), "2 min".into(), "2 h".into(), "2 d".into()));
        assert_eq!(short("4c022768f29fd921f6693329ca3e5999a876ecf3f3264d0ee8eb7f32c09791d1", 8, 6), "4c022768…9791d1");
        assert_eq!(short("abc", 8, 6), "abc");
        assert_eq!((pct(100.0), pct(0.589), pct(6.94), pct(42.25)), ("100".into(), "0.59".into(), "6.9".into(), "42.2".into()));
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
        assert_eq!((place("/ip4/127.0.0.1/tcp/9523"), place("/ip4/10.77.0.5/tcp/9501"), place("/ip4/172.20.1.1/tcp/1"), place("/ip4/199.19.76.102/tcp/9501")), ("the node's machine", "private network", "private network", "internet"));
    }

    #[test]
    fn what_was_minted_is_the_open_part_and_the_shielded_part_together() {
        // The live node, 2026-11-27: 123,749.79 SIGIL in the open, 157,131.94 shielded.
        let (total, of_cap, hidden) = issued(1_237_497_879_235_388.0, 1_571_319_447_000_000.0, 2.1e17);
        assert_eq!(sigil(total, 2), "280,881.73");
        assert!((of_cap * 100.0 - 1.3375).abs() < 0.001, "{of_cap}");
        assert!((hidden * 100.0 - 55.94).abs() < 0.01, "{hidden}");
        assert_eq!(issued(0.0, 0.0, 2.1e17), (0.0, 0.0, 0.0), "nothing minted: no division by nothing");
        assert_eq!(issued(5.0, 0.0, 0.0), (5.0, 0.0, 0.0));
    }

    #[test]
    fn the_pace_follows_the_heights() {
        let mut r = Rate::default();
        assert!(!r.measured());
        assert_eq!(r.push(0.0, 100), 0.0, "one look is not a pace");
        assert!(!r.measured(), "and must not be shown as a pace of nothing");
        assert!((r.push(2.0, 120) - 10.0).abs() < 1e-9);
        assert!(r.measured());
        assert!((r.push(4.0, 150) - 12.5).abs() < 1e-9);
        // Old looks fall out: after a pause the pace is that of the last 20 s.
        let now = r.push(60.0, 150);
        assert!(now < 0.01, "{now}");
        // Another node (lower height): start over instead of a negative pace.
        assert_eq!(r.push(61.0, 90), 0.0);
    }

    #[test]
    fn the_heartbeat_counts_blocks_per_slice() {
        let mut p = Pulse::default();
        let t0 = 1_795_796_200_000u64;
        assert!(!p.heard(t0), "nothing heard yet");
        p.tip(1, t0 - 60_000);
        assert!(!p.heard(t0), "a block a minute ago is outside what is drawn");
        p.tip(2, t0 - 1_000);
        assert!(p.heard(t0));
        let mut p = Pulse::default();
        for (i, dt) in [0u64, 60, 120, 600, 610, 2000].iter().enumerate() {
            p.tip(1000 + i as u64, t0 + dt);
        }
        p.tip(1005, t0 + 2001); // told twice: counted once
        let b = p.beats(t0 + 2100);
        assert_eq!(b.len(), BEATS);
        let last: Vec<f32> = b[BEATS - 9..].to_vec();
        // slices of 250 ms: [0..250) has 3 blocks, [500..750) has 2, [2000..2250) has 1.
        assert_eq!(last, vec![1.0, 0.0, 2.0 / 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0 / 3.0]);
        assert!(p.beats(t0 + 10 * 60_000).iter().all(|&v| v == 0.0), "long silence is flat");
    }

    #[test]
    fn a_day_of_hashrate_becomes_bars_with_a_shape() {
        let h: Vec<HashPoint> = parse(include_str!("../tests/fixtures/hashrate.json"), Some("history")).unwrap();
        let values: Vec<f64> = h.iter().map(|p| p.hashrate).collect();
        let (b, lo, hi) = bars(&values, 96);
        assert_eq!(b.len(), 96);
        assert!(b.iter().all(|v| (0.04..=1.0).contains(v)));
        assert!(b.iter().any(|&v| v == 1.0), "the highest bar is full height");
        assert!(lo > 1e7 && hi > lo && hi < 1e10, "{lo} {hi}");
        assert!(b.iter().copied().fold(1.0f32, f32::min) > 0.15, "the lowest bar is not on the floor: the floor sits under it");
        // Each bar can be read: its value, and how long ago. Cut exactly like the bars.
        let now = 1_800_000_000;
        let pts: Vec<(u64, f64)> = (0..8u64).map(|i| (now - (7 - i) * 3600, 1.0e6 * (i + 1) as f64)).collect();
        let notes = bar_notes(&pts, 4, now);
        assert_eq!(notes.len(), bars(&pts.iter().map(|p| p.1).collect::<Vec<_>>(), 4).0.len());
        assert_eq!(notes[0], (format!("{} {}", hps(1.5e6).0, hps(1.5e6).1), "6 h".to_string()), "mean of the first two, read at the newer one");
        assert_eq!(notes[3].1, "now");
        let ms: Vec<(u64, f64)> = pts.iter().map(|p| (p.0 * 1000, p.1)).collect();
        assert_eq!(bar_notes(&ms, 4, now), notes, "times in milliseconds read the same");
        assert!(bar_notes(&[], 4, now).is_empty());
        assert_eq!(bars(&[], 10).0.len(), 0);
        assert_eq!(bars(&[5.0, 5.0, 5.0], 8).0, vec![1.0, 1.0, 1.0], "a flat series is flat, and never more bars than values");
    }

    #[test]
    fn the_chain_is_laid_out_as_columns_and_lanes() {
        let r: Recent = parse(include_str!("../tests/fixtures/recent.json"), None).unwrap();
        let cells = weave(&r.blocks, 40);
        assert_eq!(cells.len(), 40, "today: one block per height, the last 40 heights");
        assert!(cells.iter().all(|c| c.lane == 0 && c.blue && c.hash.len() == 64));
        assert!(cells.windows(2).all(|w| w[1].col == w[0].col + 1 && w[1].height == w[0].height + 1));
        assert_eq!(cells.last().unwrap().height, r.blocks.last().unwrap().height, "the newest is on the right");
        assert!(cells.windows(2).all(|w| w[0].hue == w[1].hue), "one producer, one colour");
        // Two blocks at one height: the blue one is the spine, the other takes the lane below.
        let b = |h: u64, id: u8, blue: bool, producer: u8| Block { hash: vec![id; 32], parent: vec![0; 32], merge_parents: if blue { vec![] } else { vec![vec![1; 32]] }, height: h, producer: vec![producer; 32], is_blue: blue };
        let cells = weave(&[b(7, 9, false, 2), b(7, 3, true, 1), b(8, 4, true, 1)], 10);
        assert_eq!(cells.iter().map(|c| (c.col, c.lane, c.blue, c.merges)).collect::<Vec<_>>(), vec![(0, 0, true, 0), (0, 1, false, 1), (1, 0, true, 0)]);
        assert_ne!(cells[0].hue, cells[1].hue, "another producer, another colour");
    }

    fn cert(height: u64, order: &str, spine: &str) -> Certificate {
        Certificate { height, order_hash: order.into(), spine_block_hash: spine.into(), ..Default::default() }
    }

    #[test]
    fn two_nodes_are_compared_without_false_alarms() {
        let mut w = Witness::default();
        assert!(matches!(w.verdict(), Verdict::Waiting(_)));
        w.ours(&cert(1000, "aa", "s1000"));
        assert!(matches!(w.verdict(), Verdict::Waiting(_)), "one side is not a comparison");
        // Never asked at the same height, same order commitment: they agree.
        w.theirs(&cert(1012, "aa", "s1012"));
        assert_eq!(w.verdict(), Verdict::Agree { height: 1000, exact: false });
        // The same height seen on both, same block: agreement on the block itself.
        w.ours(&cert(1012, "aa", "s1012"));
        assert_eq!(w.verdict(), Verdict::Agree { height: 1012, exact: true });
        // The commitment changes on one side first: not an alarm…
        w.ours(&cert(1500, "bb", "s1500"));
        assert!(matches!(w.verdict(), Verdict::Waiting(_)));
        // …and the other follows.
        w.theirs(&cert(1510, "bb", "s1510"));
        assert_eq!(w.verdict(), Verdict::Agree { height: 1500, exact: true });
        // A node far behind is behind, not wrong.
        w.theirs(&cert(900_000, "zz", "x"));
        assert!(matches!(w.verdict(), Verdict::Waiting(t) if t.contains("ahead")));
    }

    #[test]
    fn a_real_difference_is_called_out() {
        // Different commitments that stay different.
        let mut w = Witness::default();
        for i in 0..PERSIST as u64 {
            w.ours(&cert(2000 + i * 10, "aa", &format!("a{i}")));
            w.theirs(&cert(2005 + i * 10, "cc", &format!("c{i}")));
            let v = w.verdict();
            if i + 1 < PERSIST as u64 {
                assert!(matches!(v, Verdict::Waiting(_)), "look {i}: {v:?}");
            } else {
                assert_eq!(v, Verdict::Disagree { height: 2050, ours: "aa".into(), theirs: "cc".into() });
            }
        }
        // Two different blocks at the very same height: said at once.
        let mut w = Witness::default();
        w.ours(&cert(3000, "aa", "block-x"));
        w.theirs(&cert(3000, "aa", "block-y"));
        assert_eq!(w.verdict(), Verdict::Disagree { height: 3000, ours: "block-x".into(), theirs: "block-y".into() });
    }

    #[test]
    fn the_sentence_and_the_limits_say_what_is_so() {
        assert_eq!(sentence(Some(8.44), Some((Some(1), "solo", 1)), Some(9), Some(100.0)), "8.4 blocks a second, sealed one block behind by a single signer, 9 peers, 100 % of the hashrate shielded.");
        assert_eq!(sentence(Some(0.0), Some((Some(0), "quorum", 3)), Some(1), Some(42.25)), "no new blocks right now, sealed at the tip by 3 signers, 1 peer, 42.2 % of the hashrate shielded.");
        assert!(sentence(Some(12.0), Some((Some(511), "depth", 2)), Some(0), Some(0.0)).contains("sealed 511 blocks behind by 2 signers, no peers"));
        // sealed, but how far behind is not measured: the distance is left out
        assert!(sentence(None, Some((None, "solo", 1)), None, None).starts_with("the pace not measured yet, sealed by a single signer, "));

        // The seal is read after the height. Read close together, the difference is the gap.
        assert_eq!(seal_gap(1000, 998, 0.2, None), Some(2));
        assert_eq!(seal_gap(1000, 998, 0.2, Some(8.0)), Some(2));
        assert_eq!(seal_gap(1000, 1003, 0.2, Some(8.0)), Some(0), "never below nothing");
        // Read 2.7 s later at 8 blocks a second, the tip was about 22 higher by then:
        // a seal 20 above the height read is about 2 behind the tip of its own moment.
        assert_eq!(seal_gap(1000, 1020, 2.7, Some(8.0)), Some(2));
        assert_eq!(seal_gap(1000, 1030, 2.7, Some(8.0)), Some(0));
        // Read far apart with no pace to allow for it: not said.
        assert_eq!(seal_gap(1000, 1020, 2.7, None), None);
        // what the node did not answer is left unsaid, and the line says that it is
        assert_eq!(sentence(Some(7.9), None, None, None), "7.9 blocks a second, the rest the node did not answer.");
        assert_eq!(sentence(Some(7.9), None, Some(10), Some(100.0)), "7.9 blocks a second, 10 peers, 100 % of the hashrate shielded, the rest the node did not answer.");
        // the first look: no pace yet, and that is not "no new blocks"
        assert_eq!(sentence(None, Some((Some(0), "solo", 1)), Some(9), Some(100.0)), "the pace not measured yet, sealed at the tip by a single signer, 9 peers, 100 % of the hashrate shielded.");
        let l = limits(1, "solo", 1, &Verdict::Alone, true);
        assert_eq!(l.len(), 5);
        assert!(l[0].contains("one key") && l[1].contains("one producer") && l[2].contains("second one") && l[3].contains("someone else's node"));
        let l = limits(3, "quorum", 4, &Verdict::Agree { height: 1, exact: true }, false);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(l[0].contains("same producer") && l[1].contains("by design"));
    }
}
