//! usds_issuer.rs — `sigil-top usds …`: the master's signing tool for USDS issuer mode (usdsIssuer-20261206).
//!
//! On a chain whose GENESIS switched USDS to issuer mode, only the chain's master issues and retires USDS. Each
//! request is signed by the master's own key over a fixed text that names the chain's tag and the next issue number
//! — built here by `sigil_tx::wallet_auth::wallet_message`, the same function every node uses to check it, so the
//! tool and the chain can never disagree about the bytes.
//!
//! This tool runs on the MASTER'S OWN machine. It reads the master's recovery phrase without showing it, refuses
//! unless that phrase opens the chain's master, shows exactly what will be signed, signs only after `yes`, and sends
//! the signed request to a node. The phrase and the key never leave this machine; only the 64-byte signature does.
//!
//! ```text
//! sigil-top usds status [--node URL]
//! sigil-top usds issue  --to <wallet> --usd <dollars> --purpose "<text>" [--node URL] [--print]
//! sigil-top usds retire --usd <dollars> --purpose "<text>" [--node URL] [--print]
//! ```
//! `--base <units>` instead of `--usd` takes base units (1 USD = 100,000,000). `--print` signs but does not send:
//! it prints the request body to post to `<node>/v1/usds/issue` (or `/retire`) from another machine.

use ed25519_dalek::{Signer, SigningKey};
use sigil_tx::{wallet_auth, SigilTx};

/// USDS base units per dollar (8 decimals).
pub(crate) const BASE_PER_USD: u128 = 100_000_000;
const MAX_PURPOSE_BYTES: usize = 140;

/// What `GET /v1/usds/issuer` says about the chain.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IssuerInfo {
    pub mode: bool,
    pub master: [u8; 32],
    pub chain: [u8; 32],
    pub next: u64,
    pub issued: u128,
    pub retired: u128,
    pub outstanding: u128,
    pub height: u64,
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    hex::decode_to_slice(s.trim().trim_start_matches("0x"), &mut out).ok()?;
    Some(out)
}

/// Read the node's answer to `GET /v1/usds/issuer` (`{"ok":true,"data":{…}}`).
pub(crate) fn parse_issuer(v: &serde_json::Value) -> Result<IssuerInfo, String> {
    let d = v.get("data").ok_or("the node's answer has no data (is it a SIGIL node with the issuer route?)")?;
    let num = |k: &str| d.get(k).and_then(|x| x.as_str()).and_then(|x| x.parse::<u128>().ok()).unwrap_or(0);
    let mode = d.get("issuer_mode").and_then(|x| x.as_bool()).unwrap_or(false);
    Ok(IssuerInfo {
        mode,
        master: d.get("master").and_then(|x| x.as_str()).and_then(hex32).unwrap_or([0u8; 32]),
        chain: d.get("chain").and_then(|x| x.as_str()).and_then(hex32).unwrap_or([0u8; 32]),
        next: d.get("next_nonce").and_then(|x| x.as_u64()).unwrap_or(1),
        issued: num("issued"),
        retired: num("retired"),
        outstanding: num("outstanding"),
        height: d.get("height").and_then(|x| x.as_u64()).unwrap_or(0),
    })
}

/// Dollars as typed (`1000000`, `12.5`, `0.00000001`, `1,000`) → base units, exactly (no floating point).
pub(crate) fn parse_usd(s: &str) -> Result<u128, String> {
    let t: String = s.trim().chars().filter(|c| *c != ',' && *c != '_').collect();
    let (whole, frac) = t.split_once('.').unwrap_or((&t, ""));
    let digits = |x: &str| x.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() && frac.is_empty() || !digits(whole) || !digits(frac) {
        return Err(format!("`{s}` is not an amount in dollars"));
    }
    if frac.len() > 8 {
        return Err(format!("`{s}` has more than 8 decimals (the smallest USDS amount is $0.00000001)"));
    }
    let w: u128 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| format!("`{s}` is too large"))? };
    let f: u128 = format!("{frac:0<8}").parse().map_err(|_| format!("`{s}` is not an amount"))?;
    w.checked_mul(BASE_PER_USD).and_then(|x| x.checked_add(f)).ok_or_else(|| format!("`{s}` is too large"))
}

/// Base units → `$1,234.5` (all 8 decimals kept when they matter, trailing zeros dropped).
pub(crate) fn fmt_usd(base: u128) -> String {
    let whole = (base / BASE_PER_USD).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let frac = format!("{:08}", base % BASE_PER_USD);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() { format!("${grouped}") } else { format!("${grouped}.{frac}") }
}

/// The request body for `POST /v1/usds/issue` or `/retire`: the master's signature over the exact text the chain
/// checks, amounts as decimal strings (they pass JavaScript's exact-integer limit). `None` for any other kind.
pub(crate) fn signed_body(sk: &SigningKey, tx: &SigilTx, nonce: u64) -> Option<serde_json::Value> {
    let text = wallet_auth::wallet_message(tx, nonce)?;
    let sig = hex::encode(sk.sign(text.as_bytes()).to_bytes());
    match tx {
        SigilTx::UsdsIssue { authority, to, amount, purpose, chain, fee } => Some(serde_json::json!({
            "authority": hex::encode(authority), "to": hex::encode(to), "amount": amount.to_string(),
            "purpose": purpose, "chain": hex::encode(chain), "fee": fee.to_string(), "nonce": nonce, "sig": sig,
        })),
        SigilTx::UsdsRetire { authority, amount, purpose, chain, fee } => Some(serde_json::json!({
            "authority": hex::encode(authority), "amount": amount.to_string(),
            "purpose": purpose, "chain": hex::encode(chain), "fee": fee.to_string(), "nonce": nonce, "sig": sig,
        })),
        _ => None,
    }
}

/// The purpose rule the chain applies (policy P2), checked here first so a mistake costs no round trip.
pub(crate) fn purpose_problem(p: &str) -> Option<&'static str> {
    if p.trim().is_empty() {
        return Some("say what this USDS is for (--purpose \"…\")");
    }
    if p.len() > MAX_PURPOSE_BYTES {
        return Some("the purpose is longer than 140 bytes");
    }
    if p.chars().any(|c| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')) {
        return Some("the purpose contains control or direction-changing characters");
    }
    None
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("http client")
}

fn fetch_issuer(node: &str) -> Result<IssuerInfo, String> {
    let url = format!("{}/v1/usds/issuer", node.trim_end_matches('/'));
    let v: serde_json::Value = client().get(&url).send().and_then(|r| r.json()).map_err(|e| format!("{url}: {e}"))?;
    parse_issuer(&v)
}

fn show_status(node: &str, i: &IssuerInfo) {
    println!("\n  node         {node}");
    if !i.mode {
        println!("  issuer mode  OFF — this chain's genesis did not switch USDS to issuer mode; nobody can issue here.\n");
        return;
    }
    println!("  issuer mode  ON (set by this chain's genesis)");
    println!("  master       {}", hex::encode(i.master));
    println!("  chain tag    {}", hex::encode(i.chain));
    println!("  next number  {}", i.next);
    println!("  issued       {} · retired {} · outstanding {}", fmt_usd(i.issued), fmt_usd(i.retired), fmt_usd(i.outstanding));
    println!("  height       {}\n", i.height);
}

pub(crate) fn run_cli(args: &[String]) {
    let node = flag(args, "--node").unwrap_or_else(crate::top_core::money_node_url);
    let action = args.first().map(|s| s.as_str()).unwrap_or("status");
    if !matches!(action, "status" | "issue" | "retire") {
        eprintln!("  unknown `usds {action}` — use: status | issue --to <wallet> --usd <dollars> --purpose \"…\" | retire --usd <dollars> --purpose \"…\"  [--node URL] [--print]");
        return;
    }
    let info = match fetch_issuer(&node) {
        Ok(i) => i,
        Err(e) => return eprintln!("  ✗ could not read the issuer state: {e}"),
    };
    if action == "status" || !info.mode {
        show_status(&node, &info);
        return;
    }
    if let Err(e) = sign_and_send(action, args, &node, &info) {
        eprintln!("  ✗ {e}");
    }
}

fn sign_and_send(action: &str, args: &[String], node: &str, info: &IssuerInfo) -> Result<(), String> {
    let amount = match (flag(args, "--usd"), flag(args, "--base")) {
        (Some(u), None) => parse_usd(&u)?,
        (None, Some(b)) => b.trim().parse::<u128>().map_err(|_| format!("--base {b} is not a whole number of base units"))?,
        _ => return Err("give the amount once: --usd <dollars> or --base <base units>".into()),
    };
    if amount == 0 {
        return Err("the amount is zero".into());
    }
    let purpose = flag(args, "--purpose").unwrap_or_default();
    if let Some(p) = purpose_problem(&purpose) {
        return Err(p.into());
    }
    let to = if action == "issue" {
        let t = flag(args, "--to").ok_or("issue needs --to <wallet> (64 hex characters)")?;
        Some(hex32(&t).ok_or_else(|| format!("--to {t} is not a 64-character wallet address"))?)
    } else {
        None
    };

    let phrase = crate::wallet_phrase::ask_hidden("  The master's recovery phrase (not shown, never stored, never sent): ")
        .ok_or("cancelled — nothing was signed")?;
    let secret = crate::wallet_phrase::derive_secret(&phrase)?;
    drop(phrase);
    let sk = SigningKey::from_bytes(&secret);
    let me = sk.verifying_key().to_bytes();
    if me != info.master {
        return Err(format!(
            "this phrase opens wallet {}, not this chain's master {} — nothing was signed",
            hex::encode(me),
            hex::encode(info.master)
        ));
    }

    let tx = match to {
        Some(to) => SigilTx::UsdsIssue { authority: me, to, amount, purpose: purpose.clone(), chain: info.chain, fee: 0 },
        None => SigilTx::UsdsRetire { authority: me, amount, purpose: purpose.clone(), chain: info.chain, fee: 0 },
    };
    let text = wallet_auth::wallet_message(&tx, info.next).ok_or("internal: no signed text for this request")?;
    println!("\n  {} #{} on chain {}…", if to.is_some() { "ISSUE" } else { "RETIRE" }, info.next, &hex::encode(info.chain)[..16]);
    if let Some(to) = to {
        println!("  to        {}", hex::encode(to));
    }
    println!("  amount    {} ({amount} base units)", fmt_usd(amount));
    println!("  purpose   {purpose}  (public, forever)");
    println!("  after     outstanding {}", fmt_usd(if to.is_some() { info.outstanding.saturating_add(amount) } else { info.outstanding.saturating_sub(amount) }));
    println!("  signs     {text}\n");
    if crate::wallet_phrase::ask("  Type yes to sign: ") != "yes" {
        return Err("not signed — nothing changed".into());
    }
    let body = signed_body(&sk, &tx, info.next).ok_or("internal: no request body")?;
    let route = format!("{}/v1/usds/{action}", node.trim_end_matches('/'));
    if args.iter().any(|a| a == "--print") {
        println!("\n  Signed. Post this body to {route}:\n\n{body}\n");
        return Ok(());
    }
    let answer: serde_json::Value = client().post(&route).json(&body).send().and_then(|r| r.json()).map_err(|e| format!("{route}: {e}"))?;
    if answer.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        return Err(format!("the node refused it: {}", answer.get("error").and_then(|x| x.as_str()).unwrap_or("?")));
    }
    println!("  ✓ accepted, waiting for a block (tx {})", answer.get("tx_hash").and_then(|x| x.as_str()).unwrap_or("?"));
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if let Ok(now) = fetch_issuer(node) {
            if now.next > info.next {
                println!("  ✓ landed: number {} · outstanding {}\n", info.next, fmt_usd(now.outstanding));
                return Ok(());
            }
        }
    }
    println!("  … not landed after 2 minutes. `sigil-top usds status` shows the next number; it moves when it lands.\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigil_tx::SignedTx;

    #[test]
    fn dollars_parse_exactly_and_print_back() {
        assert_eq!(parse_usd("1").unwrap(), 100_000_000);
        assert_eq!(parse_usd("12.5").unwrap(), 1_250_000_000);
        assert_eq!(parse_usd("0.00000001").unwrap(), 1);
        assert_eq!(parse_usd(".5").unwrap(), 50_000_000);
        assert_eq!(parse_usd("1,000,000,000,000,000").unwrap(), 1_000_000_000_000_000 * BASE_PER_USD);
        for bad in ["", ".", "1.000000001", "-1", "1e9", "abc", "1.2.3"] {
            assert!(parse_usd(bad).is_err(), "{bad:?}");
        }
        assert_eq!(fmt_usd(1_250_000_000), "$12.5");
        assert_eq!(fmt_usd(1), "$0.00000001");
        assert_eq!(fmt_usd(1_000_000_000_000_000 * BASE_PER_USD), "$1,000,000,000,000,000");
    }

    /// The body this tool sends is exactly what the chain accepts: rebuilt the way the node's door rebuilds it, the
    /// master's signature verifies (`SignedTx::verify_signature`, the follower's check), and amounts are strings.
    #[test]
    fn the_signed_body_verifies_the_way_the_chain_checks_it() {
        let sk = SigningKey::from_bytes(&[0x4D; 32]);
        let master = sk.verifying_key().to_bytes();
        let tx = SigilTx::UsdsIssue { authority: master, to: [0x11; 32], amount: 10u128.pow(23), purpose: "a|b float".into(), chain: [0x7A; 32], fee: 0 };
        let body = signed_body(&sk, &tx, 5).unwrap();
        assert_eq!(body["amount"], "100000000000000000000000", "a string, past 2^53");
        let mut sig = [0u8; 64];
        hex::decode_to_slice(body["sig"].as_str().unwrap(), &mut sig).unwrap();
        let rebuilt = SigilTx::UsdsIssue {
            authority: hex32(body["authority"].as_str().unwrap()).unwrap(),
            to: hex32(body["to"].as_str().unwrap()).unwrap(),
            amount: body["amount"].as_str().unwrap().parse().unwrap(),
            purpose: body["purpose"].as_str().unwrap().into(),
            chain: hex32(body["chain"].as_str().unwrap()).unwrap(),
            fee: body["fee"].as_str().unwrap().parse().unwrap(),
        };
        let stx = SignedTx::wallet_signed(rebuilt, body["nonce"].as_u64().unwrap(), sig).unwrap();
        assert!(stx.verify_signature().is_ok());
        // the number is inside the signature: the same body with another number does not verify
        let mut moved = stx.clone();
        moved.nonce = 6;
        assert!(moved.verify_signature().is_err());
        let retire = SigilTx::UsdsRetire { authority: master, amount: 7, purpose: "back".into(), chain: [0x7A; 32], fee: 0 };
        assert!(signed_body(&sk, &retire, 6).unwrap().get("to").is_none());
        let send = SigilTx::Send { from: master, to: [0x11; 32], amount: 1, token: [0xD5; 32], fee: 0 };
        assert!(signed_body(&sk, &send, 1).is_none());
    }

    #[test]
    fn the_issuer_route_answer_is_read_and_a_chain_without_issuer_mode_says_so() {
        let on = serde_json::json!({"ok": true, "data": {"issuer_mode": true, "master": "4d".repeat(32), "chain": "7a".repeat(32),
            "next_nonce": 3, "issued": "100000000000000000000000", "retired": "1000", "outstanding": "99999999999999999999000", "height": 42}});
        let i = parse_issuer(&on).unwrap();
        assert!(i.mode);
        assert_eq!((i.master, i.chain, i.next, i.issued, i.retired, i.height), ([0x4D; 32], [0x7A; 32], 3, 10u128.pow(23), 1000, 42));
        let off = serde_json::json!({"ok": true, "data": {"issuer_mode": false, "master": "", "chain": "", "next_nonce": 1,
            "issued": "0", "retired": "0", "outstanding": "0", "height": 7}});
        assert!(!parse_issuer(&off).unwrap().mode);
        assert!(parse_issuer(&serde_json::json!({"ok": false})).is_err());
    }

    #[test]
    fn the_purpose_rule_matches_the_chain() {
        assert!(purpose_problem("faucet for the test chain").is_none());
        assert!(purpose_problem(&"x".repeat(140)).is_none());
        assert!(purpose_problem("  ").is_some());
        assert!(purpose_problem(&"x".repeat(141)).is_some());
        assert!(purpose_problem("pay \u{202E}evil").is_some());
    }
}
