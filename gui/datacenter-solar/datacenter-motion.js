// datacenter-motion.js — stations 14 and 15 of the SIGIL datacenter: where the Earth, the Sun
// and the Milky Way are going. Directions and speeds are published measurements, computed in
// datacenter-sky.js (tested). Two live gauges ride along and colour things — K⊕ (the Earth's
// spin against its known cycles) and K_fix (SIGIL's nodes against one shared state). They are
// passengers: neither one steers a single arrow.
import {motionBudget, planetsAt, helio, PLANETS, eclToGal, MEAS, SRC, LY_PER_KPC, fmtRA, unit, norm}
  from '/datacenter-sky.js?v=20261117-1';

const ORBIT = au => 620 * Math.pow(au, .45);       // the same compressed radii as station 13
const KM_S = 6;                                    // arrows: scene units per km/s (a speed, not a distance)
const K_GAL = 320;                                 // the galaxy: scene units per kpc
const FWD = 1100;                                  // corkscrew: forward scene units per simulated year
const YEARS_PER_SEC = 0.25;                        // corkscrew clock: one Earth year every 4 s
const TRAIL_YEARS = 3, TRAIL_N = 720;
const GAL_TURN_SEC = 40;                           // galaxy clock: one galactic year every 40 s
const ALPHA0 = Math.PI + 0.55;                     // where the camera sits, seen from the cosmos frame
const REG = {stable:0x34d399, elevated:0xfbbf24, critical:0xf87171, blind:0xcbd5e1, unknown:0x5eead4};
const SIZES = {Mercury:5, Venus:9, Earth:11, Mars:7, Jupiter:30, Saturn:26, Uranus:17, Neptune:16};
const COLS  = {Mercury:0xaaa099, Venus:0xe0bd7d, Earth:0x5eead4, Mars:0xc87958, Jupiter:0xd8b18c,
               Saturn:0xe3cc91, Uranus:0x8cd5de, Neptune:0x608de8};
const CONSTELLATION = {vLSR:'Hercules', vGal:'Cygnus', vCMB:'Crater (at the Leo border)', vMW:'Hydra', vLG:'Hydra', m31:'Andromeda'};

/* deterministic noise, so the galaxy is the same picture on every load */
function mulberry32(a){ return () => { a |= 0; a = a + 0x6D2B79F5 | 0; let t = Math.imul(a ^ a >>> 15, 1 | a);
  t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; }; }

export function createMotion(THREE, scene, camera, hooks = {}) {
  const B = motionBudget();
  const compress = B.auPerYearAlong * ORBIT(1) / FWD;      // how much slower than true the forward motion is drawn
  /* cosmos frame = galactic axes, levelled: north Galactic pole up (+Y), the Sun's line of travel
     ≈ +X, the Galactic centre +Z. A pure rotation of the sky, so every angle between two things
     drawn here is the real angle. */
  const G2C = g => new THREE.Vector3(g[1], g[2], g[0]);
  const E2C = c => G2C(eclToGal(c));
  const fwd = G2C(unit(B.vecs.vGal)).normalize();
  const GC_LOCAL = new THREE.Vector3(0, 0, MEAS.R0 * K_GAL);

  const cosmos = new THREE.Group(); cosmos.visible = false; scene.add(cosmos);
  const helix = new THREE.Group(); cosmos.add(helix);
  const galaxy = new THREE.Group(); galaxy.position.copy(GC_LOCAL); cosmos.add(galaxy);
  const arrows = new THREE.Group(); cosmos.add(arrows);
  const fade = [];                                          // every material whose opacity we drive
  const mat = (m, base, set) => { m.transparent = true; m.depthWrite = false; fade.push({m, base, set}); return m; };

  /* ── labels ─────────────────────────────────────────────────────────────────────────── */
  const css = document.createElement('style');
  css.textContent = `#motion-labels{position:absolute;inset:0;pointer-events:none}
    .mlabel{position:absolute;transform:translate(-50%,-100%);font:600 10.5px/1.35 var(--mono,ui-monospace,monospace);
      letter-spacing:.06em;color:#d7d3ef;text-shadow:0 2px 4px #000,0 0 8px #000;white-space:nowrap;text-align:center;
      background:rgba(5,6,12,.55);padding:2px 7px;border-radius:7px}
    .mlabel b{color:#fff} .mlabel small{display:block;font-size:9.5px;opacity:.8;letter-spacing:.04em}
    @media(max-width:600px){.mlabel small{display:none}.mlabel{font-size:9.5px}}`;
  document.head.append(css);
  const layer = document.createElement('div'); layer.id = 'motion-labels';
  (document.getElementById('ui') || document.body).prepend(layer);
  const labels = [];
  function label(obj, set, color, html, prio = 0) {
    const el = document.createElement('span'); el.className = 'mlabel'; el.style.color = color; el.innerHTML = html;
    layer.append(el); const L = {el, obj, set, prio}; labels.push(L); return L;
  }
  const hex = c => '#' + c.toString(16).padStart(6, '0');

  /* ── the corkscrew (station 14) ──────────────────────────────────────────────────────── */
  const sphere = new THREE.SphereGeometry(1, 32, 20);
  const sun = new THREE.Mesh(sphere, mat(new THREE.MeshBasicMaterial({color:0xffd28a}), 1, 'h')); sun.scale.setScalar(60); helix.add(sun);
  const halo = new THREE.Mesh(sphere, mat(new THREE.MeshBasicMaterial({color:0xffa44c, side:THREE.BackSide}), .1, 'h'));
  halo.scale.setScalar(88); helix.add(halo);
  const planets = PLANETS.map(([name, el, rate]) => {
    const mesh = new THREE.Mesh(sphere, mat(new THREE.MeshBasicMaterial({color:COLS[name]}), 1, 'h'));
    mesh.scale.setScalar(SIZES[name]); helix.add(mesh);
    const pos = new Float32Array(TRAIL_N*3), col = new Float32Array(TRAIL_N*3);
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', new THREE.BufferAttribute(pos, 3));
    g.setAttribute('color', new THREE.BufferAttribute(col, 3));
    const line = new THREE.Line(g, mat(new THREE.LineBasicMaterial({vertexColors:true, blending:THREE.AdditiveBlending}),
      name === 'Earth' ? 1 : .75, 'h'));
    line.frustumCulled = false; helix.add(line);
    return {name, el, rate, mesh, line, pos, col, colorNow:-1};
  });
  const earth = planets.find(p => p.name === 'Earth');
  const tmp = new THREE.Vector3(), tmp2 = new THREE.Vector3();
  const placeAt = (jd, p, out) => {                 // heliocentric position → compressed cosmos-local vector
    const r = helio(jd, p.el, p.rate), d = norm(r);
    return out.copy(E2C(r)).normalize().multiplyScalar(ORBIT(d));
  };
  function paintTrail(p, rgb) {
    const c = new THREE.Color(rgb);
    for (let k = 0; k < TRAIL_N; k++) {
      const f = Math.pow(1 - k/(TRAIL_N - 1), 1.6);  // bright at the planet, black (= invisible, additive) at the tail
      p.col[k*3] = c.r*f; p.col[k*3+1] = c.g*f; p.col[k*3+2] = c.b*f;
    }
    p.line.geometry.attributes.color.needsUpdate = true;
  }
  planets.forEach(p => paintTrail(p, COLS[p.name]));

  /* motes fixed in the Galaxy's own frame: the Sun crosses them at 252 km/s (drawn 1/compress) */
  const MOTES = 1600, MR = 4600, motePos = new Float32Array(MOTES*3);
  { const r = mulberry32(17); for (let i = 0; i < MOTES; i++) {
      const v = new THREE.Vector3(r()*2 - 1, r()*2 - 1, r()*2 - 1).multiplyScalar(MR);
      motePos.set([v.x, v.y, v.z], i*3); } }
  const moteGeo = new THREE.BufferGeometry(); moteGeo.setAttribute('position', new THREE.BufferAttribute(motePos, 3));
  const motes = new THREE.Points(moteGeo, mat(new THREE.PointsMaterial({color:0x8f96c8, size:1.6, sizeAttenuation:false}), .55, 'm'));
  motes.frustumCulled = false; cosmos.add(motes);

  /* K_fix lives on [0, 2π]: drawn as an angle around the Sun, clockwise from the top, with the
     ladder (1 = elevated, 3 = critical) as faint segments behind it */
  const arcGroup = new THREE.Group(); helix.add(arcGroup);
  const RING_IN = 236, RING_OUT = 256;
  const seg = (a, b, color, op, set) => {
    const m = new THREE.Mesh(new THREE.RingGeometry(RING_IN, RING_OUT, 96, 1, Math.PI/2 - b, b - a),
      mat(new THREE.MeshBasicMaterial({color, side:THREE.DoubleSide}), op, set));
    arcGroup.add(m); return m;
  };
  seg(0, 1, REG.stable, .22, 'h'); seg(1, 3, REG.elevated, .22, 'h'); seg(3, 2*Math.PI, REG.critical, .22, 'h');
  let kArc = null, kArcVal = null, kArcCol = null;
  function setKArc(K, col) {
    if (K === kArcVal && col === kArcCol) return;
    if (kArc) { arcGroup.remove(kArc); kArc.geometry.dispose(); const i = fade.findIndex(f => f.m === kArc.material); if (i >= 0) fade.splice(i, 1); }
    kArcVal = K; kArcCol = col;
    const k = Math.max(0.035, Math.min(2*Math.PI, K));           // a sliver stays visible at K = 0
    kArc = new THREE.Mesh(new THREE.RingGeometry(RING_IN - 10, RING_OUT + 10, 96, 1, Math.PI/2 - k, k),
      mat(new THREE.MeshBasicMaterial({color:col, side:THREE.DoubleSide}), .95, 'h'));
    arcGroup.add(kArc);
  }

  /* ── arrows: length ∝ speed ───────────────────────────────────────────────────────────── */
  function arrow(dir, kms, color, set, opts = {}) {
    const g = new THREE.Group(), len = kms*KM_S, d = dir.clone().normalize();
    const m = mat(new THREE.MeshBasicMaterial({color}), opts.op ?? .9, set);
    const head = Math.min(90, len*.28);
    const shaft = new THREE.Mesh(new THREE.CylinderGeometry(opts.w ?? 6, opts.w ?? 6, len - head, 10), m);
    shaft.position.y = (len - head)/2; g.add(shaft);
    const cone = new THREE.Mesh(new THREE.ConeGeometry((opts.w ?? 6)*3.4, head, 16), m);
    cone.position.y = len - head/2; g.add(cone);
    g.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), d);
    const tip = new THREE.Object3D(); tip.position.y = len + 40; g.add(tip);
    arrows.add(g); return {g, tip, set};
  }
  const A = {
    gal: arrow(G2C(B.vecs.vGal), B.vGal.speed, 0xffd28a, 'b', {w:8}),
    lsr: arrow(G2C(B.vecs.vLSR), B.vLSR.speed, 0x5eead4, 'h', {w:5}),
    cmb: arrow(G2C(B.vecs.vCMB), B.vCMB.speed, 0xa78bfa, 'b', {w:7}),
    mw:  arrow(G2C(B.vecs.vMW),  B.vMW.speed,  0xf472b6, 'g', {w:7}),
    lg:  arrow(G2C(B.vecs.vLG),  B.vLG.speed,  0xf9a8d4, 'g', {w:3, op:.55}),
  };
  /* Andromeda: a dashed sight-line, not a velocity of ours */
  const m31Dir = G2C(B.vecs.m31).normalize();
  const m31Geo = new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(), m31Dir.clone().multiplyScalar(B.m31.speed*KM_S*2.2)]);
  const m31Line = new THREE.Line(m31Geo, mat(new THREE.LineDashedMaterial({color:0x93c5fd, dashSize:40, gapSize:28}), .8, 'b'));
  m31Line.computeLineDistances(); arrows.add(m31Line);
  const m31Tip = new THREE.Object3D(); m31Tip.position.copy(m31Dir).multiplyScalar(B.m31.speed*KM_S*2.2 + 40); arrows.add(m31Tip);
  /* Earth's own orbital velocity, carried by the Earth */
  const earthArrow = new THREE.Group(); helix.add(earthArrow);
  const eaMat = mat(new THREE.MeshBasicMaterial({color:REG.unknown}), .95, 'h');
  { const len = B.vEarth*KM_S; const s = new THREE.Mesh(new THREE.CylinderGeometry(4, 4, len - 50, 8), eaMat);
    s.position.y = (len - 50)/2; earthArrow.add(s);
    const c = new THREE.Mesh(new THREE.ConeGeometry(13, 50, 12), eaMat); c.position.y = len - 25; earthArrow.add(c); }

  /* ── the Milky Way (station 15): a schematic disk around measured anchors ─────────────── */
  const barAngle = Math.PI - 27*Math.PI/180;    // bar's near end in the first quadrant, ~27° off the Sun–centre line
  const pts = [], cols = [];
  { const r = mulberry32(0x51611117), gauss = () => Math.sqrt(-2*Math.log(1 - r() + 1e-12))*Math.cos(2*Math.PI*r());
    const put = (x, y, z, c, s = 1) => { const v = G2C([x, y, z]).multiplyScalar(K_GAL); pts.push(v.x, v.y, v.z);
      const cc = new THREE.Color(c).multiplyScalar(s); cols.push(cc.r, cc.g, cc.b); };
    const cb = Math.cos(barAngle), sb = Math.sin(barAngle);
    for (let i = 0; i < 4500; i++) {           // bar + bulge
      const u = Math.max(-4.6, Math.min(4.6, gauss()*1.5)), v = gauss()*.55, z = gauss()*.38;
      put(u*cb - v*sb, u*sb + v*cb, z, 0xffd9a0, .2 + r()*.28);
    }
    const PITCH = 1/Math.tan(12*Math.PI/180);
    for (let i = 0; i < 17000; i++) {          // four trailing arms (turning clockwise from the north)
      const k = Math.floor(r()*4), R = Math.min(15.5, 2.4 - Math.log(1 - r())*3.6);
      const phi = (-7 + 90*k)*Math.PI/180 + Math.log(R/3.5)*PITCH + gauss()*.16;
      const RR = R + gauss()*.22;
      const hii = r() < .05;
      put(RR*Math.cos(phi), RR*Math.sin(phi), gauss()*.16, hii ? 0xff9ec4 : 0xbcd4ff, hii ? .8 : .22 + r()*.4);
    }
    for (let i = 0; i < 9000; i++) {           // the diffuse disk between the arms
      const R = Math.min(16, .8 - Math.log(1 - r())*2.6), phi = r()*2*Math.PI;
      put(R*Math.cos(phi), R*Math.sin(phi), gauss()*.25, 0x8890b8, .18 + r()*.26);
    }
  }
  const galGeo = new THREE.BufferGeometry();
  galGeo.setAttribute('position', new THREE.Float32BufferAttribute(pts, 3));
  galGeo.setAttribute('color', new THREE.Float32BufferAttribute(cols, 3));
  const galPts = new THREE.Points(galGeo, mat(new THREE.PointsMaterial({size:1.8, sizeAttenuation:false, vertexColors:true,
    blending:THREE.AdditiveBlending}), .9, 'g'));
  galaxy.add(galPts);                                   // points are GC-centred; the galaxy group sits at the centre
  const sgr = new THREE.Mesh(sphere, mat(new THREE.MeshBasicMaterial({color:0xfff1c1}), 1, 'g')); sgr.scale.setScalar(26); galaxy.add(sgr);
  /* the Sun's orbit and a dot that runs it */
  const orbitPts = Array.from({length:257}, (_, j) => { const a = j/256*2*Math.PI; return G2C([MEAS.R0*Math.cos(a), MEAS.R0*Math.sin(a), 0]).multiplyScalar(K_GAL); });
  const orbit = new THREE.Line(new THREE.BufferGeometry().setFromPoints(orbitPts),
    mat(new THREE.LineDashedMaterial({color:0xffd28a, dashSize:60, gapSize:44}), .55, 'g'));
  orbit.computeLineDistances(); galaxy.add(orbit);
  const runner = new THREE.Mesh(sphere, mat(new THREE.MeshBasicMaterial({color:0xffd28a}), 1, 'g')); runner.scale.setScalar(34); galaxy.add(runner);
  const runTrailPos = new Float32Array(160*3), runTrailGeo = new THREE.BufferGeometry();
  runTrailGeo.setAttribute('position', new THREE.BufferAttribute(runTrailPos, 3));
  const runTrail = new THREE.Line(runTrailGeo, mat(new THREE.LineBasicMaterial({color:0xffd28a}), .9, 'g'));
  runTrail.frustumCulled = false; galaxy.add(runTrail);
  const here = new THREE.Points(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3()]),
    mat(new THREE.PointsMaterial({color:0xffe9b0, size:11, sizeAttenuation:false}), 1, 'g'));
  cosmos.add(here);

  /* ── labels ──────────────────────────────────────────────────────────────────────────── */
  const dirTxt = k => `→ ${CONSTELLATION[k]}`;
  const Lsun   = label(sun, 'h', '#ffd98a', 'Sun', 3);
  const Learth = label(earth.mesh, 'h', '#5eead4', 'Earth', 4);
  label(planets.find(p => p.name === 'Jupiter').mesh, 'h', '#d8b18c', 'Jupiter', 1);
  label(planets.find(p => p.name === 'Neptune').mesh, 'h', '#8fb0f0', 'Neptune<small>its path is almost straight</small>', 1);
  label(A.gal.tip, 'b', '#ffd98a', `<b>${B.vGal.speed.toFixed(0)} km/s</b> around the Milky Way<small>${dirTxt('vGal')}</small>`, 5);
  label(A.lsr.tip, 'h', '#5eead4', `<b>${B.vLSR.speed.toFixed(0)} km/s</b> vs nearby stars<small>${dirTxt('vLSR')}</small>`, 2);
  label(A.cmb.tip, 'b', '#c4b5fd', `<b>${B.vCMB.speed.toFixed(0)} km/s</b> vs the Big Bang's afterglow<small>${dirTxt('vCMB')}</small>`, 5);
  label(A.mw.tip,  'g', '#f9a8d4', `<b>${B.vMW.speed.toFixed(0)} km/s</b> the whole Milky Way (derived)<small>${dirTxt('vMW')}</small>`, 4);
  label(A.lg.tip,  'g', '#f9a8d4', `Local Group ${MEAS.vLG} ± ${MEAS.vLGerr} km/s<small>COBE, 1993</small>`, 1);
  label(m31Tip,    'b', '#93c5fd', `Andromeda<small>2.5 million ly · closing at ${MEAS.vM31.toFixed(0)} km/s</small>`, 3);
  label(sgr, 'g', '#fff1c1', `Sgr A*<small>the central black hole</small>`, 4);
  const Lrun = label(runner, 'g', '#ffd98a', '', 2);
  label(here, 'g', '#ffe9b0', `you are here<small>${MEAS.R0} kpc = ${(Math.round(MEAS.R0*LY_PER_KPC/100)*100).toLocaleString('en-US')} ly from the centre</small>`, 6);

  /* ── live passengers: K⊕ and K_fix ─────────────────────────────────────────────────────── */
  const kNow = () => { const k = hooks.kfix ? hooks.kfix() : null;
    if (!k || k.offline || k.Kfix == null) return {ok:false};
    return {ok:true, K:k.Kfix, KC:k.K, regime:k.regime || 'unknown', W:k.W, blind:!!k.blind, weakest:k.weakestSense}; };
  const eNow = () => { const e = hooks.earth ? hooks.earth() : null;
    if (!e || e.k == null) return {ok:false}; return {ok:true, k:e.k, regime:e.regime || 'unknown'}; };
  let lastEarthReg = null;

  /* ── per frame ────────────────────────────────────────────────────────────────────────── */
  let simYears = 0, galClock = 0;
  const ease = x => x*x*(3 - 2*x);
  function update(m, g, jd, dt, theta, yaw) {
    const on = m > 0.001;
    cosmos.visible = on; layer.style.display = on ? '' : 'none';
    if (!on) { simYears = 0; galClock = 0; return; }
    const ge = ease(Math.min(1, Math.max(0, g)));
    simYears += dt*YEARS_PER_SEC*m*(1 - ge);
    galClock += dt*ge;
    const jdSim = jd + simYears*365.25;

    cosmos.rotation.y = 0.9*theta - ALPHA0;
    cosmos.position.copy(GC_LOCAL).applyQuaternion(cosmos.quaternion).multiplyScalar(-ge);
    helix.scale.setScalar(Math.max(1e-3, m*(1 - .95*ge)));
    arrows.scale.setScalar(Math.max(1e-3, m));

    /* opacities: 'h' corkscrew, 'g' galaxy, 'b' both, 'm' motes */
    const w = {h: m*(1 - ge), g: m*ge, b: m, m: m*(1 - ge)};
    for (const f of fade) f.m.opacity = f.base*w[f.set];
    galaxy.visible = ge > 0.01; motes.visible = ge < 0.99;
    for (const a of Object.values(A)) a.g.visible = w[a.set] > 0.01;

    /* the corkscrew: each trail point is where the planet was, left behind by the Sun's travel */
    for (const p of planets) {
      for (let k = 0; k < TRAIL_N; k++) {
        const age = TRAIL_YEARS*k/(TRAIL_N - 1);
        placeAt(jdSim - age*365.25, p, tmp).addScaledVector(fwd, -FWD*age);
        p.pos[k*3] = tmp.x; p.pos[k*3+1] = tmp.y; p.pos[k*3+2] = tmp.z;
      }
      p.line.geometry.attributes.position.needsUpdate = true;
      placeAt(jdSim, p, p.mesh.position);
    }
    /* Earth's orbital velocity arrow, and its colour from K⊕ */
    placeAt(jdSim + .5, earth, tmp); placeAt(jdSim - .5, earth, tmp2);
    earthArrow.position.copy(earth.mesh.position);
    earthArrow.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), tmp.sub(tmp2).normalize());
    const E = eNow(), reg = E.ok ? E.regime : 'unknown';
    if (reg !== lastEarthReg) { lastEarthReg = reg; paintTrail(earth, REG[reg] ?? REG.unknown); eaMat.color.setHex(REG[reg] ?? REG.unknown); }
    Learth.el.innerHTML = E.ok ? `Earth · K⊕ <b>${E.k.toFixed(2)}σ</b><small>${E.regime} · ${B.vEarth.toFixed(1)} km/s round the Sun</small>`
                               : `Earth<small>${B.vEarth.toFixed(1)} km/s round the Sun</small>`;
    /* K_fix as an angle */
    const K = kNow();
    setKArc(K.ok ? K.K : 0, K.ok ? (REG[K.regime] ?? REG.unknown) : 0x64748b);
    Lsun.el.innerHTML = K.ok ? `Sun · K<sub>fix</sub> <b>${K.K.toFixed(2)}</b><small>${K.regime}${K.blind ? ' · one signer, W ' + (K.W ?? 0).toFixed(2) : ''}</small>`
                             : `Sun<small>K<sub>fix</sub> sampling…</small>`;
    arcGroup.parent.getWorldQuaternion(arcGroup.quaternion).invert().multiply(camera.quaternion);

    /* motes: fixed in the Galaxy's frame, so they stream past at the drawn forward speed */
    const step = FWD*dt*YEARS_PER_SEC*m*(1 - ge);
    for (let i = 0; i < MOTES; i++) {
      const o = i*3; motePos[o] -= fwd.x*step; motePos[o+1] -= fwd.y*step; motePos[o+2] -= fwd.z*step;
      if (motePos[o]*fwd.x + motePos[o+1]*fwd.y + motePos[o+2]*fwd.z < -MR) {
        motePos[o] += fwd.x*2*MR; motePos[o+1] += fwd.y*2*MR; motePos[o+2] += fwd.z*2*MR; }
    }
    moteGeo.attributes.position.needsUpdate = true;

    /* the galaxy: a dot runs the Sun's orbit clockwise (seen from the north), one turn per 40 s */
    if (galaxy.visible) {
      const turns = galClock/GAL_TURN_SEC, a0 = Math.PI, a1 = Math.PI - 2*Math.PI*(turns % 1);
      runner.position.copy(G2C([MEAS.R0*Math.cos(a1), MEAS.R0*Math.sin(a1), 0])).multiplyScalar(K_GAL);
      const span = Math.min(2*Math.PI*(turns % 1), 2*Math.PI);
      for (let j = 0; j < 160; j++) { const a = a0 - span*j/159;
        const v = G2C([MEAS.R0*Math.cos(a), MEAS.R0*Math.sin(a), 0]).multiplyScalar(K_GAL);
        runTrailPos[j*3] = v.x; runTrailPos[j*3+1] = v.y; runTrailPos[j*3+2] = v.z; }
      runTrailGeo.attributes.position.needsUpdate = true;
      Lrun.el.innerHTML = `+${Math.round((turns % 1)*B.galYearMyr)} million years<small>one galactic year = ${B.galYearMyr.toFixed(0)} Myr</small>`;
    }

    /* labels: project, hide the ones that collide or belong to a faded set */
    cosmos.updateMatrixWorld(true);
    const placed = [];
    for (const L of [...labels].sort((a, b) => b.prio - a.prio)) {
      if (w[L.set] < 0.35 || (L.set === 'g' && !galaxy.visible)) { L.el.hidden = true; continue; }
      L.obj.getWorldPosition(tmp); tmp.project(camera);
      const hw = (L.el.offsetWidth || 120)/2;            // keep the whole label on screen, not just its centre
      const x = Math.min(innerWidth - hw - 6, Math.max(hw + 6, (tmp.x*.5 + .5)*innerWidth)), y = (-tmp.y*.5 + .5)*innerHeight - 14;
      const px = (tmp.x*.5 + .5)*innerWidth;
      const onScreen = tmp.z > -1 && tmp.z < 1 && px > 10 && px < innerWidth - 10 && y > 70 && y < innerHeight - 30;
      const blocked = placed.some(p => Math.abs(p.x - x) < 120 && Math.abs(p.y - y) < 30);
      L.el.hidden = !onScreen || blocked;
      if (onScreen && !blocked) placed.push({x, y});
      L.el.style.left = x + 'px'; L.el.style.top = y + 'px'; L.el.style.opacity = Math.min(1, (w[L.set] - .35)/.4);
    }
  }

  /* ── words: the two stations and their panels ─────────────────────────────────────────── */
  const f1 = (v, d = 1) => v == null || !isFinite(v) ? '—' : v.toFixed(d);
  const dec = v => (v >= 0 ? '+' : '−') + Math.abs(v).toFixed(0) + '°';
  const where = k => `${CONSTELLATION[k]} · RA ${fmtRA(B[k].ra)}, Dec ${dec(B[k].dec)}`;
  const a = (s) => `<a href="${SRC[s].url}" target="_blank" rel="noopener">${SRC[s].short}</a>`;
  const row = (k, v, sub = '') => `<div class="row"><span>${k}</span><b>${v}</b></div>${sub ? `<div class="note" style="border:0;margin:0 0 6px;padding:0">${sub}</div>` : ''}`;
  function gaugeRows() {
    const E = eNow(), K = kNow();
    return `<div class="note" style="margin-top:8px">Two live gauges ride along. They colour things; they steer nothing.</div>`
      + row('K⊕ · the Earth\'s spin', E.ok ? `${f1(E.k, 2)}σ · ${E.regime}` : 'earth feed unreachable',
            'how far today\'s rotation sits from its known cycles (IERS) · colours Earth\'s corkscrew and its arrow')
      + row('K<sub>fix</sub> · SIGIL\'s nodes', K.ok ? `${f1(K.K, 2)} · ${K.regime}` : 'sampling the node…',
            `how far the network is from one shared state. K<sub>fix</sub> lives on [0, 2π], so the gold arc round the Sun <b>is</b> the number, clockwise from the top; the faint ticks at 1 and 3 are the ladder (stable · elevated · critical).${K.ok && K.blind ? ` Today it reads <b>blind</b>: one signer (W ${f1(K.W, 2)}), so a calm reading proves nothing yet.` : ''}`)
      + (K.ok && K.KC != null ? row('K<sub>C</sub> (same channels, seconds)', f1(K.KC, 2)) : '');
  }
  const panelMotion = () =>
      row('Earth round the Sun', `${f1(B.vEarth, 2)} km/s`, `vis-viva √(GM/a), G from ${a('codata')}`)
    + row('Sun vs nearby stars', `${f1(B.vLSR.speed)} km/s`, `${where('vLSR')} · ${a('schonrich')}`)
    + row('Sun round the Milky Way', `${f1(B.vGal.speed)} km/s`, `${where('vGal')} · 4.74 × ${MEAS.muSgrA} mas/yr × ${MEAS.R0} kpc · ${a('sgra')} × ${a('gravity')}`)
    + row('Sun vs the CMB', `${MEAS.vCMB} km/s`, `${where('vCMB')} · ${a('planck')}`)
    + row('planets\' plane vs line of travel', `${f1(B.tiltPlaneToMotion)}°`, 'not 90°: the popular "vortex" film stands the orbits on end')
    + row('distance travelled per year', `${f1(B.auPerYearAlong)} au`, `the corkscrew is drawn ${f1(compress, 0)}× slower forward than true · radii ∝ a<sup>0.45</sup> · one year every ${f1(1/YEARS_PER_SEC, 0)} s · planets from ${a('jpl')}`)
    + gaugeRows();
  const panelGalaxy = () =>
      row('Sun → Galactic centre', `${MEAS.R0} kpc`, `${Math.round(MEAS.R0*LY_PER_KPC).toLocaleString('en-US')} light-years · ${a('gravity')}`)
    + row('one galactic year', `${f1(B.galYearMyr)} Myr`, `2πR₀/Θ₀ with Θ₀ = ${f1(B.theta0)} km/s (derived). Older R₀, Θ₀ give the textbook 225–250 Myr. Clockwise seen from the north Galactic pole.`)
    + row('the whole Milky Way vs the CMB', `${f1(B.vMW.speed)} km/s`, `${where('vMW')} · <b>derived</b>: Planck's ${MEAS.vCMB} km/s minus our ${f1(B.vGal.speed)} km/s orbit`)
    + row('Local Group vs the CMB', `${MEAS.vLG} ± ${MEAS.vLGerr} km/s`, `${where('vLG')} · ${a('kogut')} · ${f1(B.mwVsLG)}° from the derived Milky Way direction: an independent cross-check`)
    + row('Andromeda', `closing ${MEAS.vM31} km/s`, `2.5 million ly · nearly head-on · a merger within 10 billion years is now judged about even odds · ${a('m31')} · ${a('sawala')}`)
    + row('planets\' plane vs the Galaxy\'s', `${f1(B.eclToGalPlane, 2)}°`)
    + `<div class="note">Measured: every distance, speed and direction above. <b>Schematic</b>: the disk, the bar and the four arms are a picture, not a map. Arrow lengths are speeds (${KM_S} units per km/s), not distances.</div>`
    + gaugeRows();

  const stations = [
    {key:'motion', label:'14 · where we\'re going', title:'Nothing here stands still',
     text:`Pull back once more and let time run: one year every four seconds. Earth circles the Sun at
       ${f1(B.vEarth)} km/s, but the Sun is not parked. Against its neighbours it drifts ${f1(B.vLSR.speed, 0)} km/s toward
       Hercules, and with them it circles the Milky Way at ${f1(B.vGal.speed, 0)} km/s toward Cygnus. Seen from the
       Galaxy, no planet draws a circle: each draws a corkscrew around the Sun's line of travel, and the
       plane they orbit in is tipped ${f1(B.tiltPlaneToMotion, 0)}° to that line. The forward motion is drawn
       ${f1(compress, 0)}× slower than true, or the loops would be invisible.`,
     fig:() => { const K = kNow(), E = eNow();
       return `→ <b>Cygnus</b> ${f1(B.vGal.speed, 0)} km/s · K⊕ ${E.ok ? `<b>${f1(E.k, 2)}σ</b> colours Earth` : '—'} · K<sub>fix</sub> ${K.ok ? `<b>${f1(K.K, 2)}</b> = the gold arc` : 'sampling'}`; },
     cam:{r:6300, tilt:.26, spin:.02, focus:0}, panel:'motion', globe:1, fac:0, motion:1},
    {key:'galaxy', label:'15 · the Milky Way', title:'The Milky Way, and what it falls toward',
     text:`The view re-levels on the Galaxy's plane, north up. The Sun sits ${MEAS.R0} kpc —
       ${Math.round(MEAS.R0*LY_PER_KPC/1000)} thousand light-years — from the central black hole and goes round once in about
       ${f1(B.galYearMyr, 0)} million years, clockwise seen from the north; the gold dot runs one galactic year every
       ${GAL_TURN_SEC} s. Planck measures us crossing the Big Bang's afterglow at ${f1(MEAS.vCMB, 0)} km/s. Take our orbit away
       and the whole Milky Way is left falling at ${f1(B.vMW.speed, 0)} km/s toward Hydra, ${f1(B.mwVsLG, 0)}° from where COBE
       put the Local Group: two instruments, one direction.`,
     fig:`measured: R₀, speeds, directions · <b class="hot">schematic: the disk and its arms</b>`,
     cam:{r:15000, tilt:.95, spin:.012, focus:0}, panel:'galaxy', globe:1, fac:0, motion:1, galaxy:1},
  ];

  return {update, stations, panel:k => k === 'galaxy' ? panelGalaxy() : panelMotion(), budget:B, compress,
          objects:{cosmos, helix, galaxy, arrows}};
}
