//! How many private payments fit one gossip frame, through the REAL block codec (2026-12-04).
//!
//! The live block-maker publishes `chain_log::encode_record(&block)` = this crate's
//! `encode_record` (MessagePack with field names, then zstd with the trained v2 dictionary) on
//! TOPIC_BLOCKS, and flux-p2p's gossipsub caps a message at 1,048,576 bytes. This example
//! reads real proofs + one real sealed v7 envelope (written by sigil-shield's
//! `bench_v7_cubic` with BENCH_DUMP_DIR), builds a block-shaped value whose mutations are
//! `ShieldedSpend`s with the same field names and serde shapes as `sigil_state::StateMutation`,
//! and grows it until the record no longer fits.
//!
//! What is real: the codec, the proof bytes and their length, the envelope layout. What is
//! modelled: the header/events of the block (a fixed 3,000-byte allowance, the same as
//! `chronos_payload_archive`), and every copy of a proof after the first — each copy is the
//! real proof XORed with an independent pseudo-random stream, because identical proofs would
//! be deduplicated by zstd and look free. `real vs scrambled` below measures that difference.
//!
//! `fluxc run -p sigil-record --example frame_fit -- <dump dir>`

use serde::Serialize;

const FRAME: usize = 1_048_576;
const HEADER_ALLOWANCE: usize = 3_000;

mod u128_str {
    use serde::Serializer;
    pub fn serialize<S: Serializer>(v: &u128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }
}

#[derive(Serialize, Clone)]
enum StateMutation {
    ShieldedSpend {
        anchor: [u8; 32],
        nullifier: [u8; 32],
        extra_nullifiers: Vec<[u8; 32]>,
        cm_outs: Vec<[u8; 32]>,
        #[serde(with = "u128_str")]
        fee: u128,
        proof: Vec<u8>,
        note_ciphertexts: Vec<Option<String>>,
    },
}

#[derive(Serialize)]
struct StateTransition {
    at_height: u64,
    mutations: Vec<StateMutation>,
}

#[derive(Serialize)]
struct BlockShape {
    transition: StateTransition,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn bytes32(&mut self) -> [u8; 32] {
        let mut b = [0u8; 32];
        for c in b.chunks_mut(8) {
            c.copy_from_slice(&self.next().to_le_bytes());
        }
        b
    }
}

fn scramble(p: &[u8], rng: &mut Rng) -> Vec<u8> {
    p.iter().map(|b| b ^ (rng.next() as u8)).collect()
}

fn spend(proof: Vec<u8>, inputs: usize, envelope: &str, rng: &mut Rng) -> StateMutation {
    StateMutation::ShieldedSpend {
        anchor: rng.bytes32(),
        nullifier: rng.bytes32(),
        extra_nullifiers: (1..inputs).map(|_| rng.bytes32()).collect(),
        cm_outs: vec![rng.bytes32(), rng.bytes32()],
        fee: 100_000,
        proof,
        note_ciphertexts: vec![Some(envelope.to_string()), Some(envelope.to_string())],
    }
}

fn record_len(spends: Vec<StateMutation>) -> usize {
    let b = BlockShape { transition: StateTransition { at_height: 30_000_000, mutations: spends } };
    sigil_record::encode_record(30_000_000, &b).expect("encode").len()
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: frame_fit <dump dir>");
    let envelope = std::fs::read_to_string(format!("{dir}/envelope.txt")).expect("envelope.txt");
    println!("envelope: {} chars (one per output, two per payment)", envelope.len());
    println!("# arity\textension\tproof_bytes\tone_payment_record\treal_vs_scrambled\tper_payment_marginal\tpayments_per_1MiB_frame");
    for k in [1usize, 2, 4] {
        for ext in ["quadratic", "cubic"] {
            let path = format!("{dir}/proof-k{k}-{ext}.bin");
            let Ok(proof) = std::fs::read(&path) else {
                eprintln!("missing {path}");
                continue;
            };
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (k as u64) << 8 ^ ext.len() as u64);
            let empty = record_len(vec![]);
            let one_real = record_len(vec![spend(proof.clone(), k, &envelope, &mut rng)]);
            let one_scr = record_len(vec![spend(scramble(&proof, &mut rng), k, &envelope, &mut rng)]);
            // grow until the next payment would push the record + header allowance past the frame
            let mut n = 0usize;
            let mut spends = Vec::new();
            let mut last = empty;
            loop {
                let p = if n == 0 { proof.clone() } else { scramble(&proof, &mut rng) };
                spends.push(spend(p, k, &envelope, &mut rng));
                let len = record_len(spends.clone());
                if len + HEADER_ALLOWANCE > FRAME {
                    break;
                }
                last = len;
                n += 1;
            }
            let marginal = if n > 0 { (last - empty) as f64 / n as f64 } else { f64::NAN };
            println!(
                "{k}\t{ext}\t{}\t{one_real}\t{:+}\t{marginal:.0}\t{n}",
                proof.len(),
                one_real as i64 - one_scr as i64,
            );
        }
    }
}
