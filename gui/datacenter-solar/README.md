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
