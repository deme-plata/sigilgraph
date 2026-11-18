import { register } from 'node:module';
register('./hooks.mjs', import.meta.url);
const D = await import('./site/datacenter-dark.js');
const { motionBudget } = await import('./site/datacenter-sky.js');
const B = motionBudget(), X = D.darkBudget();
let pass = 0, fail = 0;
const ok = (name, cond, info) => { (cond ? pass++ : fail++); console.log((cond ? '✓ ' : '✗ ') + name + (info !== undefined ? '  — ' + info : '')); };
const rel = (a, b) => Math.abs(a - b)/Math.abs(b);
// Bessel functions vs tables (Abramowitz & Stegun Table 9.8 / standard values)
const T = {I0: [[1, 1.2660658778], [5, 27.239871823]], I1: [[1, 0.5651591040], [5, 24.335642142]],
           K0: [[1, 0.4210244382], [5, 0.0036910983]], K1: [[1, 0.6019072302], [5, 0.0040446134]]};
for (const [f, rows] of Object.entries(T)) for (const [x, v] of rows) ok(`${f}(${x})`, rel(D.bessel[f](x), v) < 2e-6, D.bessel[f](x).toPrecision(10));
ok('G in kpc (km/s)²/M☉', rel(D.G_K, 4.3009e-6) < 1e-3, D.G_K.toExponential(5));
ok('1 M☉/pc³ = 37.97 GeV/cm³', rel(D.GEVCM3_PER_MSUN_KPC3*1e9, 37.97) < 2e-3, (D.GEVCM3_PER_MSUN_KPC3*1e9).toFixed(3));
const far = D.vParts(80); const mDisk = D.DM.disk.m, vK = Math.sqrt(D.G_K*mDisk/80);
ok('exponential disk → Kepler far out (80 kpc)', rel(far.vDisk, vK) < 0.01, `${far.vDisk.toFixed(2)} vs ${vK.toFixed(2)}`);
const p8 = D.vParts(8.122);
ok('published model at 8.122 kpc ≈ Gaia curve (Eilers 2019: 229)', p8.vTot > 222 && p8.vTot < 236, p8.vTot.toFixed(1) + ' km/s');
ok('re-weighed halo hits our Θ0 exactly', rel(X.sun.vTot, B.theta0) < 1e-9, `${X.sun.vTot.toFixed(3)} = ${B.theta0.toFixed(3)}`);
ok('galactic year from the model = the page\'s', rel(X.galYearModelMyr, B.galYearMyr) < 1e-6, X.galYearModelMyr.toFixed(2) + ' Myr');
ok('halo re-weighing is a modest change', X.haloScale > 1 && X.haloScale < 1.35, '×' + X.haloScale.toFixed(3));
ok('local dark matter density in the usual 0.3–0.6 GeV/cm³', X.rhoDMGeV > 0.25 && X.rhoDMGeV < 0.7, X.rhoDMGeV.toFixed(3));
ok('M200 ~ 10¹² M☉', X.M200 > 6e11 && X.M200 < 2e12, X.M200.toExponential(3) + ' at R200 ' + X.R200.toFixed(0) + ' kpc');
ok('escape speed at the Sun 450–700 km/s', X.vEsc > 450 && X.vEsc < 700, X.vEsc.toFixed(0) + ' km/s');
ok('visible matter alone at 15 kpc is far too slow', X.wit.vSeen < 0.8*X.wit.vReal, `${X.wit.vSeen.toFixed(0)} vs ${X.wit.vReal.toFixed(0)} km/s`);
ok('dark share of the pull at the Sun', X.darkShareSun > 0.2 && X.darkShareSun < 0.7, (100*X.darkShareSun).toFixed(1) + ' %');
ok('antimatter falling up excluded by ~8.5σ', Math.abs(X.antigravity.upExcludedSigma - 1.75/Math.hypot(.13, .16)) < 1e-12, X.antigravity.upExcludedSigma.toFixed(2) + 'σ');
ok('M31 galactocentric distance', X.m31.r0 > 770 && X.m31.r0 < 790, X.m31.r0.toFixed(1) + ' kpc');
const n = D.DM; // the disc normal must sit i = 77° from the line of sight (sign-free check)
const { galVec, dot } = await import('./site/datacenter-sky.js');
const cosLN = Math.abs(dot(X.m31.spin, galVec(71.17 + 50, -21.5729)));
ok('M31 disc normal is 77° from the line of sight', Math.abs(Math.acos(Math.abs(dot(X.m31.spin, galVec(121.1744, -21.5729))))*180/Math.PI - 77) < 1e-6,
   (Math.acos(Math.abs(dot(X.m31.spin, galVec(121.1744, -21.5729))))*180/Math.PI).toFixed(3) + '°');
ok('M31 flat speed from its measured mass', rel(X.m31.vFlat, 230.8) < 0.01, X.m31.vFlat.toFixed(1) + ' km/s');
ok('dark energy\'s push vs the pull at today\'s distance', X.lg.ratio > 0.05 && X.lg.ratio < 0.2, (100*X.lg.ratio).toFixed(1) + ' %');
ok('zero-gravity radius ~1.6 Mpc', X.lg.rZG > 1400 && X.lg.rZG < 1900, X.lg.rZG.toFixed(0) + ' kpc');
ok('first close pass in 3–4.5 Gyr (vdM 2012 N-body: 3.87)', X.lg.pass > 3 && X.lg.pass < 4.5, X.lg.pass.toFixed(2) + ' Gyr');
ok('dark energy delays it', X.lg.deDelayMyr > 0, X.lg.deDelayMyr.toFixed(0) + ' Myr');
ok('timing mass ~ 10¹² – 10¹³ M☉', X.lg.mTiming > 2e12 && X.lg.mTiming < 1e13, X.lg.mTiming.toExponential(3));
ok('dark energy raises the timing mass', X.lg.mTiming > X.lg.mTimingNoDE, `+${(100*(X.lg.mTiming/X.lg.mTimingNoDE - 1)).toFixed(1)} %`);
ok('the Local Group is mostly dark', X.lg.darkShare > 0.9, (100*X.lg.darkShare).toFixed(1) + ' % dark (seen ' + X.lg.seen.toExponential(2) + ')');
ok('Voyager pace to Andromeda ~44 Gyr', X.ships.voyager.gyr > 40 && X.ships.voyager.gyr < 48, X.ships.voyager.gyr.toFixed(1) + ' Gyr');
ok('Parker pace ~3.9 Gyr', X.ships.parker.gyr > 3.6 && X.ships.parker.gyr < 4.2, X.ships.parker.gyr.toFixed(2) + ' Gyr');
ok('light ~2.5 Myr', X.ships.lightMyr > 2.4 && X.ships.lightMyr < 2.7, X.ships.lightMyr.toFixed(2) + ' Myr');
const tr = D.fallTrack(X.m31.r0, X.m31.v0);
ok('the sampled fall ends at the pass', Math.abs(tr[tr.length - 1].t - X.lg.pass) < 0.03 && tr.every((s, i) => i === 0 || s.r < tr[i - 1].r), tr.length + ' samples');
console.log(JSON.stringify({pub: +p8.vTot.toFixed(1), sun: {bary: +X.sun.vBary.toFixed(1), dark: +X.sun.vDark.toFixed(1)}, spinAngleMW: +X.m31.spinAngle.toFixed(1),
  curve: X.curve.map(c => [c.R, +c.vBary.toFixed(0), +c.vTot.toFixed(0)])}));
console.log(`\n${pass} passed, ${fail} failed`); process.exit(fail ? 1 : 0);
