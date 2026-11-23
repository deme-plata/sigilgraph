#!/usr/bin/env python3
"""Equal-height comparison of SIGIL g3 nodes, read-only.

Polls the Epsilon block-maker's /v1/integrity locally while a single SSH
session polls Stockholm's own /v1/integrity on its loopback. Every sample is
keyed by height; afterwards the two series are joined on height and the state
fingerprints (wallet_state_root, shielded_pool_root, native_supply,
nullifier count) are compared. Nothing is written to any node.
"""
import json, subprocess, sys, threading, time, urllib.request

SECS = int(sys.argv[1]) if len(sys.argv) > 1 else 40
SSH = "/home/storage/sigil-scratch/sigil-se1/ssh.sh"
EPS = "http://127.0.0.1:18181/v1/integrity"

def key(d):
    r = d.get("roots", {})
    return (r.get("wallet_state_root"), r.get("shielded_pool_root"),
            d.get("native_supply"), d.get("shielded", {}).get("nullifiers"))

eps, se1 = {}, {}

def poll_eps():
    end = time.time() + SECS
    while time.time() < end:
        try:
            d = json.load(urllib.request.urlopen(EPS, timeout=5))
            eps.setdefault(d["height"], set()).add(key(d))
        except Exception:
            pass
        time.sleep(0.05)

def poll_se1():
    loop = ("API=$(cat /var/lib/sigil/sigil-top-node-sigil-g3/sigil-top-node.api); "
            f"end=$(( $(date +%s) + {SECS} )); "
            "while [ $(date +%s) -lt $end ]; do curl -s -m 5 $API/v1/integrity; echo; sleep 0.05; done")
    p = subprocess.run(["timeout", str(SECS + 30), "bash", SSH, loop],
                       capture_output=True, text=True)
    for line in p.stdout.splitlines():
        try:
            d = json.loads(line)
            se1.setdefault(d["height"], set()).add(key(d))
        except Exception:
            pass

t1 = threading.Thread(target=poll_eps); t2 = threading.Thread(target=poll_se1)
t1.start(); t2.start(); t1.join(); t2.join()

common = sorted(set(eps) & set(se1))
agree = [h for h in common if eps[h] & se1[h]]
odd = [h for h in common if not (eps[h] & se1[h])]
# FIXED 2026-11-23 ~04:10: the first version also counted height h itself as a "neighbour", so every mismatch was
# labelled a race (tautology). A read race = one side's value at h is really block h-1's or h+1's state, i.e. it
# appears at h-1/h+1 on EITHER side — never at h itself.
def nbr(h):
    return eps.get(h-1, set()) | se1.get(h-1, set()) | eps.get(h+1, set()) | se1.get(h+1, set())
race = [h for h in odd if all(v in nbr(h) for v in eps[h]) or all(v in nbr(h) for v in se1[h])]
real = [h for h in odd if h not in race]
print(f"epsilon heights {len(eps)}  stockholm heights {len(se1)}  on both {len(common)}")
print(f"  share a fingerprint at that height: {len(agree)}")
print(f"  no shared value, but one side holds its neighbour block's state (read race): {len(race)}")
print(f"  unexplained differences: {len(real)}")
for h in real[:5]: print("  UNEXPLAINED", h, eps[h], se1[h])
