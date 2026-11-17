// datacenter-sky.js — the sky's own arithmetic for the SIGIL datacenter (stations 13–15).
// Pure functions, no 3D library, no network: every number below is either a published
// measurement (cited where it is defined) or derived from those in plain arithmetic, so the
// page can show its working. Tested from the command line before it reaches the page
// (sigil-scratch/sigil-solar-motion-1117/test-sky.mjs).

export const D2R = Math.PI / 180, R2D = 180 / Math.PI;

/* ── frames ──────────────────────────────────────────────────────────────────────────────
   equatorial (ICRS/J2000): x → RA 0°, z → celestial north pole
   ecliptic (J2000):        x → vernal equinox, z → north ecliptic pole
   galactic:                x → Galactic centre (l 0°), y → l 90° (the way the disk turns
                            at the Sun), z → north Galactic pole                          */
export const EPS_J2000 = 23.4392911 * D2R;            // obliquity at J2000 (IAU 1976, Meeus 22.2)
/* ICRS → galactic rotation, Hipparcos catalogue (ESA SP-1200, vol. 1, §1.5.3): g = A·e */
export const A_G = [
  [-0.0548755604162154, -0.8734370902348850, -0.4838350155487132],
  [ 0.4941094278755837, -0.4448296299600112,  0.7469822444972189],
  [-0.8676661490190047, -0.1980763734312015,  0.4559837761750669],
];
const ce = Math.cos(EPS_J2000), se = Math.sin(EPS_J2000);
export const dot = (a, b) => a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
export const norm = a => Math.hypot(a[0], a[1], a[2]);
export const unit = a => { const n = norm(a); return [a[0]/n, a[1]/n, a[2]/n]; };
export const add = (a, b) => [a[0]+b[0], a[1]+b[1], a[2]+b[2]];
export const sub = (a, b) => [a[0]-b[0], a[1]-b[1], a[2]-b[2]];
export const scale = (a, s) => [a[0]*s, a[1]*s, a[2]*s];
export const angleDeg = (a, b) => Math.acos(Math.max(-1, Math.min(1, dot(unit(a), unit(b))))) * R2D;

export const galVec = (lDeg, bDeg) => {
  const l = lDeg * D2R, b = bDeg * D2R;
  return [Math.cos(b)*Math.cos(l), Math.cos(b)*Math.sin(l), Math.sin(b)];
};
export const eqToGal = e => A_G.map(r => dot(r, e));
export const galToEq = g => [0, 1, 2].map(j => A_G[0][j]*g[0] + A_G[1][j]*g[1] + A_G[2][j]*g[2]);
export const eclToEq = c => [c[0], ce*c[1] - se*c[2], se*c[1] + ce*c[2]];
export const eqToEcl = e => [e[0], ce*e[1] + se*e[2], -se*e[1] + ce*e[2]];
export const eclToGal = c => eqToGal(eclToEq(c));
/* longitude 0..360 and latitude, in degrees, of any direction vector */
export const lonLat = v => {
  const n = norm(v); let lon = Math.atan2(v[1], v[0]) * R2D; if (lon < 0) lon += 360;
  return {lon, lat: Math.asin(v[2]/n) * R2D};
};
export const galLB = g => { const {lon, lat} = lonLat(g); return {l: lon, b: lat}; };
export const raDec = e => { const {lon, lat} = lonLat(e); return {ra: lon, dec: lat}; };
export const fmtRA = raDeg => { const h = raDeg / 15, hh = Math.floor(h), mm = Math.round((h - hh) * 60);
  return mm === 60 ? `${(hh+1)%24}h00m` : `${hh}h${String(mm).padStart(2,'0')}m`; };

/* ── the planets: JPL "Keplerian Elements for Approximate Positions of the Major Planets"
   (E. M. Standish, Table 1, valid 1800–2050). [a AU, e, I°, L°, ϖ°, Ω°] and rates per
   Julian century. "Earth" is the Earth–Moon barycentre. Inclinations are kept, so the
   planets sit slightly above and below the ecliptic, as they do.                         */
export const PLANETS = [
  ['Mercury', [0.38709927, 0.20563593,  7.00497902, 252.25032350,  77.45779628,  48.33076593],
              [0.00000037, 0.00001906, -0.00594749, 149472.67411175, 0.16047689, -0.12534081]],
  ['Venus',   [0.72333566, 0.00677672,  3.39467605, 181.97909950, 131.60246718,  76.67984255],
              [0.00000390,-0.00004107, -0.00078890, 58517.81538729, 0.00268329, -0.27769418]],
  ['Earth',   [1.00000261, 0.01671123, -0.00001531, 100.46457166, 102.93768193,   0.0],
              [0.00000562,-0.00004392, -0.01294668, 35999.37244981, 0.32327364,   0.0]],
  ['Mars',    [1.52371034, 0.09339410,  1.84969142,  -4.55343205, -23.94362959,  49.55953891],
              [0.00001847, 0.00007882, -0.00813131, 19140.30268499, 0.44441088, -0.29257343]],
  ['Jupiter', [5.20288700, 0.04838624,  1.30439695,  34.39644051,  14.72847983, 100.47390909],
              [-0.00011607,-0.00013253,-0.00183714, 3034.74612775, 0.21252668,  0.20469106]],
  ['Saturn',  [9.53667594, 0.05386179,  2.48599187,  49.95424423,  92.59887831, 113.66242448],
              [-0.00125060,-0.00050991, 0.00193609, 1222.49362201,-0.41897216, -0.28867794]],
  ['Uranus',  [19.18916464,0.04725744,  0.77263783, 313.23810451, 170.95427630,  74.01692503],
              [-0.00196176,-0.00004397,-0.00242939, 428.48202785, 0.40805281,  0.04240589]],
  ['Neptune', [30.06992276,0.00859048,  1.77004347, -55.12002969,  44.96476227, 131.78422574],
              [0.00026291, 0.00005105,  0.00035372, 218.45945325,-0.32241464, -0.00508664]],
];
/* heliocentric J2000-ecliptic position [x, y, z] in AU at Julian date jd (TT ≈ UT here:
   the 69 s difference moves Mercury by 0.0003°) */
export function helio(jd, el, rate) {
  const T = (jd - 2451545.0) / 36525;
  const [a, e, I, L, wbar, Om] = el.map((v, i) => v + rate[i]*T);
  let M = ((L - wbar) % 360 + 540) % 360 - 180;           // mean anomaly, −180..180
  M *= D2R;
  let E = M + e*Math.sin(M);
  for (let k = 0; k < 8; k++) E -= (E - e*Math.sin(E) - M) / (1 - e*Math.cos(E));
  const xp = a*(Math.cos(E) - e), yp = a*Math.sqrt(1 - e*e)*Math.sin(E);
  const w = (wbar - Om)*D2R, O = Om*D2R, i = I*D2R;
  const cw = Math.cos(w), sw = Math.sin(w), cO = Math.cos(O), sO = Math.sin(O), ci = Math.cos(i), si = Math.sin(i);
  return [(cw*cO - sw*sO*ci)*xp + (-sw*cO - cw*sO*ci)*yp,
          (cw*sO + sw*cO*ci)*xp + (-sw*sO + cw*cO*ci)*yp,
          (sw*si)*xp + (cw*si)*yp];
}
export const planetsAt = jd => PLANETS.map(([name, el, rate]) => ({name, a: el[0], pos: helio(jd, el, rate)}));

/* ── the motions, every one a published measurement ─────────────────────────────────── */
export const SRC = {
  planck:    {short:'Planck 2018',               cite:'Planck Collaboration 2020, A&A 641, A1 (Planck 2018 I), Table 3', url:'https://arxiv.org/abs/1807.06205'},
  schonrich: {short:'Schönrich et al. 2010',     cite:'Schönrich, Binney & Dehnen 2010, MNRAS 403, 1829', url:'https://arxiv.org/abs/0912.3693'},
  sgra:      {short:'Reid & Brunthaler 2020',    cite:'Reid & Brunthaler 2020, ApJ 892, 39 (VLBA, 18 years of Sgr A*)', url:'https://arxiv.org/abs/2001.04386'},
  gravity:   {short:'GRAVITY 2021',              cite:'GRAVITY Collaboration 2021, A&A 647, A59', url:'https://www.aanda.org/articles/aa/abs/2021/03/aa40208-20/aa40208-20.html'},
  kogut:     {short:'Kogut et al. 1993',         cite:'Kogut et al. 1993, ApJ 419, 1 (COBE DMR)', url:'https://arxiv.org/abs/astro-ph/9312056'},
  m31:       {short:'van der Marel et al. 2012',  cite:'van der Marel et al. 2012, ApJ 753, 8 (M31 velocity vector II)', url:'https://arxiv.org/abs/1205.6864'},
  sawala:    {short:'Sawala et al. 2025',        cite:'Sawala et al. 2025, Nature Astronomy, "No certainty of a Milky Way–Andromeda collision"', url:'https://esahubble.org/news/heic2508/'},
  jpl:       {short:'JPL approximate elements',  cite:'Standish, JPL Solar System Dynamics, Table 1 (1800–2050)', url:'https://ssd.jpl.nasa.gov/planets/approx_pos.html'},
  codata:    {short:'CODATA 2022 (flux-science)', cite:'G and c from the BLAKE3-pinned NIST tables in flux-science', url:'https://physics.nist.gov/cuu/Constants/'},
};
export const MEAS = {
  vCMB: 369.82, lCMB: 264.021, bCMB: 48.253,     // Sun vs the CMB rest frame (Planck 2018)
  U: 11.1, V: 12.24, W: 7.25,                     // Sun vs the local standard of rest, km/s (Schönrich 2010)
  muSgrA: 6.411,                                  // Sgr A* apparent motion along the plane, mas/yr (Reid & Brunthaler 2020)
  R0: 8.275,                                      // Sun → Galactic centre, kpc (GRAVITY 2021)
  vLG: 627, vLGerr: 22, lLG: 276, bLG: 30,        // Local Group vs CMB (Kogut 1993)
  vM31: 109.3, lM31: 121.1744, bM31: -21.5729,    // Andromeda closing speed (van der Marel 2012); M31 position
  G: 6.6743e-11, c: 299792458,                    // CODATA 2022 (flux_science_codata, identical to 2018)
  Msun: 1.98847e30, AU: 149597870700,             // IAU 2015 nominal mass; IAU 2012 au
};
export const KM_S_PER_AU_YR = 149597870.7 / (365.25 * 86400);   // 4.740470 km/s: 1 mas/yr at 1 kpc
export const KPC_KM = 3.0856775814913673e16, LY_PER_KPC = 3261.563777;

/* one place where every speed and direction the page shows is computed */
export function motionBudget() {
  const m = MEAS;
  const vTan = KM_S_PER_AU_YR * m.muSgrA * m.R0;   // Θ0 + V⊙ = the Sun's speed around the centre
  const theta0 = vTan - m.V;                        // the local circular speed (LSR)
  const vGal = [m.U, vTan, m.W];                    // Sun relative to the Galactic centre, galactic xyz
  const vLSR = [m.U, m.V, m.W];
  const vCMB = scale(galVec(m.lCMB, m.bCMB), m.vCMB);
  const vMW = sub(vCMB, vGal);                      // the Galactic centre vs the CMB: derived, not measured
  const vLG = scale(galVec(m.lLG, m.bLG), m.vLG);
  const nep = eclToGal([0, 0, 1]);                  // north ecliptic pole, galactic xyz
  const ncp = eqToGal([0, 0, 1]);                   // north celestial pole
  const vEarth = Math.sqrt(m.G*m.Msun/m.AU) / 1000; // mean orbital speed, vis-viva at 1 au
  const galYearMyr = 2*Math.PI*m.R0*KPC_KM / theta0 / (365.25*86400) / 1e6;
  const dir = v => { const g = galLB(v), q = raDec(galToEq(unit(v))); return {speed: norm(v), l: g.l, b: g.b, ra: q.ra, dec: q.dec}; };
  return {
    vTan, theta0, vEarth, galYearMyr,
    vGal: dir(vGal), vLSR: dir(vLSR), vCMB: dir(vCMB), vMW: dir(vMW), vLG: dir(vLG),
    m31: dir(scale(galVec(m.lM31, m.bM31), m.vM31)),
    vecs: {vGal, vLSR, vCMB, vMW, vLG, m31: galVec(m.lM31, m.bM31)},
    nep, ncp,
    tiltPlaneToMotion: 90 - angleDeg(nep, vGal),    // angle between the planets' plane and the line of travel
    eclToGalPlane: angleDeg(nep, [0, 0, 1]),        // ecliptic vs galactic plane
    mwVsLG: angleDeg(vMW, vLG),                     // cross-check: derived Milky Way vs Kogut's Local Group
    auPerYearAlong: norm(vGal) / KM_S_PER_AU_YR,    // au travelled per year around the galaxy
  };
}
