//! Where a connected peer really is: on THIS machine, on another one, or behind a relay on this machine.
//!
//! 2026-11-30 (Viktor: "make a rule so that peer count is true. i counted 6"). The network map (sigil-top tab 6
//! and the wallet page's 3D map) decided "same machine" from the peer's ADDRESS: `127.x` meant "here". Measured
//! that day through sigilgraph.org: the block-maker had 8 connected peers and the map printed "7 nodes on this
//! one", while the box runs 6 (the block-maker + node-4..8). The 7th was a user's sigil-top abroad that reaches the
//! block-maker through `sigil-relay853` (socat :853 → 127.0.0.1:9501), so it arrives as `/ip4/127.0.0.1/tcp/45148`;
//! Stockholm sees the same peer id at its real public address, and `ss` shows port 45148 held by socat.
//!
//! **The rule: an address is not a location.** A peer is on this machine only when this machine's own TCP table
//! holds the peer's end of the connection (an ESTABLISHED socket whose LOCAL address is exactly the peer's
//! ip:port) AND the process holding that socket is a SIGIL node. Held by anything else (socat, ssh, docker-proxy,
//! stunnel) = a relay: the node is elsewhere and its machine is unknown. Not in the table, with an address this
//! machine does not own = another machine. Anything that cannot be decided is `unknown`, never `same`.
//! Without a readable table (not Linux) only the address is left: loopback is then `unknown`, not `same`.
//!
//! `peer_count` itself was always true (flux-p2p counts distinct peer ids and drops one only when its LAST
//! connection closes); this module fixes the sentence printed next to it.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Where a connected peer is, as this node can prove it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// The connection ends in a SIGIL node process on this machine.
    Same,
    /// The far end of the connection is not on this machine.
    Other,
    /// The connection passes through another program on this machine (a relay); the node itself is elsewhere.
    Relay,
    /// Not decidable from what this node can read.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PeerPlace {
    pub place: Place,
    /// One plain sentence: what was read to decide. Never contains an address (they are people's addresses).
    pub evidence: String,
}

/// The counts a screen prints. Every number is the size of a set of peers decided above.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PlaceCounts {
    /// Distinct peer ids with a live connection (= `peer_count`).
    pub connected: usize,
    pub same_machine: usize,
    pub other_machine: usize,
    pub via_relay: usize,
    pub unknown: usize,
    /// This machine + the distinct addresses of `other_machine` peers. NAT can put several machines behind one
    /// address and a relay hides where its peers are, so this is a LOWER bound and is named as one.
    pub machines_at_least: usize,
    /// How the places were decided: "socket table" (Linux, this machine's own TCP table) or "address only".
    pub method: String,
}

/// `/ip4/1.2.3.4/tcp/5` or `/ip6/::1/tcp/5` (anything after the port is ignored).
pub fn endpoint(multiaddr: &str) -> Option<SocketAddr> {
    let mut it = multiaddr.split('/').skip(1);
    let ip: IpAddr = match (it.next()?, it.next()?) {
        ("ip4", s) => IpAddr::V4(s.parse().ok()?),
        ("ip6", s) => IpAddr::V6(s.parse().ok()?),
        _ => return None,
    };
    match (it.next()?, it.next()?) {
        ("tcp", p) => Some(SocketAddr::new(norm(ip), p.parse().ok()?)),
        _ => None,
    }
}

/// `::ffff:a.b.c.d` and `a.b.c.d` are one endpoint.
fn norm(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    }
}

/// ESTABLISHED sockets of one `/proc/net/tcp` or `/proc/net/tcp6` text: local address → socket inode.
/// The kernel prints each 32-bit word of the address as a native-endian u32 (`%08X`) and the port in host order.
pub fn parse_proc_net_tcp(text: &str) -> Vec<(SocketAddr, u64)> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 || f[3] != "01" { continue; } // 01 = ESTABLISHED
        let Some((addr_hex, port_hex)) = f[1].split_once(':') else { continue };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else { continue };
        let ip = match addr_hex.len() {
            8 => match u32::from_str_radix(addr_hex, 16) { Ok(w) => IpAddr::V4(Ipv4Addr::from(w.to_ne_bytes())), Err(_) => continue },
            32 => {
                let mut b = [0u8; 16];
                let mut ok = true;
                for i in 0..4 {
                    match u32::from_str_radix(&addr_hex[i * 8..i * 8 + 8], 16) {
                        Ok(w) => b[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes()),
                        Err(_) => ok = false,
                    }
                }
                if !ok { continue; }
                IpAddr::V6(Ipv6Addr::from(b))
            }
            _ => continue,
        };
        let Ok(inode) = f[9].parse::<u64>() else { continue };
        if inode == 0 { continue; }
        out.push((SocketAddr::new(norm(ip), port), inode));
    }
    out
}

/// A SIGIL node process: `sigil-top`, `sigil-node`, `sigil-top-linux` (comm is cut at 15 characters).
/// Not "anything starting with sigil": a test binary is `sigil_api-<hash>`, a miner is not a node.
pub fn is_node_process(comm: &str) -> bool {
    let c = comm.trim();
    c.starts_with("sigil-top") || c.starts_with("sigil-node")
}

/// The decision for one peer. `table` = this machine's ESTABLISHED sockets by LOCAL address (None = unreadable),
/// `owner` = the name of the process holding a socket inode (None = not found or not readable).
pub fn classify(ep: Option<SocketAddr>, table: Option<&HashMap<SocketAddr, u64>>, owner: &dyn Fn(u64) -> Option<String>) -> PeerPlace {
    let say = |place, evidence: &str| PeerPlace { place, evidence: evidence.to_string() };
    let Some(ep) = ep else { return say(Place::Unknown, "its address could not be read") };
    let Some(table) = table else {
        return if ep.ip().is_loopback() {
            say(Place::Unknown, "loopback address only: this system's socket table cannot be read, and a relay looks the same")
        } else {
            say(Place::Other, "by address only: this system's socket table cannot be read")
        };
    };
    if let Some(&inode) = table.get(&ep) {
        return match owner(inode) {
            Some(c) if is_node_process(&c) => PeerPlace { place: Place::Same, evidence: format!("the connection ends in `{}` on this machine", c.trim()) },
            Some(c) => PeerPlace { place: Place::Relay, evidence: format!("the connection passes through `{}` on this machine; the node itself is elsewhere", c.trim()) },
            None => say(Place::Unknown, "the far end is on this machine, but the process holding it could not be read"),
        };
    }
    // Not in the table. If this machine owns the address (loopback, or any address one of its own sockets uses),
    // the recorded connection is simply gone or was replaced: that is not evidence of another machine.
    if ep.ip().is_loopback() || table.keys().any(|k| k.ip() == ep.ip()) {
        return say(Place::Unknown, "an address of this machine, but that connection is no longer in its socket table");
    }
    say(Place::Other, "the far end is not on this machine")
}

/// Classify every peer and count. `peers` = (peer_id, multiaddr).
pub fn decide(peers: &[(String, String)], table: Option<&HashMap<SocketAddr, u64>>, owner: &dyn Fn(u64) -> Option<String>)
    -> (HashMap<String, PeerPlace>, PlaceCounts)
{
    let mut places = HashMap::new();
    let mut c = PlaceCounts { connected: peers.len(), method: if table.is_some() { "socket table" } else { "address only" }.into(), ..Default::default() };
    let mut other_ips: HashSet<IpAddr> = HashSet::new();
    for (id, addr) in peers {
        let ep = endpoint(addr);
        let p = classify(ep, table, owner);
        match p.place {
            Place::Same => c.same_machine += 1,
            Place::Other => { c.other_machine += 1; if let Some(e) = ep { other_ips.insert(e.ip()); } }
            Place::Relay => c.via_relay += 1,
            Place::Unknown => c.unknown += 1,
        }
        places.insert(id.clone(), p);
    }
    c.machines_at_least = 1 + other_ips.len();
    (places, c)
}

// ── Linux: this machine's own socket table and the process that holds each socket ──────────────────────────

const TABLE_TTL: Duration = Duration::from_secs(5);
/// A full owner scan reads every process's open files (measured 2026-11-30 on Epsilon: 748 processes, 54,094
/// files, 0.36 s), so an owner is remembered for a minute. A socket inode names one socket for its whole life.
const OWNER_TTL: Duration = Duration::from_secs(60);

struct Cache {
    table: Option<(Instant, Option<HashMap<SocketAddr, u64>>)>,
    owners: HashMap<u64, (Instant, Option<String>)>,
}

static CACHE: std::sync::LazyLock<Mutex<Cache>> = std::sync::LazyLock::new(|| Mutex::new(Cache { table: None, owners: HashMap::new() }));

fn read_table() -> Option<HashMap<SocketAddr, u64>> {
    if !cfg!(target_os = "linux") { return None; }
    let v4 = std::fs::read_to_string("/proc/net/tcp").ok()?;
    let mut m: HashMap<SocketAddr, u64> = parse_proc_net_tcp(&v4).into_iter().collect();
    if let Ok(v6) = std::fs::read_to_string("/proc/net/tcp6") {
        m.extend(parse_proc_net_tcp(&v6));
    }
    Some(m)
}

/// Which process holds each wanted socket inode. Stops as soon as all are found.
fn scan_owners(wanted: &HashSet<u64>) -> HashMap<u64, String> {
    let mut found = HashMap::new();
    let Ok(procs) = std::fs::read_dir("/proc") else { return found };
    for e in procs.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().filter(|s| s.bytes().all(|b| b.is_ascii_digit())) else { continue };
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { continue };
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else { continue };
            let Some(ino) = link.to_str().and_then(|s| s.strip_prefix("socket:[")).and_then(|s| s.strip_suffix(']')).and_then(|s| s.parse::<u64>().ok()) else { continue };
            if wanted.contains(&ino) && !found.contains_key(&ino) {
                let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string();
                found.insert(ino, comm);
                if found.len() == wanted.len() { return found; }
            }
        }
    }
    found
}

/// Decide every peer's place from this machine's live state. Blocking (file reads): call it off the async runtime.
pub fn places(peers: &[(String, String)]) -> (HashMap<String, PeerPlace>, PlaceCounts) {
    let mut cache = match CACHE.lock() { Ok(g) => g, Err(p) => p.into_inner() };
    let now = Instant::now();
    if cache.table.as_ref().map_or(true, |(t, _)| now.duration_since(*t) > TABLE_TTL) {
        cache.table = Some((now, read_table()));
    }
    let table = cache.table.as_ref().and_then(|(_, t)| t.clone());
    if let Some(tab) = table.as_ref() {
        cache.owners.retain(|_, (t, _)| now.duration_since(*t) <= OWNER_TTL);
        let need: HashSet<u64> = peers.iter()
            .filter_map(|(_, a)| endpoint(a))
            .filter_map(|ep| tab.get(&ep).copied())
            .filter(|ino| !cache.owners.contains_key(ino))
            .collect();
        if !need.is_empty() {
            let got = scan_owners(&need);
            for ino in need { cache.owners.insert(ino, (now, got.get(&ino).cloned())); }
        }
    }
    let owners: HashMap<u64, Option<String>> = cache.owners.iter().map(|(k, (_, v))| (*k, v.clone())).collect();
    drop(cache);
    decide(peers, table.as_ref(), &|ino| owners.get(&ino).cloned().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sa(s: &str) -> SocketAddr { s.parse().unwrap() }

    /// The block-maker's connections as measured 2026-11-30 14:57 (ports and owners from `ss -tnp`; public
    /// addresses replaced by documentation ranges). The page printed "7 nodes on this one"; the box runs 6.
    fn measured() -> (Vec<(String, String)>, HashMap<SocketAddr, u64>, HashMap<u64, String>) {
        let peers = vec![
            ("node-4".into(), "/ip4/127.0.0.1/tcp/9503".into()),
            ("node-5".into(), "/ip4/127.0.0.1/tcp/9521".into()),
            ("node-6".into(), "/ip4/127.0.0.1/tcp/9522".into()),
            ("node-7".into(), "/ip4/127.0.0.1/tcp/9523".into()),
            ("node-8".into(), "/ip4/127.0.0.1/tcp/9524".into()),
            ("relayed-user".into(), "/ip4/127.0.0.1/tcp/45148".into()),
            ("stockholm".into(), "/ip4/198.51.100.102/tcp/9501".into()),
            ("user-a".into(), "/ip4/203.0.113.148/tcp/18341".into()),
        ];
        let mut table = HashMap::new();
        let mut owner = HashMap::new();
        for (i, port) in [9503u16, 9521, 9522, 9523, 9524].iter().enumerate() {
            table.insert(sa(&format!("127.0.0.1:{port}")), 100 + i as u64);
            owner.insert(100 + i as u64, "sigil-top".to_string());
        }
        table.insert(sa("127.0.0.1:45148"), 200);
        owner.insert(200, "socat".to_string());
        // this machine's own side of the outside connections (local address = the block-maker's public address)
        table.insert(sa("192.0.2.126:9501"), 300);
        table.insert(sa("127.0.0.1:9501"), 301);
        (peers, table, owner)
    }

    #[test]
    fn the_measured_block_maker_has_five_nodes_on_its_machine_not_six() {
        let (peers, table, owner) = measured();
        let (places, c) = decide(&peers, Some(&table), &|i| owner.get(&i).cloned());
        assert_eq!(c.connected, 8);
        assert_eq!(c.same_machine, 5, "node-4..8; with the block-maker itself = 6 on the box, what Viktor counted");
        assert_eq!(c.via_relay, 1);
        assert_eq!(c.other_machine, 2);
        assert_eq!(c.unknown, 0);
        assert_eq!(c.machines_at_least, 3);
        assert_eq!(c.method, "socket table");
        assert_eq!(places["relayed-user"].place, Place::Relay);
        assert!(places["relayed-user"].evidence.contains("`socat`"));
        assert_eq!(places["node-4"].place, Place::Same);
        assert_eq!(places["stockholm"].place, Place::Other);
        for p in places.values() {
            assert!(!p.evidence.contains("127.0.0.1") && !p.evidence.contains("203.0.113"), "evidence never shows an address");
        }
    }

    #[test]
    fn the_old_address_rule_would_have_said_six() {
        // the rule sigil-top 10.8.2 and the live page use: 127.x = this machine
        let (peers, _, _) = measured();
        let by_address = peers.iter().filter(|(_, a)| endpoint(a).is_some_and(|e| e.ip().is_loopback())).count();
        assert_eq!(by_address, 6, "the bug: 6 + the answering node = \"7 nodes on this one\"");
    }

    #[test]
    fn a_loopback_peer_is_never_same_without_proof() {
        let (peers, table, _) = measured();
        // owner unreadable (another user's process): unknown, not same
        let (places, c) = decide(&peers, Some(&table), &|_| None);
        assert_eq!(c.same_machine, 0);
        assert_eq!(places["node-4"].place, Place::Unknown);
        // no socket table at all (not Linux): loopback is unknown, other addresses are "other" by address
        let (places, c) = decide(&peers, None, &|_| None);
        assert_eq!((c.same_machine, c.unknown, c.other_machine), (0, 6, 2));
        assert_eq!(c.method, "address only");
        assert!(places["stockholm"].evidence.contains("by address only"));
    }

    #[test]
    fn a_vanished_connection_on_an_address_of_this_machine_is_unknown_not_another_machine() {
        let (_, table, owner) = measured();
        let peers = vec![
            ("gone-loopback".to_string(), "/ip4/127.0.0.1/tcp/40000".to_string()),
            ("own-public-ip".to_string(), "/ip4/192.0.2.126/tcp/41000".to_string()),
        ];
        let (places, c) = decide(&peers, Some(&table), &|i| owner.get(&i).cloned());
        assert_eq!(c.unknown, 2);
        assert_eq!(c.machines_at_least, 1);
        assert_eq!(places["own-public-ip"].place, Place::Unknown);
    }

    #[test]
    fn a_node_reaching_this_machine_through_its_public_address_is_still_same() {
        let mut table = HashMap::new();
        table.insert(sa("192.0.2.126:52000"), 7);
        let peers = vec![("n".to_string(), "/ip4/192.0.2.126/tcp/52000".to_string())];
        let (places, _) = decide(&peers, Some(&table), &|_| Some("sigil-top-linux".into()));
        assert_eq!(places["n"].place, Place::Same);
    }

    #[test]
    fn only_node_binaries_count_as_nodes() {
        for c in ["sigil-top", "sigil-top-linux", "sigil-node", "sigil-top\n"] { assert!(is_node_process(c), "{c:?}"); }
        for c in ["socat", "ssh", "docker-proxy", "sigil_api-1a2b3", "sigil-miner", "stunnel4", ""] { assert!(!is_node_process(c), "{c:?}"); }
    }

    #[test]
    fn endpoints_parse_and_mapped_v4_is_v4() {
        assert_eq!(endpoint("/ip4/127.0.0.1/tcp/9501"), Some(sa("127.0.0.1:9501")));
        assert_eq!(endpoint("/ip4/127.0.0.1/tcp/9501/p2p/12D3KooWxyz"), Some(sa("127.0.0.1:9501")));
        assert_eq!(endpoint("/ip6/::1/tcp/9"), Some(sa("[::1]:9")));
        assert_eq!(endpoint("/ip6/::ffff:127.0.0.1/tcp/9"), Some(sa("127.0.0.1:9")));
        assert_eq!(endpoint("/dns4/sigilgraph.org/tcp/9501"), None);
        assert_eq!(endpoint("/ip4/127.0.0.1/udp/9501/quic"), None);
        assert_eq!(endpoint(""), None);
    }

    #[test]
    fn proc_net_tcp_lines_parse_like_the_kernel_prints_them() {
        // real line shapes from Epsilon's /proc/net/tcp and /proc/net/tcp6 (inodes changed)
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:251F 0100007F:B0DC 01 00000000:00000000 00:00000000 00000000     0        0 921825244 1 0000000000000000 20 4 30 10 -1\n\
           1: 00000000:251D 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 11 1 0000000000000000 100 0 0 10 0\n";
        let got = parse_proc_net_tcp(v4);
        assert_eq!(got, vec![(sa("127.0.0.1:9503"), 921825244)], "LISTEN rows are not endpoints");
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 00000000000000000000000001000000:2329 00000000000000000000000001000000:9C40 01 00000000:00000000 00:00000000 00000000     0        0 55 1 0 20 4 30 10 -1\n\
           1: 0000000000000000FFFF00000100007F:2329 0000000000000000FFFF00000100007F:9C41 01 00000000:00000000 00:00000000 00000000     0        0 56 1 0 20 4 30 10 -1\n";
        let got6 = parse_proc_net_tcp(v6);
        assert_eq!(got6, vec![(sa("[::1]:9001"), 55), (sa("127.0.0.1:9001"), 56)]);
    }

    /// The real thing on this machine: open a loopback connection inside the test and ask who holds each end.
    #[cfg(target_os = "linux")]
    #[test]
    fn this_machines_table_finds_its_own_loopback_connection_and_its_owner() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (_server, _) = l.accept().unwrap();
        let client_ep = client.local_addr().unwrap();
        let peers = vec![("me".to_string(), format!("/ip4/127.0.0.1/tcp/{}", client_ep.port()))];
        let table = read_table().expect("linux has /proc/net/tcp");
        assert!(table.contains_key(&client_ep), "the test's own connection is in the table");
        let (places, c) = places(&peers);
        let me = std::fs::read_to_string("/proc/self/comm").unwrap();
        // the test binary (`sigil_api-<hash>`) is not a SIGIL node, so the honest answer is "relay through it"
        assert!(!is_node_process(&me), "{me:?}");
        assert_eq!(places["me"].place, Place::Relay, "{:?}", places["me"]);
        assert!(places["me"].evidence.contains(me.trim()), "{:?} vs comm {me:?}", places["me"]);
        assert_eq!(c.method, "socket table");
    }
}
