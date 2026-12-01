// sigil-top/src/w_pay.rs — [W] pays from the WHOLE private balance (2026-12-01).
//
// WHY (measured 2026-12-01, Viktor paying a community manager from [W] on his PC): [W]'s Send could spend only ONE
// coin that [W] itself had deposited and recorded in the browser (`serve.rs` `pay` + `mine_local_api`
// `mine-send-private`, which rebuilds candidates as `account7.note(index, value)`), and only from the live
// generation. Coins received from others, change from earlier payments and everything in the sealed generations were
// invisible to it, so a wallet holding 26,661 SIGIL privately "could not pay": it tried to top up from the 18 SIGIL
// public balance and stopped without sending anything. The web wallet and the phone have combined coins since
// 2026-10-13 (two-input proof); [W] never learned it.
//
// NOW: the coins come from the private-balance scanner (`shield_scan`), which finds every note this seed can open in
// every v7 generation, nets spends under the chain's scoping rule, and (since this change) keeps each note's opening.
// One proof spends 1, 2 or 4 coins of ONE generation — the arities the node accepts (`spend_full_v7`, `_v7_2`,
// `_v7_k` with ACCEPTED_WIDE = [4]). When no such set covers amount + fee, the biggest coins of the richest generation
// are first combined into one coin to ourselves; the job waits for that to land, rescans and plans again.
//
// SECRET-SAFETY: nothing derived from the seed leaves this process except what a payment always publishes (proof,
// nullifiers, commitments, sealed envelopes). Progress strings carry amounts and counts, never keys or openings.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use sigil_shield::note_v7::Digest4;
use sigil_shield::wallet_v7::{
    build_spend_2_v7, build_spend_k_v7, build_spend_v7, scoped_nullifier_v7, seal_output_v7, AccountV7, NoteStoreV7,
    OwnedNoteV7, SpendBundleV7,
};

use crate::shield_scan::{http_getter, ShieldedScanner};

/// The proof sizes the node accepts for v7 spends, smallest first.
pub(crate) const ARITIES: [usize; 3] = [1, 2, 4];
/// One payment never runs more combine steps than this (each costs one fee and ~2–3 s); past it the job stops and
/// says so rather than spinning.
pub(crate) const MAX_MERGES: usize = 40;

/// What to do next, decided from coin VALUES only (pure, so it is tested without a node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Pay from these coins of generation `epoch` (indices into that generation's list).
    Pay { epoch: u32, picks: Vec<usize> },
    /// Combine these coins of generation `epoch` into one coin to ourselves first.
    Merge { epoch: u32, picks: Vec<usize> },
    /// No generation can cover it, even after combining. `best` = the most one generation can pay after combining,
    /// `total` = all private coins together.
    Short { best: u128, total: u128 },
}

/// Indices of `vals` sorted by value, biggest first (stable on ties).
fn by_value_desc(vals: &[u64]) -> Vec<usize> {
    let mut ix: Vec<usize> = (0..vals.len()).collect();
    ix.sort_by(|&a, &b| vals[b].cmp(&vals[a]).then(a.cmp(&b)));
    ix
}

/// The fewest coins of one generation that pay `need` (= amount + fee), or None.
/// One coin: the SMALLEST that covers (keeps big coins for big payments — the web wallet's rule).
/// Two or four: the biggest ones (any set that covers is a valid payment; the biggest set covers first).
fn cover_in(vals: &[u64], need: u64) -> Option<Vec<usize>> {
    let desc = by_value_desc(vals);
    let single = desc.iter().rev().copied().find(|&i| vals[i] >= need);
    if let Some(i) = single {
        return Some(vec![i]);
    }
    for &k in &ARITIES[1..] {
        if desc.len() >= k && desc[..k].iter().map(|&i| vals[i] as u128).sum::<u128>() >= need as u128 {
            return Some(desc[..k].to_vec());
        }
    }
    None
}

/// What one generation can pay in a single proof after combining everything. A combine of 4 coins removes 3, of 2
/// removes 1, each costs one fee, and the final proof must spend 1, 2 or 4 coins (3 is not a proof size). Counted
/// with one combine to spare above 4 coins, so it never promises more than the chain will deliver.
fn reachable(vals: &[u64], fee: u64) -> u128 {
    let total: u128 = vals.iter().map(|&v| v as u128).sum();
    let merges: u128 = match vals.len() {
        0..=2 | 4 => 0,
        3 => 1,
        n => ((n - 4) as u128).div_ceil(3) + 1,
    };
    total.saturating_sub(merges * fee as u128)
}

/// Decide the next step. `gens` = (epoch, coin values) per generation; `need` = amount + fee.
pub(crate) fn plan(gens: &[(u32, Vec<u64>)], need: u64, fee: u64) -> Plan {
    // 1. Pay directly with the fewest coins; on a tie, the newest generation (its tree is the one still growing).
    let mut best: Option<(usize, u32, Vec<usize>)> = None;
    for (epoch, vals) in gens {
        if let Some(picks) = cover_in(vals, need) {
            let better = match &best {
                None => true,
                Some((k, e, _)) => picks.len() < *k || (picks.len() == *k && *epoch > *e),
            };
            if better {
                best = Some((picks.len(), *epoch, picks));
            }
        }
    }
    if let Some((_, epoch, picks)) = best {
        return Plan::Pay { epoch, picks };
    }
    // 2. Combine inside the generation that can reach `need` with the most room to spare.
    let total: u128 = gens.iter().flat_map(|(_, v)| v.iter()).map(|&v| v as u128).sum();
    let richest = gens
        .iter()
        .filter(|(_, v)| v.len() >= 2)
        .max_by_key(|(e, v)| (reachable(v, fee), *e));
    if let Some((epoch, vals)) = richest {
        if reachable(vals, fee) >= need as u128 {
            let desc = by_value_desc(vals);
            let k = if desc.len() >= 4 { 4 } else { 2 };
            return Plan::Merge { epoch: *epoch, picks: desc[..k].to_vec() };
        }
    }
    let best = gens.iter().map(|(_, v)| reachable(v, fee)).max().unwrap_or(0);
    Plan::Short { best, total }
}

/// 10-decimal SIGIL, trailing zeros trimmed: 50000000000 → "5", 123456 → "0.0000123456".
pub(crate) fn sigil(glyphs: u128) -> String {
    let whole = glyphs / 10_000_000_000;
    let frac = glyphs % 10_000_000_000;
    if frac == 0 {
        return whole.to_string();
    }
    let f = format!("{frac:010}");
    format!("{whole}.{}", f.trim_end_matches('0'))
}

/// The HTTP client payments use: generous timeout, because a sealed generation's leaf list is ~2 MB and the first
/// scan of a big wallet reads a lot (the pay module's own client stops at 15 s).
pub(crate) fn client() -> Result<&'static reqwest::blocking::Client, String> {
    static C: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    C.get_or_init(|| reqwest::blocking::Client::builder().timeout(Duration::from_secs(120)).build().ok())
        .as_ref()
        .ok_or_else(|| "http client init failed".to_string())
}

// ── the scanner this payment service keeps (its own instance; the TUI has another) ─────────────────────────────

fn scanner_slot() -> &'static Mutex<Option<ShieldedScanner>> {
    static S: OnceLock<Mutex<Option<ShieldedScanner>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// Every unspent coin this seed owns, per v7 generation, read fresh (incremental after the first call: sealed
/// generations are never read twice). `None` = the node could not be read completely this time.
pub(crate) fn coins(client: &reqwest::blocking::Client, seed: [u8; 32], node: &str) -> Option<Vec<(u32, Vec<OwnedNoteV7>)>> {
    let mut slot = scanner_slot().lock().ok()?;
    let sc = slot.get_or_insert_with(|| ShieldedScanner::new(node, seed));
    sc.set_base(node);
    let mut get = http_getter(client.clone());
    for _ in 0..3 {
        if sc.cycle(&mut get).is_some() {
            return Some(sc.spendable_v7());
        }
        std::thread::sleep(Duration::from_millis(800));
    }
    None
}

/// The generation's real leaves in position order (no envelopes) and its capacity. Sealed generations are cached:
/// they never change.
fn leaves(client: &reqwest::blocking::Client, node: &str, epoch: u32, sealed: bool) -> Result<(Vec<[u8; 32]>, usize), String> {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<u32, (Vec<[u8; 32]>, usize)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if sealed {
        if let Some(hit) = cache.lock().ok().and_then(|c| c.get(&epoch).cloned()) {
            return Ok(hit);
        }
    }
    let url = format!("{}/v1/shielded/leaves?epoch={epoch}&ciphertexts=0", node.trim_end_matches('/'));
    let v: serde_json::Value = client
        .get(&url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| format!("could not read the coin pool (generation {epoch}): {e}"))?;
    if v.get("epoch").and_then(|x| x.as_u64()).is_some_and(|e| e != epoch as u64) {
        return Err(format!("the node answered for a different pool generation than {epoch}"));
    }
    let capacity = v.get("capacity").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let list = v.get("leaves").and_then(|x| x.as_array()).ok_or("the pool answer has no leaves")?;
    let mut out = Vec::with_capacity(list.len());
    for h in list {
        let b = h.as_str().and_then(|s| hex::decode(s).ok()).filter(|b| b.len() == 32).ok_or("bad leaf in the pool answer")?;
        let mut a = [0u8; 32];
        a.copy_from_slice(&b);
        out.push(a);
    }
    if capacity == 0 {
        return Err("the pool answer has no capacity".into());
    }
    if sealed {
        if let Ok(mut c) = cache.lock() {
            c.insert(epoch, (out.clone(), capacity));
        }
    }
    Ok((out, capacity))
}

/// The live v7 generation the node reports (`None` on a chain without v7).
pub(crate) fn live_v7_epoch(client: &reqwest::blocking::Client, node: &str) -> Option<u32> {
    let v: serde_json::Value = client
        .get(format!("{}/v1/shielded/anchor", node.trim_end_matches('/')))
        .send()
        .ok()?
        .json()
        .ok()?;
    let d = v.get("data").unwrap_or(&v);
    d.get("v7").and_then(|x| x.get("epoch")).and_then(|x| x.as_u64()).map(|e| e as u32)
}

/// One built, sealed spend, ready to submit.
pub(crate) struct Built {
    pub payload: serde_json::Value,
    pub proof: Vec<u8>,
    /// The first input's nullifier as the chain files it (epoch-scoped), hex — the settlement test.
    pub scoped_nf: String,
}

/// Prove a spend of `inputs` (1, 2 or 4 coins of generation `epoch`) to two outputs, and seal both envelopes.
/// `outs[i]` = (value, owner key, delivery key hex, memo).
#[allow(clippy::type_complexity)]
pub(crate) fn build(
    client: &reqwest::blocking::Client,
    node: &str,
    account: &AccountV7,
    epoch: u32,
    sealed: bool,
    inputs: &[OwnedNoteV7],
    fee: u64,
    outs: [(u64, Digest4, String, String); 2],
) -> Result<Built, String> {
    let (real_leaves, capacity) = leaves(client, node, epoch, sealed)?;
    let mut store = NoteStoreV7::new();
    store.notes = inputs.to_vec();
    let spec = [(outs[0].0, outs[0].1), (outs[1].0, outs[1].1)];
    let b: SpendBundleV7 = match inputs.len() {
        1 => build_spend_v7(account, &mut store, &real_leaves, capacity, 0, fee, &spec),
        2 => build_spend_2_v7(account, &mut store, &real_leaves, capacity, [0, 1], fee, &spec),
        4 => build_spend_k_v7(account, &mut store, &real_leaves, capacity, &[0, 1, 2, 3], fee, &spec),
        n => return Err(format!("internal: a proof cannot spend {n} coins")),
    }
    .map_err(|e| format!("could not build the private proof: {e}"))?;
    let mut cts = Vec::with_capacity(2);
    for (i, (_, _, pk_enc, memo)) in outs.iter().enumerate() {
        let (v, bl) = b.out_preimages[i];
        let ct = seal_output_v7(v, bl, pk_enc, memo).map_err(|e| format!("could not seal output {i}: {e}"))?;
        cts.push(serde_json::Value::String(ct.0));
    }
    let payload = serde_json::json!({
        "anchor": hex::encode(b.anchor),
        "nullifier": hex::encode(b.nullifier),
        "extra_nullifiers": b.extra_nullifiers.iter().map(hex::encode).collect::<Vec<_>>(),
        "cm_outs": b.cm_outs.iter().map(hex::encode).collect::<Vec<_>>(),
        "fee": fee.to_string(),
        "proof": hex::encode(&b.proof),
        "note_ciphertexts": cts,
    });
    Ok(Built { payload, proof: b.proof, scoped_nf: hex::encode(scoped_nullifier_v7(epoch, b.nullifier)) })
}

/// How a submission ended.
#[derive(Debug)]
pub(crate) enum Submitted {
    /// The node queued it.
    Queued { txid: String },
    /// The node answered "no" — nothing was queued.
    Refused(String),
    /// No clear answer (network error mid-upload): it MAY be queued. Never resend; watch the nullifier.
    Unknown(String),
}

/// Same rules as `mine_local_api`'s private send: raw-bytes upload first (`/bin`), JSON only when the node does not
/// have the route or refuses the PACKAGING; a network error is never retried (the first upload may have landed).
/// A queued payment gets the safety net (the network hears of it within ~10 s even if `node` never relays it).
pub(crate) fn submit(client: &reqwest::blocking::Client, node: &str, built: &Built) -> Submitted {
    let send_url = format!("{}/v1/shielded_send", node.trim_end_matches('/'));
    let mut meta = built.payload.clone();
    if let Some(o) = meta.as_object_mut() {
        o.remove("proof");
    }
    let frame = crate::mine_local_api::proof_upload_frame(&meta, &built.proof);
    let first = client
        .post(format!("{send_url}/bin"))
        .header("Content-Type", "application/octet-stream")
        .body(frame)
        .send();
    let json_route = || client.post(&send_url).json(&built.payload).send();
    let resp = match first {
        Ok(r) if matches!(r.status().as_u16(), 404 | 405) => match json_route() {
            Ok(r) => r,
            Err(e) => return Submitted::Unknown(format!("network error while sending: {e}")),
        },
        Ok(r) => r,
        Err(e) => return Submitted::Unknown(format!("network error while sending: {e}")),
    };
    let mut v: serde_json::Value = match resp.json() {
        Ok(v) => v,
        Err(e) => return Submitted::Unknown(format!("unreadable answer from the node: {e}")),
    };
    let packaging_refused = v.get("ok").and_then(|x| x.as_bool()) == Some(false)
        && v.get("error").and_then(|x| x.as_str()).is_some_and(|e| e.starts_with("binary upload") || e.contains("metadata"));
    if packaging_refused {
        v = match json_route().and_then(|r| r.json::<serde_json::Value>()) {
            Ok(v) => v,
            Err(e) => return Submitted::Unknown(format!("network error while sending: {e}")),
        };
    }
    if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        return Submitted::Refused(v.get("error").and_then(|x| x.as_str()).unwrap_or("refused without a reason").to_string());
    }
    let txid = v.get("txid").and_then(|x| x.as_str()).unwrap_or("").to_string();
    crate::mine_local_api::spawn_network_safety_net(client.clone(), node.to_string(), txid.clone(), "/v1/shielded_send", built.payload.clone());
    Submitted::Queued { txid }
}

/// Wait until `scoped_nf` is in the chain's spent set — the one authoritative "it landed" on this chain (a sibling
/// tx carrying the same nullifier may be the one that won). `Some(true)` landed, `Some(false)` still absent at the
/// deadline, `None` the set could not be read at all.
pub(crate) fn wait_spent(client: &reqwest::blocking::Client, node: &str, txid: &str, scoped_nf: &str, within: Duration) -> Option<bool> {
    let t0 = Instant::now();
    let nf = scoped_nf.to_ascii_lowercase();
    let mut read_once = false;
    while t0.elapsed() < within {
        if !txid.is_empty() {
            // cheap: the node holds the request open until the tx is decided (or 15 s pass)
            let _ = client
                .get(format!("{}/v1/transactions/{txid}/wait?timeout_ms=15000", node.trim_end_matches('/')))
                .timeout(Duration::from_secs(20))
                .send();
        }
        if let Some(list) = client
            .get(format!("{}/v1/shielded/nullifiers", node.trim_end_matches('/')))
            .send()
            .ok()
            .and_then(|r| r.json::<serde_json::Value>().ok())
            .and_then(|v| v.get("nullifiers").and_then(|n| n.as_array()).cloned())
        {
            read_once = true;
            if list.iter().filter_map(|x| x.as_str()).any(|x| x.eq_ignore_ascii_case(&nf)) {
                return Some(true);
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    read_once.then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    const FEE: u64 = 100_000;
    const S: u64 = 10_000_000_000; // 1 SIGIL in glyphs

    #[test]
    fn one_coin_that_covers_is_the_smallest_such_coin() {
        let g = vec![(3, vec![50 * S, 6 * S, 20 * S])];
        assert_eq!(plan(&g, 5 * S + FEE, FEE), Plan::Pay { epoch: 3, picks: vec![1] });
    }

    #[test]
    fn two_coins_when_no_single_coin_covers() {
        let g = vec![(3, vec![3 * S, 4 * S, 1 * S])];
        assert_eq!(plan(&g, 6 * S + FEE, FEE), Plan::Pay { epoch: 3, picks: vec![1, 0] });
    }

    #[test]
    fn four_coins_when_two_do_not_cover_and_three_is_not_a_proof_size() {
        let g = vec![(3, vec![2 * S, 2 * S, 2 * S, 2 * S, 1 * S])];
        let p = plan(&g, 5 * S + FEE, FEE);
        assert_eq!(p, Plan::Pay { epoch: 3, picks: vec![0, 1, 2, 3] });
    }

    #[test]
    fn many_small_coins_are_combined_biggest_first() {
        let vals: Vec<u64> = (0..30).map(|i| S + i).collect(); // 30 coins of ~1 SIGIL
        let g = vec![(3, vals)];
        match plan(&g, 10 * S, FEE) {
            Plan::Merge { epoch: 3, picks } => {
                assert_eq!(picks.len(), 4);
                assert_eq!(picks, vec![29, 28, 27, 26], "the four biggest");
            }
            other => panic!("expected a merge, got {other:?}"),
        }
    }

    #[test]
    fn three_coins_that_need_combining_merge_two_first() {
        let g = vec![(2, vec![2 * S, 2 * S, 2 * S])];
        assert_eq!(plan(&g, 5 * S, FEE), Plan::Merge { epoch: 2, picks: vec![0, 1] });
    }

    #[test]
    fn coins_never_combine_across_generations() {
        // 4 SIGIL in each of two generations: 8 in total, but one proof spends one generation.
        let g = vec![(2, vec![4 * S]), (3, vec![4 * S])];
        assert_eq!(plan(&g, 6 * S, FEE), Plan::Short { best: (4 * S) as u128, total: (8 * S) as u128 });
    }

    #[test]
    fn a_tie_on_coin_count_prefers_the_newest_generation() {
        let g = vec![(2, vec![9 * S]), (3, vec![9 * S])];
        assert_eq!(plan(&g, 5 * S, FEE), Plan::Pay { epoch: 3, picks: vec![0] });
    }

    #[test]
    fn fewer_coins_beat_the_newer_generation() {
        let g = vec![(2, vec![9 * S]), (3, vec![3 * S, 3 * S])];
        assert_eq!(plan(&g, 5 * S, FEE), Plan::Pay { epoch: 2, picks: vec![0] });
    }

    #[test]
    fn combining_is_refused_when_the_fees_would_eat_the_margin() {
        // 10 coins of exactly 1 SIGIL; paying exactly 10 SIGIL leaves nothing for the combine fees.
        let g = vec![(3, vec![S; 10])];
        assert!(matches!(plan(&g, 10 * S, FEE), Plan::Short { .. }));
    }

    #[test]
    fn three_coins_cost_a_combine_fee_before_they_can_pay_together() {
        // 3 coins can never be one proof: paying their exact total is impossible (one combine fee goes first).
        let g = vec![(3, vec![2 * S, 2 * S, 2 * S])];
        assert!(matches!(plan(&g, 6 * S, FEE), Plan::Short { .. }));
        assert_eq!(reachable(&[2 * S, 2 * S, 2 * S], FEE), (6 * S - FEE) as u128);
        // six coins need two combines (4→1 leaves 3, and 3 is not a proof size, so 2→1 once more): 2 fees
        assert_eq!(reachable(&[S; 6], FEE), (6 * S - 2 * FEE) as u128);
        // seven: 4→1 leaves 4, payable — the formula keeps one combine to spare (2 fees, never fewer than needed)
        assert_eq!(reachable(&[S; 7], FEE), (7 * S - 2 * FEE) as u128);
    }

    #[test]
    fn nothing_at_all_is_short_with_zero() {
        assert_eq!(plan(&[], 5 * S, FEE), Plan::Short { best: 0, total: 0 });
    }

    #[test]
    fn sigil_formats_without_trailing_zeros() {
        assert_eq!(sigil(50_000_000_000), "5");
        assert_eq!(sigil(123_456), "0.0000123456");
        assert_eq!(sigil(266_611_499_570_652), "26661.1499570652");
        assert_eq!(sigil(100_000), "0.00001");
    }
}
