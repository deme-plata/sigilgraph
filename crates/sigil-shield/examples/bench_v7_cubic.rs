//! Quadratic vs cubic extension for the v7 spend family (2026-12-04): prove time (hiding),
//! verify time, proof bytes, and winterfell's OWN conjectured / proven security read off each
//! proof (`Proof::security_level::<Blake3_256>`), for the 1-input spend, the 2-input merge and
//! the 4-input wide merge. Single-threaded (winterfell built without `concurrent`).
//!
//! `SIGIL_NETWORK=sigil-g3 fluxc run -p sigil-shield --profile release-fast --example bench_v7_cubic`
//! `BENCH_RUNS=5` changes the run count (default 3).

use std::time::Instant;

use sigil_shield::note_v7::{padding_leaf, MerklePathV7, NoteV7, PoolTreeV7};
use sigil_shield::spend_full_v7::{
    build_spend_full_v7_trace_seeded, public_inputs_for, v7_options, v7_options_cubic, verify_spend_full_v7_with,
    OutputV7, SpendFullV7Prover, V7ProofRule, DEPTH,
};
use sigil_shield::spend_full_v7_2::{
    build_spend_full_v7x2_trace_seeded, public_inputs_for_2, verify_spend_full_v7x2_with, SpendFullV7x2Prover,
};
use sigil_shield::spend_full_v7_k::{
    build_spend_full_v7k_trace_seeded, public_inputs_for_k, verify_spend_full_v7k_with, SpendFullV7kProver,
};
use sigil_shield::zk_mask::HidingProver;
use winterfell::crypto::hashers::Blake3_256;
use winterfell::math::{fields::f64::BaseElement, StarkField};
use winterfell::{FieldExtension, Proof, ProofOptions};

type H = Blake3_256<BaseElement>;

struct Fixture {
    notes: Vec<NoteV7>,
    positions: Vec<usize>,
    paths: Vec<MerklePathV7>,
    tree: PoolTreeV7,
}

fn fixture() -> Fixture {
    const SK: [u64; 4] = [0x1111_2222, 0x3333_4444, 0x5555_6666, 0x7777_8888];
    let notes: Vec<NoteV7> = (0..4u64)
        .map(|i| NoteV7::new(2_000_000_000 * (i + 1), [11 + i, 22, 33, 44], SK).unwrap())
        .collect();
    let positions = vec![14_348usize, 300, 9_000, 21_845];
    let mut leaves = vec![padding_leaf(); 1 << DEPTH];
    for i in 0..14_348usize {
        leaves[i] = NoteV7::new(i as u64 + 1, [i as u64; 4], [1, 2, 3, i as u64]).unwrap().commitment();
    }
    for (n, &p) in notes.iter().zip(&positions) {
        leaves[p] = n.commitment();
    }
    let tree = PoolTreeV7::new(leaves).unwrap();
    let paths = positions.iter().map(|&p| tree.path(p).unwrap()).collect();
    Fixture { notes, positions, paths, tree }
}

struct Row {
    proof: Vec<u8>,
    prove_ms: f64,
    verify_ms: f64,
    bytes: usize,
    conj: u32,
    proven: u32,
}

/// Prove arity `k` under `o` with mask seed `seed`, then verify under today's rule (the pin
/// names only the quadratic set, so a cubic proof is checked under the minimum-security rule).
fn run(f: &Fixture, k: usize, o: &ProofOptions, seed: [u8; 32]) -> Row {
    let fee = 100_000u64;
    let bob = NoteV7::new(0, [0; 4], [1, 2, 3, 4]).unwrap().owner_pk();
    let total: u64 = f.notes[..k].iter().map(|n| n.value.as_int()).sum();
    let outs = [
        OutputV7::new(1_000_000_000, [101, 102, 103, 104], bob),
        OutputV7::new(total - 1_000_000_000 - fee, [201, 202, 203, 204], f.notes[0].owner_pk()),
    ];
    let cms = [outs[0].commitment(), outs[1].commitment()];
    let pv = BaseElement::new(fee);
    let root = f.tree.root();
    let nfs: Vec<_> = (0..k).map(|i| f.notes[i].nullifier(f.positions[i] as u64)).collect();
    let rule = V7ProofRule::MinConjecturedSecurity;

    let (proof, prove_ms): (Proof, f64) = match k {
        1 => {
            let t = build_spend_full_v7_trace_seeded(&f.notes[0], &f.paths[0], pv, &outs, o, seed);
            let t0 = Instant::now();
            let p = SpendFullV7Prover::new(o.clone()).prove_hiding(t).expect("prove 1");
            (p, t0.elapsed().as_secs_f64() * 1e3)
        }
        2 => {
            let t = build_spend_full_v7x2_trace_seeded(
                &[f.notes[0], f.notes[1]],
                &[f.paths[0].clone(), f.paths[1].clone()],
                pv,
                &outs,
                o,
                seed,
            );
            let t0 = Instant::now();
            let p = SpendFullV7x2Prover::new(o.clone()).prove_hiding(t).expect("prove 2");
            (p, t0.elapsed().as_secs_f64() * 1e3)
        }
        _ => {
            let t = build_spend_full_v7k_trace_seeded(&f.notes[..k], &f.paths[..k], pv, &outs, o, seed);
            let t0 = Instant::now();
            let p = SpendFullV7kProver::new(o.clone()).prove_hiding(t).expect("prove k");
            (p, t0.elapsed().as_secs_f64() * 1e3)
        }
    };
    let proof_bytes = proof.to_bytes();
    let bytes = proof_bytes.len();
    let conj = proof.security_level::<H>(true);
    let proven = proof.security_level::<H>(false);

    let t1 = Instant::now();
    match k {
        1 => verify_spend_full_v7_with(proof, public_inputs_for(root, nfs[0], fee, cms), rule).expect("verify 1"),
        2 => verify_spend_full_v7x2_with(proof, public_inputs_for_2(root, [nfs[0], nfs[1]], fee, cms), rule).expect("verify 2"),
        _ => verify_spend_full_v7k_with(proof, public_inputs_for_k(root, &nfs, fee, cms), rule).expect("verify k"),
    }
    let verify_ms = t1.elapsed().as_secs_f64() * 1e3;
    Row { proof: proof_bytes, prove_ms, verify_ms, bytes, conj, proven }
}

fn ext_name(o: &ProofOptions) -> &'static str {
    match o.field_extension() {
        FieldExtension::None => "none",
        FieldExtension::Quadratic => "quadratic",
        FieldExtension::Cubic => "cubic",
    }
}

fn main() {
    let runs: usize = std::env::var("BENCH_RUNS").ok().and_then(|s| s.parse().ok()).unwrap_or(3);
    // BENCH_DUMP_DIR: keep run 0's proof per (arity, extension) and one real sealed v7 note
    // envelope, so the block codec's cost per payment can be measured on real bytes.
    let dump = std::env::var("BENCH_DUMP_DIR").ok();
    if let Some(d) = &dump {
        let acct = sigil_shield::wallet_v7::AccountV7::from_seed([0x42; 32]);
        let ct = sigil_shield::wallet_v7::seal_output_v7(1_000_000_000, acct.blinding(7), &acct.pk_enc_hex(), "").expect("seal").0;
        std::fs::write(format!("{d}/envelope.txt"), ct).expect("write envelope");
    }
    let t0 = Instant::now();
    let f = fixture();
    eprintln!("fixture: depth-{DEPTH} pool, 14,352 real leaves, built in {:.0} ms", t0.elapsed().as_secs_f64() * 1e3);

    println!("# arity\textension\trun\tprove_ms\tverify_ms\tproof_bytes\tconjectured_bits\tproven_bits");
    let sets = [v7_options(), v7_options_cubic()];
    for k in [1usize, 2, 4] {
        for o in &sets {
            let mut rows = Vec::new();
            for r in 0..runs {
                let mut seed = [0u8; 32];
                seed[0] = r as u8 + 1;
                seed[1] = k as u8;
                seed[2] = o.field_extension() as u8;
                let row = run(&f, k, o, seed);
                println!(
                    "{k}\t{}\t{r}\t{:.1}\t{:.2}\t{}\t{}\t{}",
                    ext_name(o),
                    row.prove_ms,
                    row.verify_ms,
                    row.bytes,
                    row.conj,
                    row.proven
                );
                if r == 0 {
                    if let Some(d) = &dump {
                        std::fs::write(format!("{d}/proof-k{k}-{}.bin", ext_name(o)), &row.proof).expect("write proof");
                    }
                }
                rows.push(row);
            }
            let min = |g: fn(&Row) -> f64| rows.iter().map(g).fold(f64::INFINITY, f64::min);
            let max = |g: fn(&Row) -> f64| rows.iter().map(g).fold(0.0, f64::max);
            let bmin = rows.iter().map(|r| r.bytes).min().unwrap();
            let bmax = rows.iter().map(|r| r.bytes).max().unwrap();
            eprintln!(
                "k={k} {:<9}  prove {:>6.1}–{:<6.1} ms  verify {:>5.2}–{:<5.2} ms  proof {bmin}–{bmax} B  security {} conjectured / {} proven bits",
                ext_name(o),
                min(|r| r.prove_ms),
                max(|r| r.prove_ms),
                min(|r| r.verify_ms),
                max(|r| r.verify_ms),
                rows[0].conj,
                rows[0].proven,
            );
        }
    }

    // For the record: the security winterfell assigns to another option set that clears
    // today's minimum-conjectured floor (one 1-input proof).
    let other = ProofOptions::new(30, 8, 1, FieldExtension::Quadratic, 8, 31);
    let row = run(&f, 1, &other, [0x5a; 32]);
    println!("1\tother(30,8,1,quadratic,8,31)\t0\t{:.1}\t{:.2}\t{}\t{}\t{}", row.prove_ms, row.verify_ms, row.bytes, row.conj, row.proven);
    eprintln!(
        "k=1 other set (30,8,1,quadratic,8,31): prove {:.1} ms  verify {:.2} ms  proof {} B  security {} conjectured / {} proven bits",
        row.prove_ms, row.verify_ms, row.bytes, row.conj, row.proven
    );
}
