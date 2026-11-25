//! The Polygon side. Reads go to every configured provider; nothing is believed from one alone.

use std::path::Path;
use std::time::Duration;

use alloy::eips::BlockNumberOrTag;
use alloy::network::EthereumWallet;
use alloy::primitives::{Address, B256, U256};
use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use alloy::rpc::types::{Filter, Log};
use alloy::signers::local::PrivateKeySigner;
use alloy::sol;
use alloy::sol_types::SolEvent;
use anyhow::{bail, ensure, Context, Result};

sol! {
    #[sol(rpc)]
    interface IWrapped {
        function mint(address to, uint256 amount, uint256 lockId) external;
        function usedLock(uint256 lockId) external view returns (bool);
        function operator() external view returns (address);
        function owner() external view returns (address);
        function totalSupply() external view returns (uint256);
        function decimals() external view returns (uint8);
        function setOperator(address next) external;
        function burn(uint256 amount, bytes32 destSigilAddress) external;
        function balanceOf(address a) external view returns (uint256);
        event Minted(address indexed to, uint256 amount, uint256 indexed lockId);
        event BurnedTo(address indexed from, uint256 amount, bytes32 indexed destSigilAddress);
    }
}

#[derive(Debug, Clone)]
pub struct BurnLog {
    /// `tx:logIndex` — one transaction may burn more than once.
    pub id: String,
    pub amount_wei: U256,
    pub dest: String,
    pub block: u64,
}

pub struct Evm {
    read: Vec<DynProvider>,
    write: Option<DynProvider>,
    pub token: Address,
    pub minter: Address,
    pub chain_id: u64,
}

impl Evm {
    /// `key` = the minter's key file; without it the bridge can only look.
    pub fn connect(rpcs: &[String], token: Address, chain_id: u64, key: Option<&Path>) -> Result<Self> {
        ensure!(!rpcs.is_empty(), "no Polygon provider configured");
        let mut read = Vec::new();
        for r in rpcs {
            read.push(ProviderBuilder::new().connect_http(r.parse()?).erased());
        }
        let (write, minter) = match key {
            None => (None, Address::ZERO),
            Some(k) => {
                let raw = std::fs::read_to_string(k).with_context(|| format!("reading {}", k.display()))?;
                let s: PrivateKeySigner = raw.trim().trim_start_matches("0x").parse().context("the minter key file is not a private key")?;
                let a = s.address();
                (Some(ProviderBuilder::new().wallet(EthereumWallet::from(s)).connect_http(rpcs[0].parse()?).erased()), a)
            }
        };
        Ok(Self { read, write, token, minter, chain_id })
    }

    pub async fn check_chain(&self) -> Result<()> {
        for p in &self.read {
            let id = p.get_chain_id().await?;
            ensure!(id == self.chain_id, "a provider answers for chain {id}, expected {}", self.chain_id);
        }
        Ok(())
    }

    /// The lowest head any provider reports, so every provider can answer about it.
    pub async fn latest(&self) -> Result<u64> {
        let mut m: Option<u64> = None;
        for p in &self.read {
            if let Ok(n) = p.get_block_number().await {
                m = Some(m.map_or(n, |x| x.min(n)));
            }
        }
        m.context("no Polygon provider answers")
    }

    /// The finalized block of the FIRST provider (one of the others lags by 1,000+ blocks).
    pub async fn finalized(&self) -> Result<u64> {
        let b = self.read[0].get_block_by_number(BlockNumberOrTag::Finalized).await?.context("no finalized block")?;
        Ok(b.header.number)
    }

    /// The HIGHEST supply any provider reports at this block; at least two must answer when two
    /// or more are configured.
    pub async fn supply_at(&self, block: u64) -> Result<U256> {
        let mut best = U256::ZERO;
        let mut ok = 0;
        for p in &self.read {
            if let Ok(s) = IWrapped::new(self.token, p.clone()).totalSupply().block(block.into()).call().await {
                best = best.max(s);
                ok += 1;
            }
        }
        ensure!(ok >= self.read.len().min(2), "only {ok} of {} providers could read the supply", self.read.len());
        Ok(best)
    }

    pub async fn operator(&self) -> Result<Address> {
        Ok(IWrapped::new(self.token, self.read[0].clone()).operator().call().await?)
    }
    pub async fn decimals(&self) -> Result<u8> {
        Ok(IWrapped::new(self.token, self.read[0].clone()).decimals().call().await?)
    }
    pub async fn gas_balance(&self) -> Result<U256> {
        Ok(self.read[0].get_balance(self.minter).await?)
    }

    fn burn_of(&self, l: &Log) -> Result<BurnLog> {
        let ev = IWrapped::BurnedTo::decode_log(&l.inner).context("not a BurnedTo log")?;
        let tx = l.transaction_hash.context("log without a transaction")?;
        let i = l.log_index.context("log without an index")?;
        Ok(BurnLog { id: format!("{tx:#x}:{i}"), amount_wei: ev.amount, dest: hex::encode(ev.destSigilAddress.0), block: l.block_number.context("log without a block")? })
    }

    /// Burns in `[from, to]`, in `chunk`-sized requests, from the first provider that answers.
    pub async fn burns(&self, from: u64, to: u64, chunk: u64) -> Result<Vec<BurnLog>> {
        let mut out = Vec::new();
        let mut cur = from;
        while cur <= to {
            let end = (cur + chunk.max(1) - 1).min(to);
            let f = Filter::new().address(self.token).event_signature(IWrapped::BurnedTo::SIGNATURE_HASH).from_block(cur).to_block(end);
            let mut last = None;
            let mut got = None;
            for p in &self.read {
                match p.get_logs(&f).await {
                    Ok(l) => {
                        got = Some(l);
                        break;
                    }
                    Err(e) => last = Some(e),
                }
            }
            let Some(logs) = got else { bail!("no provider serves logs {cur}..{end}: {last:?}") };
            for l in &logs {
                ensure!(l.address() == self.token, "a provider returned a log of another contract");
                out.push(self.burn_of(l)?);
            }
            cur = end + 1;
        }
        Ok(out)
    }

    /// Do at least two providers (or all, when fewer are configured) hold this burn, in a
    /// successful transaction of this token, with the same amount and destination?
    pub async fn confirm_burn(&self, b: &BurnLog) -> Result<bool> {
        let (tx, idx) = b.id.split_once(':').context("burn id")?;
        let tx: B256 = tx.parse()?;
        let idx: u64 = idx.parse()?;
        let mut agree = 0;
        for p in &self.read {
            let Ok(Some(r)) = p.get_transaction_receipt(tx).await else { continue };
            if !r.status() {
                return Ok(false);
            }
            let same = r.inner.logs().iter().any(|l| {
                l.log_index == Some(idx) && l.address() == self.token && self.burn_of(l).is_ok_and(|x| x.amount_wei == b.amount_wei && x.dest == b.dest && x.block == b.block)
            });
            if !same {
                return Ok(false);
            }
            agree += 1;
        }
        Ok(agree >= self.read.len().min(2))
    }

    /// Minted already? Believed as soon as ANY provider says yes.
    pub async fn used_lock(&self, id: U256) -> Result<bool> {
        let mut ok = 0;
        for p in &self.read {
            if let Ok(u) = IWrapped::new(self.token, p.clone()).usedLock(id).call().await {
                if u {
                    return Ok(true);
                }
                ok += 1;
            }
        }
        ensure!(ok >= 1, "no provider could read usedLock");
        Ok(false)
    }

    /// Send the mint. Returns the transaction hash; the caller confirms through [`used_lock`].
    pub async fn mint(&self, to: Address, amount_wei: U256, id: U256) -> Result<B256> {
        let w = self.write.as_ref().context("no minter key configured")?;
        let c = IWrapped::new(self.token, w.clone());
        // Simulate first: a refusal costs nothing and names its reason.
        let gas = c.mint(to, amount_wei, id).from(self.minter).estimate_gas().await.context("the token refuses this mint")?;
        let gp = w.get_gas_price().await?;
        let pending = c.mint(to, amount_wei, id).gas(gas + gas / 5).gas_price(gp + gp / 5).send().await?;
        Ok(*pending.tx_hash())
    }

    /// Signed by the token's owner (the connected key), not by the minter.
    pub async fn set_operator(&self, to: Address) -> Result<B256> {
        let w = self.write.as_ref().context("no key")?;
        let c = IWrapped::new(self.token, w.clone());
        ensure!(c.owner().call().await? == self.minter, "this key does not own the token");
        let gas = c.setOperator(to).from(self.minter).estimate_gas().await?;
        let gp = w.get_gas_price().await?;
        Ok(*c.setOperator(to).gas(gas + gas / 5).gas_price(gp + gp / 5).send().await?.tx_hash())
    }

    pub async fn wait_receipt(&self, tx: B256, secs: u64) -> Result<Option<bool>> {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if let Ok(Some(r)) = self.read[0].get_transaction_receipt(tx).await {
                return Ok(Some(r.status()));
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        Ok(None)
    }
}

pub fn lock_u256(id_hex: &str) -> Result<U256> {
    let b = <[u8; 32]>::try_from(hex::decode(id_hex)?).map_err(|_| anyhow::anyhow!("lock id is not 32 bytes"))?;
    Ok(U256::from_be_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_burn_event_is_the_one_the_live_token_emits() {
        // Measured in the deployed wSIGIL3 bytecode (2026-08-26 for the interface, 2026-11-25 source match).
        assert!(format!("{:#x}", IWrapped::BurnedTo::SIGNATURE_HASH).starts_with("0x95d8284568"));
        assert_eq!(hex::encode(IWrapped::burnCall::SELECTOR_BYTES), "bcf64e05");
        assert_eq!(hex::encode(IWrapped::mintCall::SELECTOR_BYTES), "156e29f6");
    }

    use alloy::sol_types::SolCall;
    trait Sel {
        const SELECTOR_BYTES: [u8; 4];
    }
    impl<T: SolCall> Sel for T {
        const SELECTOR_BYTES: [u8; 4] = T::SELECTOR;
    }
}
