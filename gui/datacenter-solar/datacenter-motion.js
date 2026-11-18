// datacenter-motion.js — stations 14, 15 and 16 of the SIGIL datacenter: where the Earth, the Sun,
// the Milky Way and Andromeda are going. Directions and speeds are published measurements, computed
// in datacenter-sky.js; masses, dark matter and dark energy in datacenter-dark.js (both tested).
// Two live gauges ride along and colour things — K⊕ (the Earth's spin against its known cycles) and
// K_fix (SIGIL's nodes against one shared state). They are passengers: neither one steers anything.
// 2026-11-18: the Milky Way's stars move at the speed its mass (dark halo included) demands, young
// stars are born in the spiral arms and drift out of them, and station 16 shows Andromeda falling
// toward us, dark energy's push, Andromeda's black hole and two coasting ships.
import {motionBudget, planetsAt, helio, PLANETS, eclToGal, MEAS, SRC, LY_PER_KPC, fmtRA, unit, norm}
  from '/datacenter-sky.js?v=20261117-1';
import {darkBudget, omegaOf, fallTrack, DM, DSRC, KMS_KPC_PER_MYR, KPC_PER_GYR, G_K}
  from '/datacenter-dark.js?v=20261118-1';

const ORBIT = au => 620 * Math.pow(au, .45);       // the same compressed radii as station 13
const KM_S = 6;                                    // arrows: scene units per km/s (a speed, not a distance)
const K_GAL = 320;                                 // the galaxy: scene units per kpc
const FWD = 1100;                                  // corkscrew: forward scene units per simulated year
const YEARS_PER_SEC = 0.25;                        // corkscrew clock: one Earth year every 4 s
const TRAIL_YEARS = 3, TRAIL_N = 720;
const GAL_TURN_SEC = 40;                           // galaxy clock: one galactic year every 40 s
const ALPHA0 = Math.PI + 0.55;                     // where the camera sits, seen from the cosmos frame
const YOUNG_LIFE = 15;                             // Myr a young blue star stays bright after its birth in an arm (O/B stars: ~10)
const LG_SCALE = 0.024;                            // station 16: the whole scene shrunk evenly (true proportions): 774 kpc ≈ 5,900 units
const LG_ZOOM_MAX = 6;                             // ...and the view follows the pair in as they close, up to 6×
const LG_GYR_PER_SEC = 1/6;                        // station 16 clock: one billion years every 6 s
const LG_HOLD = 6;                                 // seconds to rest at the first close pass
const REG = {stable:0x34d399, elevated:0xfbbf24, critical:0xf87171, blind:0xcbd5e1, unknown:0x5eead4};
const SIZES = {Mercury:5, Venus:9, Earth:11, Mars:7, Jupiter:30, Saturn:26, Uranus:17, Neptune:16};
const COLS  = {Mercury:0xaaa099, Venus:0xe0bd7d, Earth:0x5eead4, Mars:0xc87958, Jupiter:0xd8b18c,
               Saturn:0xe3cc91, Uranus:0x8cd5de, Neptune:0x608de8};
const CONSTELLATION = {vLSR:'Hercules', vGal:'Cygnus', vCMB:'Crater (at the Leo border)', vMW:'Hydra', vLG:'Hydra', m31:'Andromeda'};

/* deterministic noise, so the galaxies are the same picture on every load */
function mulberry32(a){ return () => { a |= 0; a = a + 0x6D2B79F5 | 0; let t = Math.imul(a ^ a >>> 15, 1 | a);
  t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; }; }

/* stars that orbit on the graphics card: each carries its orbit (radius, starting angle, height,
   angular speed); kind 0 circles at its own speed, kind 1 is a young star born in a spiral arm
   (the arm pattern turns at uOmP) that drifts at its own speed and fades over uLife Myr */
const ORB_VS = `
  attribute vec4 aOrb; attribute vec2 aKind; attribute vec3 aCol;
  uniform float uT, uK, uSize, uPx, uSense, uOmP, uLife; uniform mat3 uBasis;
  varying vec3 vCol;
  void main() {
    float th, b = 1.0;
    if (aKind.x < 0.5) { th = aOrb.y + uSense*aOrb.w*uT; }
    else { float age = mod(uT + aKind.y, uLife);
           th = aOrb.y + uSense*(uOmP*(uT - age) + aOrb.w*age);
           b = pow(1.0 - age/uLife, 1.2); }
    vec3 p = uBasis*(vec3(aOrb.x*cos(th), aOrb.x*sin(th), aOrb.z)*uK);
    vCol = aCol*b;
    gl_Position = projectionMatrix*modelViewMatrix*vec4(p, 1.0);
    gl_PointSize = uSize*uPx;
  }`;
const ORB_FS = `
  uniform float uOpacity; varying vec3 vCol;
  void main() {
    gl_FragColor = vec4(vCol, uOpacity);
    #include <tonemapping_fragment>
    #include <colorspace_fragment>
  }`;

export function createMotion(THREE, scene, camera, hooks = {}) {
  const B = motionBudget();
  const X = darkBudget();                                   // masses, dark matter, dark energy (tested)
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
  const lg = new THREE.Group(); cosmos.add(lg);             // station 16: Andromeda, its black hole, the ships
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
    layer.append(el); const L = {el, obj, set, prio, show: true}; labels.push(L); return L;
  }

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
    const head = Math.min(opts.headMax ?? 90, len*.28);
    const shaft = new THREE.Mesh(new THREE.CylinderGeometry(opts.w ?? 6, opts.w ?? 6, len - head, 10), m);
    shaft.position.y = (len - head)/2; g.add(shaft);
    const cone = new THREE.Mesh(new THREE.ConeGeometry((opts.w ?? 6)*3.4, head, 16), m);
    cone.position.y = len - head/2; g.add(cone);
    g.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), d);
    const tip = new THREE.Object3D(); tip.position.y = len + (opts.tipPad ?? 40); g.add(tip);
    (opts.parent || arrows).add(g); return {g, tip, set};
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

  /* ── orbiting stars, on the graphics card ─────────────────────────────────────────────── */
  function orbitCloud(n, basis, sense, opts) {
    const orb = new Float32Array(n*4), kind = new Float32Array(n*2), col = new Float32Array(n*3);
    let i = 0;
    const put = (R, th, z, om, k, ph, c, s) => {
      if (i >= n) return; orb.set([R, th, z, om], i*4); kind.set([k, ph], i*2);
      const cc = new THREE.Color(c).multiplyScalar(s); col.set([cc.r, cc.g, cc.b], i*3); i++;
    };
    const finish = (set, base) => {
      const g = new THREE.BufferGeometry();
      g.setAttribute('position', new THREE.BufferAttribute(new Float32Array(i*3), 3));
      g.setAttribute('aOrb', new THREE.BufferAttribute(orb.subarray(0, i*4), 4));
      g.setAttribute('aKind', new THREE.BufferAttribute(kind.subarray(0, i*2), 2));
      g.setAttribute('aCol', new THREE.BufferAttribute(col.subarray(0, i*3), 3));
      const u = {uT:{value:0}, uK:{value:K_GAL}, uSize:{value:opts.size}, uPx:{value:1}, uOpacity:{value:1},
                 uSense:{value:sense}, uOmP:{value:opts.omP || 0}, uLife:{value:YOUNG_LIFE}, uBasis:{value:basis}};
      const m = mat(new THREE.ShaderMaterial({uniforms:u, vertexShader:ORB_VS, fragmentShader:ORB_FS,
        blending:THREE.AdditiveBlending}), base, set);
      const pts = new THREE.Points(g, m); pts.frustumCulled = false;
      pts.onBeforeRender = r => { u.uOpacity.value = m.opacity; u.uPx.value = r.getPixelRatio(); };
      return {pts, u, count: i};
    };
    return {put, finish};
  }

  /* ── the Milky Way (station 15): moving stars around measured anchors ───────────────────
     Every star circles the centre at the speed the Milky Way's mass demands at its radius
     (gala's model, its dark halo re-weighed to our measured 239 km/s at the Sun). The bar turns
     rigidly at its measured pattern speed. Young blue stars are born in the four arms (pattern
     speed 28.2 km/s/kpc), then drift at their own speed and fade, so the arms persist while every
     star moves through them — the density-wave picture. Shapes are schematic; speeds are not. */
  const OMP = DM.OMEGA_SPIRAL*KMS_KPC_PER_MYR, OMB = DM.OMEGA_BAR*KMS_KPC_PER_MYR;
  const barAngle = Math.PI - 27*Math.PI/180;    // bar's near end in the first quadrant, ~27° off the Sun–centre line
  const MW_BASIS = new THREE.Matrix3().set(0, 1, 0, 0, 0, 1, 1, 0, 0);   // galactic (x,y,z) → cosmos (y,z,x) = G2C
  const omTab = new Map(), omAt = R => { const k = Math.round(R*20); if (!omTab.has(k)) omTab.set(k, omegaOf(k/20 || 0.05, X.halo)); return omTab.get(k); };
  const mwCloud = orbitCloud(31000, MW_BASIS, -1, {size:1.8, omP:OMP});
  { const r = mulberry32(0x51611117), gauss = () => Math.sqrt(-2*Math.log(1 - r() + 1e-12))*Math.cos(2*Math.PI*r());
    const cb = Math.cos(barAngle), sb = Math.sin(barAngle);
    for (let i = 0; i < 4500; i++) {           // bar + bulge: rigid, at the bar's pattern speed
      const u = Math.max(-4.6, Math.min(4.6, gauss()*1.5)), v = gauss()*.55, z = gauss()*.38;
      const x = u*cb - v*sb, y = u*sb + v*cb;
      mwCloud.put(Math.hypot(x, y), Math.atan2(y, x), z, OMB, 0, 0, 0xffd9a0, .2 + r()*.28);
    }
    const PITCH = 1/Math.tan(12*Math.PI/180);
    for (let i = 0; i < 15500; i++) {          // young stars, born in four trailing arms (clockwise from the north)
      const k = Math.floor(r()*4), R = Math.min(15.5, 2.4 - Math.log(1 - r())*3.6);
      const phi = (-7 + 90*k)*Math.PI/180 + Math.log(R/3.5)*PITCH + gauss()*.13;
      const hii = r() < .05;
      mwCloud.put(R + gauss()*.22, phi, gauss()*.16, omAt(R), 1, r()*YOUNG_LIFE, hii ? 0xff9ec4 : 0xbcd4ff, hii ? 2.0 : .8 + r()*.8);
    }
    for (let i = 0; i < 11000; i++) {          // older stars of the disk, everywhere, each at its own speed
      const R = Math.min(16, .8 - Math.log(1 - r())*2.6), phi = r()*2*Math.PI;
      mwCloud.put(R, phi, gauss()*.25, omAt(R), 0, 0, 0x8890b8, .11 + r()*.18);
    }
  }
  const mw = mwCloud.finish('G', .9);
  galaxy.add(mw.pts);
  const sphereSmall = new THREE.SphereGeometry(1, 16, 12);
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
  /* dark matter, seen: two dots start together at 15 kpc. Gold moves at the measured speed; grey
     at the speed the stars and gas alone could hold in a circle there. One galactic year apart. */
  const wit = ['real', 'seen'].map((k, j) => {
    const col = j ? 0x9aa3b8 : 0xffc65c;
    const dot = new THREE.Mesh(sphere, mat(new THREE.MeshBasicMaterial({color:col}), 1, 'g')); dot.scale.setScalar(52); galaxy.add(dot);
    const pos = new Float32Array(120*3), g = new THREE.BufferGeometry(); g.setAttribute('position', new THREE.BufferAttribute(pos, 3));
    const line = new THREE.Line(g, mat(new THREE.LineBasicMaterial({color:col}), .8, 'g')); line.frustumCulled = false; galaxy.add(line);
    return {k, dot, pos, g, om: omegaOf(X.wit.R, X.halo, j === 1)};
  });

  /* ── Andromeda (station 16) ───────────────────────────────────────────────────────────────
     Where it really is (770 kpc, l 121.2°, b −21.6°), its disc tipped as we see it and turning
     the way its approaching (SW) and near (NW) sides say. Its stars circle at the flat speed its
     measured mass gives (231 km/s); the inner rise is schematic. Time here runs one billion years
     every 6 s, and Andromeda falls toward us along the computed head-on orbit. */
  const dirM31 = G2C(X.m31.gal).normalize();                 // from the Galactic centre
  const nM31 = G2C(X.m31.spin).normalize();
  const e1 = new THREE.Vector3(0, 1, 0).cross(nM31).normalize(), e2 = nM31.clone().cross(e1);
  const M31_BASIS = new THREE.Matrix3().set(e1.x, e2.x, nM31.x, e1.y, e2.y, nM31.y, e1.z, e2.z, nM31.z);
  const andromeda = new THREE.Group(); lg.add(andromeda);
  const vM31 = R => X.m31.vFlat*(1 - Math.exp(-R/1.2));
  const m31Cloud = orbitCloud(17000, M31_BASIS, 1, {size:1.7});
  { const r = mulberry32(0x31311118), gauss = () => Math.sqrt(-2*Math.log(1 - r() + 1e-12))*Math.cos(2*Math.PI*r());
    const om = R => vM31(Math.max(R, .05))/Math.max(R, .05)*KMS_KPC_PER_MYR;
    for (let i = 0; i < 3500; i++) {           // bulge
      const R = Math.abs(gauss())*1.6 + .05; m31Cloud.put(R, r()*2*Math.PI, gauss()*1.1, om(R)*.45, 0, 0, 0xffe0b0, .1 + r()*.16); }
    for (let i = 0; i < 9500; i++) {           // the disc
      const R = Math.min(30, .5 - Math.log(1 - r())*5.3); m31Cloud.put(R, r()*2*Math.PI, gauss()*.3, om(R), 0, 0, 0xc8d4ff, .16 + r()*.3); }
    for (let i = 0; i < 4000; i++) {           // the star-forming ring near 10 kpc
      const R = 10 + gauss()*.8, hii = r() < .25;
      m31Cloud.put(R, r()*2*Math.PI, gauss()*.15, om(R), 0, 0, hii ? 0xff9ec4 : 0x9ec8ff, hii ? .9 : .45 + r()*.4); }
  }
  const m31Pts = m31Cloud.finish('A', .95);
  andromeda.add(m31Pts.pts);
  /* M31*: 1.4 × 10⁸ suns at the centre (a symbol: the hole itself is far smaller than a pixel) */
  const bh = new THREE.Group(); andromeda.add(bh);
  bh.add(new THREE.Points(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3()]),
    mat(new THREE.PointsMaterial({color:0xfff1c1, size:7, sizeAttenuation:false}), 1, 'a')));
  bh.add(new THREE.Points(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3()]),
    mat(new THREE.PointsMaterial({color:0xffb86b, size:22, sizeAttenuation:false, blending:THREE.AdditiveBlending}), .35, 'a')));
  /* the two pulls on Andromeda, drawn at its centre: gravity toward us (dark matter + stars) and
     dark energy's push away from us, lengths in proportion */
  /* built at 1000 units for the pull; each frame they are scaled to ~95 px on screen, and the push
     to its share of the pull at that moment (it grows with distance, gravity with closeness) */
  const pullArrow = arrow(dirM31.clone().negate(), 1000/KM_S, 0x93c5fd, 'a', {w:17, headMax:190, parent:andromeda, tipPad:70});
  const pushArrow = arrow(dirM31, 1000*X.lg.ratio/KM_S, 0xf472b6, 'a', {w:17, headMax:150, parent:andromeda, tipPad:70});
  const ratioAt = r => X.lg.lam*r**3/(G_K*DM.M_LG);       // dark energy's push over gravity's pull at separation r
  /* the fall, sampled once: r(t) from now to the first close pass */
  const track = fallTrack(X.m31.r0, X.m31.v0);
  const rAt = t => { if (t <= 0) return track[0].r; for (let i = 1; i < track.length; i++) if (track[i].t >= t) {
      const a = track[i - 1], b = track[i], f = (t - a.t)/(b.t - a.t); return a.r + f*(b.r - a.r); } return track[track.length - 1].r; };
  const vAt = t => { const t1 = Math.max(0, t - .01), t2 = t + .01; return (rAt(t2) - rAt(t1))/(t2 - t1)/KPC_PER_GYR; };   // km/s
  const placeM31 = (t, out) => out.copy(GC_LOCAL).addScaledVector(dirM31, rAt(t)*K_GAL);

  /* ── two ships, coasting from the Sun toward Andromeda (fun, but the numbers are real) ──── */
  const shipMat = c => mat(new THREE.MeshBasicMaterial({color:c}), 1, 'a');
  function makeShip(color, name) {
    const g = new THREE.Group(), m = shipMat(color);
    const body = new THREE.Mesh(new THREE.CylinderGeometry(.34, .5, 2.2, 10), m); g.add(body);
    const nose = new THREE.Mesh(new THREE.ConeGeometry(.34, 1.1, 10), m); nose.position.y = 1.65; g.add(nose);
    const fin = new THREE.BoxGeometry(1.7, .55, .12);
    const f1 = new THREE.Mesh(fin, m); f1.position.y = -.8; g.add(f1);
    const f2 = f1.clone(); f2.rotation.y = Math.PI/2; g.add(f2);
    const flame = new THREE.Mesh(new THREE.ConeGeometry(.3, 1.3, 8),
      mat(new THREE.MeshBasicMaterial({color:0xffa53d, blending:THREE.AdditiveBlending}), .95, 'a'));
    flame.rotation.x = Math.PI; flame.position.y = -1.75; g.add(flame);
    const pathPos = new Float32Array(6), pathGeo = new THREE.BufferGeometry(); pathGeo.setAttribute('position', new THREE.BufferAttribute(pathPos, 3));
    const path = new THREE.Line(pathGeo, mat(new THREE.LineDashedMaterial({color, dashSize:400, gapSize:300}), .55, 'a'));
    path.frustumCulled = false; lg.add(path); lg.add(g);
    return {g, flame, path, pathPos, pathGeo, name, arrived: false, burst: 0};
  }
  const ships = {parker: makeShip(0xffd28a, 'parker'), voyager: makeShip(0x5eead4, 'voyager')};
  const burst = new THREE.Mesh(sphereSmall, new THREE.MeshBasicMaterial({color:0xffe9b0, transparent:true, depthWrite:false,
    blending:THREE.AdditiveBlending, opacity:0})); lg.add(burst);
  const lightPos = new Float32Array(6), lightGeo = new THREE.BufferGeometry(); lightGeo.setAttribute('position', new THREE.BufferAttribute(lightPos, 3));
  const lightLine = new THREE.Line(lightGeo, new THREE.LineBasicMaterial({color:0xfff7d6, transparent:true, depthWrite:false, opacity:0,
    blending:THREE.AdditiveBlending})); lightLine.frustumCulled = false; lg.add(lightLine);
  const kpcGyr = v => v*KPC_PER_GYR;
  const sunToLine = GC_LOCAL.dot(dirM31)/K_GAL;               // the Sun sits this far behind the centre along the line (kpc)
  const meetParker = (() => { for (let t = 0; t < 20; t += .002) if (kpcGyr(DM.V_PARKER)*t >= rAt(t) + sunToLine - 3) return t; return null; })();

  /* ── labels ──────────────────────────────────────────────────────────────────────────── */
  const dirTxt = k => `→ ${CONSTELLATION[k]}`;
  const f0 = v => v.toFixed(0);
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
  label(sgr, 'g', '#fff1c1', `Sgr A*<small>the central black hole · about 4.3 million suns</small>`, 4);
  const Lrun = label(runner, 'g', '#ffd98a', '', 2);
  label(here, 'g', '#ffe9b0', `you are here<small>${MEAS.R0} kpc = ${(Math.round(MEAS.R0*LY_PER_KPC/100)*100).toLocaleString('en-US')} ly from the centre</small>`, 6);
  label(wit[0].dot, 'g', '#ffc65c', `<b>${f0(X.wit.vReal)} km/s</b> measured<small>with the dark halo</small>`, 5.5);
  label(wit[1].dot, 'g', '#b8c0d4', `<b>${f0(X.wit.vSeen)} km/s</b> stars + gas alone<small>what visible matter could hold here</small>`, 5.4);
  const m31Top = new THREE.Object3D(), m31Low = new THREE.Object3D(); lg.add(m31Top, m31Low);   // label anchors above / below the centre
  const Lm31 = label(m31Top, 'a', '#93c5fd', 'Andromeda', 6);
  label(m31Low, 'a', '#ffe0a0', `M31* · 140 million suns<small>${f0(DM.M31_BH/DM.SGRA_BH)}× our own black hole</small>`, 7);
  const Lpark = label(ships.parker.g, 'a', '#ffd98a', '', 5);
  const Lvoy  = label(ships.voyager.g, 'a', '#5eead4', '', 4);
  const Llight = label(lightLine, 'a', '#fff7d6', '', 1); Llight.anchor = new THREE.Object3D(); lg.add(Llight.anchor); Llight.obj = Llight.anchor;
  const Lhome = label(here, 'a', '#ffe9b0', 'the Milky Way<small>with the Sun, and every ship we have built</small>', 3);

  /* ── live passengers: K⊕ and K_fix ─────────────────────────────────────────────────────── */
  const kNow = () => { const k = hooks.kfix ? hooks.kfix() : null;
    if (!k || k.offline || k.Kfix == null) return {ok:false};
    return {ok:true, K:k.Kfix, KC:k.K, regime:k.regime || 'unknown', W:k.W, blind:!!k.blind, weakest:k.weakestSense}; };
  const eNow = () => { const e = hooks.earth ? hooks.earth() : null;
    if (!e || e.k == null) return {ok:false}; return {ok:true, k:e.k, regime:e.regime || 'unknown'}; };
  let lastEarthReg = null;

  /* ── per frame ────────────────────────────────────────────────────────────────────────── */
  let simYears = 0, galClock = 0, lgClock = 0;
  const ease = x => x*x*(3 - 2*x);
  const clamp01 = x => Math.min(1, Math.max(0, x));
  const wrapPi = a => Math.atan2(Math.sin(a), Math.cos(a));
  const m31Bearing = Math.atan2(dirM31.x, dirM31.z);
  const target = new THREE.Vector3(), t16 = new THREE.Vector3(), m31Now = new THREE.Vector3(), qTmp = new THREE.Quaternion();
  const up = new THREE.Vector3(0, 1, 0), wp = new THREE.Vector3();
  const pxWorld = d => 2*d*Math.tan(camera.fov*Math.PI/360)/Math.max(1, innerHeight);
  function update(m, g, jd, dt, theta, yaw, a = 0) {
    const on = m > 0.001;
    cosmos.visible = on; layer.style.display = on ? '' : 'none';
    if (!on) { simYears = 0; galClock = 0; lgClock = 0; return; }
    const ge = ease(clamp01(g)), ae = ease(clamp01(a));
    simYears += dt*YEARS_PER_SEC*m*(1 - ge);
    galClock += dt*ge;
    if (ae > 0.05) lgClock += dt; else lgClock = 0;
    const jdSim = jd + simYears*365.25;

    /* station 16's clock: the fall runs from now to the first close pass, rests, and starts again */
    const tPass = X.lg.pass, runSec = tPass/LG_GYR_PER_SEC;
    if (lgClock > runSec + LG_HOLD) lgClock = 0;
    const tG = Math.min(tPass, lgClock*LG_GYR_PER_SEC), prog = tG/tPass;
    placeM31(tG, m31Now);

    /* the view: stations 14–15 turn with the camera; station 16 swings so the Milky Way–Andromeda
       line crosses the screen, leans toward Andromeda, and zooms a little as the two close in */
    const rot15 = 0.9*theta - ALPHA0;
    const rot16 = (theta + (yaw || 0)) - (m31Bearing - Math.PI/2 + 0.3);
    cosmos.rotation.y = rot15 + ae*wrapPi(rot16 - rot15);
    const zoom = Math.min(LG_ZOOM_MAX, X.m31.r0/Math.max(rAt(tG), 1));
    t16.copy(GC_LOCAL).lerp(m31Now, 0.45 + 0.35*ease(prog));
    t16.y -= 120*pxWorld(camera.position.length())/(LG_SCALE*zoom);    // lift the pair into the open middle of the page
    target.copy(GC_LOCAL).multiplyScalar(ge).lerp(t16, ae);
    const sc = Math.exp(ae*Math.log(LG_SCALE*zoom));
    cosmos.scale.setScalar(sc);
    cosmos.position.copy(target).applyQuaternion(cosmos.quaternion).multiplyScalar(-sc);
    helix.scale.setScalar(Math.max(1e-3, m*(1 - .95*ge)));
    arrows.scale.setScalar(Math.max(1e-3, m));

    /* opacities: 'h' corkscrew, 'g' galaxy furniture, 'G' galaxy stars, 'b' both, 'm' motes, 'a' Andromeda */
    const near = ease(prog);                                   // station 16: tiny galaxies stay dim enough to show colour
    const w = {h: m*(1 - ge), g: m*ge*(1 - ae), G: m*ge*(1 - ae*(.45 - .15*near)), b: m*(1 - ae), m: m*(1 - ge), a: m*ae,
               A: m*ae*(.34 + .26*near)};
    for (const f of fade) f.m.opacity = f.base*w[f.set];
    galaxy.visible = ge > 0.01; motes.visible = ge < 0.99; lg.visible = ae > 0.01;
    for (const a2 of Object.values(A)) a2.g.visible = w[a2.set] > 0.01;
    mw.u.uSize.value = 1.8 - .4*ae*(1 - near); m31Pts.u.uSize.value = 1.4 + .4*near;

    /* the corkscrew: each trail point is where the planet was, left behind by the Sun's travel */
    if (w.h > 0.002) {
      for (const p of planets) {
        for (let k = 0; k < TRAIL_N; k++) {
          const age = TRAIL_YEARS*k/(TRAIL_N - 1);
          placeAt(jdSim - age*365.25, p, tmp).addScaledVector(fwd, -FWD*age);
          p.pos[k*3] = tmp.x; p.pos[k*3+1] = tmp.y; p.pos[k*3+2] = tmp.z;
        }
        p.line.geometry.attributes.position.needsUpdate = true;
        placeAt(jdSim, p, p.mesh.position);
      }
    }
    /* Earth's orbital velocity arrow, and its colour from K⊕ */
    placeAt(jdSim + .5, earth, tmp); placeAt(jdSim - .5, earth, tmp2);
    earthArrow.position.copy(earth.mesh.position);
    earthArrow.quaternion.setFromUnitVectors(up, tmp.sub(tmp2).normalize());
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
    if (motes.visible) {
      const step = FWD*dt*YEARS_PER_SEC*m*(1 - ge);
      for (let i = 0; i < MOTES; i++) {
        const o = i*3; motePos[o] -= fwd.x*step; motePos[o+1] -= fwd.y*step; motePos[o+2] -= fwd.z*step;
        if (motePos[o]*fwd.x + motePos[o+1]*fwd.y + motePos[o+2]*fwd.z < -MR) {
          motePos[o] += fwd.x*2*MR; motePos[o+1] += fwd.y*2*MR; motePos[o+2] += fwd.z*2*MR; }
      }
      moteGeo.attributes.position.needsUpdate = true;
    }

    /* the galaxy: every star on its own orbit; a dot runs the Sun's orbit, one turn per 40 s */
    if (galaxy.visible) {
      const turns = galClock/GAL_TURN_SEC, tMyr = turns*B.galYearMyr;
      mw.u.uT.value = tMyr; m31Pts.u.uT.value = tMyr;
      const a0 = Math.PI, a1 = Math.PI - 2*Math.PI*(turns % 1);
      runner.position.copy(G2C([MEAS.R0*Math.cos(a1), MEAS.R0*Math.sin(a1), 0])).multiplyScalar(K_GAL);
      const span = Math.min(2*Math.PI*(turns % 1), 2*Math.PI);
      for (let j = 0; j < 160; j++) { const a = a0 - span*j/159;
        const v = G2C([MEAS.R0*Math.cos(a), MEAS.R0*Math.sin(a), 0]).multiplyScalar(K_GAL);
        runTrailPos[j*3] = v.x; runTrailPos[j*3+1] = v.y; runTrailPos[j*3+2] = v.z; }
      runTrailGeo.attributes.position.needsUpdate = true;
      Lrun.el.innerHTML = `+${Math.round((turns % 1)*B.galYearMyr)} million years<small>one galactic year = ${B.galYearMyr.toFixed(0)} Myr</small>`;
      /* the two witnesses restart with the runner, at the Sun's side of the centre */
      const tw = (turns % 1)*B.galYearMyr, Rw = X.wit.R;
      for (const wv of wit) {
        const th = Math.PI - wv.om*tw;
        wv.dot.position.copy(G2C([Rw*Math.cos(th), Rw*Math.sin(th), 0])).multiplyScalar(K_GAL);
        for (let j = 0; j < 120; j++) { const t2 = Math.PI - wv.om*tw*j/119;
          const v = G2C([Rw*Math.cos(t2), Rw*Math.sin(t2), 0]).multiplyScalar(K_GAL);
          wv.pos[j*3] = v.x; wv.pos[j*3+1] = v.y; wv.pos[j*3+2] = v.z; }
        wv.g.attributes.position.needsUpdate = true;
      }
    }

    /* Andromeda's fall, the ships, the light */
    if (lg.visible) {
      andromeda.position.copy(m31Now);
      const vNow = vAt(tG), rNow = rAt(tG), passed = tG >= tPass - 1e-6;
      Lm31.el.innerHTML = passed
        ? `first close pass · <b>+${tPass.toFixed(2)} billion years</b><small>computed head-on · van der Marel 2012's full simulation: ${DM.T_PASS_VDM}</small>`
        : `Andromeda · <b>+${tG.toFixed(2)} billion years</b><small>${(rNow*LY_PER_KPC/1e6).toFixed(2)} million ly away · falling at ${f0(-vNow)} km/s</small>`
          + `<small><span style="color:#93c5fd">gravity in (${f0(100*X.lg.darkShare)} % dark matter)</span> · <span style="color:#f9a8d4">dark energy out: ${(100*ratioAt(rNow)).toFixed(ratioAt(rNow) < .01 ? 2 : 1)} % of it</span></small>`;
      andromeda.getWorldPosition(wp);
      const upx = pxWorld(wp.distanceTo(camera.position))/sc;      // local units per screen pixel at Andromeda
      const kA = 95*upx/1000, rNow2 = rAt(tG);
      pullArrow.g.scale.setScalar(kA); pullArrow.g.position.copy(dirM31).multiplyScalar(-30*upx);
      pushArrow.g.scale.setScalar(kA*ratioAt(rNow2)/X.lg.ratio); pushArrow.g.position.copy(dirM31).multiplyScalar(30*upx);
      m31Top.position.copy(m31Now).y += 58*upx; m31Low.position.copy(m31Now).y -= 46*upx;
      for (const s of Object.values(ships)) {
        const v = s.name === 'parker' ? DM.V_PARKER : DM.V_VOYAGER;
        let dist = kpcGyr(v)*tG;                                // kpc from the Sun along the line
        const there = s.name === 'parker' && meetParker != null && tG >= meetParker;
        if (there && !s.arrived) s.burst = 1;
        s.arrived = there;
        if (there) {
          const ang = lgClock*2.2, Rorb = 24*upx;               // circles M31*, 24 px out (not to scale)
          s.g.position.copy(m31Now).addScaledVector(e1, Math.cos(ang)*Rorb).addScaledVector(e2, Math.sin(ang)*Rorb);
          tmp.copy(e1).multiplyScalar(-Math.sin(ang)).addScaledVector(e2, Math.cos(ang));
          dist = kpcGyr(v)*meetParker;
        } else {
          s.g.position.copy(dirM31).multiplyScalar(dist*K_GAL); tmp.copy(dirM31);
        }
        s.g.quaternion.setFromUnitVectors(up, tmp.normalize());
        s.g.getWorldPosition(wp); const dcam = wp.distanceTo(camera.position);
        s.g.scale.setScalar(Math.max(1e-6, 18*pxWorld(dcam)/4.2/sc));          // the ship is 4.2 units long: ~18 px on screen
        s.flame.scale.set(1, .7 + .6*Math.abs(Math.sin(lgClock*23 + (s.name === 'parker' ? 0 : 1.7))), 1);
        s.pathPos.set([0, 0, 0, ...(s.arrived ? m31Now.toArray() : s.g.position.toArray())]);
        s.pathGeo.attributes.position.needsUpdate = true; s.path.computeLineDistances();
        if (s.burst > 0) { s.burst = Math.max(0, s.burst - dt*.8);
          burst.position.copy(m31Now); burst.scale.setScalar((1 - s.burst)*70*upx + 1);
          burst.material.opacity = .55*s.burst*w.a; }
      }
      Lpark.el.innerHTML = ships.parker.arrived
        ? `SIGIL-1 has arrived<small>circling M31* (orbit not to scale) · it met Andromeda halfway</small>`
        : `SIGIL-1 · Parker's record pace<small>${f0(DM.V_PARKER)} km/s · coasting · alone it would need ${X.ships.parker.gyr.toFixed(1)} billion years</small>`;
      const pctVoy = 100*kpcGyr(DM.V_VOYAGER)*tG/X.m31.r0;
      Lvoy.el.innerHTML = `SIGIL-2 · Voyager's pace<small>${DM.V_VOYAGER.toFixed(0)} km/s · ${pctVoy.toFixed(1)} % of the way · ${X.ships.voyager.gyr.toFixed(0)} billion years for the trip</small>`;
      /* light: 2.5 million years, a blink at this clock */
      const lt = Math.max(0, 1 - lgClock/2.5);
      lightPos.set([0, 0, 0, m31Now.x, m31Now.y, m31Now.z]); lightGeo.attributes.position.needsUpdate = true;
      lightLine.material.opacity = .7*lt*w.a;
      Llight.anchor.position.copy(m31Now).multiplyScalar(.5);
      Llight.show = lt > 0.05;
      Llight.el.innerHTML = `light makes the trip in ${X.ships.lightMyr.toFixed(1)} million years<small>a blink at this clock · tonight's Andromeda light left before Homo sapiens existed</small>`;
      Lhome.show = !passed || lgClock < runSec + 1;
      if (!ships.parker.arrived) burst.material.opacity = 0;
    }

    /* labels: project, hide the ones that collide or belong to a faded set */
    cosmos.updateMatrixWorld(true);
    const placed = [];
    for (const L of [...labels].sort((a, b) => b.prio - a.prio)) {
      if (w[L.set] < 0.35 || (L.set === 'g' && !galaxy.visible) || L.show === false) { L.el.hidden = true; continue; }
      L.obj.getWorldPosition(tmp); tmp.project(camera);
      const hw = (L.el.offsetWidth || 120)/2;            // keep the whole label on screen, not just its centre
      const x = Math.min(innerWidth - hw - 6, Math.max(hw + 6, (tmp.x*.5 + .5)*innerWidth)), y = (-tmp.y*.5 + .5)*innerHeight - 14;
      const px = (tmp.x*.5 + .5)*innerWidth;
      const onScreen = tmp.z > -1 && tmp.z < 1 && px > 10 && px < innerWidth - 10 && y > 70 && y < innerHeight - 30;
      const lw = L.el.offsetWidth || 120, lh = L.el.offsetHeight || 28;
      const blocked = placed.some(p => Math.abs(p.x - x) < (p.w + lw)/2 + 6 && Math.abs(p.y - y) < (p.h + lh)/2 + 2);
      L.el.hidden = !onScreen || blocked;
      if (onScreen && !blocked) placed.push({x, y, w: lw, h: lh});
      L.el.style.left = x + 'px'; L.el.style.top = y + 'px'; L.el.style.opacity = Math.min(1, (w[L.set] - .35)/.4);
    }
  }

  /* ── words: the stations and their panels ─────────────────────────────────────────────── */
  const f1 = (v, d = 1) => v == null || !isFinite(v) ? '—' : v.toFixed(d);
  const dec = v => (v >= 0 ? '+' : '−') + Math.abs(v).toFixed(0) + '°';
  const where = k => `${CONSTELLATION[k]} · RA ${fmtRA(B[k].ra)}, Dec ${dec(B[k].dec)}`;
  const a = (s) => `<a href="${SRC[s].url}" target="_blank" rel="noopener">${SRC[s].short}</a>`;
  const d = (s) => `<a href="${DSRC[s].url}" target="_blank" rel="noopener">${DSRC[s].short}</a>`;
  const e12 = v => (v/1e12).toFixed(2) + ' × 10¹²';
  const e11 = v => (v/1e11).toFixed(1) + ' × 10¹¹';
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
  const antigravityRow = () => row('could anti-gravity do it instead?', `no: ${f1(X.antigravity.upExcludedSigma)}σ`,
    `Some ideas (the Dirac–Milne universe is the best known) replace dark matter and dark energy with antimatter that falls <b>up</b>. ${d('alphag')} dropped antihydrogen at CERN: it falls <b>down</b>, at ${X.antigravity.a} ± ${f1(X.antigravity.sigma, 2)} g. Falling up (−1 g) is ${f1(X.antigravity.upExcludedSigma)} standard deviations away (the paper: p &lt; 10⁻¹⁵). So the dark halo stays.`);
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
    + row('one galactic year', `${f1(B.galYearMyr)} Myr`, `2πR₀/Θ₀ with Θ₀ = ${f1(B.theta0)} km/s (derived). Clockwise seen from the north Galactic pole.`)
    + row('stars + gas alone, at the Sun', `${f1(X.sun.vBary)} km/s`, `the speed visible matter could hold. Measured: ${f1(X.theta0)}. The rest is the dark halo: ${f1(100*X.darkShareSun, 0)} % of the pull here.`)
    + row('at 15 kpc (the two dots)', `${f0(X.wit.vReal)} vs ${f0(X.wit.vSeen)} km/s`, 'gold moves at the measured speed, grey at what stars and gas alone could hold; one galactic year is enough to pull them apart')
    + row('dark matter here', `${f1(X.rhoDMGeV, 2)} GeV/cm³`, `about one proton\'s mass in every ${f1(0.938/X.rhoDMGeV, 1)} cm³, unseen. The whole halo: ${e12(X.M200)} suns within ${f0(X.R200)} kpc; stars and gas: ${(X.baryons/1e10).toFixed(1)} × 10¹⁰.`)
    + row('the mass model', 'gala MilkyWayPotential2022', `${d('gala')}: at 8.12 kpc it gives ${f1(X.pub.vTot)} km/s (Gaia's curve: 229). Its halo re-weighed ×${f1(X.haloScale, 2)} to meet our ${f1(X.theta0)} km/s; the disk drawn razor-thin.`)
    + row('spiral arms turn at', `${DM.OMEGA_SPIRAL} ± ${DM.OMEGA_SPIRAL_ERR} km/s/kpc`, `${d('dias')}. Blue stars are born in an arm, drift at their own speed and fade within ${YOUNG_LIFE} million years, so the arms persist while every star moves through them. The bar turns at ${DM.OMEGA_BAR} ± ${DM.OMEGA_BAR_ERR} (${d('clarke')}).`)
    + row('escape speed here', `${f0(X.vEsc)} km/s`, 'from this model: what it would take to leave the Milky Way from the Sun\'s orbit')
    + antigravityRow()
    + row('the whole Milky Way vs the CMB', `${f1(B.vMW.speed)} km/s`, `${where('vMW')} · <b>derived</b>: Planck's ${MEAS.vCMB} km/s minus our ${f1(B.vGal.speed)} km/s orbit`)
    + row('Local Group vs the CMB', `${MEAS.vLG} ± ${MEAS.vLGerr} km/s`, `${where('vLG')} · ${a('kogut')} · ${f1(B.mwVsLG)}° from the derived Milky Way direction: an independent cross-check`)
    + `<div class="note">Measured: distances, speeds, directions, pattern speeds. <b>Schematic</b>: the shapes of the disk, bar and arms. Every star's speed comes from the mass model.</div>`
    + gaugeRows();
  const panelAndromeda = () =>
      row('Andromeda', `${DM.D_M31} kpc · −${f1(-DM.VRAD_M31)} km/s`, `2.5 million light-years, falling toward us head-on · ${d('vdm2')}`)
    + row('first close pass', `${f1(X.lg.pass, 2)} billion years`, `computed here as a head-on fall of two point masses (${e12(DM.M_LG)} suns, ${d('vdm2')}). The full simulation says ${DM.T_PASS_VDM}, merging at ${DM.T_MERGE_VDM} (${d('vdm3')}); with newer data a merger within 10 billion years is about even odds (${d('sawala')}).`)
    + row('dark energy\'s push', `${f0(100*X.lg.ratio)} % of the pull`, `Λ from ${d('planck6')} (Ω<sub>Λ</sub> = ${f1(X.lg.OL, 3)}, H₀ = ${DM.H0}). It delays the pass by ${f0(X.lg.deDelayMyr)} million years. Beyond ${f1(X.lg.rZG/1000, 2)} Mpc from the Local Group the push wins and galaxies drift apart for ever.`)
    + row('mass needed for the fall', `${e12(X.lg.mTiming)} suns`, `the timing argument (Kahn &amp; Woltjer, 1959): flung apart by the Big Bang, the two galaxies must have turned round in ${DM.AGE_GYR} billion years to arrive at today's distance and speed. van der Marel 2012: 4.93 ± 1.63. Stars and gas of both: ${e11(X.lg.seen)}, so <b>${f0(100*X.lg.darkShare)} % of the Local Group is dark</b>.`)
    + row('M31*, Andromeda\'s black hole', `${(DM.M31_BH/1e8).toFixed(1)} × 10⁸ suns`, `1.1–2.3 × 10⁸, ${d('bender')} · about ${f0(DM.M31_BH/DM.SGRA_BH)}× Sgr A*. Andromeda's stars circle at ${f0(X.m31.vFlat)} km/s, from its measured ${e11(DM.M31_MDYN)} suns inside ${DM.M31_RDYN} kpc, ${DM.M31_DM_TO_BARY}× more dark than bright (${d('chemin')}).`)
    + row('its spin vs ours', `${f0(X.m31.spinAngle)}°`, 'inferred from its near side (north-west) and approaching side (south-west); the disc is tipped 77° to our line of sight')
    + row('SIGIL-1 · Parker\'s record pace', `${X.ships.parker.gyr.toFixed(2)} billion years`, `${DM.V_PARKER} km/s, the fastest anything built has gone (${d('parker')}). Coasting, it meets Andromeda on the way after ${meetParker == null ? '—' : f1(meetParker, 1)} billion years, because Andromeda comes to meet it.`)
    + row('SIGIL-2 · Voyager 1\'s pace', `${f0(X.ships.voyager.gyr)} billion years`, `${DM.V_VOYAGER} km/s: ${f1(X.ships.voyager.gyr/DM.AGE_GYR, 1)}× the age of the universe. Andromeda arrives long before.`)
    + row('light', `${f1(X.ships.lightMyr, 2)} million years`, 'the Andromeda you see tonight left before Homo sapiens existed')
    + `<div class="note"><b>The serious part:</b> neither ship could really make it. Leaving the Milky Way from here takes about ${f0(X.vEsc)} km/s (the model above); every probe we have launched still circles the Galaxy with the Sun. The ships here coast in straight lines and ignore gravity, and the orbit round M31* is not to scale. The galaxies' shapes are schematic; their places, speeds, masses and the fall are computed.</div>`
    + antigravityRow()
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
    {key:'galaxy', label:'15 · the Milky Way', title:'The Milky Way, and the mass you cannot see',
     text:`The view re-levels on the Galaxy's plane, north up, and every star moves: each circles the centre at
       the speed the Milky Way's mass demands at its distance, one galactic year (${f1(B.galYearMyr, 0)} million years) every
       ${GAL_TURN_SEC} s. Stars and gas alone could hold only ${f0(X.sun.vBary)} km/s at the Sun; we measure ${f0(X.theta0)}. The rest of
       the pull is a halo of dark matter, and the two dots at 15 kpc show the difference: gold at the real speed,
       grey at what visible matter alone allows. Blue stars are born in the spiral arms and drift out of them.`,
     fig:`stars at the speed the mass demands · <b class="hot">dark halo ${f0(100*X.darkShareSun)} % of the pull at the Sun</b>`,
     cam:{r:15000, tilt:.95, spin:.012, focus:0}, panel:'galaxy', globe:1, fac:0, motion:1, galaxy:1},
    {key:'andromeda', label:'16 · Andromeda', title:'Andromeda is falling toward us',
     text:`Pull back to the Local Group, everything at its true proportions. Andromeda, ${DM.D_M31} kpc away, is falling
       toward us at ${f0(-DM.VRAD_M31)} km/s; here a billion years pass every six seconds. Gravity, ${f0(100*X.lg.darkShare)} % of it from dark matter,
       pulls it in; dark energy pushes back with ${f0(100*X.lg.ratio)} % of that. The first close pass comes in about
       ${f1(X.lg.pass, 1)} billion years. At its heart sits M31*, a black hole of 140 million suns. Two ships set off to meet
       it at our fastest speeds — and find out how far that gets you.`,
     fig:`computed: the fall, the timing mass, dark energy's push · <b class="hot">ships coast; galaxy shapes schematic</b>`,
     cam:{r:16000, tilt:.34, spin:.008, focus:0}, panel:'andromeda', globe:1, fac:0, motion:1, galaxy:1, andromeda:1},
  ];

  return {update, stations, panel:k => k === 'galaxy' ? panelGalaxy() : k === 'andromeda' ? panelAndromeda() : panelMotion(),
          budget:B, dark:X, compress, objects:{cosmos, helix, galaxy, arrows, lg, andromeda, ships},
          debug:{setFallClock: sec => { lgClock = sec; }, get fallClock() { return lgClock; }}};   // for the screenshot tests
}
