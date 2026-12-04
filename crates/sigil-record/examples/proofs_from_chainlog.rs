//! READ-ONLY: pull real private-payment proofs out of a node's chain.log (2026-12-04).
//!
//! `chain.off` holds one u64 offset per record (after an 8-byte header), so a record's size is
//! the gap to the next offset. Private-payment blocks are ~100 KB; an empty block is under 1 KB.
//! This walks the index from the end, opens only records larger than `min_bytes`, decodes them
//! with the production codec into a generic value, and writes every `ShieldedSpend` /
//! `Unshield` proof to `<out>/h<height>-<n>-k<inputs>.bin`. Nothing is written to the node.
//!
//! `fluxc run -p sigil-record --example proofs_from_chainlog -- <aether dir> <out dir> [max_records] [min_bytes] [max_bytes]`

use std::io::{Read, Seek, SeekFrom};

const OFF_HEADER_LEN: u64 = 8;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = a.get(1).expect("usage: proofs_from_chainlog <aether dir> <out dir> [max_records] [min_bytes] [max_bytes]");
    let out = a.get(2).expect("out dir");
    let max_records: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(60);
    let min_bytes: u64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(50_000);
    let max_bytes: u64 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(u64::MAX);

    let off = std::fs::read(format!("{dir}/chain.off")).expect("read chain.off");
    assert_eq!(&off[..7], b"SGLOFF\0", "chain.off magic");
    let offs: Vec<u64> = off[OFF_HEADER_LEN as usize..]
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let mut log = std::fs::File::open(format!("{dir}/chain.log")).expect("open chain.log");
    let log_len = log.metadata().unwrap().len();
    eprintln!("chain.off: {} records indexed, chain.log {} bytes", offs.len(), log_len);

    let mut opened = 0usize;
    let mut proofs = 0usize;
    // walk backwards over complete records (the last indexed one may be the tip; skip it)
    for i in (0..offs.len().saturating_sub(1)).rev() {
        let size = offs[i + 1] - offs[i];
        if size < min_bytes || size > max_bytes {
            continue;
        }
        log.seek(SeekFrom::Start(offs[i])).unwrap();
        let mut lb = [0u8; 4];
        log.read_exact(&mut lb).unwrap();
        let len = u32::from_le_bytes(lb) as usize;
        assert_eq!(len as u64 + 4, size, "index and record length agree at record {i}");
        let mut payload = vec![0u8; len];
        log.read_exact(&mut payload).unwrap();
        let Some(v) = sigil_record::decode_record::<serde_json::Value>(&payload) else {
            eprintln!("record {i}: decode failed, skipped");
            continue;
        };
        opened += 1;
        let height = v.pointer("/header/height").and_then(|h| h.as_u64()).unwrap_or(0);
        let muts = v.pointer("/transition/mutations").and_then(|m| m.as_array()).cloned().unwrap_or_default();
        if max_bytes != u64::MAX {
            let kinds: Vec<String> = muts.iter().filter_map(|m| m.as_object().and_then(|o| o.keys().next().cloned())).collect();
            eprintln!("record {i} h={height} {size} B: mutations {kinds:?}");
        }
        let mut n = 0usize;
        for m in &muts {
            let body = m.get("ShieldedSpend").or_else(|| m.get("Unshield"));
            let Some(body) = body else { continue };
            let Some(arr) = body.get("proof").and_then(|p| p.as_array()) else { continue };
            let bytes: Vec<u8> = arr.iter().map(|x| x.as_u64().unwrap_or(0) as u8).collect();
            let inputs = 1 + body.get("extra_nullifiers").and_then(|e| e.as_array()).map_or(0, |e| e.len());
            std::fs::write(format!("{out}/h{height}-{n}-k{inputs}.bin"), &bytes).unwrap();
            n += 1;
            proofs += 1;
        }
        if opened >= max_records {
            break;
        }
    }
    eprintln!("opened {opened} records ≥ {min_bytes} B, wrote {proofs} proofs to {out}");
}
