# SIGIL Glass

A native window onto a SIGIL node, written in Rust with [Slint](https://slint.dev).

It looks, and only looks. It reads a node's `/v1` API and shows the chain's height and
seal, its heartbeat, supply, hashrate, the shielded pool and the peers. It holds no key
and signs nothing: sending, shielding and swapping stay in the SIGIL wallet.

## Run it

```
sigil-glass                         open the window; it finds a node by itself
sigil-glass --endpoint URL          ask this node
sigil-glass --witness URL           cross-check against this second node
sigil-glass --page N                start on page N (1 Overview … 6 Wallet)
sigil-glass --size WxH              open at this window size, e.g. --size 1280x800
sigil-glass --android               open with the Android panel showing
sigil-glass --install-shortcut      add SIGIL Glass to the desktop / app menu
sigil-glass --shot FILE [--wait S]  render one picture of the window and exit
```

With no `--endpoint` it asks, in this order, the first that answers: a node on this
machine (`127.0.0.1:18181`), sigil-top's own server (`127.0.0.1:9800`), then the public
node (`https://sigilgraph.org`). `SIGIL_GLASS_NODE` sets it too. The choice made in the
window is remembered in `~/.config/sigil-glass/config.json` (`%APPDATA%\sigil-glass` on
Windows).

From sigil-top's dashboard, the `X` key starts it (sigil-top looks for `sigil-glass`
named by `SIGIL_GLASS_BIN`, beside itself, in `~/.sigil-top/bin`, then on the `PATH`). If it
is nowhere, sigil-top fetches it once into `~/.sigil-top/bin` from the release channel:
the signed manifest names it (`glass-linux-x64`, `glass-windows-x64`) with its BLAKE3,
and the bytes are checked against that before they are written. A fetched copy is not
updated afterwards; delete it and press `X` to get the current one.

Keys in the window: `1`–`6` (or `←`/`→`) pages, `M` hide addresses (for sharing your
screen), `A` the Android panel, `?` the full list of keys and clicks, `Ctrl+K` go anywhere
or do anything by typing a few letters.

## What it shows that is worth knowing

- **The phone app (`A`).** A panel slides in with the SIGIL wallet for Android: version,
  size, the Android it needs, its SHA-256, what is new, and a QR code a phone camera opens.
  It reads `sigil-wallet-latest.json` and its `.sig2` from the release channel and checks the
  signature against release key 2 (`a78061cf…25ae`), the same check sigil-top's updater runs.
  The QR code is drawn only when that signature verifies; otherwise the panel says why, in red,
  and gives nothing to scan. Glass downloads and installs nothing. `SIGIL_GLASS_RELEASES`
  points it at another channel (tests only).
- **Second witness.** It asks two nodes and compares what they certify. A node's
  `order_hash` commits to the order of all blocks, so two honest nodes show the same one
  although they are never asked at the same height. A difference only counts when it
  persists; two different blocks at the very same height count at once. If both nodes
  follow the same producer, agreement shows they are in sync, not that they are
  independent — the window says so.
- **Supply, counted whole.** The node's `/v1/supply` is only the SIGIL held in the open.
  What sits in the shielded pool comes on top, and the 21M cap is on the two together
  (`sigil-state/src/shielded.rs`). The window shows the total and the split.
- **Heartbeat.** Every block's own arrival time, from the node's event stream
  (`/v1/events`), not a number averaged over a poll.
- **What is true, and what is not yet.** One signer, one producer, one node asked: the
  limits are on the first page, in plain words.

## Build

It is its own Cargo workspace on purpose: Slint brings a few hundred crates, and they
must not land in SIGIL's `Cargo.lock`.

```
cd apps/sigil-glass
CARGO_TARGET_DIR=/home/storage/sigil-glass-target <full path>/fluxc build --release
CARGO_TARGET_DIR=/home/storage/sigil-glass-target <full path>/fluxc build --release --target x86_64-pc-windows-gnu
<full path>/fluxc test
```

Two renderers are compiled in: OpenGL (femtovg), which draws the glows, and Slint's
software renderer as the fallback. `SLINT_BACKEND=winit-software` forces the fallback.

To look at it on a machine without a screen:

```
xvfb-run -a -s "-screen 0 1400x900x24" env LIBGL_ALWAYS_SOFTWARE=1 \
  sigil-glass --endpoint http://127.0.0.1:18181 --page 1 --shot /tmp/overview.png
```

## Tests

`tests/fixtures/*.json` are the live g3 node's answers of 2026-11-27, byte for byte; the
tests parse them and check everything the window derives from them (numbers, the layout
of the chain, the heartbeat, the comparison of two nodes).

## Fonts

`ui/fonts` holds Lato (SIL Open Font License 1.1) and DejaVu Sans Mono (Bitstream Vera
licence, with the DejaVu changes in the public domain). Both licences allow embedding
and redistribution; their texts are in `ui/fonts/LICENSES.md`. SIGIL's own typeface is
JetBrains Mono; it was not on the build machine, so it is not used here yet.
