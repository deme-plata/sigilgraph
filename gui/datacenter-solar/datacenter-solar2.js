// Solar-system context for the SIGIL datacenter (station 13), v2 — 2026-11-17.
// v1 (datacenter-solar.js, 2026-11-05) drew circular orbits in the equator's plane with
// illustrative phases, turning clockwise. v2 puts each planet where JPL's approximate orbital
// elements place it tonight, in the real ecliptic, in the same sky frame the globe turns in —
// so the Sun here sits exactly where the globe's daylight comes from (the page measures it).
// Distances stay compressed (a^0.45) and bodies enlarged, as before.
import {planetsAt, PLANETS, helio, eclToEq, MEAS, SRC, norm} from '/datacenter-sky.js?v=20261117-1';

export function createSolarSystem(THREE, scene, camera) {
  const {G, c: C, AU, Msun: solarMass} = MEAS;
  const group = new THREE.Group(); scene.add(group); group.visible = false;
  const orbitRadius = au => 620 * Math.pow(au, .45);
  /* the page's world frame is equatorial with the celestial pole up: (x, y, z)_eq → (x, z, −y) */
  const toWorld = (eq, out) => out.set(eq[0], eq[2], -eq[1]);
  const place = (ecl, out) => toWorld(eclToEq(ecl), out).normalize().multiplyScalar(orbitRadius(norm(ecl)));
  const sizes = {Mercury:5, Venus:9, Earth:9, Mars:7, Jupiter:32, Saturn:27, Uranus:18, Neptune:17};
  const colors = {Mercury:0xaaa099, Venus:0xe0bd7d, Earth:0x5eead4, Mars:0xc87958, Jupiter:0xd8b18c,
                  Saturn:0xe3cc91, Uranus:0x8cd5de, Neptune:0x608de8};
  const sphere = new THREE.SphereGeometry(1, 32, 24);
  const labelLayer = document.createElement('div'); labelLayer.id = 'solar-labels';
  document.getElementById('ui').prepend(labelLayer);
  const labels = [];
  function label(name, object) {
    const el = document.createElement('span'); el.className = 'solar-label';
    el.textContent = name; labelLayer.append(el); labels.push({el, object});
  }
  const star = new THREE.Mesh(sphere, new THREE.MeshBasicMaterial({color:0xffd28a}));
  star.scale.setScalar(48); group.add(star); label('Sun', star);
  const halo = new THREE.Mesh(sphere, new THREE.MeshBasicMaterial({color:0xffa44c, transparent:true, opacity:.09, side:THREE.BackSide}));
  halo.scale.setScalar(68); group.add(halo);
  const jd0 = Date.now()/86400000 + 2440587.5;
  const planets = PLANETS.map(([name, el, rate]) => {
    const mesh = new THREE.Mesh(sphere, new THREE.MeshBasicMaterial({color:colors[name]}));
    mesh.scale.setScalar(sizes[name]); group.add(mesh); label(name, mesh);
    const period = 365.25*Math.pow(el[0], 1.5);      // days; one sweep of the real (elliptic, inclined) orbit
    const points = Array.from({length:181}, (_, j) => place(helio(jd0 + period*j/180, el, rate), new THREE.Vector3()));
    group.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints(points),
      new THREE.LineBasicMaterial({color:name==='Earth'?0x5eead4:0x7971ac, transparent:true, opacity:name==='Earth'?.5:.22})));
    if (name==='Saturn') {
      const ring = new THREE.Mesh(new THREE.RingGeometry(35, 53, 64),
        new THREE.MeshBasicMaterial({color:0xd7c599, side:THREE.DoubleSide, transparent:true, opacity:.7}));
      ring.rotation.x = Math.PI*.39; mesh.add(ring); ring.scale.setScalar(1/sizes[name]);
    }
    return {name, el, rate, au:el[0], mesh, period:2*Math.PI*Math.sqrt((el[0]*AU)**3/(G*solarMass))/86400};
  });
  const earth = planets.find(p => p.name === 'Earth');
  const pos = new THREE.Vector3();
  let sunCheckDeg = null;
  const panelHTML = () => `<div class="row"><span>Earth → Sun</span><b>1 AU · 149.6 million km</b></div>
    <div class="row"><span>Light travel at 1 AU</span><b>${(AU/C).toFixed(1)} seconds</b></div>
    <div class="row"><span>Earth orbit, Kepler model</span><b>${earth.period.toFixed(2)} days</b></div>
    <div class="row"><span>this Sun vs the globe's daylight</span><b>${sunCheckDeg == null ? '—' : sunCheckDeg.toFixed(2) + '° apart'}</b></div>
    <div class="note">Every planet stands where <a href="${SRC.jpl.url}" target="_blank" rel="noopener">JPL's approximate orbital elements</a>
      put it tonight, on its real elliptical, inclined orbit, in the real ecliptic — tipped 23.4° to the globe's equator,
      which is the tilt that makes our seasons. Two independent formulas agree: the Sun drawn here and the Sun that lights
      the globe (a Meeus ephemeris) point the same way to within the figure above. Distances are compressed (a<sup>0.45</sup>)
      and bodies enlarged. Scroll on to watch the whole system move.<br><br>G and c match
      <a href="/datacenter-science.json" target="_blank" rel="noopener">Flux Science constants</a> (CODATA 2022).</div>`;
  function update(amount, jd) {
    group.visible = amount > .001;
    labelLayer.style.opacity = Math.max(0, (amount-.65)/.35);
    if (!group.visible) return;
    const now = planetsAt(jd);
    for (const p of planets) place(now.find(q => q.name === p.name).pos, p.mesh.position);
    // Keep the original, live Earth at the centre as its surroundings emerge.
    group.position.copy(earth.mesh.position).multiplyScalar(-1);
    group.scale.setScalar(amount);
    group.position.multiplyScalar(amount);
    group.updateMatrixWorld(true);
    const bounds = [];
    for (const l of [...labels].sort((a,b)=>(a.el.textContent==='Earth'?-1:0)-(b.el.textContent==='Earth'?-1:0))) {
      l.object.getWorldPosition(pos); pos.project(camera);
      const x=(pos.x*.5+.5)*innerWidth, y=(-pos.y*.5+.5)*innerHeight-22;
      const onScreen=pos.z>-1 && pos.z<1 && x>20 && x<innerWidth-20 && y>65 && y<innerHeight-35;
      const blocked = bounds.some(b=>Math.abs(b.x-x)<85 && Math.abs(b.y-y)<24);
      l.el.hidden = !onScreen || blocked;
      if (onScreen && !blocked) bounds.push({x,y});
      l.el.style.left=x+'px'; l.el.style.top=y+'px';
    }
  }
  /* the direction from the Earth to the Sun, in the page's world frame */
  function sunDirFromEarth(jd) {
    const e = planetsAt(jd).find(q => q.name === 'Earth').pos;
    return toWorld(eclToEq([-e[0], -e[1], -e[2]]), new THREE.Vector3()).normalize();
  }
  return {update, get panel(){ return panelHTML(); }, sunDirFromEarth, setSunCheck: d => { sunCheckDeg = d; },
          constants:{G, C, AU, solarMass}, planets:planets.map(({name,au,period})=>({name,au,period}))};
}
