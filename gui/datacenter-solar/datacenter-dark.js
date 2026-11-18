// datacenter-dark.js — the mass, the dark matter and the dark energy behind stations 15–16 of the
// SIGIL datacenter (2026-11-18). Pure functions, no 3D library, no network. Every input is a
// published measurement or a published model, cited in DSRC; every output is computed here in
// plain arithmetic, so the page can show its working. Tested from the command line before it
// reaches the page (sigil-scratch/sigil-dark-andromeda-1118/test-dark.mjs).
//
// Units inside: kpc, km/s, solar masses, Myr. G_K turns M☉/kpc into (km/s)².
import {MEAS, KPC_KM, galVec, galToEq, eqToGal, unit, norm, sub, scale, dot, D2R, R2D, motionBudget}
  from '/datacenter-sky.js?v=20261117-1';

export const DSRC = {
  gala:    {short:'gala MilkyWayPotential2022', cite:'Price-Whelan et al., gala: MilkyWayPotential (version 2), fitted to Milky Way measurements from 10 pc to ~150 kpc', url:'https://gala-astro.readthedocs.io/en/latest/supporting/define-milky-way-model.html'},
  dias:    {short:'Dias et al. 2019',   cite:'Dias, Monteiro, Lépine & Barros 2019, MNRAS 486, 5726: spiral pattern speed from Gaia DR2 open clusters', url:'https://arxiv.org/abs/1905.08133'},
  clarke:  {short:'Clarke & Gerhard 2022', cite:'Clarke & Gerhard 2022, MNRAS 512, 2171: bar pattern speed from VIRAC + Gaia', url:'https://arxiv.org/abs/2107.10875'},
  alphag:  {short:'ALPHA-g 2023',       cite:'Anderson et al. (ALPHA collaboration) 2023, Nature 621, 716: the effect of gravity on antihydrogen', url:'https://www.nature.com/articles/s41586-023-06527-1'},
  planck6: {short:'Planck 2018 VI',     cite:'Planck Collaboration 2020, A&A 641, A6: H0 = 67.4 ± 0.5 km/s/Mpc, Ωm = 0.315 ± 0.007', url:'https://arxiv.org/abs/1807.06209'},
  vdm2:    {short:'van der Marel et al. 2012 II', cite:'van der Marel et al. 2012, ApJ 753, 8: M31 radial velocity −109.3 ± 4.4 km/s, Local Group mass (3.17 ± 0.57)×10¹² M☉', url:'https://arxiv.org/abs/1205.6864'},
  vdm3:    {short:'van der Marel et al. 2012 III', cite:'van der Marel et al. 2012, ApJ 753, 9: first pericentre in 3.87 Gyr, merger in 5.86 Gyr', url:'https://arxiv.org/abs/1205.6865'},
  sawala:  {short:'Sawala et al. 2025', cite:'Sawala et al. 2025, Nature Astronomy: a merger within 10 Gyr is about even odds', url:'https://esahubble.org/news/heic2508/'},
  chemin:  {short:'Chemin et al. 2009', cite:'Chemin, Carignan & Foster 2009, ApJ 705, 1395: M31 dynamical mass (4.7 ± 0.5)×10¹¹ M☉ inside 38 kpc, dark matter ≈ 4× the baryons there; approaching side SW', url:'https://arxiv.org/abs/0909.3846'},
  bender:  {short:'Bender et al. 2005', cite:'Bender et al. 2005, ApJ 631, 280: M31* = 1.4 (1.1–2.3) × 10⁸ M☉ (HST STIS)', url:'https://arxiv.org/abs/astro-ph/0509839'},
  parker:  {short:'Guinness / NASA',     cite:'Parker Solar Probe 192.22 km/s relative to the Sun, 24 Dec 2024 (record)', url:'https://www.guinnessworldrecords.com/world-records/66135-fastest-spacecraft-speed'},
};

export const DM = {
  /* gala MilkyWayPotential2022 (source read 2026-11-18): Hernquist nucleus + bulge, an exponential
     disk (h_R 2.6 kpc; gala uses three Miyamoto–Nagai disks for its 0.3 kpc thickness, drawn here
     as a razor-thin Freeman disk), and an NFW halo whose 'm' is the scale mass */
  nucl:  {m: 1.8142e9,  c: 0.0688867},
  bulge: {m: 5e9,       c: 1.0},
  disk:  {m: 4.7717e10, Rd: 2.6},
  halo:  {m: 5.5427e11, rs: 15.626},
  OMEGA_SPIRAL: 28.2, OMEGA_SPIRAL_ERR: 2.1,      // km/s/kpc (Dias 2019)
  OMEGA_BAR: 33.29,   OMEGA_BAR_ERR: 1.81,         // km/s/kpc (Clarke & Gerhard 2022)
  ALPHA_G: {a: 0.75, statSyst: 0.13, sim: 0.16},   // antihydrogen's fall in units of g (ALPHA-g 2023)
  H0: 67.4, Om: 0.315, AGE_GYR: 13.8,              // Planck 2018; flat, so Ω_Λ = 1 − Ωm
  M_LG: 3.17e12, M_LG_ERR: 0.57e12,                // Local Group mass (van der Marel 2012 II)
  D_M31: 770,                                      // kpc, the distance van der Marel 2012 adopt
  VRAD_M31: -109.3,                                // km/s, M31 relative to the Milky Way
  M31_MDYN: 4.7e11, M31_RDYN: 38, M31_DM_TO_BARY: 4, // Chemin 2009
  M31_BH: 1.4e8, SGRA_BH: 4.3e6,                   // Bender 2005; Sgr A* ≈ 4.3 million (GRAVITY, rounded)
  M31_PA: 38, M31_INC: 77,                         // disc position angle and inclination, degrees
  T_PASS_VDM: 3.87, T_MERGE_VDM: 5.86,             // Gyr (van der Marel 2012 III)
  V_VOYAGER: 16.985, V_PARKER: 192.22,             // km/s relative to the Sun
};

/* ── units ─────────────────────────────────────────────────────────────────────────────── */
export const G_K = MEAS.G * MEAS.Msun / (KPC_KM * 1e3) / 1e6;     // 4.3009e-6 kpc (km/s)² / M☉
export const KMS_KPC_PER_MYR = 3.15576e13 / KPC_KM;               // 1 km/s/kpc = 1.0227e-3 rad/Myr
export const KPC_PER_GYR = 3.15576e16 / KPC_KM;                   // 1 km/s for 1 Gyr = 1.0227 kpc
const GEV = 1.602176634e-10, CM_PER_KPC = KPC_KM * 1e5;
export const GEVCM3_PER_MSUN_KPC3 = MEAS.Msun * MEAS.c**2 / GEV / CM_PER_KPC**3;

/* ── Bessel functions for the exponential disk (Abramowitz & Stegun 9.8.1–9.8.8) ───────── */
function I0(x) { const a = Math.abs(x);
  if (a < 3.75) { const t = (x/3.75)**2; return 1 + t*(3.5156229 + t*(3.0899424 + t*(1.2067492 + t*(0.2659732 + t*(0.0360768 + t*0.0045813))))); }
  const t = 3.75/a; return Math.exp(a)/Math.sqrt(a)*(0.39894228 + t*(0.01328592 + t*(0.00225319 + t*(-0.00157565 + t*(0.00916281
    + t*(-0.02057706 + t*(0.02635537 + t*(-0.01647633 + t*0.00392377))))))));
}
function I1(x) { const a = Math.abs(x); let r;
  if (a < 3.75) { const t = (x/3.75)**2; r = a*(0.5 + t*(0.87890594 + t*(0.51498869 + t*(0.15084934 + t*(0.02658733 + t*(0.00301532 + t*0.00032411)))))); }
  else { const t = 3.75/a; r = 0.02282967 + t*(-0.02895312 + t*(0.01787654 - t*0.00420059));
    r = 0.39894228 + t*(-0.03988024 + t*(-0.00362018 + t*(0.00163801 + t*(-0.01031555 + t*r))));
    r *= Math.exp(a)/Math.sqrt(a); }
  return x < 0 ? -r : r;
}
function K0(x) {
  if (x <= 2) { const t = x*x/4; return -Math.log(x/2)*I0(x) + (-0.57721566 + t*(0.42278420 + t*(0.23069756 + t*(0.03488590 + t*(0.00262698 + t*(0.00010750 + t*0.0000074)))))); }
  const t = 2/x; return Math.exp(-x)/Math.sqrt(x)*(1.25331414 + t*(-0.07832358 + t*(0.02189568 + t*(-0.01062446 + t*(0.00587872 + t*(-0.00251540 + t*0.00053208))))));
}
function K1(x) {
  if (x <= 2) { const t = x*x/4; return Math.log(x/2)*I1(x) + (1/x)*(1 + t*(0.15443144 + t*(-0.67278579 + t*(-0.18156897 + t*(-0.01919402 + t*(-0.00110404 - t*0.00004686)))))); }
  const t = 2/x; return Math.exp(-x)/Math.sqrt(x)*(1.25331414 + t*(0.23498619 + t*(-0.03655620 + t*(0.01504268 + t*(-0.00780353 + t*(0.00325614 - t*0.00068245))))));
}
export const bessel = {I0, I1, K0, K1};

/* ── the Milky Way's rotation curve, part by part ─────────────────────────────────────── */
const hern2 = (p, r) => G_K*p.m*r/(r + p.c)**2;
const nfwM = (p, r) => { const x = r/p.rs; return p.m*(Math.log(1 + x) - x/(1 + x)); };
function disk2(p, R) {                                    // Freeman 1970: razor-thin exponential disk
  const y = Math.max(1e-6, R/(2*p.Rd)), S0 = p.m/(2*Math.PI*p.Rd**2);
  return 4*Math.PI*G_K*S0*p.Rd*y*y*(I0(y)*K0(y) - I1(y)*K1(y));
}
export function vParts(R, halo = DM.halo) {
  const nucl = hern2(DM.nucl, R), bulge = hern2(DM.bulge, R), disk = disk2(DM.disk, R), dark = G_K*nfwM(halo, R)/R;
  const bary = nucl + bulge + disk;
  return {vNucl: Math.sqrt(nucl), vBulge: Math.sqrt(bulge), vDisk: Math.sqrt(disk), vBary: Math.sqrt(bary),
          vDark: Math.sqrt(dark), vTot: Math.sqrt(bary + dark), darkShare: dark/(bary + dark)};
}
function phi(R, halo) {                                   // the potential in the plane, (km/s)²
  const y = R/(2*DM.disk.Rd), S0 = DM.disk.m/(2*Math.PI*DM.disk.Rd**2);
  const disk = -Math.PI*G_K*S0*R*(I0(y)*K1(y) - I1(y)*K0(y));
  return -G_K*DM.nucl.m/(R + DM.nucl.c) - G_K*DM.bulge.m/(R + DM.bulge.c) + disk - G_K*halo.m*Math.log(1 + R/halo.rs)/R;
}

/* ── Andromeda's fall: a head-on two-body orbit, with and without dark energy ────────────
   r'' = −G·M/r² + Ω_Λ·H0²·r (the second term is the cosmological constant's push).
   Time unit = kpc/(km/s) = 0.9778 Gyr, so velocities stay in km/s and distances in kpc. */
const T_UNIT_GYR = KPC_KM / 3.15576e16;
function fall(r0, v0, M, lam, dir, stop) {
  const acc = r => -G_K*M/(r*r) + lam*r;
  let r = r0, v = v0, t = 0;
  for (let n = 0; n < 2e6; n++) {
    const h = dir*Math.min(0.02, 0.002*r/Math.max(1, Math.abs(v)));   // shorter steps where it is fast
    const k1v = acc(r), k1r = v;
    const k2v = acc(r + .5*h*k1r), k2r = v + .5*h*k1v;
    const k3v = acc(r + .5*h*k2r), k3r = v + .5*h*k2v;
    const k4v = acc(r + h*k3r), k4r = v + h*k3v;
    r += h*(k1r + 2*k2r + 2*k3r + k4r)/6; v += h*(k1v + 2*k2v + 2*k3v + k4v)/6; t += h;
    const s = stop(r, v, t); if (s) return {r, v, tGyr: Math.abs(t)*T_UNIT_GYR};
  }
  return {r, v, tGyr: Infinity};
}

/* the timing argument (Kahn & Woltjer 1959): which mass makes the two galaxies, flung apart by
   the Big Bang, turn round and arrive at today's distance and speed after exactly the age of
   the universe? Bisection on M; the age is found by running time backwards to r → 0. */
function timingMass(r0, v0, lam) {
  const ageOf = M => fall(r0, v0, M, lam, -1, (r, v) => r < 0.5 || r > 1e5).tGyr;
  let lo = 1e11, hi = 1e14;
  for (let i = 0; i < 60; i++) { const mid = Math.sqrt(lo*hi); if (ageOf(mid) > DM.AGE_GYR) lo = mid; else hi = mid; }
  return Math.sqrt(lo*hi);
}

/* ── everything the stations print, in one place ─────────────────────────────────────── */
export function darkBudget() {
  const B = motionBudget();
  const R0 = MEAS.R0, theta0 = B.theta0;
  /* 1 · the published model at the Sun, then the halo re-weighed to OUR measured Θ0 */
  const pub = vParts(R0);
  const xs = R0/DM.halo.rs, f = Math.log(1 + xs) - xs/(1 + xs);
  const needDark2 = theta0**2 - pub.vBary**2;
  const halo = {m: needDark2*R0/(G_K*f), rs: DM.halo.rs};
  const at = R => vParts(R, halo);
  const sun = at(R0);
  const curve = [2, 4, 6, R0, 10, 12, 15, 20, 25].map(R => ({R, ...at(R)}));
  const rhoDM = halo.m/(4*Math.PI*halo.rs**3)/(xs*(1 + xs)**2);           // M☉/kpc³ at the Sun
  const H0 = DM.H0/1000, OL = 1 - DM.Om;                                     // km/s/kpc
  const rhoCrit = 3*H0*H0/(8*Math.PI*G_K);                                   // M☉/kpc³
  let lo = 50, hi = 1000;                                                    // R200: mean density = 200 ρcrit
  for (let i = 0; i < 80; i++) { const mid = (lo + hi)/2, Mbar = nfwM(halo, mid) + DM.nucl.m + DM.bulge.m + DM.disk.m;
    if (Mbar/(4/3*Math.PI*mid**3) > 200*rhoCrit) lo = mid; else hi = mid; }
  const R200 = lo, M200 = nfwM(halo, R200) + DM.nucl.m + DM.bulge.m + DM.disk.m;
  const baryons = DM.nucl.m + DM.bulge.m + DM.disk.m;
  const vEsc = Math.sqrt(-2*phi(R0, halo));
  const wit = {R: 15, vReal: at(15).vTot, vSeen: at(15).vBary};

  /* 2 · antimatter: does it fall up? (the only way "anti-gravity" could stand in for both) */
  const ag = DM.ALPHA_G, agSig = Math.hypot(ag.statSyst, ag.sim);
  const antigravity = {a: ag.a, sigma: agSig, upExcludedSigma: (ag.a + 1)/agSig};

  /* 3 · Andromeda and the Local Group, with dark energy */
  const m31Helio = scale(galVec(MEAS.lM31, MEAS.bM31), DM.D_M31);
  const m31Gal = sub(m31Helio, [R0, 0, 0]);                                  // from the Galactic centre
  const r0 = norm(m31Gal), v0 = DM.VRAD_M31;
  const lam = OL*H0*H0;                                                      // (km/s/kpc)²
  const pull = G_K*DM.M_LG/(r0*r0), push = lam*r0;
  const rZG = Math.cbrt(G_K*DM.M_LG/lam);                                    // where the push equals the pull
  const passAt = 25;                                                         // kpc: "first close pass"
  const pass = fall(r0, v0, DM.M_LG, lam, 1, r => r < passAt).tGyr;
  const passNoDE = fall(r0, v0, DM.M_LG, 0, 1, r => r < passAt).tGyr;
  const mTiming = timingMass(r0, v0, lam), mTimingNoDE = timingMass(r0, v0, 0);
  const m31Bary = DM.M31_MDYN/(1 + DM.M31_DM_TO_BARY);
  const seenLG = baryons + m31Bary;
  const vM31 = Math.sqrt(G_K*DM.M31_MDYN/DM.M31_RDYN);
  /* a coasting ship (no gravity, no Andromeda motion) vs the real fall */
  const eta = v => r0/(v*KPC_PER_GYR);                                       // Gyr
  const ships = {voyager: {v: DM.V_VOYAGER, gyr: eta(DM.V_VOYAGER)}, parker: {v: DM.V_PARKER, gyr: eta(DM.V_PARKER)},
                 lightMyr: r0*KPC_KM/(MEAS.c/1000)/3.15576e13};

  /* M31's spin: near side north-west (Henderson 1979), approaching side south-west (Chemin 2009),
     major axis at position angle 38°, inclination 77°. The in-disc minor axis toward the NW leans
     toward us; a star on the SW major axis moves along it toward us; L = r × v = q × m. */
  const n = galToEq(unit(galVec(MEAS.lM31, MEAS.bM31)));                    // line of sight, equatorial
  const E = unit([-n[1], n[0], 0]), N = [-n[2]*E[1], n[2]*E[0], n[0]*E[1] - n[1]*E[0]];
  const pa = DM.M31_PA*D2R, inc = DM.M31_INC*D2R, nw = (DM.M31_PA + 270)*D2R;
  const major = [0, 1, 2].map(k => Math.sin(pa)*E[k] + Math.cos(pa)*N[k]);
  const minorSky = [0, 1, 2].map(k => Math.sin(nw)*E[k] + Math.cos(nw)*N[k]);
  const q = [0, 1, 2].map(k => Math.cos(inc)*minorSky[k] - Math.sin(inc)*n[k]);
  const Leq = [q[1]*major[2] - q[2]*major[1], q[2]*major[0] - q[0]*major[2], q[0]*major[1] - q[1]*major[0]];
  const m31Spin = unit(eqToGal(Leq));
  const mwSpin = [0, 0, -1];                                                  // clockwise seen from the north pole
  const spinAngle = Math.acos(Math.max(-1, Math.min(1, dot(m31Spin, mwSpin))))*R2D;

  return {
    R0, theta0, pub, sun, halo, haloScale: halo.m/DM.halo.m, curve, wit, baryons, vEsc,
    rhoDM, rhoDMGeV: rhoDM*GEVCM3_PER_MSUN_KPC3, R200, M200, darkShareSun: sun.darkShare,
    galYearModelMyr: 2*Math.PI*R0/sun.vTot/KMS_KPC_PER_MYR,
    antigravity,
    m31: {helio: m31Helio, gal: m31Gal, r0, v0, spin: m31Spin, spinAngle, vFlat: vM31, bary: m31Bary},
    lg: {lam, OL, pull, push, ratio: push/pull, rZG, pass, passNoDE, deDelayMyr: (pass - passNoDE)*1000,
         mTiming, mTimingNoDE, seen: seenLG, darkShare: 1 - seenLG/DM.M_LG},
    ships,
  };
}

/* angular speed (rad/Myr) of a circular orbit at radius R (kpc) in the re-weighed model */
export function omegaOf(R, halo, baryonsOnly = false) {
  const p = vParts(R, halo); return (baryonsOnly ? p.vBary : p.vTot)/R*KMS_KPC_PER_MYR;
}
/* the radial fall again, sampled for the animation: [{tGyr, r}] from now to the first pass */
export function fallTrack(r0, v0, steps = 240) {
  const H0 = DM.H0/1000, lam = (1 - DM.Om)*H0*H0, out = [{t: 0, r: r0}];
  let last = 0;
  fall(r0, v0, DM.M_LG, lam, 1, (r, v, t) => { const tg = t*T_UNIT_GYR;
    if (tg - last > 0.02) { out.push({t: tg, r}); last = tg; } return r < 25; });
  return out;
}
