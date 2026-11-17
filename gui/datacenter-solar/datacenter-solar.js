// Solar-system context for the SIGIL datacenter. Distances compressed for legibility.
// Orbital radii: NASA planetary fact sheets. G and c: Flux Science constants.rs.
export function createSolarSystem(THREE, scene, camera) {
  const G = 6.67430e-11, C = 2.99792458e8, AU = 149597870700;
  const solarMass = 1.98847e30;
  const group = new THREE.Group(); scene.add(group); group.visible = false;
  const orbitRadius = au => 620 * Math.pow(au, .45);
  const defs = [
    ['Mercury', .387, 5, 0xaaa099], ['Venus', .723, 9, 0xe0bd7d],
    ['Earth', 1, 9, 0x5eead4], ['Mars', 1.524, 7, 0xc87958],
    ['Jupiter', 5.204, 32, 0xd8b18c], ['Saturn', 9.573, 27, 0xe3cc91],
    ['Uranus', 19.165, 18, 0x8cd5de], ['Neptune', 30.178, 17, 0x608de8]
  ];
  const sphere = new THREE.SphereGeometry(1, 32, 24);
  const labelLayer = document.createElement('div'); labelLayer.id = 'solar-labels';
  document.getElementById('ui').prepend(labelLayer);
  const labels = [];
  function label(name, object, au) {
    const el = document.createElement('span'); el.className = 'solar-label';
    el.textContent = name; labelLayer.append(el); labels.push({el, object, au});
  }
  const star = new THREE.Mesh(sphere, new THREE.MeshBasicMaterial({color:0xffd28a}));
  star.scale.setScalar(48); group.add(star); label('Sun', star, 0);
  const halo = new THREE.Mesh(sphere, new THREE.MeshBasicMaterial({color:0xffa44c, transparent:true, opacity:.09, side:THREE.BackSide}));
  halo.scale.setScalar(68); group.add(halo);
  const planets = defs.map(([name, au, radius, color], i) => {
    const mesh = new THREE.Mesh(sphere, new THREE.MeshBasicMaterial({color}));
    mesh.scale.setScalar(radius); group.add(mesh); label(name, mesh, au);
    const points = Array.from({length:161}, (_, j) => {
      const angle = j/160 * Math.PI*2, r = orbitRadius(au);
      return new THREE.Vector3(Math.cos(angle)*r, 0, Math.sin(angle)*r);
    });
    group.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints(points),
      new THREE.LineBasicMaterial({color:name==='Earth'?0x5eead4:0x7971ac, transparent:true, opacity:name==='Earth'?.5:.22})));
    if (name==='Saturn') {
      const ring = new THREE.Mesh(new THREE.RingGeometry(35, 53, 64),
        new THREE.MeshBasicMaterial({color:0xd7c599, side:THREE.DoubleSide, transparent:true, opacity:.7}));
      ring.rotation.x = Math.PI*.39; mesh.add(ring); ring.scale.setScalar(1/radius);
    }
    return {name, au, mesh, phase:i*2.399963, period:2*Math.PI*Math.sqrt((au*AU)**3/(G*solarMass))/86400};
  });
  const earth = planets[2];
  const pos = new THREE.Vector3();
  const panel = `<div class="row"><span>Earth → Sun</span><b>1 AU · 149.6 million km</b></div>
    <div class="row"><span>Light travel at 1 AU</span><b>${(AU/C).toFixed(1)} seconds</b></div>
    <div class="row"><span>Earth orbit, Kepler model</span><b>${earth.period.toFixed(2)} days</b></div>
    <div class="note">Circular, coplanar orbits using T = 2π√(a³/GM). Phases are illustrative, <b>not a live ephemeris</b>. Orbit radii use a^0.45; body sizes are enlarged independently. The datacenter globe stays at the origin; its Earth marker locates it here.<br><br>G and c match <a href="/datacenter-science.json" target="_blank" rel="noopener">Flux Science constants</a>. Orbital distances: <a href="https://nssdc.gsfc.nasa.gov/planetary/factsheet/" target="_blank" rel="noopener">NASA fact sheets</a>. Earth rotation and network readings retain their existing live feeds.</div>`;
  function update(amount, jd) {
    group.visible = amount > .001;
    labelLayer.style.opacity = Math.max(0, (amount-.65)/.35);
    if (!group.visible) return;
    for (const p of planets) {
      const angle = p.phase + 2*Math.PI*(jd-2451545)/p.period;
      const r = orbitRadius(p.au); p.mesh.position.set(Math.cos(angle)*r,0,Math.sin(angle)*r);
    }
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
  return {update, panel, constants:{G,C,AU,solarMass}, planets:planets.map(({name,au,period})=>({name,au,period}))};
}
