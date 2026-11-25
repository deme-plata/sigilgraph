//! sigil-bridge-v7 <init|show|register|preflight|run|refund> --dir <folder> …

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use rand::RngCore;
use sigil_bridge_v7::service::{read_seed, Bridge, Config};
use sigil_bridge_v7::sigil::{Node, Vault};

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}
fn has(name: &str) -> bool {
    std::env::args().any(|x| x == name)
}

/// A new secret file: refuses to replace one, readable by its owner only.
fn write_secret(p: &Path, s: &str) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p).with_context(|| format!("{} (an existing secret is never replaced)", p.display()))?;
    f.write_all(s.as_bytes())?;
    f.sync_all()?;
    Ok(())
}

fn random32() -> [u8; 32] {
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b
}

fn minter_address(dir: &Path) -> Result<String> {
    let raw = std::fs::read_to_string(dir.join("minter.key"))?;
    let s: alloy::signers::local::PrivateKeySigner = raw.trim().trim_start_matches("0x").parse().context("minter.key")?;
    Ok(s.address().to_checksum(None))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let dir = PathBuf::from(arg("--dir").context("--dir <folder> is required")?);
    match cmd.as_str() {
        "init" => {
            let list = |s: Option<String>| s.unwrap_or_default().split(',').filter(|x| !x.is_empty()).map(str::to_string).collect::<Vec<_>>();
            let nodes = list(arg("--nodes"));
            let rpcs = list(arg("--rpcs"));
            ensure!(!nodes.is_empty() && !rpcs.is_empty(), "--nodes and --rpcs are required");
            let a = Node::new(&nodes[0]).anchor()?;
            let cfg = Config {
                network: arg("--network").context("--network")?,
                chain_id: arg("--chain-id").context("--chain-id")?.parse()?,
                chain_name: arg("--chain-name").unwrap_or_else(|| "Polygon".into()),
                token: arg("--token").context("--token")?,
                token_symbol: arg("--symbol").unwrap_or_else(|| "wSIGIL3".into()),
                start_block: arg("--start-block").context("--start-block")?.parse()?,
                start_epoch: a["v7"]["epoch"].as_u64().context("the node serves no v7 pool")? as u32,
                log_chunk: arg("--log-chunk").and_then(|s| s.parse().ok()).unwrap_or(45),
                poll_secs: arg("--poll").and_then(|s| s.parse().ok()).unwrap_or(12),
                min_age_secs: arg("--min-age").and_then(|s| s.parse().ok()).unwrap_or(15),
                min_lock_sigil: 0.01,
                per_lock_sigil: 100.0,
                outstanding_sigil: 1000.0,
                per_day_sigil: 500.0,
                status_file: arg("--status").unwrap_or_default(),
                sigil_nodes: nodes,
                pay_node: arg("--pay-node").unwrap_or_default(),
                evm_rpcs: rpcs,
            };
            ensure!(a["network"] == cfg.network.as_str(), "the node is on {}", a["network"]);
            std::fs::create_dir_all(dir.join("requests"))?;
            std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
            write_secret(&dir.join("vault.seed"), &hex::encode(random32()))?;
            let key = loop {
                let k = random32();
                if alloy::signers::local::PrivateKeySigner::from_bytes(&k.into()).is_ok() {
                    break k;
                }
            };
            write_secret(&dir.join("minter.key"), &hex::encode(key))?;
            std::fs::write(dir.join("bridge.json"), serde_json::to_string_pretty(&cfg)?)?;
            println!("new vault and minter keys made in {}", dir.display());
            show(&dir)?;
        }
        "show" => show(&dir)?,
        "register" => {
            let cfg = Config::load(&dir)?;
            let v = Vault::new(read_seed(&dir.join("vault.seed"))?, cfg.start_epoch);
            let n = Node::new(&cfg.sigil_nodes[0]);
            ensure!(n.network()? == cfg.network, "wrong network");
            if v.registered(&n)? {
                println!("already registered: {}", v.wallet);
                return Ok(());
            }
            println!("register → {}", v.register(&n)?);
            for _ in 0..60 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if v.registered(&n)? {
                    println!("✓ the chain names the vault's receiving keys for {}", v.wallet);
                    return Ok(());
                }
            }
            bail!("not on chain after 2 minutes");
        }
        "preflight" => {
            let mut b = Bridge::open(&dir, true)?;
            b.check_worlds().await?;
            b.vault.scan(&b.nodes[0].clone())?;
            println!("{}", serde_json::to_string_pretty(&b.status().await?)?);
        }
        "run" => {
            // One running copy per vault, held until the process ends (also after kill -9).
            let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("run.lock"))?;
            if lock.try_lock().is_err() {
                bail!("another copy is already running on {}", dir.display());
            }
            let mut b = Bridge::open(&dir, true)?;
            b.check_worlds().await?;
            eprintln!("sigil-bridge-v7: {} ⇄ {} · vault {} · minter {}", b.cfg.network, b.cfg.chain_name, b.vault.wallet, b.evm.minter);
            loop {
                if let Err(e) = b.pass().await {
                    eprintln!("! pass: {e:#}");
                }
                if has("--once") {
                    return Ok(());
                }
                tokio::time::sleep(std::time::Duration::from_secs(b.cfg.poll_secs)).await;
            }
        }
        // The token's OWNER names this bridge as the only address that may mint.
        "set-operator" => {
            let cfg = Config::load(&dir)?;
            let key = PathBuf::from(arg("--owner-key").context("--owner-key <file>")?);
            let to: alloy::primitives::Address = match arg("--to") {
                Some(a) => a.parse()?,
                None => minter_address(&dir)?.parse()?,
            };
            let e = sigil_bridge_v7::evm::Evm::connect(&cfg.evm_rpcs, cfg.token.parse()?, cfg.chain_id, Some(&key))?;
            e.check_chain().await?;
            println!("token {} · operator now {} · new operator {to} · signed by {}", cfg.token, e.operator().await?, e.minter);
            if e.operator().await? == to {
                println!("already set; nothing sent");
                return Ok(());
            }
            ensure!(has("--yes"), "dry run; add --yes to send it");
            let tx = e.set_operator(to).await?;
            println!("sent {tx:#x}");
            match e.wait_receipt(tx, 120).await? {
                Some(true) => println!("✓ operator is now {}", e.operator().await?),
                other => bail!("receipt: {other:?}"),
            }
        }
        "refund" => {
            let (id, to) = (arg("--id").context("--id <deposit id>")?, arg("--to").context("--to <SIGIL address>")?);
            ensure!(id.len() == 64 && hex::decode(&id).is_ok() && to.len() == 64 && hex::decode(&to).is_ok(), "both are 64 hex characters");
            std::fs::write(dir.join("requests").join(format!("refund-{id}")), to)?;
            println!("asked; the running bridge picks it up on its next pass");
        }
        _ => bail!("usage: sigil-bridge-v7 <init|show|register|preflight|run|set-operator|refund> --dir <folder>"),
    }
    Ok(())
}

fn show(dir: &Path) -> Result<()> {
    let cfg = Config::load(dir)?;
    let v = Vault::new(read_seed(&dir.join("vault.seed"))?, cfg.start_epoch);
    println!("network {} · vault address {}\n{} minter address {}", cfg.network, v.wallet, cfg.chain_name, minter_address(dir)?);
    Ok(())
}
