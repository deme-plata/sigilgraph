#!/usr/bin/env python3
"""After a follower restart: wait until it has caught up AND at least 3 min have passed since the restart (the rule from
2026-10-09: earlier samples mix heights and roots from different moments), then compare its /v1/integrity with the
block-maker's at EQUAL heights for SECS seconds. Read-only.

  eqlocal.py <follower api port> <restart-ts file> [secs=40] [maker url or port=18181]

The block-maker defaults to the local g3 maker on 127.0.0.1:18181; pass a port (e.g. 18461) or a full
http://host:port URL as the 4th argument to compare against a different maker (e.g. an r3 rehearsal node).
Exit 0 = every common height agreed (allowing for read races); 1 = an UNEXPLAINED mismatch or too few samples;
2 = the follower did not catch up within 20 min.
"""
import json, sys, threading, time, urllib.request

PORT, TSFILE = int(sys.argv[1]), sys.argv[2]
SECS = int(sys.argv[3]) if len(sys.argv) > 3 else 40

def maker_url(arg: str) -> str:
    if arg.startswith("http"):
        return arg.rstrip("/") + "/v1/integrity" if not arg.endswith("/v1/integrity") else arg
    if ":" in arg:            # host:port
        return f"http://{arg}/v1/integrity"
    return f"http://127.0.0.1:{int(arg)}/v1/integrity"   # bare port

MAKER = maker_url(sys.argv[4]) if len(sys.argv) > 4 else "http://127.0.0.1:18181/v1/integrity"
FOLLOW = f"http://127.0.0.1:{PORT}/v1/integrity"

def get(url):
    try:
        return json.load(urllib.request.urlopen(url, timeout=5))
    except Exception:
        return None

def key(d):
    r = d.get("roots", {})
    return (r.get("wallet_state_root"), r.get("shielded_pool_root"), d.get("native_supply"),
            d.get("shielded", {}).get("nullifiers"))

t0 = int(open(TSFILE).read().strip())
first_answer = None
while True:
    m, f = get(MAKER), get(FOLLOW)
    now = time.time()
    if f and first_answer is None:
        first_answer = now - t0
        print(f"  answers again {first_answer:.0f} s after restart")
    if m and f:
        lag = m["height"] - f["height"]
        if lag <= 50 and now - t0 >= 180:
            print(f"  caught up (lag {lag} blocks) at {now - t0:.0f} s after restart")
            break
    if now - t0 > 1200:
        print("  ✗ NOT caught up within 20 min — stop and look"); sys.exit(2)
    time.sleep(5)

a, b = {}, {}
def poll(url, store):
    end = time.time() + SECS
    while time.time() < end:
        d = get(url)
        if d:
            store.setdefault(d["height"], set()).add(key(d))
        time.sleep(0.05)
ts = [threading.Thread(target=poll, args=(MAKER, a)), threading.Thread(target=poll, args=(FOLLOW, b))]
[t.start() for t in ts]; [t.join() for t in ts]

common = sorted(set(a) & set(b))
agree = [h for h in common if a[h] & b[h]]
odd = [h for h in common if not (a[h] & b[h])]
# a read race = one side's value at h is block h-1's or h+1's state (seen at h±1 on EITHER side), never h itself
def nbr(h):
    return a.get(h - 1, set()) | b.get(h - 1, set()) | a.get(h + 1, set()) | b.get(h + 1, set())
race = [h for h in odd if all(v in nbr(h) for v in a[h]) or all(v in nbr(h) for v in b[h])]
real = [h for h in odd if h not in race]
print(f"  heights on both {len(common)} · identical {len(agree)} · read race {len(race)} · UNEXPLAINED {len(real)}")
for h in real[:5]:
    print("   UNEXPLAINED", h, a[h], b[h])
sys.exit(1 if real or len(common) < 20 else 0)
