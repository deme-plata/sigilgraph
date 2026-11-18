// usage: node shots16.mjs <url> <outprefix> <keys comma> [waitMs]   VP=WxH
import { chromium } from 'playwright-chromium';
const [url, out, keys, waitMs = '12000'] = process.argv.slice(2);
const browser = await chromium.launch({ args: ['--use-gl=swiftshader', '--enable-webgl', '--ignore-gpu-blocklist', '--enable-unsafe-swiftshader'] });
const [vw, vh] = (process.env.VP || '1440x900').split('x').map(Number);
const page = await browser.newPage({ viewport: { width: vw, height: vh } });
const errors = [];
page.on('pageerror', e => errors.push(String(e)));
page.on('console', m => { if (m.type() === 'error' || m.type() === 'warning') errors.push(m.type() + ': ' + m.text().slice(0, 300)); });
await page.goto(url, { waitUntil: 'load', timeout: 60000 }).catch(e => errors.push('goto: ' + e));
await page.waitForTimeout(3000);
if (!(await page.evaluate(() => !!window.SIGIL_DC))) { console.log(JSON.stringify({ errors }, null, 1)); await browser.close(); process.exit(2); }
for (const k of keys.split(',')) {
  const [key0, wait] = k.split('@'); const [key, clk] = key0.split('~');
  if (clk) await page.evaluate(c => window.SIGIL_DC.motion.debug.setFallClock(Number(c)), clk);
  await page.evaluate(k => { const st = window.SIGIL_DC.stations, i = st.indexOf(k), s = document.getElementById('scroller');
    s.scrollTo({ top: i/(st.length-1)*(s.scrollHeight - innerHeight), behavior: 'instant' }); }, key);
  await page.waitForTimeout(Number(wait || waitMs));
  await page.screenshot({ path: `${out}-${k.replace('@', '-').replace('~', 't')}.png` });
  const st = await page.evaluate(() => ({ title: document.getElementById('sttitle').textContent, panel: document.getElementById('ptitle').textContent,
    lg: window.SIGIL_DC.motion.objects.lg.visible, galaxy: window.SIGIL_DC.motion.objects.galaxy.visible,
    labels: [...document.querySelectorAll('#motion-labels .mlabel')].filter(e => !e.hidden).map(e => e.textContent.slice(0, 70)) }));
  console.log(k, JSON.stringify(st));
}
console.log(JSON.stringify({ errors: errors.slice(0, 15) }, null, 1));
await browser.close();
