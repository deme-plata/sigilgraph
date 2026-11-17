/*
 * sigil-corkscrew-frontpage.mjs — the words beside the front page's corkscrew.
 * 2026-11-17 (rocky; Viktor: "make the corkscrew animation also show on the front page").
 *
 * The band's markup is static in index.html (it paints on the first byte, with the same
 * numbers printed in it). This script re-reads those numbers from /datacenter-sky.js — the
 * tested maths the animation itself uses — so the words and the picture cannot drift apart,
 * and keeps the two live gauges current:
 *   K_fix  — from kgauge.js, which the front page already runs (window.__kgLast + `kgauge` event)
 *   K⊕     — from the Earth-rotation feed, with the same fallback file the datacenter page uses
 * Additive: delete this file, its <script> tag, the band and its stylesheet, and nothing else changes.
 */
import {motionBudget, MEAS} from '/datacenter-sky.js?v=20261117-1';

const root = document.querySelector('[data-sg-ck]');
if (root) {
  const set = (k, v) => root.querySelectorAll(`[data-ck="${k}"]`).forEach(e => { e.textContent = v; });
  try {
    const B = motionBudget();
    set('vEarth', B.vEarth.toFixed(1));
    set('vGal', B.vGal.speed.toFixed(0));
    set('vLSR', B.vLSR.speed.toFixed(0));
    set('vCMB', MEAS.vCMB.toFixed(0));
    set('tilt', B.tiltPlaneToMotion.toFixed(0));
    /* the corkscrew's forward squeeze: true au per year × the station's radius for 1 au (620
       units) ÷ the forward units drawn per year (1100) — the module's ORBIT(1) and FWD */
    set('compress', Math.round(B.auPerYearAlong*620/1100));
  } catch (e) { /* the static numbers in the markup stand */ }

  const paint = (el, text, regime) => { if (!el) return; el.textContent = text; el.className = regime ? 'is-' + regime : ''; };

  const kF = root.querySelector('[data-ck="kF"]');
  function paintK(d) {
    if (!d || d.offline || d.Kfix == null) { paint(kF, 'sampling…', null); return; }
    const reg = d.regime || 'unknown';
    paint(kF, `${d.Kfix.toFixed(2)} · ${reg}${d.blind && reg !== 'blind' ? ' · one signer' : ''}`, reg);
  }
  document.addEventListener('kgauge', e => paintK(e.detail));
  paintK(window.__kgLast);

  const kE = root.querySelector('[data-ck="kE"]');
  async function loadEarth() {
    for (const u of ['/v1/earth/latest', '/eop/latest.json']) {
      try {
        const r = await fetch(u, {cache: 'no-store'}); if (!r.ok) continue;
        const L = await r.json();
        if (L && L.today && L.today.k_resid != null) {
          const reg = L.today.regime || 'unknown';
          paint(kE, `${L.today.k_resid.toFixed(2)}σ · ${reg}`, reg); return;
        }
      } catch (e) { /* try the next source */ }
    }
    paint(kE, 'feed unreachable', null);
  }
  loadEarth(); setInterval(loadEarth, 600000);

  /* while a good part of the band is on screen, the floating globe card steps aside (CSS) */
  if ('IntersectionObserver' in window) {
    new IntersectionObserver(es => {
      document.documentElement.classList.toggle('sg-ck-in-view', es[es.length - 1].isIntersecting);
    }, {threshold: 0.2}).observe(root);
  }
}
