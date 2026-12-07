#!/usr/bin/env bash
# release-sigil-top.sh — codifies the FULL sigil-top release ceremony as one command.
#
#   scripts/release-sigil-top.sh 7.0.14 "one-line release note for the manifest"
#
# Steps (each fails LOUD; the sign-manifest step can never be skipped):
#   1. bump crates/sigil-top/Cargo.toml to the new version
#   2. build linux-x64 + windows-x64 (release, via fluxc — never raw cargo)
#      + SIGIL Glass, the window [X] opens (scripts/release-sigil-glass.sh; SIGIL_RELEASE_GLASS=0 skips it).
#      It is signed, published and named in the manifest by the same steps as sigil-top itself.
#   3. sign-artifact both (require-both SQIsign-L5 + Ed25519) + verify-proof
#   4. publish binaries + .proof + source tarball to dist-fluxapp/downloads
#   5. write sigil-top-latest.json manifest, then scripts/sign-manifest.sh it
#   6. verify the LIVE manifest+sig against the pinned RELEASE_SIGN_PUBKEY
#   7. git commit + annotated tag + push (branch + tag; tag only from a detached worktree)
# The auto-updater rolls the new version to every node from the signed manifest.
#
# NO GPG ANYWHERE (Viktor, 2026-10-09: "don't use our gpg keys for release if it doesn't work").
# The signatures that protect users are NOT gpg: SQIsign-L5 + Ed25519 on every artifact (step 3)
# and Ed25519 on the manifest (step 5). Those are mandatory — the updater fails closed without them.
# The git commit/tag are forced unsigned below, so a gpg config can never block or hang a release.
#
# SIGIL_RELEASE_BUILD_ONLY=1 stops after step 2: caches warm, nothing signed, published or
# committed (used by release-sigil-top-fixed.sh --warm).
set -euo pipefail

VER="${1:?usage: release-sigil-top.sh <version> [note]}"
NOTE="${2:-sigil-top v${VER}}"
# The network is chosen at BUILD time and an unset SIGIL_NETWORK compiles g2 (10.7.4, 2026-10-26).
# Refuse before bumping or building anything; the network guard after the build checks the result.
[ -n "${SIGIL_EXPECT_NETWORK:-${SIGIL_NETWORK:-}}" ] || { echo "✗ SIGIL_NETWORK is not set — name the network this release is for (e.g. SIGIL_NETWORK=sigil-g3)"; exit 1; }
# Release keys (2026-10-23 rotation): scripts/sign-manifest.sh signs .sig2 with key 2 and, during the
# bridge, .sig with key 1; scripts/verify-live-manifest.py checks both over the network.
# SIGIL_RELEASE_REPO (2026-09-25): a DETACHED worktree pinned at the tested commit, so a release
# from a shared tree never ships another lane's uncommitted work under the signature.
REPO="${SIGIL_RELEASE_REPO:-/home/storage/deepseek-codewhale/sigil}"
FLUXC="${FLUXC:-/home/storage/deepseek-codewhale/flux/target/debug/fluxc}"
DL="/home/orobit/q-narwhalknight/dist-fluxapp/downloads"
# v9 (2026-09-11): artifact URLs inside the SIGNED manifest point at the canonical SIGIL home.
# sigilgraph.org has served every artifact since v8.0.0 (verified: builder keys, src tarball,
# proofs all 200 there), and the fluxapp domain is a dead end for everything but downloads
# (its /v1 routes hit the retired :8099). Binaries are still PUBLISHED to all three roots, so
# every older URL keeps working; only what a fresh client is TOLD to fetch changes.
BASE="https://sigilgraph.org/downloads"
export PATH="/home/orobit/node/current/bin:$PATH"
cd "$REPO"

# ── SYNC WITH THE BRANCH TIP **BEFORE** BUILDING ──────────────────────────────
#
# Any commit that lands on the branch between the start of a release and its final push
# makes that push non-fast-forward. That happened on BOTH v8.0.1 and v8.0.2: the channel
# went live, signed and verified, while the release commit sat on no branch at all — the
# v7.3.3/v7.3.4 shape, signed binaries that NO REACHABLE COMMIT REPRODUCES. It was caught
# only because someone read the push output, so do it here instead, before compiling.
#
# Merge, never rebase: the branch tip is already published. Cargo.lock is the routine
# conflict (both sides bump sigil-top's version line) and resolves to OURS, the version
# actually being released; anything else stops the release.
_BR=$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo HEAD)
if [ "$_BR" != "HEAD" ]; then
  git fetch -q origin "$_BR" || { echo "✗ REFUSING: cannot fetch origin/$_BR" >&2; exit 1; }
  if [ "$(git rev-list --count "HEAD..origin/$_BR" 2>/dev/null || echo 0)" -gt 0 ]; then
    echo "▸ 0/7 branch tip moved — merging BEFORE the build"
    if ! git merge --no-gpg-sign --no-edit "origin/$_BR" -m "merge: branch tip into the v${VER} release line (pre-build sync)"; then
      _C=$(git diff --name-only --diff-filter=U)
      [ "$_C" = "Cargo.lock" ] || { echo "✗ REFUSING: conflicts beyond Cargo.lock:" >&2; echo "$_C" >&2; exit 1; }
      git checkout --ours Cargo.lock && git add Cargo.lock
      git -c core.editor=true commit --no-gpg-sign -q
      echo "  · Cargo.lock conflict auto-resolved to OURS"
    fi
    echo "  ok synced: now at $(git rev-parse --short HEAD)"
  fi
fi

# ── REFUSE A VERSION THAT IS ALREADY LIVE (2026-09-06) ──────────────────────
# Two sessions released 8.0.6 twenty minutes apart today. The second overwrote the
# first's artifacts with different bytes while a signed manifest naming the first's
# hashes was already published and had been pulled by clients. Nothing detected it;
# both runs reported success. A version number is a promise about content, so the
# channel is asked BEFORE anything is built.
BUILD_ONLY="${SIGIL_RELEASE_BUILD_ONLY:-0}"
LIVE_VER=$(curl -s --max-time 20 "https://sigilgraph.org/downloads/sigil-top-latest.json" \
  | python3 -c 'import sys,json;print(json.load(sys.stdin).get("version",""))' 2>/dev/null || echo "")
if [ "$BUILD_ONLY" != "1" ] && [ -n "$LIVE_VER" ] && [ "$LIVE_VER" = "$VER" ]; then
  echo "  x REFUSING: v$VER is ALREADY the live channel version." >&2
  echo "    Releasing it again overwrites artifacts whose hashes are already signed and" >&2
  echo "    published, and every install that pulled v$VER then holds a binary the channel" >&2
  echo "    no longer matches. Bump the version, or set ALLOW_REPUBLISH=1 deliberately." >&2
  [ "${ALLOW_REPUBLISH:-0}" = "1" ] || exit 1
  echo "  ! ALLOW_REPUBLISH=1 — republishing over the live v$VER on purpose" >&2
fi

echo "▸ 1/7 bump version → $VER"
sed -i "s/^version = \"[0-9.]*\"/version = \"$VER\"/" crates/sigil-top/Cargo.toml
grep -q "^version = \"$VER\"" crates/sigil-top/Cargo.toml || { echo "✗ version bump failed"; exit 1; }

# 2026-07-26: the two builds now run IN PARALLEL. They used to be serial for
# ~100 s each (codegen-units=1 => one rustc, no intra-crate parallelism), so step 2
# dominated the ~4 min release. Naive `&` does NOT work: a cross build writes its
# host-side artifacts (proc macros, build scripts) into target/release/, so both
# cargos fight over target/release/.cargo-lock. MEASURED, no-op pair:
#   shared target/    19 s wall — 1x "Blocking waiting for file lock on artifact directory"
#   separate dirs     12 s wall — 0x artifact-directory lock (only the brief package-cache one)
# So the windows build gets its own CARGO_TARGET_DIR. One-time cost to establish it:
# 181 s and 888 MB (measured); warm after that.
# NOTE: two concurrent LTO links — give the wrapping systemd-run scope MemoryMax>=16G.
# ── flux-rev provenance stamp (2026-09-14). `main.rs` reads SIGIL_TOP_FLUX_REV at compile
# time and shows it in the header / `provenance` / every webhook event; this script never
# exported it, so EVERY released binary since v0.38 reported "unstamped" (memory
# project_sigil_ratatui_cell_budget_and_sigpipe_2026_09_06). Snapshot the crate's content
# address AFTER the version bump so the stamp names the exact source that ships, and commit
# .flux-rev/HEAD alongside Cargo.toml so the stamp is reproducible from git.
FLUX_REV_BIN="${FLUX_REV_BIN:-/home/storage/deepseek-codewhale/flux/target/debug/flux-rev}"
# 2026-10-23: the error is SHOWN now. From v10.2.1 to v10.6.6 every snapshot failed silently — the fixed release
# folder held the tracked .flux-rev/HEAD pointer but not the untracked object store, so the parent revision was
# missing — and every binary shipped with a git: stamp only. The store lives in .flux-rev/objects (not in git); seed
# a new release folder from the main tree's crates/sigil-top/.flux-rev/objects before its first release.
FLUX_REV_LOG=crates/sigil-top/.flux-rev/last-snapshot.log
if [ "$BUILD_ONLY" != "1" ] && [ -x "$FLUX_REV_BIN" ] && "$FLUX_REV_BIN" snapshot crates/sigil-top -m "release v$VER" >"$FLUX_REV_LOG" 2>&1 \
   && [ -s crates/sigil-top/.flux-rev/HEAD ]; then
  export SIGIL_TOP_FLUX_REV="full:$(cat crates/sigil-top/.flux-rev/HEAD)"
  echo "  ✓ flux-rev revision $(head -c 16 crates/sigil-top/.flux-rev/HEAD)"
else
  export SIGIL_TOP_FLUX_REV="git:$(git rev-parse --short HEAD)"
  echo "  ! flux-rev snapshot FAILED — stamping $SIGIL_TOP_FLUX_REV instead. flux-rev said:"
  tail -3 "$FLUX_REV_LOG" 2>/dev/null | sed 's/^/      /'
fi
echo "  provenance stamp: $SIGIL_TOP_FLUX_REV"
WIN_TARGET_DIR="${WIN_TARGET_DIR:-/home/storage/sigil-target-win}"
echo "▸ 2/7 build linux + windows (release, PARALLEL — windows in $WIN_TARGET_DIR)"
# NOTE (2026-08-21): sigil-top's Cargo.toml has `default = ["gpu"]` — GPU
# support is baked into EVERY plain build already (the client auto-detects
# hardware and falls back to CPU as needed; SIGIL_MINE_CPU=1 forces CPU).
# There is no separate GPU-featured artifact to build — confirmed by directly
# building `--features gpu` into a completely fresh target dir (bypassing all
# caches) and diffing against the plain build: byte-identical, because `gpu`
# was already on by default in the plain build. Do NOT re-add a third build
# step for this — it was tried and is wasted compute, not a fix.
T_BUILD=$SECONDS
# build-only runs get their own log names, so a warm-up never overwrites a real release's build log
# (the first warm-up on 2026-10-09 overwrote v10.4.20's)
LOGP="/home/orobit/tmp/release-${VER}"; [ "$BUILD_ONLY" = "1" ] && LOGP="/home/orobit/tmp/warm-${VER}"
LLOG="$LOGP-build-linux.log"
WLOG="$LOGP-build-windows.log"
"$FLUXC" build --release -p sigil-top > "$LLOG" 2>&1 &
LPID=$!
CARGO_TARGET_DIR="$WIN_TARGET_DIR" "$FLUXC" build --release -p sigil-top --target x86_64-pc-windows-gnu > "$WLOG" 2>&1 &
WPID=$!
# ── ARM64 (v9, 2026-09-11): a THIRD parallel leg, so the manifest carries `linux-arm64` in
# the same signed run instead of an after-the-fact publish-arm64.sh that was easy to forget
# (it was forgotten: 8.0.4 → 8.0.12 all shipped without it, so [U] on a Termux install
# failed closed the whole time). Recipe from project_sigil_top_arm64_build_recipe_2026_09_05:
# zig cc as the musl linker, -C link-self-contained=no (Rust's own crt objects collide with
# zig's musl ones), static crt. Mandatory when the toolchain is present; SIGIL_RELEASE_ARM64=0
# skips it explicitly, and the manifest then honestly omits the key.
ZCC="/home/storage/tools/zig/zcc-aarch64-musl"
ARM_TARGET_DIR="${ARM_TARGET_DIR:-/home/storage/sigil-scratch/target-aarch64-musl}"
ALOG="$LOGP-build-arm64.log"
WANT_ARM=0
if [ "${SIGIL_RELEASE_ARM64:-1}" != "0" ] && [ -x "$ZCC" ]; then
  WANT_ARM=1
  CARGO_TARGET_DIR="$ARM_TARGET_DIR" \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$ZCC" \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C link-self-contained=no -C target-feature=+crt-static" \
  CC_aarch64_unknown_linux_musl="$ZCC" AR_aarch64_unknown_linux_musl="/home/storage/tools/zig/zar" \
  "$FLUXC" build --release -p sigil-top --target aarch64-unknown-linux-musl > "$ALOG" 2>&1 &
  APID=$!
else
  echo "  ! arm64 leg SKIPPED ($([ -x "$ZCC" ] && echo SIGIL_RELEASE_ARM64=0 || echo "no $ZCC")) — manifest will have no linux-arm64 key"
fi
wait "$LPID" || { echo "✗ linux build failed:"; tail -25 "$LLOG"; exit 1; }
wait "$WPID" || { echo "✗ windows build failed:"; tail -25 "$WLOG"; exit 1; }
if [ "$WANT_ARM" = 1 ]; then wait "$APID" || { echo "✗ arm64 build failed:"; tail -25 "$ALOG"; exit 1; }; fi
echo "  build wall clock: $((SECONDS-T_BUILD))s (serial baseline v7.1.9/v7.1.10: ~200s)"
# ── SIGIL Glass (2026-11-28): the native window sigil-top opens with [X]. Built AFTER sigil-top's
# legs, one target at a time (each is an LTO link of its own). sigil-top fetches it on the first [X]
# from the `glass-*` keys of the signed manifest, so a release without this leg leaves [X] saying
# "this release does not carry SIGIL Glass" — said here, and never silently.
WANT_GLASS=0
if [ "${SIGIL_RELEASE_GLASS:-1}" != "0" ] && [ -d apps/sigil-glass ]; then
  WANT_GLASS=1
  T_GLASS=$SECONDS
  GLASS_LOG_PREFIX="$LOGP-build-glass" SIGIL_RELEASE_REPO="$(pwd)" FLUXC="$FLUXC" bash scripts/release-sigil-glass.sh build \
    || { echo "✗ sigil-glass build failed — nothing signed or published (SIGIL_RELEASE_GLASS=0 releases without it)"; exit 1; }
  echo "  sigil-glass wall clock: $((SECONDS-T_GLASS))s"
else
  echo "  ! sigil-glass leg SKIPPED ($([ -d apps/sigil-glass ] && echo SIGIL_RELEASE_GLASS=0 || echo "no apps/sigil-glass")) — manifest will have no glass-* keys"
fi
if [ "$BUILD_ONLY" = "1" ]; then
  echo "✓ BUILD ONLY — caches warm for $(pwd); nothing signed, published or committed"
  exit 0
fi
LBIN="target/release/sigil-top"; WBIN="$WIN_TARGET_DIR/x86_64-pc-windows-gnu/release/sigil-top.exe"
[ -x "$LBIN" ] || { echo "✗ missing $LBIN"; exit 1; }
[ -s "$WBIN" ] || { echo "✗ missing $WBIN"; exit 1; }
"$LBIN" version 2>/dev/null | grep -q "v$VER" || { echo "✗ built binary is not v$VER"; exit 1; }
# ── network guard (2026-10-19, g3 reset): the chain is fixed at BUILD time by SIGIL_NETWORK, and its
# default is g2 — so without this a "g3 release" could silently ship g2 programs to every install.
# 2026-10-26: NO default here. 10.7.4 was built with SIGIL_NETWORK unset: it compiled g2 and this line then
# EXPECTED g2, so the guard agreed with the mistake. A release must name its network or it does not run.
EXPECT_NET="${SIGIL_EXPECT_NETWORK:-${SIGIL_NETWORK:-}}"
[ -n "$EXPECT_NET" ] || { echo "✗ neither SIGIL_NETWORK nor SIGIL_EXPECT_NETWORK is set — name the network this release is for (e.g. sigil-g3)"; exit 1; }
NID=$("$LBIN" network-id 2>/dev/null || true)
case "$NID" in "header=$EXPECT_NET net=$EXPECT_NET "*) echo "  ✓ linux binary is $EXPECT_NET ($NID)";;
  *) echo "✗ linux binary reports '$NID', expected $EXPECT_NET — NOT signing or publishing"; exit 1;; esac
for TD in "$WIN_TARGET_DIR/x86_64-pc-windows-gnu/release" $([ "$WANT_ARM" = 1 ] && echo "$ARM_TARGET_DIR/aarch64-unknown-linux-musl/release"); do
  for CR in sigil-header sigil-net; do
    REC=$(ls -t "$TD"/build/$CR-*/output 2>/dev/null | head -1 || true)
    GOT=$(grep -h '^cargo:rustc-env=SIGIL_NET_ID=' "$REC" 2>/dev/null | cut -d= -f3 || true)
    [ "$GOT" = "$EXPECT_NET" ] || { echo "✗ $TD: newest $CR build record says '$GOT', expected $EXPECT_NET — NOT signing or publishing"; exit 1; }
  done
  echo "  ✓ $(basename "$(dirname "$TD")") build records: $EXPECT_NET"
done
ABIN="$ARM_TARGET_DIR/aarch64-unknown-linux-musl/release/sigil-top"
if [ "$WANT_ARM" = 1 ]; then
  [ -s "$ABIN" ] || { echo "✗ missing $ABIN"; exit 1; }
  file "$ABIN" | grep -q aarch64 || { echo "✗ $ABIN is not an aarch64 binary"; exit 1; }
fi
# One list of (artifact suffix) drives staging, signing, stable links and the live check —
# a target that exists in one loop and not another is exactly how a key goes missing.
TARGETS=("linux-x64" "windows-x64.exe"); [ "$WANT_ARM" = 1 ] && TARGETS+=("linux-arm64")

echo "▸ 3/7 stage + sign (require-both) + verify"
S="/home/orobit/tmp/sigil-v${VER}-release"; rm -rf "$S"; mkdir -p "$S"
cp "$LBIN" "$S/sigil-top-v${VER}-linux-x64"
cp "$WBIN" "$S/sigil-top-v${VER}-windows-x64.exe"
[ "$WANT_ARM" = 1 ] && cp "$ABIN" "$S/sigil-top-v${VER}-linux-arm64"
# SIGIL Glass rides the same stage folder; its sources join the source archive the proofs name.
GLASS_NAMES=(); GLASS_SRC=()
if [ "$WANT_GLASS" = 1 ]; then
  SIGIL_RELEASE_REPO="$(pwd)" bash scripts/release-sigil-glass.sh stage "$VER" "$S"
  mapfile -t GLASS_NAMES < <(bash scripts/release-sigil-glass.sh names "$VER")
  [ "${#GLASS_NAMES[@]}" = 2 ] || { echo "✗ expected 2 sigil-glass artifacts, got ${#GLASS_NAMES[@]}"; exit 1; }
  GLASS_SRC=(apps/sigil-glass/src apps/sigil-glass/ui apps/sigil-glass/build.rs apps/sigil-glass/Cargo.toml apps/sigil-glass/Cargo.lock apps/sigil-glass/README.md)
fi
tar --sort=name --mtime='2026-01-01 00:00:00' --owner=0 --group=0 --numeric-owner \
    -czf "$S/sigil-top-v${VER}-src.tar.gz" \
    -C crates sigil-top/src sigil-top/Cargo.toml \
    -C .. gui/sigil-wallet-tron-embedded.html gui/sigil-wallet-codex.css \
    gui/enter-sigil.html gui/sigil-explorer.html gui/vite-engine-embedded.html \
    gui/sigil-testnet.html gui/assets/hero.css gui/assets/hero.js \
    gui/sigil-exchange.js gui/sigil-metamask.js gui/wsigil-market.js gui/sigil-send.js gui/sigil-address-book.js \
    ${GLASS_SRC[@]+"${GLASS_SRC[@]}"}
# BUILDER KEY 2 (2026-10-23): the proofs are signed with /root/.config/sigil/builder-key-v2.json, not
# ~/.flux-agent-key.json (key 1: SQIsign 5da2d3b6… / Ed25519 36ae1e64…, on Epsilon during the 2026-09-23
# compromise; other lanes' fluxc builds still use that file, so it is not overwritten). `verify-proof`
# checks a proof against the keys INSIDE the proof, so each proof is also compared with the pinned key
# below, and sigil-builder-keys.json (pubkeys only) is published with its blake3 in the signed manifest.
export FLUX_AGENT_KEY_PATH="${SIGIL_BUILDER_KEY:-/root/.config/sigil/builder-key-v2.json}"
[ -f "$FLUX_AGENT_KEY_PATH" ] || { echo "✗ builder key missing: $FLUX_AGENT_KEY_PATH"; exit 1; }
python3 -I - "$FLUX_AGENT_KEY_PATH" "$S/sigil-builder-keys.json" <<'PY'
import json, subprocess, sys
k = json.load(open(sys.argv[1]))
b3 = lambda hx: subprocess.run(["b3sum", "--no-names"], input=bytes.fromhex(hx), capture_output=True, check=True).stdout.decode().strip()
json.dump({
    "product": "sigil-top",
    "purpose": "PINNED builder provenance keys — compare a downloaded .proof's keys against these",
    "key": "builder key 2 since 2026-10-23; key 1 (Ed25519 36ae1e64…) retired after the 2026-09-23 compromise of Epsilon",
    "sqisign_l5_pubkey_hex": k["pk_hex"], "sqisign_l5_pubkey_blake3": b3(k["pk_hex"]), "sqisign_l5_pubkey_bytes": len(k["pk_hex"]) // 2,
    "ed25519_pubkey_hex": k["ed_pk_hex"], "ed25519_pubkey_blake3": b3(k["ed_pk_hex"]), "ed25519_pubkey_bytes": len(k["ed_pk_hex"]) // 2,
    "verify": "fluxc verify-proof <artifact> <artifact>.proof, then compare the proof's two pubkeys with these",
}, open(sys.argv[2], "w"), ensure_ascii=False, indent=2)
PY
BKB3=$(b3sum --no-names "$S/sigil-builder-keys.json")
# One list of FILE NAMES is signed: sigil-top's targets, then SIGIL Glass. Same key, same checks.
SIGN_NAMES=(); for t in "${TARGETS[@]}"; do SIGN_NAMES+=("sigil-top-v${VER}-${t}"); done
SIGN_NAMES+=(${GLASS_NAMES[@]+"${GLASS_NAMES[@]}"})
for t in "${SIGN_NAMES[@]}"; do
  f="$S/$t"
  # Capture, THEN grep. `fluxc ... | grep -q` is a SIGPIPE race: grep -q exits on the
  # first match and closes the pipe while fluxc is still printing, fluxc panics with
  # "failed printing to stdout: Broken pipe", and under `set -o pipefail` the whole
  # pipeline fails — reporting a PERFECTLY GOOD signature as "✗ verify failed" and
  # aborting the release at step 3 after a 10-minute build (hit on v8.0.7, 2026-09-06;
  # the same proof verified clean by hand seconds later). Nothing here needs streaming.
  sign_out=$("$FLUXC" sign-artifact "$f" --source "$S/sigil-top-v${VER}-src.tar.gz" -o "$f.proof" 2>&1) \
    || { echo "✗ sign failed $t"; echo "$sign_out"; exit 1; }
  grep -q "require-both" <<<"$sign_out" || { echo "✗ sign failed $t"; echo "$sign_out"; exit 1; }
  verify_out=$("$FLUXC" verify-proof "$f" "$f.proof" 2>&1) \
    || { echo "✗ verify failed $t"; echo "$verify_out"; exit 1; }
  grep -q "✓ require-both" <<<"$verify_out" || { echo "✗ verify failed $t"; echo "$verify_out"; exit 1; }
  python3 -I - "$f.proof" "$S/sigil-builder-keys.json" <<'PY' || { echo "✗ $t: the proof is not signed by the pinned builder key"; exit 1; }
import json, sys
p, k = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
sys.exit(0 if bytes(p["ed25519_pubkey"]).hex() == k["ed25519_pubkey_hex"]
         and bytes(p["sqisign_pubkey"]).hex() == k["sqisign_l5_pubkey_hex"] else 1)
PY
done
LB3=$(b3sum "$S/sigil-top-v${VER}-linux-x64" | awk '{print $1}'); LSZ=$(stat -c %s "$S/sigil-top-v${VER}-linux-x64")
WB3=$(b3sum "$S/sigil-top-v${VER}-windows-x64.exe" | awk '{print $1}'); WSZ=$(stat -c %s "$S/sigil-top-v${VER}-windows-x64.exe")
AB3=""; ASZ=0
if [ "$WANT_ARM" = 1 ]; then
  AB3=$(b3sum "$S/sigil-top-v${VER}-linux-arm64" | awk '{print $1}'); ASZ=$(stat -c %s "$S/sigil-top-v${VER}-linux-arm64")
  # The Termux launcher (sigil-top-arm64.sh) verifies sha256, not blake3 — publish both.
  ASHA=$(sha256sum "$S/sigil-top-v${VER}-linux-arm64" | awk '{print $1}')
  echo "$ASHA  sigil-top-v${VER}-linux-arm64" > "$S/sigil-top-v${VER}-linux-arm64.sha256"
fi

echo "▸ 4/7 publish to $DL (+ legacy channel)"
cp "$S"/sigil-top-v${VER}-* "$DL/"
# LEGACY CHANNEL (2026-07-21): clients from the v7.0.1 era poll quillon.xyz/downloads/ —
# that manifest went stale at v2.0.0 on Jun 17, so old nodes believed they were up to
# date FOREVER. Every release publishes binaries+manifest+sig to BOTH roots now.
LEGACY_DL="/home/orobit/q-narwhalknight/dist-final/downloads"
cp "$S"/sigil-top-v${VER}-* "$LEGACY_DL/"
# CANONICAL HOME (2026-09-06): sigilgraph.org is the SIGIL home per the 2026-08-26
# operator ruling, and the landing page's download dropdown links its stable names.
# v8.0.5 shipped on 2026-09-06 03:47 to the two roots above and NOT here, so
# sigilgraph.org/downloads/sigil-top-windows-x64.exe kept serving v8.0.3 (and the
# versioned v8.0.5 name answered the SPA fallback: HTTP 200, text/html). Three roots.
ORG_DL="/home/orobit/sigilgraph-org-site/downloads"
ORG_BASE="https://sigilgraph.org/downloads"
cp "$S"/sigil-top-v${VER}-* "$ORG_DL/"
if [ "$WANT_GLASS" = 1 ]; then for root in "$DL" "$LEGACY_DL" "$ORG_DL"; do cp "$S"/sigil-glass-v${VER}-* "$root/"; done; fi

# ── STABLE-NAME LINKS (2026-08-26, rocky) ────────────────────────────────────
# The two cp's above publish the VERSIONED artifacts, which is what the signed
# manifest points at — so the AUTO-UPDATER has always been correct and every
# check we own (flux_release_check, step 6 below) reads the manifest and says
# "fine". The stable names humans actually `wget` were never refreshed by this
# script at all. Measured on 2026-08-26, moments after cutting v7.1.91:
#
#     sigil-top-linux-x64   15,739,912 B   dated 06-10 09:32
#
# Every `wget .../sigil-top-linux-x64` had served a TWO-AND-A-HALF-MONTH-OLD
# binary since June, and nothing detected it, because publishing to the
# versioned name only is invisible to a manifest-based check. CLAUDE.md's
# downloads rule already required "versioned + stable name … so the stable link
# is always current" — the rule was right, the script just never did it.
#
# .tmp-then-mv so a reader mid-download never sees a half-written file (rename
# is atomic within a filesystem, and an already-open fd keeps the old inode).
# The .proof rides along, or the stable binary would be unverifiable.
# ADDITIVE ONLY — nothing is ever deleted from downloads/ (CLAUDE.md rule 9).
for root in "$DL" "$LEGACY_DL" "$ORG_DL"; do
  cp -f "$S/sigil-builder-keys.json" "$root/sigil-builder-keys.json.tmp" && mv -f "$root/sigil-builder-keys.json.tmp" "$root/sigil-builder-keys.json"
  if [ "$WANT_ARM" = 1 ]; then
    echo "$ASHA  sigil-top-linux-arm64" > "$root/sigil-top-linux-arm64.sha256"
    [ -s /home/storage/claude-code/sigil-top-arm64.sh ] && cp -f /home/storage/claude-code/sigil-top-arm64.sh "$root/sigil-top-arm64.sh"
  fi
  for t in "${TARGETS[@]}"; do
    src="$root/sigil-top-v${VER}-${t}"; dst="$root/sigil-top-${t}"
    [ -s "$src" ] || { echo "✗ stable-link source missing or empty: $src"; exit 1; }
    cp -f "$src" "$dst.tmp" && mv -f "$dst.tmp" "$dst"
    [ -s "$src.proof" ] && { cp -f "$src.proof" "$dst.proof.tmp" && mv -f "$dst.proof.tmp" "$dst.proof"; }
    # Assert, don't assume: the stable name must now be byte-identical in size
    # to the versioned artifact it is supposed to mirror.
    [ "$(stat -c %s "$dst")" = "$(stat -c %s "$src")" ] \
      || { echo "✗ stable link $dst does not match $src after copy"; exit 1; }
    echo "  ↻ stable link $(basename "$dst") -> v$VER ($(stat -c %s "$dst") B)"
  done
  # SIGIL Glass: sigil-glass-v<VER>-<target> -> sigil-glass-<target>, same rules.
  for n in ${GLASS_NAMES[@]+"${GLASS_NAMES[@]}"}; do
    src="$root/$n"; dst="$root/${n/-v${VER}-/-}"
    [ -s "$src" ] || { echo "✗ stable-link source missing or empty: $src"; exit 1; }
    cp -f "$src" "$dst.tmp" && mv -f "$dst.tmp" "$dst"
    [ -s "$src.proof" ] && { cp -f "$src.proof" "$dst.proof.tmp" && mv -f "$dst.proof.tmp" "$dst.proof"; }
    [ "$(stat -c %s "$dst")" = "$(stat -c %s "$src")" ] \
      || { echo "✗ stable link $dst does not match $src after copy"; exit 1; }
    echo "  ↻ stable link $(basename "$dst") -> v$VER ($(stat -c %s "$dst") B)"
  done
done

echo "▸ 5/7 write + SIGN manifest (mandatory — updater fails closed without a valid .sig)"
REV=$(git rev-parse --short HEAD)
# The updater key on aarch64 Linux is `linux-arm64` (SELF_TARGET in sigil-top). Emitted only
# when the leg ran: a key pointing at a file that was not built is worse than no key.
ARM_TARGET_JSON=""
if [ "$WANT_ARM" = 1 ]; then
  ARM_TARGET_JSON=",
    \"linux-arm64\":     { \"url\": \"$BASE/sigil-top-v${VER}-linux-arm64\",     \"proof_url\": \"$BASE/sigil-top-v${VER}-linux-arm64.proof\",     \"blake3_hex\": \"$AB3\", \"size_bytes\": $ASZ }"
fi
# SIGIL Glass: `glass-linux-x64` / `glass-windows-x64`, in the same `targets` map. An older sigil-top
# looks up only its own key and never sees these; a newer one fetches its key on the first [X].
GLASS_TARGET_JSON=""
if [ "$WANT_GLASS" = 1 ]; then
  GLASS_TARGET_JSON=$(bash scripts/release-sigil-glass.sh manifest "$VER" "$S" "$BASE")
fi
# 2026-10-23: the note goes in JSON-ESCAPED. v10.6.6's note held "busy" in quotes, the manifest was written and
# SIGNED as invalid JSON, and every install's update check read the channel as unreadable for ~4.5 min.
NOTE_JSON=$(python3 -I -c 'import json, sys; print(json.dumps(sys.argv[1], ensure_ascii=False))' "$NOTE")
cat > "$DL/sigil-top-latest.json" <<EOF
{
  "product": "sigil-top", "version": "$VER", "channel": "stable",
  "url": "$BASE/sigil-top-v${VER}-linux-x64", "blake3_hex": "$LB3", "size_bytes": $LSZ,
  "flux_rev": "$REV", "source_tag": "v$VER",
  "verify": "fluxc verify-proof <artifact> <artifact>.proof   (require-both SQIsign-L5 + Ed25519)",
  "builder_keys": "$BASE/sigil-builder-keys.json", "builder_keys_blake3": "$BKB3",
  "source_archive": "$BASE/sigil-top-v${VER}-src.tar.gz",
  "notes": $NOTE_JSON,
  "targets": {
    "linux-x64":       { "url": "$BASE/sigil-top-v${VER}-linux-x64",       "proof_url": "$BASE/sigil-top-v${VER}-linux-x64.proof",       "blake3_hex": "$LB3", "size_bytes": $LSZ },
    "linux-x64-gpu":   { "url": "$BASE/sigil-top-v${VER}-linux-x64",       "proof_url": "$BASE/sigil-top-v${VER}-linux-x64.proof",       "blake3_hex": "$LB3", "size_bytes": $LSZ },
    "windows-x64":     { "url": "$BASE/sigil-top-v${VER}-windows-x64.exe", "proof_url": "$BASE/sigil-top-v${VER}-windows-x64.exe.proof", "blake3_hex": "$WB3", "size_bytes": $WSZ },
    "windows-x64-gpu": { "url": "$BASE/sigil-top-v${VER}-windows-x64.exe", "proof_url": "$BASE/sigil-top-v${VER}-windows-x64.exe.proof", "blake3_hex": "$WB3", "size_bytes": $WSZ }$ARM_TARGET_JSON$GLASS_TARGET_JSON
  }
}
EOF
python3 -I -c 'import json, sys; json.load(open(sys.argv[1]))' "$DL/sigil-top-latest.json" \
  || { echo "✗ the manifest is not valid JSON — refusing to sign it"; exit 1; }
bash scripts/sign-manifest.sh "$DL/sigil-top-latest.json"
# legacy channel + canonical home get the identical signed manifest. .sig2 = key 2 (what installs
# from 10.6.9 on read); .sig = key 1, only while the bridge is on (see scripts/sign-manifest.sh).
# cp copies in argument order: signatures land before the manifest they sign.
SIGS=("$DL/sigil-top-latest.json.sig2")
[ -f "${SIGIL_RELEASE_SEED:-/root/.config/sigil/release-sign.seed}" ] && SIGS+=("$DL/sigil-top-latest.json.sig")
for d in "$LEGACY_DL" "$ORG_DL"; do cp "${SIGS[@]}" "$DL/sigil-top-latest.json" "$d/"; done

# ── THE ARM64 GAP, SAID OUT LOUD (2026-09-06) ───────────────────────────────
# This script writes four targets. A phone or SBC running the aarch64 build looks for
# `linux-arm64`, finds nothing, and its [U] fails CLOSED — it cannot update, and the
# only symptom is an update that never arrives. That happened twice today: once on
# v8.0.6, and again twenty minutes later when a second release overwrote the manifest
# and removed the entry that had just been added by hand.
if [ "$WANT_ARM" = 1 ]; then echo "  ✓ linux-arm64 is in this manifest ($ASZ B)"; else echo "  ! ARM64 IS NOT IN THIS MANIFEST — [U] on aarch64 installs will fail closed (SIGIL_RELEASE_ARM64=0 or toolchain missing)"; fi

echo "▸ 6/7 verify LIVE manifest + signatures on every channel base (key 2; key 1 while the bridge is on)"
for base in https://sigilgraph.org/downloads https://sigilgraph.fluxapp.xyz/downloads https://quillon.xyz/downloads; do
  python3 -I scripts/verify-live-manifest.py "$base" sigil-top-latest.json \
    || { echo "✗ the live manifest on $base does not verify — installs reading it will refuse the update"; exit 1; }
done

# The stable links are what a HUMAN gets from a wget line, and they are NOT
# covered by the manifest check above — which is exactly how they rotted for
# 2.5 months unnoticed. Fetch them over the real network and assert they match
# the versioned artifact the manifest points at. Fail the release if not: a
# release whose published download link serves a stale binary is not released.
echo "  ▸ verifying LIVE stable links match v$VER"
for t in "${TARGETS[@]}"; do
  want=$(stat -c %s "$DL/sigil-top-v${VER}-${t}")
  for base in "$BASE" "$ORG_BASE"; do
    got=$(curl -sfL -o /dev/null -w '%{size_download}' --max-time 120 "$base/sigil-top-${t}?t=$(date +%s)" || echo 0)
    [ "$got" = "$want" ] \
      || { echo "✗ LIVE stable link $base/sigil-top-${t} served ${got}B, expected ${want}B (v$VER)"; exit 1; }
    echo "    ✓ $base/sigil-top-${t} = ${got}B (v$VER)"
  done
done
for n in ${GLASS_NAMES[@]+"${GLASS_NAMES[@]}"}; do
  st="${n/-v${VER}-/-}"; want=$(stat -c %s "$DL/$n")
  for base in "$BASE" "$ORG_BASE"; do
    got=$(curl -sfL -o /dev/null -w '%{size_download}' --max-time 120 "$base/$st?t=$(date +%s)" || echo 0)
    [ "$got" = "$want" ] \
      || { echo "✗ LIVE stable link $base/$st served ${got}B, expected ${want}B (v$VER)"; exit 1; }
    echo "    ✓ $base/$st = ${got}B (v$VER)"
  done
done

echo "▸ 7/7 commit + tag + push"
git add crates/sigil-top/Cargo.toml Cargo.lock
git add -f crates/sigil-top/.flux-rev/HEAD   # tracked but under an ignored dir: plain add exits 1 (2026-09-14)
git -c commit.gpgSign=false commit --no-gpg-sign -m "release(sigil-top): v${VER}

$NOTE

  linux-x64   blake3 $LB3
  windows-x64 blake3 $WB3
  linux-arm64 blake3 ${AB3:-not built}

Co-Authored-By: Claude Opus 5 (1M context) <noreply@anthropic.com>" || echo "  (nothing new to commit besides version — continuing)"
git -c tag.gpgSign=false tag -a "v${VER}" -m "sigil-top v${VER}" 2>/dev/null || echo "  (tag v${VER} exists)"
BRANCH=$(git rev-parse --abbrev-ref HEAD)
# From a detached worktree (the normal case since 2026-09-25) there is no branch: "HEAD" is not a
# refname, and git rejected the WHOLE push for v10.4.20. The tag carries the release commit.
PUSH_REFS=("v${VER}"); [ "$BRANCH" != "HEAD" ] && PUSH_REFS=("$BRANCH" "v${VER}")
PUSHED=1
# By now the channel is live, signed and verified. A failed push must not report the release
# as failed — it says loudly what to retry instead.
git push origin "${PUSH_REFS[@]}" || PUSHED=0

# refresh the code-provenance page the explorer's flux-rev tab iframes (post-tag so
# the new release row appears; non-fatal — the page just lags one release on failure)
bash scripts/gen-flux-versions.sh || echo "  (flux-versions refresh failed — non-fatal)"

echo ""
echo "✅ RELEASED sigil-top v${VER} — channel live, signed, tagged. Nodes pull it on next update check."
[ "$PUSHED" = 1 ] || echo "⚠️  NOT PUSHED to GitHub — retry: git -C $(pwd) push origin ${PUSH_REFS[*]}"
echo "   linux   $LB3"
echo "   windows $WB3"
echo "   arm64   ${AB3:-not built}"
