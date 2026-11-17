# sigilgraph.org front page: "Where we're going" band (2026-11-17)

Viktor: "make the corkscrew animation also show on the front page".

Station 14 of `/datacenter.html` (the planets' corkscrew around the Sun's line of travel through the
Milky Way) now also runs on the front page, in a band between the launch countdown and the React app.

| file (served path) | what it is |
|---|---|
| `/corkscrew.html` | station 14 on its own page: the SAME `datacenter-motion.js` + `datacenter-sky.js`, own renderer, camera at station 14's tilt, closer (4,400 vs 6,300) and aimed one drawn year behind the Sun |
| `/assets/corkscrew.css` | the band's styles; every selector starts `.sg-ck`; hides the floating globe card (`#sig-dc`) while the band is on screen |
| `/sigil-corkscrew-frontpage.mjs` | re-reads the band's numbers from `datacenter-sky.js` (tested maths) and keeps K⊕ + K_fix current |
| `index.live.html` | the live front page AFTER the patch (no other git copy of it exists) |
| `patch-index-corkscrew-1117.py` | exact-anchor patch: stylesheet link, static `<section data-sg-ck>` above `#root`, module script |
| `behave.mjs` | Playwright test: runs on screen, stops off screen, resumes, reduced-motion still frame, card hand-off |

Why an iframe: the motion module places its labels by `innerWidth`/`innerHeight`. Inside a frame the
window IS the frame, so the module runs unchanged, and none of its CSS can leak into the React app.

Cost: `loading="lazy"`; the loop stops when the frame is off screen (an IntersectionObserver inside a
frame measures against the top page's viewport) or the tab is hidden; reduced-motion / save-data =
one still frame, refreshed every 20 s for the gauges.

Honesty: directions and speeds are published measurements (see datacenter-sky.js SRC); forward motion
drawn ~30x slower than true, radii compressed a^0.45. K⊕ colours Earth's path, K_fix is the arc round
the Sun: they colour, they steer nothing.

Rollback: restore `index.html.bak-corkscrew-20261117-235952` beside the live file (the three new files
can stay, nothing references them then).
