/* SIGIL Graph — live numbers for the first screen and the proof card.
   2026-12-04 (rocky). Used by index.html and /sigil-testnet.html.

   What it reads, and why these and not others:
     /sigil-recent-blocks.json  the block-maker's newest blocks, written to disk every ~2-5 s by
                                sigil-recent-blocks.service. A plain file: polling it costs the node
                                nothing (4 KB compressed). Used for the live height and the rate.
     /v1/integrity              the five state roots at the newest height. It costs the block-maker
                                ~60 ms per call (load test 2026-10-18: tops out near 70 calls/s),
                                so it is asked ONCE per visitor, when the card scrolls into view,
                                and again only when the visitor presses Refresh.
   Every number shown is read, never invented. The block rate is MEASURED on this page from two
   readings of the feed, and is labelled "about". If a read fails the page says so. */
(function () {
  'use strict';

  var FEED = '/sigil-recent-blocks.json';
  var INTEGRITY = '/v1/integrity';

  function fmtInt(n) {
    var s = String(Math.round(Number(n)));
    return s.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  }
  // native supply arrives as a string of glyphs (1 SIGIL = 10^10 glyphs); BigInt keeps it exact.
  function glyphsToSigil(str) {
    try {
      var g = BigInt(String(str));
      var unit = BigInt('10000000000');
      var whole = g / unit;
      var frac = Number(g % unit) / 1e10;
      return { whole: whole, text: fmtInt(whole.toString()) + '.' + frac.toFixed(2).slice(2) };
    } catch (e) { return null; }
  }
  function isZero(hex) { return typeof hex === 'string' && /^0+$/.test(hex); }
  function getJSON(url) {
    return fetch(url, { cache: 'no-store', headers: { Accept: 'application/json' } }).then(function (r) {
      var ct = r.headers.get('content-type') || '';
      // The site answers unknown paths with its own page (HTTP 200, text/html). That is not data.
      if (!r.ok || ct.indexOf('json') < 0) throw new Error('no JSON from ' + url + ' (' + r.status + ' ' + ct + ')');
      return r.json();
    });
  }

  // ── block rate, measured from feed readings ───────────────────────────────
  var obs = []; // [ms, height]
  function observe(h) {
    var now = Date.now();
    if (!obs.length || obs[obs.length - 1][1] !== h) obs.push([now, h]);
    while (obs.length > 2 && now - obs[0][0] > 90000) obs.shift();
  }
  function rate() {
    if (obs.length < 2) return null;
    var a = obs[0], b = obs[obs.length - 1];
    var dt = (b[0] - a[0]) / 1000;
    if (dt < 6 || b[1] <= a[1]) return null;
    return (b[1] - a[1]) / dt;
  }
  function rateText(r) {
    if (r == null) return 'measuring the block rate…';
    var n = r >= 3 ? String(Math.round(r)) : r.toFixed(1);
    return 'the chain adds about ' + n + ' a second';
  }

  var ROOTS = [
    ['wallet_state_root', 'Wallet balances', 'one number that stands for every public balance'],
    ['shielded_pool_root', 'Private payment pool', 'every private coin, without saying whose it is'],
    ['dex_state_root', 'DEX pools', 'the exchange’s pools'],
    ['event_log_root', 'Event log', 'the typed events the chain has recorded'],
    ['contract_state_root', 'Contract storage', 'data kept by smart contracts']
  ];

  // ── the proof card (front page + testnet page) ────────────────────────────
  function fillProof(card) {
    var st = card.querySelector('[data-pf-status]');
    if (st) st.textContent = 'reading the newest block…';
    return getJSON(INTEGRITY).then(function (d) {
      if (!d || !d.ok || !d.roots) throw new Error('unexpected answer');
      card.querySelector('[data-pf-h]').textContent = fmtInt(d.height);
      var fin = card.querySelector('[data-pf-final]');
      if (fin) fin.textContent = d.finalized_height != null ? fmtInt(d.finalized_height) : '—';
      ROOTS.forEach(function (r) {
        var el = card.querySelector('[data-pf-root="' + r[0] + '"]');
        if (!el) return;
        var v = d.roots[r[0]];
        el.classList.toggle('is-empty', isZero(v));
        el.textContent = v || '—';
        if (isZero(v)) {
          var em = document.createElement('em');
          em.textContent = 'all zeros = empty on today’s test chain';
          el.appendChild(em);
        }
      });
      var sup = card.querySelector('[data-pf-supply]');
      var s = glyphsToSigil(d.native_supply);
      if (sup && s) {
        var pct = Number(s.whole) / 21000000 * 100;
        sup.textContent = s.text + ' SIGIL of the 21,000,000 cap (' + pct.toFixed(2) + ' %)';
      }
      if (st) st.textContent = 'read ' + new Date(d.ts_ms || Date.now()).toLocaleTimeString() + ' from sigilgraph.org';
      card.setAttribute('data-loaded', String(d.height));
      return d;
    }).catch(function (e) {
      if (st) st.textContent = 'could not read the node just now (' + e.message + '). Press Refresh to try again.';
    });
  }
  function initProof() {
    var cards = document.querySelectorAll('[data-sg-proof]');
    Array.prototype.forEach.call(cards, function (card) {
      var btn = card.querySelector('[data-pf-refresh]');
      if (btn) btn.addEventListener('click', function () { fillProof(card); });
      if ('IntersectionObserver' in window) {
        var io = new IntersectionObserver(function (es) {
          if (es.some(function (e) { return e.isIntersecting; })) { io.disconnect(); fillProof(card); }
        }, { rootMargin: '300px 0px' });
        io.observe(card);
      } else { fillProof(card); }
    });
  }

  // ── the live block line on the first screen ───────────────────────────────
  function initBlockLine() {
    var line = document.querySelector('[data-hero-block]');
    if (!line) return;
    var hEl = line.querySelector('[data-hb-h]'), rEl = line.querySelector('[data-hb-rate]'),
        aEl = line.querySelector('[data-hb-link]');
    var started = Date.now(), timer = null, fails = 0;
    function tick() {
      getJSON(FEED).then(function (d) {
        var top = d.results && d.results[0];
        if (!top || top.h == null) throw new Error('empty feed');
        fails = 0;
        observe(top.h);
        hEl.textContent = fmtInt(top.h);
        rEl.textContent = rateText(rate());
        aEl.href = '/sigil-testnet.html#h=' + top.h + '&hash=' + encodeURIComponent(top.hash || '');
        line.setAttribute('data-state', 'live');
      }).catch(function () {
        fails += 1;
        if (fails >= 2) { line.setAttribute('data-state', 'down'); rEl.textContent = 'the block feed is not answering right now'; }
      });
    }
    function loop() {
      if (Date.now() - started > 10 * 60 * 1000) {        // stop after 10 minutes on the page
        line.setAttribute('data-state', 'stale');
        rEl.textContent = 'paused · reload the page for fresh numbers';
        return;
      }
      if (document.visibilityState === 'visible') tick();
      timer = setTimeout(loop, 5000);
    }
    loop();
    document.addEventListener('visibilitychange', function () {
      if (document.visibilityState === 'visible' && timer) { clearTimeout(timer); loop(); }
    });
  }

  window.SigilLive = { getJSON: getJSON, fmtInt: fmtInt, glyphsToSigil: glyphsToSigil, isZero: isZero,
                       observe: observe, rate: rate, rateText: rateText, fillProof: fillProof, ROOTS: ROOTS };
  // In-page jumps ("Start mining" -> #mine, "Make a wallet here" -> #try) travel a long way with smooth scrolling,
  // and content above the target can still be settling (React, the lazy corkscrew frame), so the scroll can stop
  // short (measured 12-04: ~250 px on a phone). After it ends, check the target and finish the scroll if needed.
  function initJumpFix() {
    document.addEventListener('click', function (e) {
      var a = e.target.closest && e.target.closest('a[href^="#"]');
      if (!a) return;
      var id = a.getAttribute('href').slice(1);
      if (!id || id.indexOf('=') >= 0) return;
      var el = document.getElementById(id);
      if (!el) return;
      [1100, 2200].forEach(function (ms) {
        setTimeout(function () {
          var want = parseFloat(getComputedStyle(el).scrollMarginTop) || 0;
          if (Math.abs(el.getBoundingClientRect().top - want) > 40) el.scrollIntoView({ behavior: 'smooth', block: 'start' });
        }, ms);
      });
    });
  }
  function boot() { initBlockLine(); initProof(); initJumpFix(); }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot();
})();
