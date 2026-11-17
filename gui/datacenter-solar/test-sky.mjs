// Checks for datacenter-sky.js. Run: node test-sky.mjs <path-to-datacenter-sky.js>
// Every expected value comes from somewhere OTHER than the code under test.
const mod = await import(process.argv[2]);
const {galToEq, eqToGal, eclToEq, eclToGal, raDec, galLB, angleDeg, planetsAt, motionBudget, unit, D2R, fmtRA} = mod;

let pass = 0, fail = 0;
const ok = (name, cond, got) => { if (cond) { pass++; console.log('  ok   ', name, got ?? ''); } else { fail++; console.log('  FAIL ', name, got ?? ''); } };
const near = (a, b, tol) => Math.abs(a - b) <= tol;
const lonDiff = (a, b) => Math.abs(((a - b) % 360 + 540) % 360 - 180);

console.log('frames');
{ const gc = raDec(galToEq([1, 0, 0]));         // Galactic centre: RA 266.405°, Dec −28.936° (IAU 1958 / Hipparcos)
  ok('Galactic centre RA/Dec', near(gc.ra, 266.405, 0.01) && near(gc.dec, -28.936, 0.01), `${gc.ra.toFixed(3)} ${gc.dec.toFixed(3)}`);
  const ngp = raDec(galToEq([0, 0, 1]));        // north Galactic pole: RA 192.859°, Dec 27.128°
  ok('north Galactic pole RA/Dec', near(ngp.ra, 192.859, 0.01) && near(ngp.dec, 27.128, 0.01), `${ngp.ra.toFixed(3)} ${ngp.dec.toFixed(3)}`);
  const v = [0.3, -0.5, 0.81], r = eqToGal(galToEq(v));
  ok('galactic round trip', angleDeg(v, r) < 1e-9);
  const nep = galLB(eclToGal([0, 0, 1]));       // north ecliptic pole: l 96.38°, b 29.81°
  ok('north ecliptic pole l/b', near(nep.l, 96.38, 0.02) && near(nep.b, 29.81, 0.02), `${nep.l.toFixed(3)} ${nep.b.toFixed(3)}`);
  ok('ecliptic vs galactic plane ≈ 60.2°', near(angleDeg(eclToGal([0, 0, 1]), [0, 0, 1]), 60.19, 0.03), angleDeg(eclToGal([0, 0, 1]), [0, 0, 1]).toFixed(3));
}

console.log('the page\'s own Sun (Meeus, used to light the globe) vs JPL Earth');
/* copied verbatim from datacenter.html so the two are compared, not assumed equal */
const ARCSEC = Math.PI/648000;
const eqOrigins = jd => { const T = (jd + 69.2/86400 - 2451545.0)/36525; return (0.014506 + 4612.156534*T + 1.3915817*T*T)*ARCSEC; };
function sunOfPage(jd){
  const n = jd - 2451545.0, L = (280.460 + 0.9856474*n)*D2R, g = (357.528 + 0.9856003*n)*D2R;
  const lam = L + (1.915*Math.sin(g) + 0.020*Math.sin(2*g))*D2R, eps = (23.439 - 0.0000004*n)*D2R;
  const ra = Math.atan2(Math.cos(eps)*Math.sin(lam), Math.cos(lam)), dec = Math.asin(Math.sin(eps)*Math.sin(lam));
  const a = ra - eqOrigins(jd);
  return [Math.cos(dec)*Math.cos(a), Math.cos(dec)*Math.sin(a), Math.sin(dec)];   // CIO-based equatorial ≈ ICRS
}
const jdOf = iso => Date.parse(iso)/86400000 + 2440587.5;
let worst = 0;
for (const iso of ['2000-01-01T12:00:00Z', '2026-03-20T00:00:00Z', '2026-06-21T00:00:00Z', '2026-11-17T21:00:00Z', '2030-01-01T00:00:00Z', '2045-07-01T00:00:00Z']) {
  const jd = jdOf(iso), earth = planetsAt(jd).find(p => p.name === 'Earth').pos;
  const sunJPL = unit(eclToEq([-earth[0], -earth[1], -earth[2]]));
  const d = angleDeg(sunJPL, sunOfPage(jd)); worst = Math.max(worst, d);
  ok(`Sun direction ${iso.slice(0, 10)}`, d < 0.25, `${d.toFixed(3)}°`);
}
console.log(`  (worst ${worst.toFixed(3)}°; expected ≲0.2°: the world frame's pole precesses ~0.05°/decade from J2000)`);

console.log('oppositions (Sun, Earth and planet in a line → same heliocentric longitude)');
const helioLon = (jd, name) => { const p = planetsAt(jd).find(q => q.name === name).pos; let l = Math.atan2(p[1], p[0]) / D2R; return (l + 360) % 360; };
for (const [name, iso] of [['Jupiter', '2026-01-10T12:00:00Z'], ['Saturn', '2026-10-04T12:00:00Z'], ['Mars', '2027-02-19T12:00:00Z'], ['Jupiter', '2027-02-11T12:00:00Z']]) {
  const jd = jdOf(iso), d = lonDiff(helioLon(jd, name), helioLon(jd, 'Earth'));
  ok(`${name} opposition ${iso.slice(0, 10)}`, d < 3, `Δλ ${d.toFixed(2)}°`);
}

console.log('the motion budget');
const B = motionBudget();
ok('Sun around the centre Θ0+V⊙ = 4.74047·6.411·8.275', near(B.vTan, 251.49, 0.05), B.vTan.toFixed(2) + ' km/s');
ok('total galactocentric speed', near(B.vGal.speed, 251.84, 0.05), B.vGal.speed.toFixed(2) + ' km/s');
ok('Planck dipole → RA 167.94°, Dec −6.94° (Planck 2018 states both frames)', near(B.vCMB.ra, 167.94, 0.05) && near(B.vCMB.dec, -6.94, 0.05), `${B.vCMB.ra.toFixed(3)} ${B.vCMB.dec.toFixed(3)}`);
ok('galactic year within textbook range (200–250 Myr)', B.galYearMyr > 200 && B.galYearMyr < 250, B.galYearMyr.toFixed(1) + ' Myr');
ok('Earth orbital speed vis-viva ≈ 29.78 km/s (NASA fact sheet)', near(B.vEarth, 29.78, 0.02), B.vEarth.toFixed(3));
ok('derived Milky Way vs CMB lands near Kogut\'s Local Group (< 15°)', B.mwVsLG < 15, B.mwVsLG.toFixed(1) + '°');
console.log('  directions:');
for (const k of ['vLSR', 'vGal', 'vCMB', 'vMW', 'vLG', 'm31']) {
  const d = B[k]; console.log(`    ${k.padEnd(5)} ${d.speed.toFixed(1).padStart(6)} km/s  l ${d.l.toFixed(1).padStart(6)}  b ${d.b.toFixed(1).padStart(6)}  RA ${fmtRA(d.ra)} (${d.ra.toFixed(1)}°)  Dec ${d.dec.toFixed(1)}`);
}
console.log(`  planets' plane vs line of travel: ${B.tiltPlaneToMotion.toFixed(1)}°   ecliptic vs galactic plane: ${B.eclToGalPlane.toFixed(2)}°`);
console.log(`  distance along the galactic orbit per year: ${B.auPerYearAlong.toFixed(1)} au   Θ0 = ${B.theta0.toFixed(2)} km/s`);

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
