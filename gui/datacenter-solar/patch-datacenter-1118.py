#!/usr/bin/env python3
"""Exact-anchor patch: SIGIL datacenter station 16 (Andromeda) + moving galaxy stars, 2026-11-18.

usage: patch-datacenter-1118.py <input datacenter.html> <output file> <module url>
  module url = '/datacenter-motion.js?v=20261118-1' for the live page, or a preview name.
Every anchor must occur exactly once; all checks run before the single write, which goes to
<output>.tmp then os.replace, so a refusal leaves nothing behind (CLAUDE.md 2026-10-16).
"""
import os, sys

src, dst, module = sys.argv[1], sys.argv[2], sys.argv[3]
s = open(src, encoding='utf-8').read()
if "kind === 'andromeda'" in s:
    sys.exit('REFUSED — station 16 is already wired into %s' % src)

E = [
    # 1 · the new module (it imports datacenter-dark.js itself)
    ("import {createMotion} from '/datacenter-motion.js?v=20261117-1';",
     "import {createMotion} from '%s';" % module),
    # 2 · a button for station 16
    ('<button data-scale="galaxy">Milky Way ↗</button>',
     '<button data-scale="galaxy">Milky Way</button><button data-scale="andromeda">Andromeda ↗</button>'),
    # 3 · its panel and title
    ("  if (kind === 'motion' || kind === 'galaxy') return motion.panel(kind);",
     "  if (kind === 'motion' || kind === 'galaxy' || kind === 'andromeda') return motion.panel(kind);"),
    ("galaxy:'The Milky Way · measured'};",
     "galaxy:'The Milky Way · measured', andromeda:'Andromeda and the Local Group · computed'};"),
    # 4 · the fourth blend, beside the other three
    ("let motionOp = 0, tMotion = 0, galaxyOp = 0, tGalaxy = 0;",
     "let motionOp = 0, tMotion = 0, galaxyOp = 0, tGalaxy = 0, andromedaOp = 0, tAndromeda = 0;"),
    ("  tMotion = L(a.motion||0, b.motion||0); tGalaxy = L(a.galaxy||0, b.galaxy||0);",
     "  tMotion = L(a.motion||0, b.motion||0); tGalaxy = L(a.galaxy||0, b.galaxy||0); tAndromeda = L(a.andromeda||0, b.andromeda||0);"),
    ("  motionOp += (tMotion - motionOp)*0.055; galaxyOp += (tGalaxy - galaxyOp)*0.045;",
     "  motionOp += (tMotion - motionOp)*0.055; galaxyOp += (tGalaxy - galaxyOp)*0.045; andromedaOp += (tAndromeda - andromedaOp)*0.04;"),
    ("  motion.update(motionOp > solarOp ? motionOp : 0, galaxyOp, jd, dt, theta, yaw);",
     "  motion.update(motionOp > solarOp ? motionOp : 0, galaxyOp, jd, dt, theta, yaw, andromedaOp);"),
    # 5 · live K readings refresh station 16's panel too
    ("if (s && (s.key === 'motion' || s.key === 'galaxy')) refreshPanel();",
     "if (s && (s.key === 'motion' || s.key === 'galaxy' || s.key === 'andromeda')) refreshPanel();"),
]
bad = [(o[:70], s.count(o)) for o, _ in E if s.count(o) != 1]
if bad:
    sys.exit('REFUSED — anchors not found exactly once: %r' % bad)
for o, n in E:
    s = s.replace(o, n)
open(dst + '.tmp', 'w', encoding='utf-8').write(s)
os.replace(dst + '.tmp', dst)
print('patched %d anchors → %s (%d bytes)' % (len(E), dst, len(s.encode())))
