#!/usr/bin/env bash
# SIGIL g3 BLOCK-MAKER on Epsilon (unit sigil-node) -> signed sigil-top 10.7.9, then the shared reward rule.
# Step 2 of "Stockholm becomes a second block-maker" (Viktor 2026-11-23: "write the block-maker script for step 2").
# Step 1 is done: followers node-4..8 + Stockholm run 10.7.9 and match this maker's stored blocks byte for byte.
#
#   status      what runs now                                               read-only
#   check       every precondition + a reward/payment baseline              read-only   (Rocky runs it)
#   go          stage A: swap the PROGRAM only; reward rule stays OFF        Viktor:  ! bash <this> go
#   verify A|B  prove a stage: followers equal, real payment, same reward    read-only   (Rocky runs it)
#   chainwide   stage B: switch on SIGIL_EMISSION_CHAINWIDE=1 + restart      Viktor:  ! bash <this> chainwide
#   rollback    old program back, reward-rule file removed, restart         Viktor:  ! bash <this> rollback
#   stop        emergency: stop the block-maker (the chain pauses)          Viktor:  ! bash <this> stop
#
# WHY TWO STAGES. With the rule OFF, 10.7.9 sizes rewards exactly like 10.7.8 (release note), so stage A changes code
# only and stage B changes the reward rule only. If something goes wrong, we know which change did it.
# WHAT A ROLLBACK CANNOT DO. It puts the old program back. It cannot take back blocks already made (incident
# 2026-09-10: rolling the binary back on every node did not un-freeze the follower). There is no rewind-to-height tool.
# So `verify` compares every follower's STORED blocks with this maker's within minutes of the restart; if they ever
# disagree it says so on its first line and hands over `stop` — fewer bad blocks is the only damage control there is.
# RESTART RISK. On 2026-09-08 (g2) a maker restart rewound to its snapshot and re-made DIFFERENT blocks, wedging the
# followers (crates/sigil-node/src/follower_reorg.rs). The unified maker resumed cleanly on 10-23 and 11-14 (node-5/6 ran
# straight through 11-14 and still match). `verify` looks for that failure ("parent_hash mismatch") explicitly.
# The first start of 10.7.9 also builds the chain.off index over the 16 GB chain.log (followers: 106-150 s), so the
# chain pauses ~2-3 min. Touches ONLY the SIGIL unit sigil-node. Quillon (q-api-server) is read as a receipt, never touched.
set -euo pipefail
LANE=/home/storage/sigil-scratch/sigil-nodecheck-1123
UNIT=sigil-node
BIN=/home/storage/sigil-g3-bin/sigil-top
SRC=/home/orobit/sigilgraph-org-site/downloads/sigil-top-v10.7.9-linux-x64
NEWSHA=6db2fdf1f347        # sha256 prefix of the signed 10.7.9 linux binary (= every follower since tonight)
OLDSHA=1f37edfc28f1        # the 2026-10-23 build the maker runs today
BAK=$BIN.bak-pre1079-20261123
DROP=/etc/systemd/system/sigil-node.service.d/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-emission-chainwide-20261123.conf
MANIFEST_CHECK=/home/storage/sigil-scratch/sigil-p1-1024/sigil/scripts/verify-live-manifest.py
TAILCMP=$LANE/tailcmp2.py
MAKER_LOG=/home/storage/sigil-g3-db/aether/chain.log
API=http://127.0.0.1:18181
FOLLOWERS="4:18184 5:18201 6:18202 7:18203 8:18204"
MODE=${1:-status}; STAGE=${2:-}

say()  { printf '%s\n' "$*"; }
die()  { say "🛑 REFUSED: $*"; exit 1; }
pid()  { systemctl show $UNIT -p MainPID --value; }
exesha() { sha256sum "/proc/$(pid)/exe" 2>/dev/null | cut -c1-12; }
# height native_supply nullifiers  (from the maker or a follower API)
integ() { curl -s -m 5 "$1/v1/integrity" | python3 -I -c 'import json,sys; d=json.load(sys.stdin); print(d["height"], d["native_supply"], d["shielded"]["nullifiers"])' 2>/dev/null || echo "- - -"; }
cert()  { curl -s -m 5 "$1/v1/finality/certificate" | python3 -I -c 'import json,sys; c=json.load(sys.stdin)["certificate"]; print(c["height"], c["gate"], c["committee_size"])' 2>/dev/null || echo "- - -"; }
receipt() {
  say "   QUILLON q-api-server $(systemctl is-active q-api-server) pid=$(systemctl show q-api-server -p MainPID --value) since $(systemctl show q-api-server -p ActiveEnterTimestamp --value)"
  say "   SIGIL maker $(systemctl is-active $UNIT) pid=$(pid) since $(systemctl show $UNIT -p ActiveEnterTimestamp --value) exe=$(exesha) chainwide_env=$(tr '\0' '\n' < /proc/$(pid)/environ 2>/dev/null | grep -c '^SIGIL_EMISSION_CHAINWIDE=1' || true)"
  read -r H S N <<<"$(integ $API)"; read -r CH CG CC <<<"$(cert $API)"
  say "   chain: height $H · supply $S · nullifiers $N · certificate $CH ($CG, committee $CC)"
}
# glyphs per block over ~60 s of the maker's own chain (a screen: supply grows by the block reward each block)
reward_per_block() {
  read -r h1 s1 _ <<<"$(integ $API)"; sleep 60; read -r h2 s2 _ <<<"$(integ $API)"
  python3 -I -c "h1,s1,h2,s2=$h1,$s1,$h2,$s2; print(round((s2-s1)/(h2-h1)) if h2>h1 else 0, h2-h1)"
}
wait_producing() {   # $1 = seconds allowed; prints the first height seen advancing, or fails
  local end=$(( $(date +%s) + $1 )) a b
  while [ "$(date +%s)" -lt "$end" ]; do
    read -r a _ _ <<<"$(integ $API)"
    if [ "$a" != "-" ]; then sleep 10; read -r b _ _ <<<"$(integ $API)"; [ "$b" != "-" ] && [ "$b" -gt "$a" ] && { echo "$a"; return 0; }; fi
    sleep 5
  done; return 1
}
followers_on_1079() {
  local ok=1 n p s
  for f in $FOLLOWERS; do n=${f%%:*}; p=$(docker inspect sigil-node-$n --format '{{.State.Pid}}'); s=$(sha256sum /proc/$p/exe | cut -c1-12)
    say "   node-$n exe=$s"; [ "$s" = "$NEWSHA" ] || ok=0; done
  [ $ok = 1 ]
}
chainlog_all_equal() {   # $1 = height every comparison must reach (common_last > $1); prints one line per follower
  local bad=0 n r
  for f in $FOLLOWERS; do n=${f%%:*}
    r=$(nice -n 10 python3 -I "$TAILCMP" "$MAKER_LOG" /home/storage/sigil-node$n/g3/aether/chain.log --tail-mb 64)
    say "   node-$n chain.log vs maker: $r"
    python3 -I -c "import json,sys; d=json.loads(sys.argv[1]); sys.exit(0 if d['differ']==0 and d['common']>1000 and d['common_last']>$1 else 1)" "$r" || bad=1
  done; [ $bad = 0 ]
}

case "$MODE" in
status)
  receipt; ls -la "$BIN" "$BAK" 2>/dev/null || true; ls "$DROP" 2>/dev/null || say "   reward-rule file: not installed" ;;

check)
  say "1/6 the unit runs what it says it runs"
  [ "$(systemctl show $UNIT -p ExecStart --value | grep -oE 'path=[^ ;]+' | head -1 | cut -d= -f2)" = "$BIN" ] || die "effective ExecStart is not $BIN"
  [ "$(readlink -f /proc/$(pid)/exe)" = "$BIN" ] || die "running exe is not $BIN"
  case "$(exesha)" in "$OLDSHA") say "   ok: runs the 23 Oct build $OLDSHA";; "$NEWSHA") say "   already on 10.7.9";; *) die "maker runs $(exesha), neither the 23 Oct build nor 10.7.9 — look first";; esac
  [ -e "$DROP" ] && die "reward-rule file already installed"; true
  say "2/6 the new program is the signed release"
  python3 -I "$MANIFEST_CHECK" https://sigilgraph.org/downloads sigil-top-latest.json > "$LANE/manifest-verify-maker.txt"
  grep -qF "sigil-top-latest.json.sig2  verifies (key 2 a78061cf" "$LANE/manifest-verify-maker.txt" && grep -qF -- "— 10.7.9" "$LANE/manifest-verify-maker.txt" || die "manifest .sig2 does not verify for 10.7.9"
  B3=$(curl -s -m 10 "https://sigilgraph.org/downloads/sigil-top-latest.json?t=$(date +%s)" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["targets"]["linux-x64"]["blake3_hex"])')
  [ "$(b3sum --no-names "$SRC")" = "$B3" ] || die "blake3 differs from the signed manifest"
  [ "$(sha256sum "$SRC" | cut -c1-12)" = "$NEWSHA" ] || die "sha256 is not the build the followers run"
  "$SRC" network-id | grep -q 'net=sigil-g3 g3_rules=true' || die "not a g3 build"; say "   ok: .sig2 key 2, blake3 = manifest, same build as the followers, g3"
  say "3/6 every follower already runs it"
  followers_on_1079 || die "not every follower runs 10.7.9 (step 1 unfinished)"
  SV=$(timeout 40 bash /home/storage/sigil-scratch/sigil-se1/ssh.sh '/proc/$(systemctl show sigil-top -p MainPID --value)/exe --version' 2>/dev/null | head -1)
  say "   Stockholm: $SV"; [ "$SV" = "sigil-top v10.7.9" ] || die "Stockholm is not on 10.7.9"
  say "4/6 every follower stores exactly the maker's blocks"
  read -r H0 _ _ <<<"$(integ $API)"; chainlog_all_equal $(( H0 - 2000 )) || die "a follower's chain.log differs — do not touch the maker"
  say "5/6 the box has room"
  IO=$(awk '/full/{split($2,a,"="); print a[2]}' /proc/pressure/io); MA=$(awk '/MemAvailable/{print int($2/1048576)}' /proc/meminfo)
  say "   io full avg10 ${IO} % (stop at 20) · MemAvailable ${MA} GB · /home/storage free $(df -h /home/storage | awk 'NR==2{print $4}')"
  python3 -I -c "import sys; sys.exit(0 if $IO < 20 and $MA >= 4 else 1)" || die "box under pressure"
  say "6/6 baseline: reward per block (60 s) and payments so far"
  read -r RPB NB <<<"$(reward_per_block)"; read -r HB SB NULB <<<"$(integ $API)"
  printf '{"ts":%s,"height":%s,"reward_per_block":%s,"blocks_sampled":%s,"nullifiers":%s}\n' "$(date +%s)" "$HB" "$RPB" "$NB" "$NULB" > "$LANE/maker-baseline.json"
  say "   reward $RPB glyphs/block over $NB blocks · nullifiers $NULB · saved maker-baseline.json"
  receipt; say "✅ check passed — stage A is: ! bash $0 go" ;;

go)
  [ "$(exesha)" = "$OLDSHA" ] || die "maker does not run the 23 Oct build ($(exesha)) — run status"
  [ -f "$LANE/maker-baseline.json" ] && [ $(( $(date +%s) - $(stat -c %Y "$LANE/maker-baseline.json") )) -lt 7200 ] || die "run 'check' first (baseline missing or older than 2 h)"
  say "== BEFORE (stage A: program only, reward rule stays OFF)"; receipt | tee "$LANE/maker-receipt-before-go.txt"
  [ -e "$BAK" ] || cp -a "$BIN" "$BAK"
  cp "$SRC" "$BIN.new-1079"; chmod 755 "$BIN.new-1079"
  [ "$(sha256sum "$BIN.new-1079" | cut -c1-12)" = "$NEWSHA" ] || { rm -f "$BIN.new-1079"; die "copy corrupt"; }
  read -r H0 _ _ <<<"$(integ $API)"; echo "$H0" > "$LANE/maker-H0-A.txt"; date +%s > "$LANE/maker-restart-A.ts"
  mv -f "$BIN.new-1079" "$BIN"
  say "== restarting the SIGIL block-maker (chain pauses ~2-3 min while 10.7.9 indexes chain.log once)"
  systemctl restart $UNIT
  if FIRST=$(wait_producing 420); then
    say "== AFTER — making blocks again from height $FIRST"; receipt | tee "$LANE/maker-receipt-after-go.txt"
    [ "$(exesha)" = "$NEWSHA" ] || say "⚠️ running exe is $(exesha), expected $NEWSHA"
    say "✅ stage A is live. Rocky now runs: bash $0 verify A"
  else
    read -r HN _ _ <<<"$(integ $API)"
    if [ "$HN" = "-" ] || [ "$HN" -le "$H0" ]; then
      say "🛑 not making blocks after 7 min and no new block exists — putting the old program back (safe: nothing was made)"
      cp -a "$BAK" "$BIN.undo"; mv -f "$BIN.undo" "$BIN"; systemctl restart $UNIT; sleep 30; receipt
    else
      say "🛑 it made blocks (height $HN > $H0) and then stopped. NOT rolling back on my own: tell Rocky now."; receipt
    fi; exit 1
  fi ;;

verify)
  case "$STAGE" in A|B) ;; *) die "usage: verify A|B";; esac
  T0=$(cat "$LANE/maker-restart-$STAGE.ts"); H0=$(cat "$LANE/maker-H0-$STAGE.txt")
  W=$(( T0 + 180 - $(date +%s) )); [ $W -gt 0 ] && { say "   waiting ${W} s (3 min after the restart before comparing)"; sleep $W; }
  FAIL=0
  say "1/6 still making blocks";  wait_producing 60 >/dev/null || { say "   🛑 not advancing"; FAIL=1; }
  say "2/6 followers keep up and report no fork"
  read -r HM _ _ <<<"$(integ $API)"
  for f in $FOLLOWERS; do n=${f%%:*}; port=${f##*:}; read -r HF _ _ <<<"$(integ http://127.0.0.1:$port)"
    E=$(docker logs --since "$(date -d @$T0 -Iseconds)" sigil-node-$n 2>&1 | grep -cE 'parent_hash mismatch|STATE DIVERGENCE' || true)
    say "   node-$n height $HF (maker $HM) · fork/divergence lines since restart: $E"
    { [ "$HF" != "-" ] && [ $(( HM - HF )) -le 60 ] && [ "$E" = 0 ]; } || FAIL=1; done
  say "3/6 every follower stores exactly the maker's NEW blocks"; chainlog_all_equal $(( H0 + 100 )) || FAIL=1
  say "4/6 Stockholm at equal heights"; timeout 150 python3 -I "$LANE/eqheight2.py" 40 | tee "$LANE/maker-verify-$STAGE-stockholm.txt" | tail -2
  grep -q 'unexplained differences: 0' "$LANE/maker-verify-$STAGE-stockholm.txt" || say "   ⚠️ Stockholm sample not clean — compare its chain.log before deciding"
  say "5/6 finality certificate at the tip"; read -r CH CG CC <<<"$(cert $API)"; read -r HM _ _ <<<"$(integ $API)"
  say "   certificate $CH vs tip $HM ($CG, committee $CC)"; [ "$CH" != "-" ] && [ $(( HM - CH )) -le 30 ] || FAIL=1
  say "6/6 reward per block vs baseline, and a REAL payment through the new maker"
  read -r RPB NB <<<"$(reward_per_block)"; BASE=$(python3 -I -c "import json; print(json.load(open('$LANE/maker-baseline.json'))['reward_per_block'])")
  R=$(python3 -I -c "print(round($RPB/$BASE,4) if $BASE else 0)"); say "   reward $RPB vs baseline $BASE glyphs/block → ratio $R (screen: 0.97-1.03 is the same rule)"
  python3 -I -c "import sys; sys.exit(0 if 0.97 <= $R <= 1.03 else 1)" || say "   ⚠️ reward moved more than 3 % — look before stage B"
  NUL0=$(python3 -I -c "import json; print(json.load(open('$LANE/maker-baseline.json'))['nullifiers'])"); PAYH=""
  for i in $(seq 1 90); do read -r HP _ NP <<<"$(integ $API)"; if [ "$NP" != "-" ] && [ "$NP" -gt "$NUL0" ] && [ "$HP" -gt "$H0" ]; then PAYH=$HP; break; fi; sleep 10; done
  if [ -n "$PAYH" ]; then say "   a private payment settled through the new maker by height $PAYH (nullifiers $NUL0 → $NP)"; sleep 30
    chainlog_all_equal "$PAYH" || FAIL=1
  else say "   ⚠️ no private payment in 15 min — the payment path is NOT yet exercised (ask for one, then re-run verify)"
    if [ $FAIL = 0 ]; then FAIL=2; fi; fi   # never let "no payment yet" hide an earlier failure
  receipt
  if [ $FAIL = 1 ]; then say "🛑 VERIFY FAILED — if any chain.log line above differs, STOP THE MAKER NOW: ! bash $0 stop"; exit 1; fi
  if [ $FAIL = 2 ]; then say "⏳ everything agrees, but no payment yet: not complete"; exit 2; fi
  date +%s > "$LANE/maker-verify-$STAGE.ok"; say "✅ stage $STAGE verified" ;;

chainwide)
  [ -f "$LANE/maker-verify-A.ok" ] || die "stage A is not verified yet"
  [ "$(exesha)" = "$NEWSHA" ] || die "maker is not on 10.7.9"; [ -e "$DROP" ] && die "already installed"
  say "== fresh baseline (60 s)"; read -r RPB NB <<<"$(reward_per_block)"; read -r HB SB NULB <<<"$(integ $API)"
  printf '{"ts":%s,"height":%s,"reward_per_block":%s,"blocks_sampled":%s,"nullifiers":%s}\n' "$(date +%s)" "$HB" "$RPB" "$NB" "$NULB" > "$LANE/maker-baseline.json"
  say "== BEFORE (stage B: shared reward rule ON)"; receipt | tee "$LANE/maker-receipt-before-B.txt"
  printf '[Service]\n# 2026-11-23 shared reward rule, needed before a second block-maker (lane %s; Viktor runs stage B)\nEnvironment=SIGIL_EMISSION_CHAINWIDE=1\n' "$LANE" > "$DROP.tmp"; mv -f "$DROP.tmp" "$DROP"
  systemctl daemon-reload
  read -r H0 _ _ <<<"$(integ $API)"; echo "$H0" > "$LANE/maker-H0-B.txt"; date +%s > "$LANE/maker-restart-B.ts"
  systemctl restart $UNIT
  if wait_producing 300 >/dev/null; then receipt | tee "$LANE/maker-receipt-after-B.txt"; say "✅ stage B is live. Rocky now runs: bash $0 verify B"
  else say "🛑 not making blocks after 5 min — tell Rocky (rollback: ! bash $0 rollback)"; receipt; exit 1; fi ;;

rollback)
  [ -f "$BAK" ] || die "no kept program at $BAK"
  say "== rollback: old program back, reward-rule file removed. Blocks already made stay made."
  cp -a "$BAK" "$BIN.undo"; mv -f "$BIN.undo" "$BIN"; rm -f "$DROP"; systemctl daemon-reload; systemctl restart $UNIT
  wait_producing 420 >/dev/null && say "   making blocks again" || say "   🛑 not making blocks — tell Rocky"; receipt ;;

stop)
  say "== EMERGENCY STOP of the SIGIL block-maker (the chain pauses until it is started again)"; systemctl stop $UNIT; receipt ;;

*) say "usage: $0 status|check|go|verify A|B|chainwide|rollback|stop"; exit 2 ;;
esac
