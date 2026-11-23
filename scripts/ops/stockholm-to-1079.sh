#!/usr/bin/env bash
# Put the Stockholm SIGIL server (sigil-se1, 199.19.76.102) on sigil-top 10.7.9.
# Why by hand: since 2026-11-12 Stockholm holds its own finality seed (SIGIL_FINALITY_SIGN_SEED), and own_node.rs:631
# then refuses every headless self-update ("this process holds a block-maker key"), so 10.7.9 never arrived.
# Viktor's go: 2026-11-23 "yes update stockholm to 10.7.9".
# Touches ONLY Stockholm's /opt/sigil/sigil-top and restarts its sigil-top service. Data folder untouched. Epsilon untouched.
#
#   bash stockholm-to-1079.sh check   # verify manifest signature, hash, network on both boxes; changes nothing
#   bash stockholm-to-1079.sh go      # check, then keep 10.7.8, swap 10.7.9 in (atomic rename), restart
#   bash stockholm-to-1079.sh undo    # put the kept 10.7.8 back and restart
set -euo pipefail
LANE=/home/storage/sigil-scratch/sigil-nodecheck-1123
SSH=/home/storage/sigil-scratch/sigil-se1/ssh.sh
VERIFY=/home/storage/sigil-scratch/sigil-p1-1024/sigil/scripts/verify-live-manifest.py
SRC=/home/orobit/sigilgraph-org-site/downloads/sigil-top-v10.7.9-linux-x64
WANT=10.7.9
BAK=/opt/sigil/sigil-top.bak-1078-20261123      # fixed name so `undo` can find it
MODE=${1:-check}

if [ "$MODE" = undo ]; then
  bash "$SSH" "set -e; test -f $BAK; cp -a $BAK /opt/sigil/sigil-top.undo; mv /opt/sigil/sigil-top.undo /opt/sigil/sigil-top; systemctl restart sigil-top; sleep 5; systemctl is-active sigil-top; echo '10.7.8 put back'"
  exit 0
fi

echo "1/4 live manifest: signature (key 2) and version"
python3 -I "$VERIFY" https://sigilgraph.org/downloads sigil-top-latest.json | tee "$LANE/manifest-verify.txt" | tail -4
MAN=$(curl -s --max-time 10 "https://sigilgraph.org/downloads/sigil-top-latest.json?t=$(date +%s)")
read -r VER B3 SIZE < <(printf '%s' "$MAN" | python3 -I -c '
import json,sys; m=json.load(sys.stdin); t=m["targets"]["linux-x64"]
print(m["version"], t["blake3_hex"], t["size_bytes"])')
[ "$VER" = "$WANT" ] || { echo "REFUSED: live manifest says $VER, not $WANT"; exit 1; }
grep -qF "sigil-top-latest.json.sig2  verifies (key 2 a78061cf" "$LANE/manifest-verify.txt" \
  && grep -qF -- "— $WANT" "$LANE/manifest-verify.txt" || { echo "REFUSED: manifest .sig2 did not verify for $WANT"; exit 1; }

echo "2/4 local binary: blake3 + size = signed manifest, network = g3"
GOT=$(b3sum --no-names "$SRC"); [ "$GOT" = "$B3" ] || { echo "REFUSED: blake3 $GOT != manifest $B3"; exit 1; }
[ "$(stat -c %s "$SRC")" = "$SIZE" ] || { echo "REFUSED: size differs from manifest"; exit 1; }
"$SRC" network-id | grep -q 'net=sigil-g3 g3_rules=true' || { echo "REFUSED: not a g3 build"; exit 1; }
SHA=$(sha256sum "$SRC" | cut -d' ' -f1)
echo "   ok: blake3 ${B3:0:16}… size $SIZE, $("$SRC" network-id)"

echo "3/4 copy to Stockholm as a .new file and re-check there"
bash "$SSH" 'cat > /opt/sigil/sigil-top-10.7.9.new' < "$SRC"
bash "$SSH" "set -e; f=/opt/sigil/sigil-top-10.7.9.new; [ \"\$(sha256sum \$f | cut -d' ' -f1)\" = $SHA ]; chmod 755 \$f; chown sigil:sigil \$f
  if ldd \$f 2>&1 | grep -q 'not found'; then echo 'REFUSED: missing library'; exit 1; fi
  \$f network-id | grep -q 'net=sigil-g3 g3_rules=true'; echo \"   ok on Stockholm: \$(\$f network-id)\""

if [ "$MODE" != go ]; then echo "check only — nothing swapped, nothing restarted"; exit 0; fi

echo "4/4 keep 10.7.8 ($BAK + sigil-top-prev), swap in 10.7.9 (rename = atomic), restart"
bash "$SSH" "set -e; cd /opt/sigil; echo \"   before: pid \$(systemctl show sigil-top -p MainPID --value) since \$(systemctl show sigil-top -p ActiveEnterTimestamp --value)\"
  cp -a sigil-top $BAK; cp -a sigil-top sigil-top-prev; mv sigil-top-10.7.9.new sigil-top; systemctl restart sigil-top; sleep 8
  P=\$(systemctl show sigil-top -p MainPID --value); E=\$(readlink -f /proc/\$P/exe)
  echo \"   after:  \$(systemctl is-active sigil-top) pid \$P exe \$E  \$(\$E network-id)\"
  journalctl -u sigil-top -n 6 --no-pager -o cat | cut -c1-160"
