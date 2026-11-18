SIGIL datacenter, stations 13-15 (sigilgraph.org/datacenter.html). v2 2026-11-17, v1 2026-11-05.

Deploy ONLY to /home/orobit/sigilgraph-org-site/ (a SIGIL surface, never quillon.xyz). Keep a copy of
the previous datacenter.html. Patch the live page with patch-datacenter-1117.py (exact anchors, refuses
on any miss, temp file + rename) instead of copying this datacenter.html over it.

Files
  datacenter-sky.js      pure sky arithmetic, no 3D: frames (ICRS/ecliptic/galactic, Hipparcos matrix),
                         JPL approximate planet elements (Standish, 1800-2050), and the motion budget.
  datacenter-solar2.js   station 13: planets where JPL puts them tonight, real ecliptic in the globe's
                         equatorial sky frame. Measures its Sun against the page's Meeus Sun (0.09 deg).
  datacenter-motion.js   stations 14-15: the corkscrew (planets' paths in the Galaxy's frame, plane tipped
                         60.6 deg to the line of travel, forward drawn 30x slower than true) and the Milky Way
                         (schematic disk, measured R0, rotation sense, speeds, directions).
  datacenter-solar.js    v1, kept: older previews still import it.
  test-sky.mjs           node test-sky.mjs ./datacenter-sky.js   (21 checks; needs "type":"module" beside it)

Measured inputs: Planck 2018 dipole 369.82 km/s (l 264.021, b 48.253); Schonrich+ 2010 (U,V,W) =
(11.1, 12.24, 7.25) km/s; Reid & Brunthaler 2020 Sgr A* 6.411 mas/yr; GRAVITY 2021 R0 = 8.275 kpc;
Kogut+ 1993 Local Group 627 +/- 22 km/s (l 276, b 30); van der Marel+ 2012 M31 closing 109.3 km/s;
Sawala+ 2025 merger odds; CODATA 2022 G, c (flux_science_codata). Derived: Sun round the centre 251.8 km/s
toward Cygnus, Milky Way vs CMB 565.6 km/s toward Hydra (9.1 deg from Kogut's Local Group), galactic year
212.5 Myr.

K gauges ride along and steer nothing: K-earth (window EARTH, /v1/earth) colours Earth's corkscrew;
K_fix (kgauge.js -> window.__kgLast) is the arc round the Sun, clockwise from the top on [0, 2pi], ladder
ticks at 1 and 3.

## 2026-11-18 — moving stars, dark matter, dark energy, Andromeda (station 16)

Viktor: "use latest anti gravity to also calculate dark matter and dark energy to make the galaxy stars
movement also focus on the blackhole a little in andromeda" + "make some fun with spaceships when they
arrive in the animation but also a little serious".

- `datacenter-dark.js` (pure maths, `node test-dark.mjs` = 35 checks; `hooks.mjs` maps the page's
  absolute imports onto the files): gala MilkyWayPotential2022 (nucleus + bulge + exponential disk +
  NFW halo, read from gala's source), halo re-weighed ×1.18 to our Θ0 = 239.2 km/s; local dark matter
  0.42 GeV/cm³; M200 1.23×10¹²; escape speed 592 km/s; visible-only speed at 15 kpc 134 vs 228 km/s.
  ALPHA-g (0.75 ± 0.21 g): antimatter falling UP excluded at 8.5σ, so anti-gravity cannot stand in for
  the dark halo. Andromeda: head-on fall with Planck Λ — first pass 3.60 Gyr (vdM 2012 N-body 3.87),
  dark energy's push 10.6 % of the pull today, delays the pass 44 Myr, zero-gravity radius 1.64 Mpc;
  timing mass 4.78×10¹² (vdM 2012: 4.93 ± 1.63), 95 % of the Local Group dark. M31* 1.4×10⁸ (Bender 2005).
- `datacenter-motion.js`: stars orbit on the GPU (shader) at the model's Ω(R); bar rigid at 33.29,
  arms = young stars born at pattern speed 28.2 (Dias 2019) that drift and fade in 15 Myr; two witness
  dots at 15 kpc; station 16: M31 at its true place and tilt (spin inferred from near side NW +
  approaching side SW), the computed fall at 1 Gyr / 6 s, zoom following the pair, gravity and dark-energy
  arrows (push shrinks as they close), ships SIGIL-1 (Parker 192.22 km/s) and SIGIL-2 (Voyager 16.985
  km/s) coasting — SIGIL-1 meets Andromeda at ~2.4 Gyr and circles M31*; SIGIL-2 reaches 8 % by the pass.
  Panel says the serious part: no probe can leave the Milky Way (592 km/s needed).
- `patch-datacenter-1118.py`: 9 exact anchors (blend, button, panel, title, update arg).
