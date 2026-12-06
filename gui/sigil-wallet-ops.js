/* sigil-wallet-ops.js — two helpers that live IN the wallet page (the wallet is the signer). Rocky, 2026-12-06.
 *
 * 1. HAND-OFF. window.sigilSwapHandoff({pool, dir, amount}) — or the address #swap=<pool>:<AtoB|BtoA>:<amount> —
 *    opens the wallet's OWN native SIGIL swap window (#swap-modal) and fills it in through its own handlers (swapPoolChanged,
 *    swapFlip, swapRecalc). Nothing is signed here: the user presses the wallet's Swap button as always.
 *    SIGIL VM (SIGIL OS) calls this when a trade ticket is dropped on the wallet and a real pool exists.
 *
 * 2. OPERATOR PANEL. #operator-pool — or window.sigilOperatorPool() — lets the chain's MASTER wallet (the oracle
 *    authority, /v1/nation/status authority_wallet) open trading by seeding the first SIGIL/USDS pool:
 *      step 1  oracle_push   sigil-rpc/v1|oracle_push|<master>|<price_usd_e8>|<fee>|nonce=<n>        (a TEST price)
 *      step 2  usds_mint     sigil-rpc/v1|usds_mint|<master>|<sigil_amount>|nonce=<n>               (lock SIGIL, get USDS)
 *      step 3  lp_deposit    sigil-rpc/v1|lp_deposit|<master>|<SIGIL>|<USDS>|<amt_a>|<amt_b>|30|nonce=<n>
 *    The amounts are the MAXIMUM the balance allows: the largest lock L with L + (SIGIL matching the minted USDS at the
 *    test price) + reserve <= balance, found by binary search on the node's own /v1/usds/quote (not a copied formula).
 *    Keys: the wallet's own window.sigilDeriveAuto(secret, expectedAddr) + window.sigilSign. A typed phrase is used once
 *    and dropped; it is never stored or sent. Every step waits until the chain shows it before the next is signed.
 *    Undo is possible with the same wallet: /v1/remove_liquidity, then /v1/usds/redeem.
 */
(function () {
  'use strict';
  const NATIVE = '0'.repeat(64);
  const API = () => window.SIGIL_DEX_API || 'https://sigilgraph.org';
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const big = (x) => BigInt(String(x == null ? 0 : x).split('.')[0] || '0');
  function fmtUnits(base, dec, sig) {
    const n = Number(base) / Math.pow(10, dec);
    return Number.isFinite(n) ? Number(n.toPrecision(sig || 9)).toLocaleString('en-US', { maximumFractionDigits: dec }) : '—';
  }
  async function getJ(path) {
    const r = await fetch(API() + path + (path.includes('?') ? '&' : '?') + 'cb=' + Date.now(), { cache: 'no-store' });
    const ct = r.headers.get('content-type') || '';
    if (!ct.includes('application/json')) throw new Error(`${path}: HTTP ${r.status}, not JSON (route absent?)`);
    const j = await r.json();
    if (j.ok === false) throw new Error(j.error || `${path} refused`);
    return j.data !== undefined ? j.data : j;
  }
  async function postJ(path, body) {
    const r = await fetch(API() + path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    let j = null; try { j = await r.json(); } catch (e) { }
    if (!r.ok || !j || !j.ok) throw new Error((j && (j.error || j.message)) || `HTTP ${r.status}`);
    return j;
  }
  const safeNum = (b, what) => { if (b > BigInt(Number.MAX_SAFE_INTEGER)) throw new Error(`${what} is too large for this page to send exactly`); return Number(b); };

  /* ------------------------------------------------------------------ 1. hand-off */
  // The NATIVE SIGIL swap window (#swap-modal). Since 2026-11-29 window.openSwap is the Polygon wSIGIL exchange
  // (exchange-v2/sigil-swap.js keeps the native opener private, behind its "Native SIGIL swap" link), so this opens the
  // native window the way the wallet's own opener did: show it, load /v1/pools into its list. Selecting, flipping and
  // the quote go through the wallet's exported handlers; the Swap button (doSwap) signs, as always.
  async function openNative() {
    const m = document.getElementById('swap-modal'), sel = document.getElementById('swapPool');
    if (!m || !sel || typeof window.swapPoolChanged !== 'function') throw new Error('this wallet page has no native swap window');
    if (window.SigilSwap && typeof window.SigilSwap.close === 'function') { try { window.SigilSwap.close(); } catch (e) { } }
    const f = document.getElementById('swapForm'), rc = document.getElementById('swapReceipt'), msg = document.getElementById('swapMsg'), amt = document.getElementById('swapAmt');
    if (f) f.style.display = 'flex'; if (rc) rc.style.display = 'none'; if (msg) { msg.textContent = ''; msg.style.color = '#8fb3c2'; } if (amt) amt.value = '';
    m.style.display = 'flex';
    const pools = await getJ('/v1/pools');
    window.__swapPools = Array.isArray(pools) ? pools : (pools.pools || []);
    sel.innerHTML = window.__swapPools.map((p) => `<option value="${esc(p.id)}">${esc(p.sym_a)} / ${esc(p.sym_b)}</option>`).join('');
  }
  async function handoff(o) {
    for (let i = 0; i < 50 && typeof window.swapPoolChanged !== 'function'; i++) await sleep(200);
    // SIGIL OS sits in a modal of this page; close whatever modal holds it, so the swap window is in front.
    document.querySelectorAll('iframe').forEach((f) => {
      if (!/flux-os\.html/.test(f.getAttribute('src') || '')) return;
      let el = f.parentElement;
      while (el && el !== document.body && getComputedStyle(el).position !== 'fixed') el = el.parentElement;
      if (el && el !== document.body) el.style.display = 'none';      // hidden, not unloaded (the OS stays alive)
    });
    await openNative();
    const sel = document.getElementById('swapPool'), msg = document.getElementById('swapMsg');
    const has = sel && Array.from(sel.options).some((x) => x.value === o.pool);
    if (!has) { if (msg) { msg.textContent = '✗ the pool in that ticket is not on this chain (any more).'; msg.style.color = '#ff8a8a'; } return false; }
    sel.value = o.pool; if (window.swapPoolChanged) window.swapPoolChanged();
    if (o.dir === 'BtoA' && window.__swapDir !== 'BtoA' && window.swapFlip) window.swapFlip();
    const amt = document.getElementById('swapAmt');
    if (amt && o.amount) { amt.value = String(o.amount); amt.dispatchEvent(new Event('input', { bubbles: true })); }
    if (msg && !msg.textContent) { msg.textContent = 'Filled in from SIGIL VM. Check it, then press Swap: this wallet signs.'; msg.style.color = '#6df3ff'; }
    return true;
  }
  window.sigilSwapHandoff = (o) => handoff(o).catch((e) => console.warn('swap hand-off', e));
  const PENDING = 'sigil-pending-swap';
  function takePending() {   // left by SIGIL VM; survives the login gate; 15 min, used once
    try { const o = JSON.parse(localStorage.getItem(PENDING) || 'null'); localStorage.removeItem(PENDING);
      if (o && Date.now() - (+o.at || 0) < 15 * 60 * 1000 && /^[0-9a-f]{64}$/i.test(o.pool) && /^(AtoB|BtoA)$/.test(o.dir) && /^[0-9.]+$/.test(o.amount)) return o; } catch (e) { }
    return null;
  }
  function readHash() {
    const m = /^#swap=([0-9a-fA-F]{64}):(AtoB|BtoA):([0-9.]+)$/.exec(decodeURIComponent(location.hash || ''));
    const pend = takePending();
    if (m) history.replaceState(null, '', location.pathname + location.search);    // a reload must not reopen it
    const o = m ? { pool: m[1].toLowerCase(), dir: m[2], amount: m[3] } : pend;
    if (o) window.sigilSwapHandoff({ pool: String(o.pool).toLowerCase(), dir: o.dir, amount: o.amount });
  }

  /* ------------------------------------------------------------------ 2. operator panel */
  let box = null, busy = false;
  const st = {};
  function css() {
    if (document.getElementById('sgops-css')) return;
    const s = document.createElement('style'); s.id = 'sgops-css';
    s.textContent = `
#sgops{position:fixed;inset:0;z-index:2147483000;background:rgba(3,6,10,.78);display:flex;align-items:center;justify-content:center;padding:16px}
#sgops .p{width:min(680px,100%);max-height:100%;overflow:auto;background:#0b1118;border:1px solid #1f3346;border-radius:14px;color:#dfe7f2;font:13px/1.5 system-ui,sans-serif;box-shadow:0 30px 80px rgba(0,0,0,.6)}
#sgops .h{display:flex;align-items:center;gap:10px;padding:14px 18px;border-bottom:1px solid #1f3346}
#sgops .h b{font-size:15px}#sgops .h button{margin-left:auto;background:none;border:0;color:#8695ab;font-size:20px;cursor:pointer}
#sgops .c{padding:14px 18px}#sgops p{margin:0 0 10px}#sgops .dim{color:#8695ab}#sgops .warn{color:#ffcf5a}#sgops .bad{color:#ff8a8a}#sgops .ok{color:#4be39a}
#sgops table{width:100%;border-collapse:collapse;margin:6px 0 12px}#sgops td{padding:4px 0;border-bottom:1px solid #152232;vertical-align:top}#sgops td:last-child{text-align:right;font-variant-numeric:tabular-nums}
#sgops label{display:grid;grid-template-columns:200px minmax(0,1fr);gap:8px;align-items:center;margin:6px 0}
#sgops input{background:#070b11;border:1px solid #23384d;border-radius:8px;color:#dfe7f2;padding:7px 9px;font:inherit;width:100%;box-sizing:border-box}
#sgops .go{margin-top:10px;width:100%;padding:11px;border-radius:10px;border:1px solid #21d4fd;background:rgba(33,212,253,.12);color:#6df3ff;font-weight:700;font-size:14px;cursor:pointer}
#sgops .go:disabled{opacity:.45;cursor:default}
#sgops ol{margin:4px 0 10px;padding-left:20px}#sgops li{margin:3px 0}
#sgops .log{margin-top:10px;background:#070b11;border:1px solid #152232;border-radius:8px;padding:8px 10px;font:12px/1.5 ui-monospace,monospace;white-space:pre-wrap;max-height:220px;overflow:auto}`;
    document.head.appendChild(s);
  }
  const $o = (id) => box && box.querySelector('#' + id);
  function log(line, cls) { const l = $o('sgLog'); if (!l) return; const d = document.createElement('div'); if (cls) d.className = cls; d.textContent = line; l.appendChild(d); l.scrollTop = l.scrollHeight; }

  async function readState() {
    const [nation, usds, pools] = await Promise.all([getJ('/v1/nation/status'), getJ('/v1/usds/status'), getJ('/v1/pools')]);
    st.master = String(nation.authority_wallet || '').toLowerCase();
    st.usds = usds; st.usdsId = String(usds.token_id || '').toLowerCase(); st.usdsDec = +usds.usds_decimals || 8;
    st.pools = Array.isArray(pools) ? pools : (pools.pools || []);
    st.bal = st.master ? big((await getJ(`/v1/balance?wallet=${st.master}&token=${NATIVE}`)).balance) : 0n;
    st.balU = st.master && st.usdsId ? big((await getJ(`/v1/balance?wallet=${st.master}&token=${st.usdsId}`)).balance) : 0n;
    st.pair = st.pools.find((p) => [p.token_a, p.token_b].map((x) => String(x).toLowerCase()).sort().join() === [NATIVE, st.usdsId].sort().join());
  }
  function storedSecret() {
    try { if ((localStorage.getItem('sigil-wallet-address') || '').toLowerCase() === st.master) return localStorage.getItem('sigil-wallet-seed') || ''; } catch (e) { }
    return '';
  }

  function paint() {
    const usds = st.usds || {};
    $o('sgState').innerHTML = `<table>
      <tr><td>Master wallet (the only one allowed to set the USDS price)</td><td><code>${esc(st.master.slice(0, 10))}…${esc(st.master.slice(-6))}</code></td></tr>
      <tr><td>Its SIGIL</td><td>${fmtUnits(st.bal, 10)} SIGIL</td></tr>
      <tr><td>Its USDS</td><td>${fmtUnits(st.balU, st.usdsDec)} USDS</td></tr>
      <tr><td>USDS price on chain</td><td>${big(usds.price) > 0n ? '$' + fmtUnits(big(usds.price), 8) + (usds.price_fresh ? ' <span class="ok">fresh</span>' : ' <span class="warn">stale</span>') : '<span class="warn">none yet</span>'}</td></tr>
      <tr><td>SIGIL/USDS pool</td><td>${st.pair ? '<span class="ok">exists</span> ' + esc(String(st.pair.id).slice(0, 12)) + '…' : '<span class="warn">none yet</span>'}</td></tr></table>`;
    const stored = !!storedSecret();
    $o('sgPhraseRow').hidden = stored;
    $o('sgStored').hidden = !stored;
    const price = Number($o('sgPrice').value), reserve = Number($o('sgReserve').value);
    let est = '';
    if (price > 0 && reserve >= 0) {   // estimate only: the exact numbers come from the node's quote after step 1
      const B = Number(st.bal) / 1e10 - reserve, buf = (+usds.mint_buffer_bps || 10500) / 10000, fee = (+usds.fee_bps || 30) / 10000;
      const k = (1 - fee) / buf;            // USDS per dollar of SIGIL locked
      const L = B / (1 + k), U = L * price * k, P = U / price;
      est = B > 0 ? `About <b>${L.toFixed(2)} SIGIL</b> locked → about <b>${U.toFixed(2)} USDS</b>; pool about <b>${P.toFixed(2)} SIGIL + ${U.toFixed(2)} USDS</b>. <span class="dim">Estimate; exact figures come from the node's own quote once the price is on chain.</span>` : '<span class="bad">The master wallet has no SIGIL to spare.</span>';
    }
    $o('sgPlan').innerHTML = st.pair ? '<span class="ok">The pool already exists. Trading is open; nothing to do here.</span>' : est;
    $o('sgGo').disabled = busy || !!st.pair || $o('sgConfirm').value.trim().toUpperCase() !== 'SEED';
  }

  function deriveKey() {
    const secret = storedSecret() || $o('sgPhrase').value.trim();
    if (!secret) throw new Error('Enter the master wallet\'s recovery phrase (or seed).');
    if (!window.sigilDeriveAuto || !window.sigilSign) throw new Error('The wallet\'s signer has not loaded yet. Wait a moment and try again.');
    const kp = window.sigilDeriveAuto(secret, st.master);
    $o('sgPhrase').value = '';                                  // used once, dropped
    if (!kp || String(kp.address).toLowerCase() !== st.master) throw new Error('That phrase does not open the master wallet. Nothing was signed.');
    return kp;
  }
  let lastNonce = 0;
  const nonce = () => (lastNonce = Math.max(Date.now(), lastNonce + 1));

  async function waitFor(what, test, secs) {
    for (let i = 0; i < secs; i += 2) { await sleep(2000); try { await readState(); if (test()) { log(`✓ ${what} is on chain`, 'ok'); return; } } catch (e) { } }
    throw new Error(`${what} did not show up within ${secs} s. Nothing more was signed; check the node and press the button again.`);
  }
  async function quoteU(L) {
    const q = await getJ(`/v1/usds/quote?wallet=${st.master}&sigil_amount=${L}`);
    return big(q.usds_to_wallet);
  }

  async function run() {
    busy = true; paint();
    try {
      await readState();
      if (st.pair) { log('The pool already exists; nothing to do.', 'ok'); return; }
      const kp = deriveKey();
      log(`✓ the phrase opens the master wallet ${st.master.slice(0, 10)}… (key kept in memory for this run only)`, 'ok');
      const priceE8 = BigInt(Math.round(Number($o('sgPrice').value) * 1e8));
      const reserve = BigInt(Math.round(Number($o('sgReserve').value) * 1e4)) * 1000000n;     // SIGIL → glyphs (1e10)
      if (priceE8 <= 0n) throw new Error('The test price must be above 0.');
      // 1. the price
      if (!(big(st.usds.price) === priceE8 && st.usds.price_fresh)) {
        const n = nonce(), fields = [st.master, priceE8.toString(), '0'];
        log(`step 1 · signing oracle_push: test price $${fmtUnits(priceE8, 8)} per SIGIL`);
        const j = await postJ('/v1/nation/oracle/push_wallet', { authority: st.master, price_usd_e8: safeNum(priceE8, 'price'), fee: 0, sig: window.sigilSign(kp.priv, 'oracle_push', fields, n), req_nonce: n });
        log(`  node accepted it (tx ${String(j.tx_hash || '').slice(0, 16)}…), waiting for the block…`);
        await waitFor('the test price', () => big(st.usds.price) === priceE8 && !!st.usds.price_fresh, 120);
      } else log('step 1 · the test price is already on chain and fresh', 'ok');
      // 2. the largest lock that still leaves enough SIGIL for the pool + the reserve
      const room = st.bal - reserve;
      if (room <= 0n) throw new Error('The master wallet has no SIGIL above the reserve.');
      const need = (U) => (U * 10000000000n + priceE8 - 1n) / priceE8;          // SIGIL glyphs matching U USDS at the price
      let lo = 0n, hi = room, bestU = 0n;
      log('step 2 · finding the largest lock with the node\'s own mint quote…');
      for (let i = 0; i < 48 && hi - lo > 1000000n; i++) {                       // stop at 0.0001 SIGIL
        const mid = (lo + hi) / 2n, U = await quoteU(mid);
        if (mid + need(U) <= room) { lo = mid; bestU = U; } else hi = mid;
      }
      const L = lo;
      if (L <= 0n || bestU <= 0n) throw new Error('No lock fits: the balance is too small for a pool.');
      log(`  lock ${fmtUnits(L, 10)} SIGIL → ${fmtUnits(bestU, st.usdsDec)} USDS (node quote)`);
      { const n = nonce(), fields = [st.master, L.toString()];
        const j = await postJ('/v1/usds/mint', { from: st.master, sigil_amount: safeNum(L, 'lock'), sig: window.sigilSign(kp.priv, 'usds_mint', fields, n), req_nonce: n });
        log(`  node accepted it (tx ${String(j.tx_hash || '').slice(0, 16)}…), waiting for the block…`);
        const before = st.balU; await waitFor('the minted USDS', () => st.balU > before, 120); }
      // 3. the pool: all the USDS, and the SIGIL that matches it at the price (trimmed if the balance moved)
      let U = st.balU, P = need(U);
      if (P > st.bal - reserve) { U = ((st.bal - reserve) * priceE8) / 10000000000n; P = need(U); }
      if (U <= 0n || P <= 0n) throw new Error('Nothing left to deposit.');
      { const n = nonce(), fields = [st.master, NATIVE, st.usdsId, P.toString(), U.toString(), '30'];
        log(`step 3 · signing lp_deposit: ${fmtUnits(P, 10)} SIGIL + ${fmtUnits(U, st.usdsDec)} USDS, fee 30 bps`);
        const j = await postJ('/v1/add_liquidity', { from: st.master, token_a: NATIVE, token_b: st.usdsId, amt_a: safeNum(P, 'SIGIL'), amt_b: safeNum(U, 'USDS'), fee_bps: 30, sig: window.sigilSign(kp.priv, 'lp_deposit', fields, n), req_nonce: n });
        log(`  node accepted it (pool ${String(j.pool || '').slice(0, 16)}…), waiting for the block…`);
        await waitFor('the SIGIL/USDS pool', () => !!st.pair, 120); }
      const dec = (t) => (String(t).toLowerCase() === NATIVE ? 10 : st.usdsDec), sym = (t) => (String(t).toLowerCase() === NATIVE ? 'SIGIL' : 'USDS');
      log(`Done. Trading is open: pool ${String(st.pair.id)} holds ${fmtUnits(big(st.pair.reserve_a), dec(st.pair.token_a))} ${sym(st.pair.token_a)} + ${fmtUnits(big(st.pair.reserve_b), dec(st.pair.token_b))} ${sym(st.pair.token_b)}. SIGIL VM switches to LIVE by itself.`, 'ok');
      log('Undo later with the same wallet: remove the liquidity (/v1/remove_liquidity), then redeem the USDS (/v1/usds/redeem).', 'dim');
    } catch (e) {
      log('✗ ' + (e && e.message ? e.message : e), 'bad');
    } finally { busy = false; try { await readState(); } catch (e) { } paint(); }
  }

  async function open() {
    css();
    if (box) box.remove();
    box = document.createElement('div'); box.id = 'sgops';
    box.innerHTML = `<div class="p" role="dialog" aria-label="Open trading: seed the first SIGIL/USDS pool">
      <div class="h"><b>Open trading on this chain</b><span class="dim">operator · master wallet only</span><button aria-label="Close" id="sgClose">×</button></div>
      <div class="c">
        <p>This seeds the first <b>SIGIL/USDS</b> pool, so trades in SIGIL VM and in this wallet become real. The chain's master wallet signs three steps, <b>here in your browser</b>:</p>
        <ol><li><b>Set a test price</b> for SIGIL in dollars. Nothing measures SIGIL's value on this testnet, so this number is your choice and is shown as a test price.</li>
          <li><b>Mint USDS</b> by locking SIGIL in the vault (the chain keeps 5 % extra as a buffer and takes a 0.30 % fee).</li>
          <li><b>Deposit</b> all of that USDS plus the matching SIGIL into a new pool, keeping the reserve below for fees.</li></ol>
        <p class="dim">The amounts are the maximum the balance allows. Everything can be undone later by the same wallet (remove the liquidity, then redeem the USDS).</p>
        <div id="sgState" class="dim">reading the chain…</div>
        <label>Test price (dollars per SIGIL)<input id="sgPrice" inputmode="decimal" value="1.00"></label>
        <label>Keep for fees (SIGIL)<input id="sgReserve" inputmode="decimal" value="1"></label>
        <label id="sgPhraseRow">Master recovery phrase or seed<input id="sgPhrase" type="password" autocomplete="off" spellcheck="false" placeholder="used once in this browser, never stored or sent"></label>
        <p id="sgStored" class="ok" hidden>This browser is signed in as the master wallet; its stored key will sign.</p>
        <p id="sgPlan"></p>
        <label>Type SEED to confirm<input id="sgConfirm" autocomplete="off" placeholder="SEED"></label>
        <button class="go" id="sgGo" disabled>Sign and run the three steps</button>
        <div class="log" id="sgLog"></div>
      </div></div>`;
    document.body.appendChild(box);
    $o('sgClose').onclick = () => { if (!busy) { box.remove(); box = null; } };
    ['sgPrice', 'sgReserve', 'sgConfirm'].forEach((id) => $o(id).addEventListener('input', paint));
    $o('sgGo').onclick = run;
    try { await readState(); paint(); } catch (e) { $o('sgState').innerHTML = `<span class="bad">Could not read the chain: ${esc(e.message)}</span>`; }
  }
  window.sigilOperatorPool = open;

  function onHash() { if (location.hash === '#operator-pool') { history.replaceState(null, '', location.pathname + location.search); open(); } else readHash(); }
  window.addEventListener('hashchange', onHash);
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', onHash); else onHash();
})();
