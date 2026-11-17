#!/usr/bin/env python3
"""Exact-anchor patch: SIGIL datacenter stations 14-15 (where we are going) + solar v2.

usage: patch-datacenter-1117.py <input datacenter.html> <output file>
Every anchor must occur exactly once; all checks run before the single write, and the write
goes to <output>.tmp then os.replace, so a refusal leaves nothing behind (CLAUDE.md 2026-10-16).
"""
import os, sys

src, dst = sys.argv[1], sys.argv[2]
s = open(src, encoding='utf-8').read()

E = []
def edit(old, new):
    E.append((old, new))

# 1 · modules
edit("import {createSolarSystem} from '/datacenter-solar.js?v=20261105-1';",
     "import {createSolarSystem} from '/datacenter-solar2.js?v=20261117-1';\n"
     "import {createMotion} from '/datacenter-motion.js?v=20261117-1';")

# 2 · scale buttons
edit('<button data-scale="solar">Solar system ↗</button>',
     '<button data-scale="solar">Solar system</button><button data-scale="motion">Where we\'re going</button>'
     '<button data-scale="galaxy">Milky Way ↗</button>')

# 3 · the site-wide K-gauge chip (publishes window.__kgLast + the `kgauge` event), and room for it
edit('<script type="module">\nimport * as THREE',
     '<script src="/kgauge.js?v=1789405343" defer></script>\n<script type="module">\nimport * as THREE')
edit("  .solar-label{position:absolute;transform:translate(-50%,-100%);font:600 11px var(--mono);letter-spacing:.08em;color:#d7d3ef;text-shadow:0 2px 4px #000,0 0 8px #000}\n",
     "  .solar-label{position:absolute;transform:translate(-50%,-100%);font:600 11px var(--mono);letter-spacing:.08em;color:#d7d3ef;text-shadow:0 2px 4px #000,0 0 8px #000}\n"
     "  #rail{top:58px}   /* the K-gauge chip (kgauge.js) sits top-right, above the rail */\n")

# 4 · the starfield rides with the camera, so it stays a backdrop when the view pulls back thousands of units
edit("/* starfield */\n{",
     "/* starfield — it rides with the camera (frame()), so it stays a backdrop at every scale */\nconst STARS = {obj:null};\n{")
edit("  scene.add(new THREE.Points(g, new THREE.PointsMaterial({color:0x9aa0c8, size:2.1, sizeAttenuation:false, transparent:true, opacity:0.75})));",
     "  STARS.obj = new THREE.Points(g, new THREE.PointsMaterial({color:0x9aa0c8, size:2.1, sizeAttenuation:false, transparent:true, opacity:0.75}));\n"
     "  scene.add(STARS.obj);")

# 5 · build the motion stations; check the two Suns agree
edit("const solarSystem = createSolarSystem(THREE, scene, camera);\n",
     "const solarSystem = createSolarSystem(THREE, scene, camera);\n"
     "/* stations 14-15: K⊕ and K_fix ride along as passengers (they colour, they do not steer) */\n"
     "const motion = createMotion(THREE, scene, camera, {\n"
     "  kfix: () => window.__kgLast || null,\n"
     "  earth: () => (EARTH.ok && EARTH.today) ? {k: EARTH.today.k_resid, regime: EARTH.regime} : null,\n"
     "});\n"
     "/* two independent Suns: JPL elements (station 13) vs the Meeus Sun that lights the globe */\n"
     "{ const jd = jdNow(), d = solarSystem.sunDirFromEarth(jd).angleTo(sunOf(jd).dir)/D2R;\n"
     "  solarSystem.setSunCheck(d);\n"
     "  if (d > 0.5) console.warn('solar model Sun vs globe Sun: ' + d.toFixed(2) + '° apart'); }\n")

# 6 · station 13 says what it now is; 14-15 join the rail
edit("  text:'Pull back beyond Earth to the eight planets and the Sun. The same live Earth sits inside a schematic orbital model, with distances compressed to make the whole system readable. Use the buttons above to return to the datacenter or the planet.',\n"
     "  fig:'<b>Flux Science</b> · Kepler orbits · <b class=\"hot\">schematic scale · illustrative phases</b>',",
     "  text:`Pull back beyond Earth to the eight planets and the Sun, each where JPL's orbital elements put it tonight, in the real ecliptic: tipped 23.4° to the globe's equator, the tilt that gives us seasons. The Sun drawn here and the Sun lighting the globe come from two independent formulas, and they point the same way. Distances are compressed so the whole system fits. Keep scrolling to see where all of it is going.`,\n"
     "  fig:'<b>JPL elements</b> · live positions · real ecliptic · <b class=\"hot\">compressed distances</b>',")
edit("  cam:{r:10800, tilt:.82, spin:.009, focus:0}, panel:'solar', globe:1, fac:0, solar:1});\n",
     "  cam:{r:10800, tilt:.82, spin:.009, focus:0}, panel:'solar', globe:1, fac:0, solar:1});\n"
     "STATIONS.push(...motion.stations);\n")

# 7 · panels + titles
edit("  if (kind === 'solar') return solarSystem.panel;\n",
     "  if (kind === 'solar') return solarSystem.panel;\n"
     "  if (kind === 'motion' || kind === 'galaxy') return motion.panel(kind);\n")
edit("solar:'Flux Science · solar context'};",
     "solar:'Flux Science · solar context', motion:'Where we are going · measured', galaxy:'The Milky Way · measured'};")

# 8 · blends
edit("let solarOp = 0, tSolar = 0;",
     "let solarOp = 0, tSolar = 0;\nlet motionOp = 0, tMotion = 0, galaxyOp = 0, tGalaxy = 0;")
edit("  tSolar = L(a.solar||0, b.solar||0);\n",
     "  tSolar = L(a.solar||0, b.solar||0);\n"
     "  tMotion = L(a.motion||0, b.motion||0); tGalaxy = L(a.galaxy||0, b.galaxy||0);\n")
edit("  solarOp += (tSolar - solarOp)*0.055;\n  globe.scale.setScalar(1 - solarOp*.90);\n",
     "  solarOp += (tSolar - solarOp)*0.055;\n"
     "  motionOp += (tMotion - motionOp)*0.055; galaxyOp += (tGalaxy - galaxyOp)*0.045;\n"
     "  globe.scale.setScalar(Math.max(1e-3, (1 - solarOp*.90)*(1 - motionOp)));\n"
     "  globe.visible = motionOp < 0.98;\n")

# 9 · per frame: one solar system at a time (the swap happens at the midpoint), stars follow the camera
edit("  solarSystem.update(solarOp, jd);\n",
     "  solarSystem.update(solarOp >= motionOp ? solarOp : 0, jd);\n"
     "  motion.update(motionOp > solarOp ? motionOp : 0, galaxyOp, jd, dt, theta, yaw);\n"
     "  if (STARS.obj) STARS.obj.position.copy(camera.position);\n")

# 10 · live K readings refresh the open panel; debug handle
edit("window.SIGIL_DC = {solar: solarSystem, ",
     "document.addEventListener('kgauge', () => { const s = STATIONS[curStation]; if (s && (s.key === 'motion' || s.key === 'galaxy')) refreshPanel(); });\n"
     "window.SIGIL_DC = {solar: solarSystem, motion, ")

bad = [(o[:70], s.count(o)) for o, _ in E if s.count(o) != 1]
if bad:
    sys.exit('REFUSED — anchors not found exactly once: %r' % bad)
for o, n in E:
    s = s.replace(o, n)
open(dst + '.tmp', 'w', encoding='utf-8').write(s)
os.replace(dst + '.tmp', dst)
print('patched %d anchors → %s (%d bytes)' % (len(E), dst, len(s.encode())))
