//! READ-ONLY census (2026-12-04): which STARK options do the proofs in a folder carry?
//!
//! Reads every `*.bin` in a folder (e.g. written by sigil-record's `proofs_from_chainlog`),
//! parses it with winterfell, and counts the distinct (option set, trace width) pairs, with
//! winterfell's own conjectured / proven security and whether each would pass the pinned rule
//! (exactly `v7_options()`).
//!
//! `fluxc run -p sigil-shield --profile release-fast --example proof_options_census -- <dir>`

use std::collections::BTreeMap;

use sigil_shield::spend_full_v7::v7_options;
use winterfell::crypto::hashers::Blake3_256;
use winterfell::math::fields::f64::BaseElement;
use winterfell::Proof;

fn main() {
    let dir = std::env::args().nth(1).expect("usage: proof_options_census <dir>");
    let mut census: BTreeMap<String, (usize, u64, u64, String)> = BTreeMap::new();
    let mut bad = 0usize;
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).collect();
    names.sort();
    for p in names {
        if p.extension().and_then(|e| e.to_str()) != Some("bin") {
            continue;
        }
        let bytes = std::fs::read(&p).unwrap();
        let Ok(proof) = Proof::from_bytes(&bytes) else {
            bad += 1;
            continue;
        };
        let o = proof.options();
        let key = format!(
            "queries={} blowup={} grinding={} ext={:?} fold={} rem={} width={}",
            o.num_queries(),
            o.blowup_factor(),
            o.grinding_factor(),
            o.field_extension(),
            o.to_fri_options().folding_factor(),
            o.to_fri_options().remainder_max_degree(),
            proof.trace_info().main_trace_width()
        );
        let pinned = if *o == v7_options() { "passes pin" } else { "REFUSED by pin" };
        let e = census.entry(key).or_insert((0, 0, 0, pinned.to_string()));
        e.0 += 1;
        e.1 = proof.security_level::<Blake3_256<BaseElement>>(true) as u64;
        e.2 = proof.security_level::<Blake3_256<BaseElement>>(false) as u64;
    }
    for (k, (n, conj, proven, pin)) in &census {
        println!("{n:>5} proofs  {k}  security {conj} conjectured / {proven} proven  → {pin}");
    }
    println!("{bad} file(s) did not parse as a winterfell proof");
}
