#!/usr/bin/env python3
"""Read-only: compare the TAIL of two SIGIL chain.log files block by block (2026-11-09).
Record = [u32 LE len][0xB5][ver][height u64 LE][payload]; encoding is deterministic, so equal
record bytes <=> equal block. Reads the last --tail-mb of each file, finds a record boundary,
hashes each record by height, and compares every height both files hold.
usage: tailcmp2.py A/chain.log B/chain.log [--tail-mb 200]
"""
import hashlib, json, os, struct, sys
a, b = sys.argv[1], sys.argv[2]
mb = int(sys.argv[sys.argv.index("--tail-mb") + 1]) if "--tail-mb" in sys.argv else 200

def parse(buf, start):
    out, i = {}, start
    while i + 4 <= len(buf):
        (n,) = struct.unpack_from("<I", buf, i)
        if i + 4 + n > len(buf):
            break  # torn tail (node appending)
        p = buf[i + 4:i + 4 + n]
        if n < 10 or p[0] != 0xB5:
            return None, i
        (h,) = struct.unpack_from("<Q", p, 2)
        out.setdefault(h, hashlib.sha256(p).digest()[:16])
        i += 4 + n
    return out, i

def load(path):
    size = os.path.getsize(path)
    off = max(0, size - mb * 1024 * 1024)
    with open(path, "rb") as f:
        f.seek(off)
        buf = f.read()
    # find a boundary: a position where 8 consecutive records parse with rising heights
    for s in range(0, min(len(buf), 64 << 20)):
        i, hs, ok = s, [], True
        for _ in range(8):
            if i + 4 > len(buf): ok = False; break
            (n,) = struct.unpack_from("<I", buf, i)
            if n < 10 or n > (64 << 20) or i + 4 + n > len(buf) or buf[i + 4] != 0xB5:
                ok = False; break
            hs.append(struct.unpack_from("<Q", buf, i + 6)[0]); i += 4 + n
        if ok and all(0 < y - x < 1000 for x, y in zip(hs, hs[1:])):
            m, _ = parse(buf, s)
            if m: return m
    return {}

A, B = load(a), load(b)
common = sorted(set(A) & set(B))
diff = [h for h in common if A[h] != B[h]]
print(json.dumps({"a_tip": max(A) if A else None, "b_tip": max(B) if B else None,
                  "common": len(common), "common_first": common[0] if common else None,
                  "common_last": common[-1] if common else None,
                  "differ": len(diff), "differ_first": diff[:5]}))
