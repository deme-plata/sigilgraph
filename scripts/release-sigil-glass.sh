#!/usr/bin/env bash
# release-sigil-glass.sh — the SIGIL Glass leg of a sigil-top release.
#
# SIGIL Glass (apps/sigil-glass) is the native window sigil-top opens with [X]. It ships
# beside sigil-top, under sigil-top's version, in the same signed manifest: sigil-top
# fetches it on the first [X] and checks it against the manifest's BLAKE3 before it runs.
#
# This file only builds, names and describes the two artifacts. It signs nothing and
# publishes nothing — release-sigil-top.sh does that, with the same loop that signs
# sigil-top itself. So every step here can be run on its own into a scratch folder:
#
#   release-sigil-glass.sh build                       build linux-x64 + windows-x64 (release, via fluxc)
#   release-sigil-glass.sh stage    <version> <dir>    copy both into <dir> under their release names
#   release-sigil-glass.sh names    <version>          the two release names, one per line
#   release-sigil-glass.sh manifest <version> <dir> <base-url>
#                                                      the lines to add to the manifest's "targets"
#
# There is no arm64 build: the window needs a desktop, and the arm64 target is phones (Termux).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="${SIGIL_RELEASE_REPO:-$(dirname "$HERE")}"
APP="$REPO/apps/sigil-glass"
FLUXC="${FLUXC:-/home/storage/deepseek-codewhale/flux/target/debug/fluxc}"
# Its own target folder: the app is its own Cargo workspace (Slint's crates stay out of
# SIGIL's Cargo.lock), and a cross build must not share a folder with sigil-top's.
GLASS_TARGET_DIR="${GLASS_TARGET_DIR:-/home/storage/sigil-glass-target}"
LBIN="$GLASS_TARGET_DIR/release/sigil-glass"
WBIN="$GLASS_TARGET_DIR/x86_64-pc-windows-gnu/release/sigil-glass.exe"
# Manifest key -> file suffix. sigil-top asks for "glass-" + its own platform.
SUFFIXES=("linux-x64" "windows-x64.exe")

die() { echo "✗ sigil-glass: $*" >&2; exit 1; }
name_for() { echo "sigil-glass-v${1}-${2}"; }

check_built() {
  [ -x "$LBIN" ] || die "missing $LBIN — run: $0 build"
  [ -s "$WBIN" ] || die "missing $WBIN — run: $0 build"
  file "$LBIN" | grep -q 'ELF 64-bit.*x86-64' || die "$LBIN is not a linux x86-64 program"
  file "$WBIN" | grep -q 'PE32+.*x86-64'      || die "$WBIN is not a windows x86-64 program"
}

cmd="${1:-}"; shift || true
case "$cmd" in
  build)
    [ -d "$APP" ] || die "no $APP in this tree"
    LOGP="${GLASS_LOG_PREFIX:-/tmp/sigil-glass-release}"
    cd "$APP"
    # One after the other: each is an LTO link, and sigil-top's own release builds may
    # still hold memory. fluxc's guard refuses a build it cannot afford; that is final.
    CARGO_TARGET_DIR="$GLASS_TARGET_DIR" "$FLUXC" build --release > "$LOGP-linux.log" 2>&1 \
      || { tail -25 "$LOGP-linux.log" >&2; die "linux build failed"; }
    CARGO_TARGET_DIR="$GLASS_TARGET_DIR" "$FLUXC" build --release --target x86_64-pc-windows-gnu > "$LOGP-windows.log" 2>&1 \
      || { tail -25 "$LOGP-windows.log" >&2; die "windows build failed"; }
    check_built
    # The linux program must at least start and know its own name (no screen needed for --help).
    "$LBIN" --help 2>&1 | grep -q 'sigil-glass' || die "the linux program does not answer --help"
    echo "  ✓ sigil-glass built: linux $(stat -c %s "$LBIN") B, windows $(stat -c %s "$WBIN") B"
    ;;
  names)
    VER="${1:?usage: $0 names <version>}"
    for s in "${SUFFIXES[@]}"; do name_for "$VER" "$s"; done
    ;;
  stage)
    VER="${1:?usage: $0 stage <version> <dir>}"; S="${2:?usage: $0 stage <version> <dir>}"
    check_built
    [ -d "$S" ] || die "stage folder $S does not exist"
    cp "$LBIN" "$S/$(name_for "$VER" linux-x64)"
    cp "$WBIN" "$S/$(name_for "$VER" windows-x64.exe)"
    chmod 755 "$S/$(name_for "$VER" linux-x64)"
    for s in "${SUFFIXES[@]}"; do [ -s "$S/$(name_for "$VER" "$s")" ] || die "staging $(name_for "$VER" "$s") failed"; done
    ;;
  manifest)
    VER="${1:?usage: $0 manifest <version> <dir> <base-url>}"; S="${2:?}"; BASE="${3:?}"
    # Printed WITH a leading comma: it is appended after the last sigil-top target.
    for s in "${SUFFIXES[@]}"; do
      n="$(name_for "$VER" "$s")"; f="$S/$n"
      [ -s "$f" ] || die "not staged: $f"
      key="glass-${s%.exe}"
      printf ',\n    "%s": { "url": "%s/%s", "proof_url": "%s/%s.proof", "blake3_hex": "%s", "size_bytes": %s }' \
        "$key" "$BASE" "$n" "$BASE" "$n" "$(b3sum --no-names "$f")" "$(stat -c %s "$f")"
    done
    ;;
  *)
    sed -n '2,18p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
