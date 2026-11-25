//! Plays the user against a RUNNING bridge: a live test SIGIL chain + a local EVM with the real
//! token bytecode. Every check is made from the outside (chain state, not the bridge's word).
//!
//!   bridge_e2e <sigil-url> <keys-dir> <bridge-dir> <evm-rpc> <token> <part>
//!   part = fund | main | storm

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, FixedBytes, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;
use anyhow::{ensure, Context, Result};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sigil_bridge_v7::evm::IWrapped;
use sigil_bridge_v7::policy::{choose_source, Source};
use sigil_bridge_v7::service::read_seed;
use sigil_bridge_v7::sigil::{Node, Vault, FEE};
use sigil_bridge_v7::{now_ms, ONE, SHIFT};
use sigil_shield::note_v7::Digest4;
use sigil_shield::wallet_v7::{seal_output_v7, shield_note_v7, AccountV7, NoteStoreV7};

/// anvil's public test account 0 — worthless everywhere else.
const ANVIL0: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

fn ok(cond: bool, what: &str) {
    println!("  {} {what}", if cond { "✓" } else { "✗ FAILED:" });
    if !cond {
        std::process::exit(1);
    }
}

fn until(secs: u64, what: &str, mut f: impl FnMut() -> Result<bool>) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if f().unwrap_or(false) {
            println!("    ({what}: {:.1} s)", t.elapsed().as_secs_f64());
            return true;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
    false
}

struct User {
    v: Vault,
    n: Node,
    sk: SigningKey,
}

impl User {
    fn new(n: &Node, seed: [u8; 32]) -> Self {
        Self { v: Vault::new(seed, 1), n: n.clone(), sk: SigningKey::from_bytes(&seed) }
    }
    fn scan(&mut self) -> Result<u128> {
        self.v.forget_spent();
        self.v.scan(&self.n)?;
        let n = [self.n.clone()];
        self.v.settle(&n, 0)?;
        Ok(self.v.balance())
    }
    fn shield(&self, amount: u64, index: u64) -> Result<String> {
        let acct = &self.v.account;
        let mut store = NoteStoreV7::with_next_index(index);
        let d = shield_note_v7(acct, &mut store, amount)?;
        let ct = seal_output_v7(amount, acct.blinding(d.index), &acct.pk_enc_hex(), "e2e deposit")?.0;
        let nonce = now_ms();
        let cm = hex::encode(d.cm);
        let msg = format!("sigil-rpc/v1|shield|{}|{amount}|{cm}|0|nonce={nonce}", self.v.wallet);
        let r = self.n.post("/v1/shield", &json!({ "from": self.v.wallet, "amount": amount.to_string(), "cm": cm, "fee": "0",
            "sig": hex::encode(self.sk.sign(msg.as_bytes()).to_bytes()), "req_nonce": nonce, "note_ciphertext": ct,
            "blinding": hex::encode(d.blinding), "pk_shield": hex::encode(d.pk_shield) }))?;
        std::thread::sleep(Duration::from_millis(5));
        r["txid"].as_str().map(str::to_string).with_context(|| format!("shield refused: {r}"))
    }
    /// Pay privately; waits until the payment is applied.
    fn pay(&mut self, to: &str, amount: u128, memo: &str) -> Result<()> {
        let t = Instant::now();
        loop {
            self.scan()?;
            let mut by: std::collections::BTreeMap<u32, Vec<(u64, u64)>> = Default::default();
            for x in self.v.unspent() {
                by.entry(x.epoch).or_default().push((x.pos, x.value));
            }
            match choose_source(&by, amount + FEE) {
                Source::Pay { epoch, positions } => {
                    let have: u128 = positions.iter().map(|p| self.v.notes[&(epoch, *p)].value as u128).sum();
                    let (pk, enc) = self.n.receiving_keys(to)?.context("recipient has no keys")?;
                    let outs = [(amount as u64, Digest4::from_wire(&pk).unwrap(), enc, memo.to_string()), self.v.own_out((have - amount - FEE) as u64)];
                    let p = self.v.build(&self.n, epoch, &positions, &outs)?;
                    let r = self.n.post("/v1/shielded_send", &p.body)?;
                    let id = r["txid"].as_str().with_context(|| format!("send refused: {r}"))?.to_string();
                    for _ in 0..120 {
                        let (s, why) = self.n.tx_status(&id)?;
                        ensure!(s != "rejected", "payment rejected: {why}");
                        if s == "applied" {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(400));
                    }
                    anyhow::bail!("payment never applied");
                }
                _ if t.elapsed() < Duration::from_secs(40) => std::thread::sleep(Duration::from_millis(700)),
                other => anyhow::bail!("cannot pay {amount}: {other:?}"),
            }
        }
    }
    fn public(&self) -> Result<u128> {
        Ok(self.n.get(&format!("/v1/balance?wallet={}", self.v.wallet))?["data"]["balance"].as_str().unwrap_or("0").parse()?)
    }
}

fn status(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("status.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}
fn find<'a>(v: &'a Value, key: &str, pred: impl Fn(&Value) -> bool) -> Option<&'a Value> {
    v[key].as_array()?.iter().find(|x| pred(x))
}
fn surplus(v: &Value) -> i128 {
    v["books"]["surplus"].as_str().and_then(|s| s.parse().ok()).unwrap_or(i128::MIN)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (n, keys, dir) = (Node::new(&a[1]), PathBuf::from(&a[2]), PathBuf::from(&a[3]));
    let token: Address = a[5].parse()?;
    let mut user = User::new(&n, read_seed(&keys.join("user.seed"))?);
    let mut bob = User::new(&n, read_seed(&keys.join("bob.seed"))?);
    let signer: PrivateKeySigner = ANVIL0.parse()?;
    let me = signer.address();
    let p = ProviderBuilder::new().wallet(EthereumWallet::from(signer)).connect_http(a[4].parse()?);
    let t = IWrapped::new(token, p.clone());
    let wei = |g: u128| U256::from(g) * U256::from(SHIFT);
    let st = status(&dir);
    let vault = st["vault"].as_str().unwrap_or("").to_string();

    match a[6].as_str() {
        "fund" => {
            // Twelve 1-SIGIL notes from the public block reward.
            for i in 0..12u64 {
                ok(until(120, "coins for a deposit", || Ok(user.public()? >= ONE)), "public balance reaches 1 SIGIL");
                user.shield(ONE as u64, 900_000 + i)?;
                let want = (i as u128 + 1) * ONE;
                ok(until(60, "deposit", || Ok(user.scan()? >= want)), &format!("note {} landed", i + 1));
            }
            if n.receiving_keys(&user.v.wallet)?.is_none() {
                user.v.register(&n)?;
                let w = user.v.wallet.clone();
                ok(until(60, "register", || Ok(n.receiving_keys(&w)?.is_some())), "the user's receiving keys are on chain");
            }
        }
        "main" => {
            println!("1. a lock while 1 wrapped coin exists with nothing behind it");
            let s0: U256 = t.totalSupply().call().await?;
            ok(s0 == wei(ONE), "the token starts with 1.0 unbacked coin");
            user.pay(&vault, ONE / 2, &me.to_checksum(None))?;
            ok(until(90, "seen", || Ok(find(&status(&dir), "deposits", |d| d["state"] == "waiting" && d["amount"] == "5000000000").is_some())), "the bridge sees 0.5 SIGIL and waits");
            std::thread::sleep(Duration::from_secs(12));
            ok(t.balanceOf(me).call().await? == U256::ZERO, "nothing was minted");
            ok(surplus(&status(&dir)) == -(ONE as i128), "the books say exactly 1 SIGIL is missing");

            println!("2. backing arrives → the waiting lock is minted by itself");
            user.pay(&vault, ONE, "backing")?;
            let mut got = U256::ZERO;
            for _ in 0..90 {
                got = t.balanceOf(me).call().await?;
                if got > U256::ZERO {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            ok(got == wei(ONE / 2), "exactly 0.5 wSIGIL arrived");
            ok(until(40, "books", || Ok(surplus(&status(&dir)) == 0)), "the books balance to the glyph");

            println!("3. unusable deposits are held, never minted");
            user.pay(&vault, ONE / 10, "hello")?;
            user.pay(&vault, ONE / 200, &me.to_checksum(None))?;
            let junk = || find(&status(&dir), "deposits", |d| d["state"] == "held" && d["amount"] == "1000000000").map(|d| d["id"].as_str().unwrap_or("").to_string());
            ok(until(90, "held", || Ok(junk().is_some())), "0.1 SIGIL without an address is held");
            ok(until(60, "held", || Ok(find(&status(&dir), "deposits", |d| d["state"] == "held" && d["amount"] == "50000000").is_some())), "0.005 SIGIL is below the minimum: held");
            ok(t.balanceOf(me).call().await? == wei(ONE / 2), "no extra coins were minted");

            println!("4. a burn to an address that cannot receive yet waits, then is paid");
            let dest = FixedBytes::<32>::from_slice(&hex::decode(&bob.v.wallet)?);
            let r = t.burn(wei(3 * ONE / 10), dest).send().await?.get_receipt().await?;
            ok(r.status(), "0.3 wSIGIL burned");
            ok(until(90, "waiting", || Ok(find(&status(&dir), "withdrawals", |d| d["state"] == "waiting" && d["note"].as_str().is_some_and(|x| x.contains("receiving key"))).is_some())), "the bridge says why it waits");
            ok(bob.scan()? == 0, "Bob has nothing yet");
            bob.v.register(&n)?;
            ok(until(120, "paid", || Ok(bob.scan()? == 3 * ONE / 10 - FEE)), "Bob received exactly 0.3 − 0.00001 SIGIL privately");
            let memo = bob.v.notes.values().next().map(|x| x.memo.display()).unwrap_or_default();
            ok(memo.starts_with("sigil-bridge/1 unlock 0x"), "his note names the burn");
            ok(until(60, "books", || Ok(surplus(&status(&dir)) == 0)), "the books still balance to the glyph");

            println!("5. refund of a held deposit");
            let id = junk().context("held id")?;
            std::fs::write(dir.join("requests").join(format!("refund-{id}")), &user.v.wallet)?;
            ok(until(120, "refunded", || Ok(find(&status(&dir), "deposits", |d| d["id"] == id.as_str() && d["state"] == "refunded").is_some())), "0.1 SIGIL refunded");
            ok(until(60, "books", || Ok(surplus(&status(&dir)) == 0)), "the books still balance to the glyph");

            println!("6. coins minted outside the bridge stop it");
            // Account 0 owns the test token: it can name another operator, exactly as a thief of the owner key could.
            let bridge_op = t.operator().call().await?;
            t.setOperator(me).send().await?.get_receipt().await?;
            t.mint(me, wei(5 * ONE), U256::from(424242)).send().await?.get_receipt().await?;
            t.setOperator(bridge_op).send().await?.get_receipt().await?;
            ok(until(40, "noticed", || Ok(surplus(&status(&dir)) == -(5 * ONE as i128))), "the books show 5 SIGIL missing");
            let before = t.balanceOf(me).call().await?;
            user.pay(&vault, ONE / 4, &me.to_checksum(None))?;
            ok(until(90, "waits", || Ok(find(&status(&dir), "deposits", |d| d["amount"] == "2500000000" && d["state"] == "waiting" && d["note"].as_str().is_some_and(|x| x.contains("short"))).is_some())), "a new lock waits and says why");
            ok(t.balanceOf(me).call().await? == before, "nothing minted while coins are missing");
            println!("7. unbacked coins cannot be cashed out with other people's SIGIL");
            let bob0 = bob.scan()?;
            let dest = FixedBytes::<32>::from_slice(&hex::decode(&bob.v.wallet)?);
            ok(t.burn(wei(ONE / 5), dest).send().await?.get_receipt().await?.status(), "0.2 of the unbacked coins burned");
            ok(until(60, "waits", || Ok(find(&status(&dir), "withdrawals", |d| d["state"] == "waiting" && d["amount"] == "2000000000" && d["note"].as_str().is_some_and(|x| x.contains("nobody is paid"))).is_some())), "the withdrawal waits and says why");
            std::thread::sleep(Duration::from_secs(10));
            ok(bob.scan()? == bob0, "nothing was paid");
            println!("8. the missing 5 SIGIL is brought → everything that waited completes");
            for _ in 0..2 {
                user.pay(&vault, 5 * ONE / 2, "backing")?;
            }
            ok(until(120, "paid", || Ok(bob.scan()? == bob0 + ONE / 5 - FEE)), "the withdrawal was paid");
            let mut got = U256::ZERO;
            for _ in 0..60 {
                got = t.balanceOf(me).call().await?;
                if got == before - wei(ONE / 5) + wei(ONE / 4) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            ok(got == before - wei(ONE / 5) + wei(ONE / 4), "the waiting 0.25 lock was minted");
            ok(until(60, "books", || Ok(surplus(&status(&dir)) == 0)), "the books balance to the glyph");
            println!("ALL OK (main)");
        }
        "storm" => {
            // Run while another process kill -9s the bridge at random. Exact totals must hold afterwards.
            let b0 = t.balanceOf(me).call().await?;
            let bob0 = bob.scan()?;
            let amounts: [u128; 6] = [ONE / 20, ONE / 25, ONE / 10, ONE / 50, ONE / 16, ONE / 8];
            for x in amounts {
                user.pay(&vault, x, &format!("bridge-lock/1 chain=137 to={}", me.to_checksum(None)))?;
            }
            let total: u128 = amounts.iter().sum();
            let mut got = U256::ZERO;
            for _ in 0..300 {
                got = t.balanceOf(me).call().await?;
                if got >= b0 + wei(total) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            ok(got == b0 + wei(total), "six locks minted exactly once each");
            let dest = FixedBytes::<32>::from_slice(&hex::decode(&bob.v.wallet)?);
            let burns: [u128; 4] = [ONE / 20, ONE / 10, ONE / 40, ONE / 8];
            for x in burns {
                ok(t.burn(wei(x), dest).send().await?.get_receipt().await?.status(), "burned");
            }
            let owed: u128 = burns.iter().sum::<u128>();
            // each payout pays its own network fee; merges may cost one fee more per payout
            ok(until(400, "paid", || Ok(bob.scan()? >= bob0 + owed - burns.len() as u128 * 4 * FEE)), "four burns paid");
            std::thread::sleep(Duration::from_secs(25));
            let extra = bob.scan()? - bob0;
            ok(extra <= owed - burns.len() as u128 * FEE, "never more than was burned");
            println!("    burned {owed}, received {extra}, fees {}", owed - extra);
            ok(t.balanceOf(me).call().await? == b0 + wei(total) - wei(owed), "and nothing was minted twice");
            let _ = p.get_block_number().await?;
            println!("ALL OK (storm)");
        }
        "liar" => {
            // a[7] = a second chain that never saw the burn. One provider alone must not be believed.
            use sigil_bridge_v7::evm::Evm;
            let dest = FixedBytes::<32>::from_slice(&hex::decode(&bob.v.wallet)?);
            let r = t.burn(wei(ONE / 100), dest).send().await?.get_receipt().await?;
            let block = r.block_number.context("block")?;
            let one = Evm::connect(&[a[4].clone(), a[4].clone()], token, 137, None)?;
            let two = Evm::connect(&[a[4].clone(), a[7].clone()], token, 137, None)?;
            let b = one.burns(block, block, 45).await?;
            ok(b.len() == 1, "the burn is visible at the first provider");
            ok(one.confirm_burn(&b[0]).await?, "two providers that both hold it: believed");
            ok(!two.confirm_burn(&b[0]).await?, "the second provider does not know it: refused");
            let mut fake = b[0].clone();
            fake.amount_wei = fake.amount_wei * U256::from(1000);
            ok(!one.confirm_burn(&fake).await?, "the same burn with a bigger amount: refused");
            let mut other = b[0].clone();
            other.dest = user.v.wallet.clone();
            ok(!one.confirm_burn(&other).await?, "the same burn to another address: refused");
            ok(two.supply_at(block).await.is_err(), "a supply only one provider can read is not used");
            println!("ALL OK (liar)");
        }
        x => anyhow::bail!("unknown part {x}"),
    }
    let _ = AccountV7::from_seed([0; 32]);
    Ok(())
}
