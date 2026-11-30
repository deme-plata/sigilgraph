//! Run the `peer_place` rule against THIS machine's live socket table, for a topology read from stdin.
//! Prints no addresses (they are people's addresses): peer id tail, node name, place, evidence.
//!
//!   curl -s http://127.0.0.1:18181/v1/network/topology | peer_place_live
//!
//! Run it on the machine whose node answered (the socket table it reads is this machine's), as the same
//! user as that node or root, or loopback owners read as "not readable" (= unknown, never "same").
use std::io::Read;

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).expect("stdin");
    let v: serde_json::Value = serde_json::from_str(&s).expect("topology JSON on stdin");
    let d = v.get("data").unwrap_or(&v);
    let peers: Vec<(String, String)> = d["peers"].as_array().map(|a| a.iter().map(|p| (
        p["peer_id"].as_str().unwrap_or("").to_string(),
        p["multiaddr"].as_str().unwrap_or("").to_string(),
    )).collect()).unwrap_or_default();
    let t = std::time::Instant::now();
    let (places, counts) = sigil_api::peer_place::places(&peers);
    let first = t.elapsed();
    let t2 = std::time::Instant::now();
    let _ = sigil_api::peer_place::places(&peers);
    let second = t2.elapsed();
    for (id, _) in &peers {
        let p = &places[id];
        let name = d["peer_views"][id]["node"].as_str().unwrap_or("?");
        println!("…{:<10}  {:<30}  {:<8}  {}", &id[id.len().saturating_sub(10)..], &name[..name.len().min(30)], format!("{:?}", p.place), p.evidence);
    }
    println!("{}", serde_json::to_string(&counts).unwrap());
    println!("first call {first:?} (reads the table + owner scan), second call {second:?} (cached)");
    // `--emit <file>`: the topology with the two new fields filled in, exactly as the route will serve it.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--emit") {
        let mut out = v.clone();
        let d = if out.get("data").is_some() { &mut out["data"] } else { &mut out };
        d["peer_places"] = serde_json::to_value(&places).unwrap();
        d["places"] = serde_json::to_value(&counts).unwrap();
        std::fs::write(&args[i + 1], serde_json::to_vec(&out).unwrap()).expect("write --emit file");
    }
}
