#!/usr/bin/env bash
# Move ONE SIGIL g3 follower container on Epsilon (sigil-node-4..8) from the 23 Oct build (1f37edfc) to sigil-top 10.7.9.
# Viktor's go 2026-11-23: "yes start step 1 now" (step 1 of the Stockholm-as-second-block-maker plan: followers first).
# Touches ONLY /home/storage/sigil-node<N>/g3-bin/sigil-top (that container's own read-only binary folder) and restarts
# THAT container. Same env, same mounts, same data. Never the block-maker (/home/storage/sigil-g3-bin), never Quillon.
#
#   bash follower-to-1079.sh <4..8> check   # verify everything, change nothing
#   bash follower-to-1079.sh <4..8> go      # keep the old binary, swap (atomic rename), restart the container
#   bash follower-to-1079.sh <4..8> undo    # put the kept 23 Oct binary back, restart the container
set -euo pipefail
N=${1:?follower number 4..8}; MODE=${2:-check}
case "$N" in 4|5|6|7|8) ;; *) echo "REFUSED: follower number must be 4..8"; exit 1;; esac
C=sigil-node-$N
B=/home/storage/sigil-node$N/g3-bin
PROD=/home/storage/sigil-g3-bin/sigil-top
SRC=/home/orobit/sigilgraph-org-site/downloads/sigil-top-v10.7.9-linux-x64
VERIFY=/home/storage/sigil-scratch/sigil-p1-1024/sigil/scripts/verify-live-manifest.py
LANE=/home/storage/sigil-scratch/sigil-nodecheck-1123
BAK=$B/sigil-top.bak-pre1079-20261123
OLD=1f37edfc28f1

receipt() { echo "   QUILLON $(systemctl is-active q-api-server) pid=$(systemctl show q-api-server -p MainPID --value) · SIGIL maker pid=$(systemctl show sigil-node -p MainPID --value)"; }

if [ "$MODE" = undo ]; then
  test -f "$BAK" || { echo "REFUSED: no kept binary at $BAK"; exit 1; }
  cp -a "$BAK" "$B/sigil-top.undo"; mv -f "$B/sigil-top.undo" "$B/sigil-top"
  docker restart -t 40 "$C" >/dev/null; echo "$C: 23 Oct binary put back, container restarted"; receipt; exit 0
fi

echo "1/3 $C: container shape"
[ "$(docker inspect "$C" --format '{{json .Config.Cmd}}')" = '["/opt/sigil/sigil-top"]' ] || { echo "REFUSED: unexpected command"; exit 1; }
[ "$(docker inspect "$C" --format '{{.HostConfig.NetworkMode}}')" = host ] || { echo "REFUSED: not host network"; exit 1; }
docker inspect "$C" --format '{{range .Mounts}}{{.Source}}|{{.Destination}}|{{.RW}}{{"\n"}}{{end}}' | grep -qx "$B|/opt/sigil|false" \
  || { echo "REFUSED: $B is not mounted read-only at /opt/sigil"; exit 1; }
ENVV=$(docker inspect "$C" --format '{{range .Config.Env}}{{println .}}{{end}}')
grep -qx 'SIGIL_PRODUCER=0' <<<"$ENVV" || { echo "REFUSED: SIGIL_PRODUCER is not 0 — not a plain follower"; exit 1; }
grep -qx 'SIGIL_EXPECT_NETWORK=sigil-g3' <<<"$ENVV" || { echo "REFUSED: not a g3 follower"; exit 1; }
grep -qx 'SIGIL_DB_PATH=/data' <<<"$ENVV" || { echo "REFUSED: SIGIL_DB_PATH not /data"; exit 1; }
[ "$(readlink -f "$B/sigil-top")" != "$(readlink -f "$PROD")" ] && [ "$(stat -c %i "$B/sigil-top")" != "$(stat -c %i "$PROD")" ] \
  || { echo "🛑 REFUSED: $B/sigil-top is the BLOCK-MAKER's file"; exit 1; }
CUR=$(sha256sum "$B/sigil-top" | cut -c1-12); echo "   ok: follower, own bin dir, current binary $CUR"

echo "2/3 the 10.7.9 binary: signed manifest, blake3, network"
python3 -I "$VERIFY" https://sigilgraph.org/downloads sigil-top-latest.json > "$LANE/manifest-verify-$N.txt"
grep -qF "sigil-top-latest.json.sig2  verifies (key 2 a78061cf" "$LANE/manifest-verify-$N.txt" && grep -qF -- "— 10.7.9" "$LANE/manifest-verify-$N.txt" \
  || { echo "REFUSED: manifest .sig2 did not verify for 10.7.9"; exit 1; }
B3=$(curl -s --max-time 10 "https://sigilgraph.org/downloads/sigil-top-latest.json?t=$(date +%s)" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["targets"]["linux-x64"]["blake3_hex"])')
[ "$(b3sum --no-names "$SRC")" = "$B3" ] || { echo "REFUSED: blake3 differs from the signed manifest"; exit 1; }
"$SRC" network-id | grep -q 'net=sigil-g3 g3_rules=true' || { echo "REFUSED: not a g3 build"; exit 1; }
NEW=$(sha256sum "$SRC" | cut -d' ' -f1); echo "   ok: .sig2 key 2, blake3 = manifest, g3 build, sha ${NEW:0:12}"
if [ "$CUR" = "${NEW:0:12}" ]; then echo "already on 10.7.9 — nothing to do"; exit 0; fi
[ "$CUR" = "$OLD" ] || { echo "REFUSED: current binary $CUR is neither the 23 Oct build nor 10.7.9 — look first"; exit 1; }

if [ "$MODE" != go ]; then echo "check only — nothing changed"; exit 0; fi

echo "3/3 $C: keep old, swap (rename), restart with 40 s for a clean stop"
receipt
[ -e "$BAK" ] || cp -a "$B/sigil-top" "$BAK"
cp "$SRC" "$B/sigil-top.new"; chmod 755 "$B/sigil-top.new"
[ "$(sha256sum "$B/sigil-top.new" | cut -d' ' -f1)" = "$NEW" ] || { rm -f "$B/sigil-top.new"; echo "REFUSED: copy corrupt"; exit 1; }
mv -f "$B/sigil-top.new" "$B/sigil-top"
date +%s > "$LANE/restart-$N.ts"
docker restart -t 40 "$C" >/dev/null
sleep 10
P=$(docker inspect "$C" --format '{{.State.Pid}}')
echo "   running: $(docker inspect "$C" --format '{{.State.Status}}') host-pid $P exe-sha $(sha256sum /proc/$P/exe | cut -c1-12)"
docker logs --since 30s "$C" 2>&1 | tail -6 | cut -c1-170
receipt
