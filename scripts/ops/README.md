# scripts/ops — SIGIL g3 node operations & verification tools

Rescued out of `sigil-scratch/sigil-nodecheck-1123/` on 2026-11-23 so they survive the
14-day tmpfiles age rule on `/home/storage/sigil-scratch` (an earlier `tailcmp.py` was
already lost that way — see CLAUDE.md 2026-11-02). These are the tools that proved the
g3 nodes agree during the 10.7.9 rollout and the Stockholm-second-block-maker work.

**Run every Python tool with `python3 -I`** (isolated — no site/CWD imports). No tool here
contains a secret; the deploy scripts read keys from files on the box at run time.

## Read-only verifiers (safe to run any time)

### `tailcmp2.py` — two nodes hold byte-identical history
Proves two `chain.log` files contain the same blocks. A record is
`[u32 LE len][0xB5][ver][height u64 LE][payload]` and the encoding is deterministic, so
equal record bytes ⇔ equal block. Reads the last `--tail-mb` of each file, finds a record
boundary, hashes each record by height, compares every height both files hold. Prints JSON
with `common` (heights on both) and `differ` (must be 0 for an honest copy).
```
python3 -I scripts/ops/tailcmp2.py A/chain.log B/chain.log [--tail-mb 200]
# e.g. the live g3 maker vs a follower:
python3 -I scripts/ops/tailcmp2.py /home/storage/sigil-g3-db/aether/chain.log \
        /home/storage/sigil-node4/g3/aether/chain.log --tail-mb 16
```

### `eqlocal.py` — a restarted follower reconverged with the maker
After a follower restart, waits until it has caught up **and** ≥3 min have passed (the
2026-10-09 rule: earlier samples mix heights/roots from different moments — one sample is
not a fork), then compares its `/v1/integrity` with the block-maker's at **equal heights**.
Separates true mismatches from read races (a value that belongs to height h±1). Exit 0 =
agree, 1 = unexplained mismatch / too few samples, 2 = never caught up.
```
python3 -I scripts/ops/eqlocal.py <follower-api-port> <restart-ts-file> [secs=40] [maker=18181]
# maker defaults to the local g3 maker 18181; pass a port or http://host:port for another
# maker (e.g. an r3 node on 18461).
```

### `eqheight2.py` — Epsilon and Stockholm agree at equal heights
Cross-server version of the same equal-height `/v1/integrity` comparison: polls the local
Epsilon maker while a single SSH session polls Stockholm's own loopback `/v1/integrity`.
Read-only on both ends. Use after a Stockholm update or a partition-heal to show the two
servers hold the same state at the same height.
```
python3 -I scripts/ops/eqheight2.py   # see the file header for its args
```

## Deploy records — NOT read-only (they change live units)

Kept verbatim as the record of exactly what was done during the 10.7.9 rollout and the
Stockholm-second-block-maker plan. Each has a dry-run/`check` path; the mutating path is
the operator's (`!`) call. Read the header of each before running anything.

- **`follower-to-1079.sh`** — move ONE g3 follower container (`sigil-node-4..8`) from the
  23 Oct build to signed sigil-top 10.7.9. Touches only that container's own binary folder
  and restarts that container. Never the block-maker, never Quillon.
- **`stockholm-to-1079.sh`** — put the Stockholm server on 10.7.9 by hand (its headless
  self-update refuses, because it holds a finality seed).
- **`epsilon-maker-1079.sh`** — move the g3 block-maker (`sigil-node`) to 10.7.9 + the shared
  reward rule (step 2 of Stockholm-as-second-maker). Has a `verify` mode that watches the
  restart and waits for a real private payment to exercise the new maker.

## Related
- Chain firewall (CLAUDE.md top): Quillon Graph is read-only during SIGIL work.
- The maker-attribution tool `makers.py` lives in the helper lane; see the 2026-11-23 swarm
  thread for the measured `producer_wallet` vs `producer_id` correction.
