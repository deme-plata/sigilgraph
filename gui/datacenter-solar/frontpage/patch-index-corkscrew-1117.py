#!/usr/bin/env python3
"""Exact-anchor patch: sigilgraph.org front page gets the "Where we're going" band (station 14's corkscrew).

usage: patch-index-corkscrew-1117.py <input index.html> <output file>
Every anchor must occur exactly once and the band must not be there already; all checks run
before the single write, which goes to <output>.tmp then os.replace (CLAUDE.md 2026-10-16).
Additive: a stylesheet link, one static <section> between the countdown and #root, one script.
"""
import os, sys

src, dst = sys.argv[1], sys.argv[2]
s = open(src, encoding='utf-8').read()
if 'data-sg-ck' in s:
    sys.exit('REFUSED — the corkscrew band is already in %s' % src)

BAND = '''  </section>

  <!-- "Where we're going" (2026-11-17, rocky — Viktor: "make the corkscrew animation also show on
       the front page"). Station 14 of /datacenter.html, live: /corkscrew.html runs the same module,
       framed here and loaded only when scrolled near. Static above #root like the countdown, so
       React never touches it. The numbers printed here are re-read at load from /datacenter-sky.js
       (the tested maths) by /sigil-corkscrew-frontpage.mjs. Additive: remove this section, its
       stylesheet and its script tag, and nothing else changes. -->
  <section class="sg-ck" data-sg-ck aria-labelledby="sg-ck-title">
    <div class="sg-ck__in">
      <div class="sg-ck__text">
        <span class="sg-ck__eyebrow"><i class="sg-ck__dot" aria-hidden="true"></i>Where we're going · measured</span>
        <h2 class="sg-ck__title" id="sg-ck-title">Nothing here <em>stands still</em></h2>
        <p class="sg-ck__lead">Earth circles the Sun at <b data-ck="vEarth">29.8</b> km/s, and the Sun carries every planet
          round the Milky Way at <b data-ck="vGal">252</b> km/s. Seen from the Galaxy, no planet draws a circle: each one
          draws a corkscrew. One year passes every four seconds, from where the planets stand tonight.</p>
        <ul class="sg-ck__facts">
          <li><span>→ Cygnus</span><b><i data-ck="vGal">252</i> km/s</b> round the Milky Way</li>
          <li><span>→ Hercules</span><b><i data-ck="vLSR">18</i> km/s</b> past nearby stars</li>
          <li><span>→ Crater</span><b><i data-ck="vCMB">370</i> km/s</b> vs the Big Bang's afterglow</li>
        </ul>
        <div class="sg-ck__gauges">
          <p>Two live gauges ride along. They colour things; they steer nothing.</p>
          <div class="sg-ck__g"><span>K⊕ <b data-ck="kE">…</b></span><small>the Earth's spin against its known cycles · colours Earth's path</small></div>
          <div class="sg-ck__g"><span>K<sub>fix</sub> <b data-ck="kF">…</b></span><small>SIGIL's nodes against one shared state · the gold arc round the Sun</small></div>
        </div>
        <p class="sg-ck__note">Measured directions and speeds. The planets' plane is tipped <span data-ck="tilt">61</span>° to
          the line of travel; forward motion is drawn <span data-ck="compress">30</span>× slower than true and distances
          are compressed, or the loops would not show.</p>
        <div class="sg-ck__cta">
          <a class="sg-ck__btn" href="/datacenter.html#motion">Open the full view →</a>
          <a class="sg-ck__link" href="/datacenter.html#galaxy">The Milky Way</a>
        </div>
      </div>
      <div class="sg-ck__win">
        <iframe src="/corkscrew.html?v=20261117-1" loading="lazy"
          title="Animation: the eight planets' corkscrew paths as the Sun travels round the Milky Way. Click to open the full view."></iframe>
      </div>
    </div>
  </section>

  <div id="root"></div>
'''

E = [
    ('<link rel="stylesheet" href="/assets/countdown.css?v=20260826-2">\n',
     '<link rel="stylesheet" href="/assets/countdown.css?v=20260826-2">\n'
     '  <link rel="stylesheet" href="/assets/corkscrew.css?v=20261117-1">\n'),
    ('  </section>\n\n  <div id="root"></div>\n', BAND),
    ('<script type="module" src="/sigil-wallet-v3.mjs?v=1"></script>\n',
     '<script type="module" src="/sigil-wallet-v3.mjs?v=1"></script>\n'
     '<script type="module" src="/sigil-corkscrew-frontpage.mjs?v=20261117-1"></script>\n'),
]
bad = [(o[:60], s.count(o)) for o, _ in E if s.count(o) != 1]
if bad:
    sys.exit('REFUSED — anchors not found exactly once: %r' % bad)
for o, n in E:
    s = s.replace(o, n)
open(dst + '.tmp', 'w', encoding='utf-8').write(s)
os.replace(dst + '.tmp', dst)
print('patched %d anchors → %s (%d bytes)' % (len(E), dst, len(s.encode())))
