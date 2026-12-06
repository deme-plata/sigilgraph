/* sigil-vm-os.js — SIGIL OS app: SIGIL VM as a desktop you work with your hands. Rocky, 2026-12-06.
 *
 * WHAT THIS IS
 * ------------
 * The SIGIL VM page (sigilgraph.org/sigil-vm.html) as a SIGIL OS window:
 *  - an ASSET TRAY of the tokens the chain knows (SIGIL, USDS, ROCKY, plus any token a pool names).
 *    Drag one onto the trade bench's GIVE or GET slot (or tap it);
 *  - SLIDERS for the amount and the maximum slippage; the quote moves with them;
 *  - a TECH SHELF of live chain records (blocks, mining, shielded pool, supply, finality, court,
 *    treasury, pools). Drag one onto the desktop and it stays there as a live widget, also after a
 *    reload. Drag a widget to move it, × removes it, double-click opens this window.
 *
 * WHAT IS REAL AND WHAT IS NOT (the window says this too, not only this comment)
 *  - Every figure is read from the node (/v1/...) and labelled LIVE / DERIVED / SIM. A route that
 *    does not answer shows "—", never 0.
 *  - The quote is sigil-dex::swap's own integer rule (crates/sigil-dex/src/lib.rs):
 *      out = in·(10000−fee)·R_out ÷ (R_in·10000 + in·(10000−fee)), rounded down,
 *    refused below min_amount_out (= the slippage slider) and below MIN_RESERVE = 1,000 base units.
 *    Then sigil-bank::split_swap_output takes 0.30 % of that output for the master wallet (floor); the
 *    minimum is checked on the output BEFORE that share, the wallet receives the rest.
 *  - When /v1/pools names a pool for the chosen pair, the quote runs on its real reserves (LIVE).
 *    When it does not (g3 on 2026-12-06: no pool at all) the bench says so and runs the SAME rule on
 *    a what-if pool whose depth and price YOU set with two more sliders (SIM).
 *  - This window never signs and never sends. A live ticket is copied for the wallet; a simulated
 *    one is refused at the wallet drop zone, with the reason.
 *  - Tech-shelf records are things the chain keeps, not things anyone owns: they cannot be bought.
 *    Listings are week 3 of the SIGIL VM plan and need a height-gated chain change.
 */
(function () {
  'use strict';
  const NATIVE = '0'.repeat(64);
  const PIN_KEY = 'sigil-os-vm-pins';
  const BENCH_KEY = 'sigil-os-vm-bench';
  const MIN_RESERVE = 1000n;   // sigil-dex MIN_RESERVE, base units
  const STD_FEE_BPS = 30;      // sigil-dex standard fee (30 bps = 0.30 %)
  const FEE_DEN = 10000n;      // sigil-dex FEE_DENOMINATOR
  const MASTER_BPS = 30n;      // sigil-bank MASTER_SWAP_FEE_BPS: 0.30 % of the pool's output goes to the master wallet (floor)
  const MAX_SUPPLY = 21e6;

  let CTX = null;              // {api, wallet(), toast(msg), desk(), open()}
  const S = {};                // route key -> {v, at} | {err, at}
  let heights = [];            // [{h, t}] for the derived block rate
  let timer = null;
  let body = null;             // the open window's body, or null
  let drag = null;
  let noClickUntil = 0;
  const bench = Object.assign({ give: 'SIGIL', get: 'USDS', amt: 600, slip: 50, depth: 600, price: 500 }, load(BENCH_KEY, {}));

  /* ---------------------------------------------------------------- helpers */
  function load(k, d) { try { const v = JSON.parse(localStorage.getItem(k)); return v == null ? d : v; } catch (e) { return d; } }
  function save(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch (e) { } }
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const $ = (id) => body && body.querySelector('#' + id);
  function nf(x, sig) {
    if (!Number.isFinite(x)) return '—';
    if (x === 0) return '0';
    if (Math.abs(x) >= 1e5) return Math.round(x).toLocaleString('en-US');
    return Number(x.toPrecision(sig || 5)).toLocaleString('en-US', { maximumFractionDigits: 10 });
  }
  const units = (base, dec) => Number(base) / Math.pow(10, dec);   // display only
  function exactUnits(base, dec) { const s = BigInt(base).toString().padStart(dec + 1, '0'); const i = s.slice(0, s.length - dec), f = s.slice(s.length - dec).replace(/0+$/, ''); return f ? `${i}.${f}` : i; }
  function toBase(x, dec) { if (!(x > 0)) return 0n; return BigInt(Math.round(x * Math.pow(10, Math.min(dec, 6)))) * 10n ** BigInt(Math.max(dec - 6, 0)); }
  function hps(x) { if (!Number.isFinite(x)) return '—'; const u = ['H/s', 'kH/s', 'MH/s', 'GH/s', 'TH/s']; let i = 0; while (x >= 1000 && i < u.length - 1) { x /= 1000; i++; } return x.toFixed(1) + ' ' + u[i]; }
  function idHex(x) { if (Array.isArray(x)) return x.map((b) => (b & 255).toString(16).padStart(2, '0')).join(''); return String(x == null ? '' : x).toLowerCase(); }
  const chip = (p) => `<i class="vmc vmc-${p}">${{ live: 'LIVE', derived: 'DERIVED', sim: 'SIM', unread: 'UNREAD' }[p] || p}</i>`;
  const ok = (k) => S[k] && S[k].v !== undefined;
  const val = (k) => (ok(k) ? S[k].v : undefined);

  /* ---------------------------------------------------------------- reads (GET only) */
  async function get(path) {
    const r = await fetch(CTX.api + path, { cache: 'no-store' });
    const ct = r.headers.get('content-type') || '';
    // A 200 with text/html is the site's SPA fallback: the route is ABSENT, not answering.
    if (!ct.includes('application/json')) throw new Error(`HTTP ${r.status}, ${ct.split(';')[0] || 'no content-type'} (route absent)`);
    const j = await r.json();
    if (j.ok === false) throw new Error(j.error || 'the node refused, without saying why');
    return j.data !== undefined ? j.data : j;
  }
  const ROUTES = {
    supply: '/v1/supply', anchor: '/v1/shielded/anchor', miners: '/v1/mining/miners',
    cert: '/v1/finality/certificate', docket: '/v1/court/docket', nation: '/v1/nation/status',
    pools: '/v1/pools', usds: '/v1/usds/status', rocky: '/v1/rocky',
  };
  async function poll() {
    if (document.hidden) return;
    if (!(body && body.isConnected) && !load(PIN_KEY, []).length) { stopPoll(); return; }
    const keys = Object.keys(ROUTES);
    const res = await Promise.allSettled(keys.map((k) => get(ROUTES[k])));
    const now = Date.now();
    res.forEach((r, i) => { S[keys[i]] = r.status === 'fulfilled' ? { v: r.value, at: now } : { err: String((r.reason && r.reason.message) || r.reason), at: now }; });
    const h = height();
    if (Number.isFinite(h)) { heights.push({ h, t: now }); heights = heights.filter((x) => now - x.t < 180000); }
    await readBalance();
    paintAll();
  }
  function startPoll() { if (!timer) { timer = setInterval(poll, 6000); } poll(); }
  function stopPoll() { if (timer) { clearInterval(timer); timer = null; } }

  function height() { const m = val('miners'); if (m && Number.isFinite(+m.height)) return +m.height; const c = val('cert'); const cc = c && (c.certificate || c); return cc && Number.isFinite(+cc.height) ? +cc.height : NaN; }
  function rate() { if (heights.length < 2) return NaN; const a = heights[0], b = heights[heights.length - 1]; return b.t > a.t ? (b.h - a.h) / ((b.t - a.t) / 1000) : NaN; }
  function circulating() {   // transparent wallets + value sealed in the shielded pool (native_supply alone FALLS when coins are shielded)
    const s = val('supply'), a = val('anchor');
    if (!s || !a) return NaN;
    const locked = (a.v7 && a.v7.value_locked != null) ? a.v7.value_locked : a.value_locked;
    return units(s.native_supply, 10) + units(locked || 0, 10);
  }
  function poolList() { const p = val('pools'); if (!p) return null; return Array.isArray(p) ? p : (p.pools || []); }

  /* ---------------------------------------------------------------- tokens */
  function tokens() {
    const out = [];
    const c = circulating(), us = val('usds'), rk = val('rocky');
    out.push({ sym: 'SIGIL', id: NATIVE, dec: 10, line: Number.isFinite(c) ? `${nf(c, 6)} in circulation` : 'supply unread', prov: Number.isFinite(c) ? 'derived' : 'unread', note: 'The chain’s own coin. Circulation = wallets + shielded pool.' });
    if (us) out.push({ sym: 'USDS', id: idHex(us.token_id), dec: +us.usds_decimals || 8, line: `${nf(units(us.usds_supply || 0, +us.usds_decimals || 8))} issued · ${us.price_fresh ? 'price fresh' : 'no price feed'}`, prov: 'live', warn: !us.price_fresh, note: us.price_fresh ? 'Dollar coin, price fed by the oracle.' : 'Dollar coin. The oracle has no feeder, so the chain knows no dollar price yet.' });
    else out.push({ sym: 'USDS', id: '', dec: 8, line: 'status unread', prov: 'unread', warn: true, note: '/v1/usds/status did not answer.' });
    if (rk) out.push({ sym: 'ROCKY', id: idHex(rk.token), dec: +rk.decimals || 10, line: rk.bootstrapped ? 'cover pool bootstrapped' : 'not bootstrapped yet', prov: 'live', warn: !rk.bootstrapped, note: 'K⊕ cover token: the first native contract that executes.' });
    for (const p of poolList() || []) for (const t of [p.token0 ?? p.token_a, p.token1 ?? p.token_b]) {
      const id = idHex(t);
      if (id && !out.some((x) => x.id === id)) out.push({ sym: 'T·' + id.slice(0, 4), id, dec: 10, line: 'named by a pool', prov: 'live', note: 'A token a live pool trades. Its name is not in the registry this window reads.' });
    }
    return out;
  }
  const tok = (sym) => tokens().find((t) => t.sym === sym);

  let bal = { key: '', v: NaN };
  async function readBalance() {
    const w = CTX.wallet && CTX.wallet(); const t = tok(bench.give);
    if (!w || !/^[0-9a-fA-F]{64}$/.test(w) || !t || !t.id) { bal = { key: '', v: NaN }; return; }
    try { const b = await get(`/v1/balance?wallet=${w}&token=${t.id}`); bal = { key: bench.give, v: units(b.balance, t.dec) }; }
    catch (e) { bal = { key: bench.give, v: NaN }; }
  }

  /* ---------------------------------------------------------------- tech shelf */
  const TECH = {
    chain: { icon: '⛓', name: 'Blocks', about: 'How many blocks the network has agreed on.', read() { const h = height(), r = rate(); return { v: Number.isFinite(h) ? h.toLocaleString('en-US') : '—', s: Number.isFinite(r) ? `${nf(r, 3)} blocks/s ${chip('derived')}` : 'rate after the next read', p: Number.isFinite(h) ? 'live' : 'unread' }; } },
    mining: { icon: '⚒', name: 'Mining', about: 'The network’s hash rate and the rigs submitting work.', read() { const m = val('miners'); return m ? { v: hps(+m.net_hps), s: `${m.live_miners} live rig${m.live_miners === 1 ? '' : 's'}`, p: 'live' } : { v: '—', s: 'route did not answer', p: 'unread' }; } },
    pool: { icon: '🛡', name: 'Shielded pool', about: 'Private coins (notes). A spent note is worth zero everywhere.', read() { const a = val('anchor'); if (!a) return { v: '—', s: 'route did not answer', p: 'unread' }; const g = a.v7 || a; return { v: `${(+g.notes).toLocaleString('en-US')} coins`, s: `generation ${g.epoch} · ${(+a.nullifiers).toLocaleString('en-US')} spent ever`, p: 'live' }; } },
    supply: { icon: '◆', name: 'Supply', about: 'SIGIL in circulation: wallets plus the shielded pool, out of 21 million.', read() { const c = circulating(); return Number.isFinite(c) ? { v: `${nf(c, 6)} SIGIL`, s: `${(c / MAX_SUPPLY * 100).toFixed(2)} % of 21 M`, p: 'derived' } : { v: '—', s: 'supply or pool unread', p: 'unread' }; } },
    finality: { icon: '✔', name: 'Finality', about: 'Who signs that a block is final. One signer is not decentralized yet.', read() { const c = val('cert'); const cc = c && (c.certificate || c); return cc ? { v: `${cc.committee_size} signer${cc.committee_size === 1 ? '' : 's'}`, s: `gate ${esc(cc.gate)} · BFT ${cc.bft ? 'yes' : 'no'}`, p: 'live' } : { v: '—', s: 'route did not answer', p: 'unread' }; } },
    court: { icon: '⚖', name: 'Court', about: 'The SIGIL court docket, a hash-chained record of appointments and honours.', read() { const d = val('docket'); return d ? { v: `${d.total} entries`, s: d.chain_verified ? 'docket chain verified' : 'docket chain NOT verified', p: 'live' } : { v: '—', s: 'route did not answer', p: 'unread' }; } },
    treasury: { icon: '🏛', name: 'Treasury', about: 'The Nation welfare treasury, filled by the mining fee carve.', read() { const n = val('nation'); return n ? { v: `${nf(units(n.treasury_glyphs, 10), 6)} SIGIL`, s: 'Nation welfare treasury', p: 'live' } : { v: '—', s: 'route did not answer', p: 'unread' }; } },
    pools: { icon: '⇄', name: 'DEX pools', about: 'Liquidity pools. A trade needs one for its pair.', read() { const p = poolList(); return p ? { v: `${p.length} pool${p.length === 1 ? '' : 's'}`, s: p.length ? 'liquidity on chain' : 'nobody has added liquidity yet', p: 'live' } : { v: '—', s: 'route did not answer', p: 'unread' }; } },
  };

  /* ---------------------------------------------------------------- quote (sigil-dex::swap, integer) */
  function quote() {
    const a = tok(bench.give), b = tok(bench.get);
    if (!a || !b) return { err: 'Pick a token for each side.' };
    if (a.sym === b.sym) return { err: 'Give and get are the same token. Drag a different one onto one of the slots.' };
    const max = Number.isFinite(bal.v) && bal.key === a.sym && bal.v > 0 ? bal.v : 100000;
    const amt = bench.amt <= 0 ? 0 : max * 1e-6 * Math.pow(1e6, bench.amt / 1000);
    let live = null;
    for (const p of poolList() || []) {
      const t0 = idHex(p.token0 ?? p.token_a), t1 = idHex(p.token1 ?? p.token_b);
      const r0 = p.reserve0 ?? p.reserve_a, r1 = p.reserve1 ?? p.reserve_b;
      if (a.id && t0 === a.id && t1 === b.id) live = { p, rIn: BigInt(r0 ?? 0), rOut: BigInt(r1 ?? 0) };
      else if (a.id && t1 === a.id && t0 === b.id) live = { p, rIn: BigInt(r1 ?? 0), rOut: BigInt(r0 ?? 0) };
      if (live) break;
    }
    let mode, rIn, rOut, fee;
    if (live) { mode = 'live'; rIn = live.rIn; rOut = live.rOut; fee = Number(live.p.fee_bps ?? STD_FEE_BPS); }
    else {
      mode = 'sim';
      const depth = Math.pow(10, 2 + 5 * bench.depth / 1000);       // 100 … 10,000,000 of the GIVE token
      const price = Math.pow(10, -3 + 6 * bench.price / 1000);      // 0.001 … 1000 GET per GIVE
      rIn = toBase(depth, a.dec); rOut = toBase(depth * price, b.dec); fee = STD_FEE_BPS;
    }
    const inB = toBase(amt, a.dec);
    const spot = rIn > 0n ? units(rOut, b.dec) / units(rIn, a.dec) : NaN;
    const res = { mode, a, b, amt, max, fee, rIn, rOut, inB, spot, pool: live && live.p };
    if (inB === 0n) return Object.assign(res, { outB: 0n, idle: true });
    if (rIn === 0n || rOut === 0n) return Object.assign(res, { err: 'The pool is empty, so the chain refuses every trade (EmptyPool).' });
    const withFee = inB * (FEE_DEN - BigInt(fee));
    const outB = (withFee * rOut) / (rIn * FEE_DEN + withFee);       // rounded down, as on chain
    const slip = bench.slip / 10000;
    const minB = (outB * BigInt(10000 - bench.slip)) / 10000n;
    const masterB = (outB * MASTER_BPS) / 10000n, netB = outB - masterB;   // what the wallet is credited
    const gross = units(outB, b.dec), out = units(netB, b.dec);
    Object.assign(res, { outB, netB, gross, out, master: units(masterB, b.dec), minB, min: units(minB, b.dec), eff: out / amt, impact: 1 - (gross / amt) / spot, feeAmt: amt * fee / 10000, slip });
    if (live) { res.dir = a.id === idHex(live.p.token0 ?? live.p.token_a) ? 'AtoB' : 'BtoA'; res.poolId = String(live.p.id || live.p.pool_id || ''); }
    if (outB === 0n) res.refuse = 'The amount is too small: the pool would pay out 0, which the chain refuses.';
    else if (rOut - outB < MIN_RESERVE) res.refuse = 'The pool would dip below its minimum reserve (1,000 base units), which the chain refuses.';
    return res;
  }

  /* ---------------------------------------------------------------- window */
  function render(b, win) {
    body = b; css();
    b.classList.add('vmos');
    const t = win && win.querySelector('.tb .t'); if (t) t.innerHTML = '<b>SIGIL VM</b> · HEXMARKET v1';
    b.innerHTML = `
      <div class="vm-head"><span class="vm-title">⬡ SIGIL VM · <span class="vm-hex">HEXMARKET</span> <i class="vm-ver">v1</i> <small>the market as a desktop</small></span><span class="vm-chips" id="vmHead"></span></div>
      <div class="vm-grid">
        <section class="vm-col vm-tray"><h4>Assets <em>drag onto give / get</em></h4><div id="vmTokens" class="vm-list"></div></section>
        <section class="vm-col vm-bench" data-drop="bench">
          <h4>Trade bench <span id="vmMode"></span></h4>
          <div class="vm-banner" id="vmBanner" hidden></div>
          <div class="vm-slots">
            <div class="vm-slot" data-drop="give"><span class="k">You give</span><div class="v" id="vmGive"></div></div>
            <button class="vm-flip" id="vmFlip" title="Swap the two sides" aria-label="Swap the two sides">⇄</button>
            <div class="vm-slot" data-drop="get"><span class="k">You get</span><div class="v" id="vmGet"></div></div>
          </div>
          <label class="vm-sl"><span>Amount</span><input type="range" id="vmAmt" min="0" max="1000" step="1"><b id="vmAmtV"></b></label>
          <div class="vm-note" id="vmAmtNote"></div>
          <label class="vm-sl" title="If the pool would pay less than this, the chain refuses the trade (min_amount_out)."><span>Max slippage</span><input type="range" id="vmSlip" min="5" max="500" step="5"><b id="vmSlipV"></b></label>
          <div id="vmSim" class="vm-sim">
            <div class="vm-simhead">${chip('sim')} what-if pool — set it yourself</div>
            <label class="vm-sl"><span>Pool depth</span><input type="range" id="vmDepth" min="0" max="1000" step="1"><b id="vmDepthV"></b></label>
            <label class="vm-sl"><span>Price</span><input type="range" id="vmPrice" min="0" max="1000" step="1"><b id="vmPriceV"></b></label>
          </div>
          <div class="vm-out"><svg id="vmCurve" viewBox="0 0 280 150" role="img" aria-label="The pool's constant-product curve"></svg><div id="vmResult" class="vm-result"></div></div>
          <div class="vm-dockrow">
            <div class="vm-msg" id="vmMsg" role="status" aria-live="polite"></div>
            <div class="vm-hand">
              <div class="vm-ticket" id="vmTicket" data-drag="ticket" tabindex="0" role="button"></div>
              <div class="vm-wallet" id="vmWallet" data-drop="wallet" tabindex="0" role="button">✍ Wallet<small>drop the ticket here</small></div>
            </div>
          </div>
        </section>
        <section class="vm-col vm-shelf"><h4>Tech shelf <em>drag onto the desktop</em></h4><div id="vmTech" class="vm-list"></div></section>
      </div>
      <div class="vm-foot">${chip('live')} read from the node now · ${chip('derived')} computed from live reads · ${chip('sim')} your what-if · <b>—</b> the route did not answer. This window never signs or sends.</div>`;
    const bind = (id, k) => { const el = $(id); el.value = bench[k]; el.addEventListener('input', () => { bench[k] = +el.value; save(BENCH_KEY, bench); paintBench(); }); };
    bind('vmAmt', 'amt'); bind('vmSlip', 'slip'); bind('vmDepth', 'depth'); bind('vmPrice', 'price');
    $('vmFlip').onclick = () => { const g = bench.give; bench.give = bench.get; bench.get = g; save(BENCH_KEY, bench); readBalance().then(paintBench); paintBench(); };
    b.addEventListener('click', onClick);
    b.addEventListener('keydown', (e) => { if ((e.key === 'Enter' || e.key === ' ') && e.target.matches('[data-drag],[data-drop="wallet"]')) { e.preventDefault(); onClick(e, true); } });
    new ResizeObserver(() => b.classList.toggle('narrow', b.clientWidth < 760)).observe(b);
    paintAll(); startPoll(); titleCard(b);
  }

  // HEXMARKET v1 title card (from the storyboard's last frame): the hexagon drawn as one light stroke over a grid horizon,
  // the name, and the three honesty chips. Once per session, < 2 s, never blocks a click, skipped for reduced motion.
  function titleCard(b) {
    try { if (sessionStorage.getItem('sigil-vm-titlecard')) return; sessionStorage.setItem('sigil-vm-titlecard', '1'); } catch (e) { }
    if (window.matchMedia && matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const c = document.createElement('div'); c.className = 'vm-card-title'; c.setAttribute('aria-hidden', 'true');
    c.innerHTML = `<div class="vm-floor"></div><svg viewBox="0 0 100 100" class="vm-hexsvg"><polygon points="50,6 88,28 88,72 50,94 12,72 12,28"/></svg>
      <div class="vm-tt">SIGIL VM · HEXMARKET <i>v1</i></div><div class="vm-tc">${chip('live')} ${chip('derived')} ${chip('sim')}</div>`;
    b.appendChild(c); setTimeout(() => c.classList.add('out'), 1500); setTimeout(() => c.remove(), 2100);
  }

  function onClick(e, key) {
    if (!key && Date.now() < noClickUntil) return;
    const pinBtn = e.target.closest('.vm-pinbtn');
    if (pinBtn) { const id = pinBtn.dataset.id; if (pins().some((x) => x.id === id)) { unpin(id); say(`${TECH[id].icon} <b>${TECH[id].name}</b> is off the desktop again.`); } else pin(id); return; }
    const t = e.target.closest('[data-drag^="token:"]');
    if (t) { const sym = t.dataset.drag.slice(6); setSide(bench.give === sym ? 'give' : (bench.get === sym ? 'get' : (bench.give ? 'get' : 'give')), sym, true); return; }
    const tech = e.target.closest('[data-drag^="tech:"]');
    if (tech) { const k = tech.dataset.drag.slice(5); say(`${TECH[k].icon} <b>${TECH[k].name}</b>: ${TECH[k].about} Drag it onto the desktop (or press 📌) to keep it in view.`); return; }
    if (e.target.closest('#vmTicket') || e.target.closest('#vmWallet')) handTicket();
  }

  function setSide(side, sym, tapped) {
    const other = side === 'give' ? 'get' : 'give';
    if (bench[other] === sym) bench[other] = bench[side];   // dropping onto the other side swaps them
    bench[side] = sym; save(BENCH_KEY, bench);
    if (tapped) say(`${esc(sym)} set as what you <b>${side}</b>. Dragging works too.`);
    readBalance().then(paintBench); paintBench();
  }

  function say(html, bad) { const m = $('vmMsg'); if (!m) { CTX.toast && CTX.toast(html.replace(/<[^>]+>/g, '')); return; } m.innerHTML = html; m.classList.toggle('bad', !!bad); m.classList.remove('flash'); void m.offsetWidth; m.classList.add('flash'); }

  function handTicket() {
    const q = quote();
    const w = $('vmWallet');
    if (q.err || q.idle) { say(q.err || 'Set an amount first: drag the Amount slider.', true); return; }
    if (q.mode === 'sim') {
      say(`<b>The wallet refuses this ticket.</b> It is a simulation: there is no ${esc(q.a.sym)}↔${esc(q.b.sym)} pool on this chain, so there is nothing to trade against. A pool appears when someone adds liquidity to it (<code>POST /v1/add_liquidity</code>, signed by their own wallet).`, true);
      w && (w.classList.remove('shake'), void w.offsetWidth, w.classList.add('shake'));
      return;
    }
    if (q.refuse) { say(`<b>The chain would refuse this trade.</b> ${q.refuse}`, true); return; }
    const amount = exactUnits(q.inB, q.a.dec);   // exact, in the token's own decimals (the wallet refuses more decimals than the token has)
    const order = { pool: q.poolId, dir: q.dir, amount };
    // Inside the wallet (SIGIL OS runs in its iframe): ask the wallet to open its own swap window. Otherwise open the
    // wallet in a tab with the order in the address (#swap=pool:dir:amount). Either way the WALLET signs, not this window.
    let parentWallet = null;
    try { if (window.parent !== window && typeof window.parent.sigilSwapHandoff === 'function') parentWallet = window.parent; } catch (e) { }
    if (parentWallet) { parentWallet.sigilSwapHandoff(order); say(`Handed to your wallet: its swap window is open with <b>${esc(amount)} ${esc(q.a.sym)} → ${esc(q.b.sym)}</b> filled in. Check it and press <b>Swap</b> there; the wallet signs.`); return; }
    // The wallet tab may first bounce to the login gate (no wallet in this browser), which drops the address hash.
    // So the order also waits in shared storage for 15 min; the wallet opens it after sign-in and deletes it.
    try { localStorage.setItem('sigil-pending-swap', JSON.stringify(Object.assign({ at: Date.now() }, order))); } catch (e) { }
    const url = `/sigil-wallet-tron-embedded.html#swap=${encodeURIComponent(order.pool)}:${order.dir}:${encodeURIComponent(amount)}`;
    window.open(url, '_blank', 'noopener');
    say(`Opened your wallet in a new tab with the trade filled in (<b>${esc(amount)} ${esc(q.a.sym)} → ${esc(q.b.sym)}</b>). Check it and press <b>Swap</b> there; the wallet signs, this window never does.`);
  }

  /* ---------------------------------------------------------------- painting */
  function paintAll() { paintPins(); if (!(body && body.isConnected)) { body = null; return; } paintHead(); paintTokens(); paintTech(); paintBench(); }

  function paintHead() {
    const h = height(), p = poolList(), c = val('cert'), cc = c && (c.certificate || c), w = CTX.wallet && CTX.wallet();
    $('vmHead').innerHTML = [
      `<span>h ${Number.isFinite(h) ? h.toLocaleString('en-US') : '—'}</span>`,
      `<span>${p ? p.length : '—'} pool${p && p.length === 1 ? '' : 's'}</span>`,
      `<span>finality ${cc ? `${esc(cc.gate)} · ${cc.committee_size} signer${cc.committee_size === 1 ? '' : 's'}` : '—'}</span>`,
      `<span>${w ? 'wallet ' + esc(w.slice(0, 6)) + '…' + esc(w.slice(-4)) : 'no wallet in this browser'}</span>`,
    ].join('');
  }
  function paintTokens() {
    $('vmTokens').innerHTML = tokens().map((t) => `
      <div class="vm-tok${t.warn ? ' warn' : ''}${bench.give === t.sym || bench.get === t.sym ? ' used' : ''}" data-drag="token:${esc(t.sym)}" tabindex="0" role="button" title="${esc(t.note)}">
        <span class="sym">${esc(t.sym)}</span>${chip(t.prov)}<span class="ln">${esc(t.line)}</span></div>`).join('');
  }
  function paintTech() {
    const pinned = load(PIN_KEY, []).map((x) => x.id);
    $('vmTech').innerHTML = Object.keys(TECH).map((k) => { const T = TECH[k], r = T.read(); return `
      <div class="vm-card" data-drag="tech:${k}" tabindex="0" role="button" title="${esc(T.about)}">
        <div class="ch"><span>${T.icon} ${T.name}</span>${chip(r.p)}<button class="vm-pinbtn" data-id="${k}" title="${pinned.includes(k) ? 'On the desktop' : 'Put it on the desktop'}" aria-label="Pin ${T.name} to the desktop">${pinned.includes(k) ? '✓' : '📌'}</button></div>
        <div class="cv">${r.v}</div><div class="cs">${r.s}</div></div>`; }).join('');
  }
  function tokChip(sym) { const t = tok(sym); return t ? `<span class="sym">${esc(t.sym)}</span><span class="ln">${esc(t.line)}</span>` : '<span class="ln">drop a token here</span>'; }

  function paintBench() {
    if (!(body && body.isConnected)) return;
    $('vmGive').innerHTML = tokChip(bench.give); $('vmGet').innerHTML = tokChip(bench.get);
    const q = quote();
    const simOn = !q.err && q.mode === 'sim';
    $('vmSim').hidden = !simOn;
    const pl = poolList();
    $('vmBanner').hidden = !(pl && pl.length === 0);
    $('vmBanner').innerHTML = `<b>Trading is not open on this chain yet.</b> There is no liquidity pool, so nothing can be bought or sold. Everything below is a simulation with a pool you invent. The first pool appears when the master wallet seeds one (the operator panel in the wallet: <code>#operator-pool</code>).`;
    $('vmMode').innerHTML = q.err ? '' : q.mode === 'live'
      ? `${chip('live')} <small>pool ${esc(String((q.pool && (q.pool.id || q.pool.pool_id)) || '').slice(0, 12))} · fee ${q.fee} bps</small>`
      : `${chip('sim')} <small>${poolList() ? `no ${esc(q.a.sym)}↔${esc(q.b.sym)} pool on this chain` : 'pools unread'}</small>`;
    $('vmSlipV').textContent = (bench.slip / 100).toFixed(2) + ' %';
    if (q.err) { $('vmAmtV').textContent = '—'; $('vmAmtNote').textContent = ''; $('vmResult').innerHTML = `<p class="vm-dim">${esc(q.err)}</p>`; $('vmCurve').innerHTML = ''; ticket(q); return; }
    $('vmAmtV').textContent = q.amt ? `${nf(q.amt)} ${q.a.sym}` : '0';
    $('vmAmtNote').innerHTML = Number.isFinite(bal.v) && bal.key === q.a.sym
      ? (bal.v > 0 ? `slider runs up to your balance: ${nf(bal.v)} ${esc(q.a.sym)} ${chip('live')}` : `your ${esc(q.a.sym)} balance is 0 ${chip('live')}, so the slider runs over what-if amounts`)
      : `no wallet balance read here, so the slider runs over what-if amounts up to ${nf(q.max)}`;
    if (simOn) {
      $('vmDepthV').textContent = `${nf(units(q.rIn, q.a.dec))} ${q.a.sym}`;
      $('vmPriceV').textContent = `1 ${q.a.sym} = ${nf(q.spot)} ${q.b.sym}`;
    }
    curve(q); result(q); ticket(q);
  }

  function result(q) {
    if (q.idle) { $('vmResult').innerHTML = `<p class="vm-dim">Drag the <b>Amount</b> slider to see what the pool pays.</p>`; return; }
    const imp = q.impact * 100, cls = imp < 1 ? 'good' : imp < 5 ? 'mid' : 'bad';
    $('vmResult').innerHTML = `
      <div class="big">≈ ${nf(q.out, 6)} <small>${esc(q.b.sym)}</small> ${chip(q.mode)}</div>
      <dl>
        <dt>Your price</dt><dd>1 ${esc(q.a.sym)} = ${nf(q.eff)} ${esc(q.b.sym)} <span class="vm-dim">(pool before: ${nf(q.spot)})</span></dd>
        <dt>Price impact</dt><dd class="${cls}">${imp < 0.01 ? '< 0.01' : imp.toFixed(2)} %</dd>
        <dt>Fees</dt><dd>${nf(q.feeAmt)} ${esc(q.a.sym)} pool fee <span class="vm-dim">(${q.fee} bps, stays in the pool)</span> + ${nf(q.master)} ${esc(q.b.sym)} protocol share <span class="vm-dim">(0.30 % of the output, to the master wallet)</span></dd>
        <dt>Minimum you accept</dt><dd>${nf(q.min, 6)} ${esc(q.b.sym)} <span class="vm-dim">(pool output before the protocol share; below this the chain refuses)</span></dd>
      </dl>
      ${q.refuse ? `<p class="vm-refuse">⛔ ${esc(q.refuse)}</p>` : ''}
      <p class="vm-dim vm-plain">The pool keeps <i>reserve × reserve</i> constant. The bigger your trade is next to the pool, the further you slide down the curve and the worse your price.</p>`;
  }

  function curve(q) {
    const svg = $('vmCurve');
    const x0 = units(q.rIn, q.a.dec), y0 = units(q.rOut, q.b.dec);
    if (!(x0 > 0 && y0 > 0)) { svg.innerHTML = ''; return; }
    const inNet = q.amt * (1 - q.fee / 10000), x1 = x0 + inNet, y1 = y0 - (q.out || 0), k = x0 * y0;
    const X = Math.max(x0 * 2.4, x1 * 1.15), Y = y0 * 2.4;
    const px = (x) => 34 + (x / X) * 236, py = (y) => 128 - (Math.min(y, Y) / Y) * 112;
    let d = '';
    for (let i = 0; i <= 64; i++) { const x = k / Y + (X - k / Y) * i / 64; d += (i ? 'L' : 'M') + px(x).toFixed(1) + ' ' + py(k / x).toFixed(1); }
    svg.innerHTML = `
      <line x1="34" y1="128" x2="272" y2="128" class="ax"/><line x1="34" y1="128" x2="34" y2="10" class="ax"/>
      <text x="270" y="142" class="lb" text-anchor="end">${esc(q.a.sym)} in the pool →</text>
      <text x="6" y="12" class="lb">${esc(q.b.sym)}</text>
      <path d="${d}" class="k"/>
      ${q.amt ? `<path d="M${px(x0)} ${py(y0)} L${px(x1)} ${py(y1)}" class="mv"/>` : ''}
      <circle cx="${px(x0)}" cy="${py(y0)}" r="4.5" class="p0"/><text x="${px(x0) + 7}" y="${py(y0) - 6}" class="lb">before</text>
      ${q.amt ? `<circle cx="${px(x1)}" cy="${py(y1)}" r="4.5" class="p1"/><text x="${px(x1) + 7}" y="${py(y1) + 13}" class="lb">after your trade</text>` : ''}`;
  }

  function ticket(q) {
    const el = $('vmTicket');
    if (q.err || q.idle) { el.className = 'vm-ticket off'; el.innerHTML = '🎫 ticket<small>set two tokens and an amount</small>'; return; }
    el.className = 'vm-ticket ' + q.mode;
    el.innerHTML = `🎫 ${nf(q.amt)} ${esc(q.a.sym)} → ≈ ${nf(q.out)} ${esc(q.b.sym)}<small>${q.mode === 'sim' ? 'simulation · drag to the wallet to see why it is refused' : 'live pool · drag to the wallet'}</small>`;
  }

  /* ---------------------------------------------------------------- desktop pins */
  function pins() { return load(PIN_KEY, []); }
  function pin(id, cx, cy) {
    const d = CTX.desk(); if (!d || !TECH[id]) return;
    const r = d.getBoundingClientRect(), list = pins().filter((x) => x.id !== id);
    const x = cx != null ? cx - r.left - 90 : r.width - 230, y = cy != null ? cy - r.top - 20 : 24 + list.length * 98;
    list.push({ id, x: Math.round(x), y: Math.round(y) }); save(PIN_KEY, list);
    say(`${TECH[id].icon} <b>${TECH[id].name}</b> is on the desktop now. It keeps updating, also after a reload. Drag it to move it, × removes it.`);
    startPoll(); paintPins(); if (body && body.isConnected) paintTech();
  }
  function unpin(id) { save(PIN_KEY, pins().filter((x) => x.id !== id)); paintPins(); if (body && body.isConnected) paintTech(); }
  function paintPins() {
    const d = CTX && CTX.desk(); if (!d) return;
    const list = pins(), keep = new Set(list.map((x) => x.id));
    d.querySelectorAll('.vm-pin').forEach((el) => { if (!keep.has(el.dataset.pin)) el.remove(); });
    const W = d.clientWidth || 800, H = d.clientHeight || 600;
    for (const p of list) {
      if (!TECH[p.id]) continue;
      let el = d.querySelector(`.vm-pin[data-pin="${p.id}"]`);
      if (!el) {
        el = document.createElement('div'); el.className = 'vm-pin'; el.dataset.pin = p.id; el.dataset.drag = 'pin:' + p.id;
        el.title = 'Drag to move · double-click opens SIGIL VM';
        el.addEventListener('dblclick', () => CTX.open && CTX.open());
        d.appendChild(el);
      }
      if (!el.classList.contains('moving')) { el.style.left = Math.max(4, Math.min(p.x, W - 184)) + 'px'; el.style.top = Math.max(4, Math.min(p.y, H - 84)) + 'px'; }
      const T = TECH[p.id], r = T.read();
      el.innerHTML = `<button class="vm-x" data-id="${p.id}" aria-label="Remove ${T.name} from the desktop">×</button><div class="ph">${T.icon} ${T.name} ${chip(r.p)}</div><div class="pv">${r.v}</div><div class="ps">${r.s}</div>`;
      el.querySelector('.vm-x').onclick = (e) => { e.stopPropagation(); unpin(p.id); };
    }
  }

  /* ---------------------------------------------------------------- drag and drop (Pointer Events: mouse, pen and touch) */
  function dropTarget(x, y) {
    const el = document.elementFromPoint(x, y); if (!el) return null;
    const kind = drag.spec.split(':')[0], t = el.closest('[data-drop]');
    if (kind === 'token' && t && (t.dataset.drop === 'give' || t.dataset.drop === 'get')) return t;
    if (kind === 'ticket' && t && t.dataset.drop === 'wallet') return t;
    if (kind === 'tech') {
      if (t && t.closest('.vmos')) return t.closest('[data-drop="bench"]');
      if (!el.closest('.win') && el.closest('#desk')) return CTX.desk();
    }
    return null;
  }
  function onDown(ev) {
    if (ev.button > 0 || drag) return;
    const el = ev.target.closest('[data-drag]');
    if (!el || ev.target.closest('button')) return;
    if (!el.closest('.vmos') && !el.classList.contains('vm-pin')) return;
    const r = el.getBoundingClientRect();
    drag = { el, spec: el.dataset.drag, x0: ev.clientX, y0: ev.clientY, ox: ev.clientX - r.left, oy: ev.clientY - r.top, id: ev.pointerId, live: false, over: null };
  }
  function onMove(ev) {
    if (!drag || ev.pointerId !== drag.id) return;
    const dx = ev.clientX - drag.x0, dy = ev.clientY - drag.y0;
    if (!drag.live) {
      if (dx * dx + dy * dy < 25) return;
      drag.live = true; document.body.classList.add('vm-dragging');
      if (drag.spec.startsWith('pin:')) { drag.el.classList.add('moving'); }
      else {
        const g = drag.el.cloneNode(true); g.classList.add('vm-ghost'); g.removeAttribute('id');
        const r = drag.el.getBoundingClientRect(); g.style.width = r.width + 'px';
        document.body.appendChild(g); drag.ghost = g;
        document.body.classList.add('vm-drag-' + drag.spec.split(':')[0]);
      }
    }
    ev.preventDefault();
    if (drag.ghost) { trail(ev.clientX, ev.clientY); drag.ghost.style.transform = `translate(${ev.clientX - drag.ox}px,${ev.clientY - drag.oy}px)`; const t = dropTarget(ev.clientX, ev.clientY); if (t !== drag.over) { drag.over && drag.over.classList.remove('vm-over'); drag.over = t; t && t.classList.add('vm-over'); } }
    else { const r = CTX.desk().getBoundingClientRect(); drag.el.style.left = (ev.clientX - r.left - drag.ox) + 'px'; drag.el.style.top = (ev.clientY - r.top - drag.oy) + 'px'; }
  }
  let lastTrail = 0;
  const calm = () => window.matchMedia && matchMedia('(prefers-reduced-motion: reduce)').matches;
  function trail(x, y) {   // a short light trail behind a dragged item (storyboard frames 4 and 6)
    const now = performance.now(); if (now - lastTrail < 18 || calm()) return; lastTrail = now;
    const d = document.createElement('i'); d.className = 'vm-trail'; d.style.left = x + 'px'; d.style.top = y + 'px';
    document.body.appendChild(d); setTimeout(() => d.remove(), 520);
  }
  function onUp(ev) {
    if (!drag || ev.pointerId !== drag.id) return;
    const d = drag; drag = null;
    if (!d.live) return;                                    // a tap: the click handler takes it
    noClickUntil = Date.now() + 350;
    document.body.classList.remove('vm-dragging', 'vm-drag-token', 'vm-drag-tech', 'vm-drag-ticket');
    d.over && d.over.classList.remove('vm-over'); d.ghost && d.ghost.remove();
    const [kind, id] = d.spec.split(':');
    if (kind === 'pin') {
      d.el.classList.remove('moving');
      save(PIN_KEY, pins().map((p) => (p.id === id ? { id, x: parseInt(d.el.style.left, 10) || 0, y: parseInt(d.el.style.top, 10) || 0 } : p)));
      paintPins(); return;
    }
    const t = d.over; if (!t) return;
    if (kind === 'token') setSide(t.dataset.drop, id);
    else if (kind === 'ticket') handTicket();
    else if (kind === 'tech') {
      if (t.dataset && t.dataset.drop === 'bench') say(`${TECH[id].icon} <b>${TECH[id].name}</b> is a record the chain keeps, not something anyone owns, so there is nothing to buy or sell. Trading records (“listings”) is week 3 of the SIGIL VM plan and needs a height-gated chain change. Drop it on the <b>desktop</b> to keep it in view.`, true);
      else pin(id, ev.clientX, ev.clientY);
    }
  }
  function onCancel(ev) { if (!drag || ev.pointerId !== drag.id) return; const d = drag; drag = null; d.ghost && d.ghost.remove(); d.over && d.over.classList.remove('vm-over'); document.body.classList.remove('vm-dragging', 'vm-drag-token', 'vm-drag-tech', 'vm-drag-ticket'); if (d.el.classList.contains('moving')) { d.el.classList.remove('moving'); paintPins(); } }

  /* ---------------------------------------------------------------- styles */
  function css() {
    if (document.getElementById('vm-os-css')) return;
    const s = document.createElement('style'); s.id = 'vm-os-css';
    s.textContent = `
.vmos{display:flex;flex-direction:column;font-size:12.5px;color:var(--ink)}
.vm-head{display:flex;align-items:center;gap:10px;padding:9px 14px;border-bottom:1px solid var(--edge);flex-wrap:wrap}
.vm-title{font-weight:700;letter-spacing:.3px}.vm-title small{color:var(--dim);font-weight:500;margin-left:6px}
.vm-chips{display:flex;gap:6px;flex-wrap:wrap;margin-left:auto}.vm-chips span{background:var(--panel2);border:1px solid var(--edge);border-radius:999px;padding:2px 9px;color:var(--dim);font-size:11px}
.vm-grid{flex:1;display:grid;grid-template-columns:minmax(0,190px) minmax(0,1fr) minmax(0,230px);grid-template-rows:minmax(0,1fr);gap:10px;padding:10px;min-height:0}
.vmos.narrow .vm-grid{grid-template-columns:minmax(0,1fr);grid-template-rows:none}.vmos.narrow .vm-col{overflow:visible}
.vm-col{min-width:0;background:rgba(255,255,255,.015);border:1px solid var(--edge);border-radius:10px;padding:9px;overflow:auto}
.vm-col h4{margin:0 0 8px;font-size:11px;text-transform:uppercase;letter-spacing:1.2px;color:var(--cyan);display:flex;align-items:center;gap:6px;flex-wrap:wrap}
.vm-col h4 small{text-transform:none;letter-spacing:0;font-weight:500;color:var(--dim);font-size:11px}
.vm-col h4 em{font-style:normal;color:var(--faint);text-transform:none;letter-spacing:0;font-weight:500}
.vm-list{display:flex;flex-direction:column;gap:7px}
.vmc{font-style:normal;font-size:9.5px;font-weight:700;letter-spacing:.6px;border-radius:4px;padding:1px 5px;border:1px solid}
.vmc-live{color:var(--ok);border-color:rgba(75,227,154,.4)}.vmc-derived{color:var(--cyan);border-color:rgba(58,210,255,.4)}
.vmc-sim{color:var(--gold);border-color:rgba(255,207,90,.45)}.vmc-unread{color:var(--faint);border-color:var(--edge)}
[data-drag]{touch-action:none;user-select:none;cursor:grab}
.vm-tok{display:grid;grid-template-columns:auto auto;justify-content:space-between;align-items:center;gap:3px 6px;padding:8px 10px;border-radius:9px;background:var(--panel2);border:1px solid var(--edge)}
.vm-tok .sym,.vm-slot .sym{font-weight:800;font-size:14px;letter-spacing:.5px}.vm-tok .ln{grid-column:1/-1;color:var(--dim);font-size:11px}
.vm-tok.warn .ln{color:var(--gold)}.vm-tok.used{border-color:rgba(58,210,255,.45)}
.vm-tok:hover,.vm-card:hover{border-color:#31465f}.vm-tok:focus-visible,.vm-card:focus-visible,.vm-ticket:focus-visible,.vm-wallet:focus-visible{outline:2px solid var(--cyan);outline-offset:2px}
.vm-slots{display:grid;grid-template-columns:minmax(0,1fr) auto minmax(0,1fr);gap:8px;align-items:stretch;margin-bottom:10px}
.vm-slot{border:1.5px dashed #2a3a50;border-radius:10px;padding:8px 10px;min-height:58px;transition:border-color .15s,background .15s}
.vm-slot .k{display:block;font-size:10px;text-transform:uppercase;letter-spacing:1px;color:var(--faint)}.vm-slot .ln{display:block;color:var(--dim);font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
body.vm-drag-token .vm-slot{border-color:var(--cyan);background:rgba(58,210,255,.04)}
body.vm-drag-ticket .vm-wallet{border-color:var(--gold)}
body.vm-drag-tech #desk{outline:2px dashed rgba(58,210,255,.35);outline-offset:-6px}
.vm-over{border-color:var(--mag)!important;background:rgba(255,79,216,.07)!important}
#desk.vm-over{outline-color:var(--mag)!important;background:rgba(255,79,216,.03)!important}
.vm-flip{align-self:center;background:var(--panel2);border:1px solid var(--edge);color:var(--ink);border-radius:50%;width:34px;height:34px;font-size:16px;cursor:pointer}
.vm-flip:hover{border-color:var(--cyan);color:var(--cyan)}
.vm-sl{display:grid;grid-template-columns:92px minmax(0,1fr) minmax(0,auto);align-items:center;gap:8px;margin:6px 0}
.vm-sl span{color:var(--dim)}.vm-sl b{font-variant-numeric:tabular-nums;white-space:nowrap;font-size:12px;min-width:92px;text-align:right}
.vm-sl input[type=range]{width:100%;accent-color:var(--cyan)}
.vm-note{color:var(--faint);font-size:11px;margin:-2px 0 4px 100px}
.vm-sim{border:1px solid rgba(255,207,90,.3);background:rgba(255,207,90,.04);border-radius:9px;padding:6px 9px;margin:8px 0}
.vm-sim .vm-sl input{accent-color:var(--gold)}.vm-simhead{font-size:11px;color:var(--gold)}
.vm-out{display:grid;grid-template-columns:minmax(0,240px) minmax(0,1fr);gap:12px;align-items:start;margin-top:8px}
.vmos.narrow .vm-out{grid-template-columns:minmax(0,1fr)}
.vm-out svg{width:100%;height:auto;background:rgba(0,0,0,.25);border:1px solid var(--edge);border-radius:8px}
.vm-out svg .ax{stroke:#2a3a50}.vm-out svg .k{fill:none;stroke:var(--cyan);stroke-width:2}.vm-out svg .mv{stroke:var(--mag);stroke-width:2;stroke-dasharray:4 3}
.vm-out svg .p0{fill:var(--ok)}.vm-out svg .p1{fill:var(--mag)}.vm-out svg .lb{fill:var(--dim);font-size:9.5px}
.vm-result .big{font-size:22px;font-weight:800;font-variant-numeric:tabular-nums}.vm-result .big small{font-size:13px;color:var(--dim)}
.vm-result dl{margin:6px 0}.vm-result dt{color:var(--faint);font-size:10px;text-transform:uppercase;letter-spacing:.8px}.vm-result dd{margin:0 0 5px;font-variant-numeric:tabular-nums;overflow-wrap:anywhere}
.vm-result .good{color:var(--ok)}.vm-result .mid{color:var(--gold)}.vm-result .bad{color:var(--bad)}
.vm-refuse{color:var(--bad);margin:4px 0}.vm-dim{color:var(--faint)}.vm-plain{font-size:11px;margin:4px 0 0}
.vm-dockrow{position:sticky;bottom:-9px;margin:10px -9px -9px;padding:6px 9px 9px;background:linear-gradient(180deg,rgba(14,18,25,.85),#0e1219 30%);border-top:1px solid var(--edge);z-index:2}
.vm-hand{display:grid;grid-template-columns:minmax(0,1fr) 120px;gap:8px}
.vm-ticket{border-radius:10px;padding:9px 12px;font-weight:700;background:linear-gradient(135deg,#1a2333,#121a26);border:1px solid #31465f}
.vm-ticket small,.vm-wallet small{display:block;font-weight:500;font-size:10.5px;color:var(--dim);margin-top:2px}
.vm-ticket.sim{border-color:rgba(255,207,90,.5)}.vm-ticket.live{border-color:rgba(75,227,154,.55)}.vm-ticket.off{opacity:.55;cursor:default}
.vm-wallet{border:1.5px dashed #2a3a50;border-radius:10px;display:flex;flex-direction:column;align-items:center;justify-content:center;text-align:center;font-weight:700;cursor:pointer}
.vm-msg{min-height:0;margin:0 0 6px;color:var(--ink);font-size:12px;line-height:1.45}.vm-msg.bad{color:#ffd0d0}.vm-msg code,.vm-result code{font-size:11px;color:var(--cyan)}
.vm-msg.flash{animation:vmflash .6s}@keyframes vmflash{from{background:rgba(58,210,255,.12)}to{background:transparent}}
.shake{animation:vmshake .45s}@keyframes vmshake{20%,60%{transform:translateX(-5px)}40%,80%{transform:translateX(5px)}}
.vm-card{padding:8px 10px;border-radius:9px;background:var(--panel2);border:1px solid var(--edge)}
.vm-card .ch{display:flex;align-items:center;gap:6px;font-weight:700}.vm-card .ch span{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.vm-card .cv,.vm-pin .pv{font-size:16px;font-weight:800;margin-top:3px;font-variant-numeric:tabular-nums}
.vm-card .cs,.vm-pin .ps{color:var(--dim);font-size:11px}
.vm-pinbtn{background:none;border:1px solid var(--edge);border-radius:6px;color:var(--ink);cursor:pointer;font-size:11px;padding:1px 5px}
.vm-banner{margin:0 0 10px;padding:8px 10px;border-radius:9px;border:1px solid rgba(255,207,90,.45);background:rgba(255,207,90,.07);color:#ffe3a3;font-size:12px;line-height:1.45}.vm-banner code{color:var(--gold)}
.vm-title .vm-hex{color:var(--cyan);letter-spacing:1.5px;text-shadow:0 0 10px rgba(58,210,255,.45)}.vm-title .vm-ver{font-style:normal;color:var(--mag);font-size:11px;border:1px solid rgba(255,79,216,.45);border-radius:4px;padding:0 4px;margin-left:2px}
.vmos{position:relative;isolation:isolate}
.vmos::before{content:'';position:absolute;left:0;right:0;bottom:0;height:38%;z-index:-1;pointer-events:none;opacity:.5;
  background:linear-gradient(rgba(58,210,255,.14) 1px,transparent 1px) 0 0/100% 26px,linear-gradient(90deg,rgba(58,210,255,.14) 1px,transparent 1px) 0 0/34px 100%;
  transform:perspective(320px) rotateX(58deg);transform-origin:bottom;-webkit-mask-image:linear-gradient(transparent,#000 70%);mask-image:linear-gradient(transparent,#000 70%)}
.vm-ghost{box-shadow:0 18px 40px rgba(0,0,0,.6),0 0 0 1px rgba(58,210,255,.6),0 0 24px rgba(58,210,255,.45)!important}
.vm-trail{position:fixed;z-index:19999;width:8px;height:8px;margin:-4px 0 0 -4px;border-radius:50%;pointer-events:none;background:var(--cyan);box-shadow:0 0 10px var(--cyan),0 0 18px var(--mag);animation:vmtrail .5s ease-out forwards}
@keyframes vmtrail{from{opacity:.85;transform:scale(1)}to{opacity:0;transform:scale(.2)}}
body.vm-drag-token .vm-slot,body.vm-drag-ticket .vm-wallet{animation:vmpulse 1.1s ease-in-out infinite}
@keyframes vmpulse{50%{box-shadow:0 0 0 1px rgba(58,210,255,.5),0 0 18px rgba(58,210,255,.35)}}
.vm-pin{box-shadow:0 10px 28px rgba(0,0,0,.45),inset 0 0 0 1px rgba(58,210,255,.12),0 0 16px rgba(58,210,255,.12)}
.vm-card-title{position:absolute;inset:0;z-index:50;pointer-events:none;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:10px;background:radial-gradient(ellipse at 50% 70%,rgba(255,79,216,.18),transparent 60%),#05070b;transition:opacity .55s;overflow:hidden}
.vm-card-title.out{opacity:0}
.vm-card-title .vm-floor{position:absolute;left:-20%;right:-20%;bottom:-10%;height:55%;background:linear-gradient(rgba(58,210,255,.35) 1px,transparent 1px) 0 0/100% 22px,linear-gradient(90deg,rgba(58,210,255,.35) 1px,transparent 1px) 0 0/40px 100%;transform:perspective(260px) rotateX(62deg);transform-origin:bottom;-webkit-mask-image:linear-gradient(transparent,#000 60%);mask-image:linear-gradient(transparent,#000 60%)}
.vm-hexsvg{width:92px;height:92px;filter:drop-shadow(0 0 10px var(--cyan));animation:vmspin 6s linear infinite}
.vm-hexsvg polygon{fill:none;stroke:var(--cyan);stroke-width:2.4;stroke-linejoin:round;stroke-dasharray:260;stroke-dashoffset:260;animation:vmdraw 1.1s ease-out forwards}
@keyframes vmdraw{to{stroke-dashoffset:0}}@keyframes vmspin{to{transform:rotate(360deg)}}
.vm-card-title .vm-tt{position:relative;font:700 22px/1.2 ui-monospace,'JetBrains Mono',monospace;letter-spacing:3px;color:var(--ink);text-shadow:0 0 14px rgba(58,210,255,.55)}
.vm-card-title .vm-tt i{font-style:normal;color:var(--mag)}.vm-card-title .vm-tc{position:relative;display:flex;gap:6px}
@media (prefers-reduced-motion:reduce){.vm-hexsvg,.vm-hexsvg polygon,body.vm-drag-token .vm-slot,body.vm-drag-ticket .vm-wallet{animation:none}.vm-hexsvg polygon{stroke-dashoffset:0}}
.vm-foot{padding:7px 14px;border-top:1px solid var(--edge);color:var(--faint);font-size:11px}
.vm-ghost{position:fixed;left:0;top:0;z-index:20000;pointer-events:none;opacity:.92;box-shadow:0 18px 40px rgba(0,0,0,.6);transform-origin:top left}
body.vm-dragging,body.vm-dragging *{cursor:grabbing!important}
.vm-pin{position:absolute;z-index:30;width:180px;padding:9px 11px 10px;border-radius:12px;background:rgba(14,18,25,.88);border:1px solid #2a3a50;box-shadow:0 10px 28px rgba(0,0,0,.45);backdrop-filter:blur(6px)}
.vm-pin.moving{z-index:40;border-color:var(--cyan)}.vm-pin .ph{font-weight:700;font-size:12px;display:flex;align-items:center;gap:5px;padding-right:16px}
.vm-pin .vm-x{position:absolute;top:4px;right:6px;background:none;border:0;color:var(--faint);font-size:16px;cursor:pointer;line-height:1}.vm-pin .vm-x:hover{color:var(--bad)}
@media (prefers-reduced-motion:reduce){.vm-msg.flash,.shake{animation:none}}
`;
    document.head.appendChild(s);
  }

  /* ---------------------------------------------------------------- wiring */
  let wired = false;
  function wire(ctx) {
    CTX = Object.assign({}, CTX || {}, ctx || {});
    if (wired) return; wired = true; css();
    document.addEventListener('pointerdown', onDown);
    document.addEventListener('pointermove', onMove, { passive: false });
    document.addEventListener('pointerup', onUp);
    document.addEventListener('pointercancel', onCancel);
    document.addEventListener('visibilitychange', () => { if (!document.hidden && timer) poll(); });
  }
  // Called by SIGIL OS's startDesktop: brings back the pinned widgets after a reload.
  window.vmOsBoot = function (ctx) { wire(ctx); if (pins().length) { requestAnimationFrame(paintPins); startPoll(); } };
  // Called by SIGIL OS's APPS.vm: the window body and the OS helpers.
  window.renderVmOs = function (b, win, ctx) { wire(ctx); render(b, win); };
})();
