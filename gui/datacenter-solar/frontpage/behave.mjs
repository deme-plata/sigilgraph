// behaviour test of the front-page band: pause off-screen, resume on-screen, reduced-motion still frame
import { chromium } from 'playwright-chromium';
const [url, rm] = process.argv.slice(2);
const browser = await chromium.launch({ args: ['--use-gl=swiftshader', '--enable-webgl', '--ignore-gpu-blocklist', '--enable-unsafe-swiftshader'] });
const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, reducedMotion: rm || 'no-preference' });
const errors = []; page.on('pageerror', e => errors.push(String(e))); page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
await page.goto(url, { waitUntil: 'load', timeout: 60000 });
const read = async tag => {
  const r = await page.evaluate(() => { const f = document.querySelector('.sg-ck__win iframe'), w = f && f.contentWindow, c = w && w.SG_CORK;
    const dc = document.getElementById('sig-dc');
    return { cork: c ? { running: c.running, onScreen: c.onScreen, years: +c.years.toFixed(3),
               labels: [...w.document.querySelectorAll('.mlabel')].filter(e => !e.hidden).map(e => e.textContent.slice(0, 26) + ' @' + e.style.left + ',' + e.style.top) } : 'not loaded',
             inView: document.documentElement.classList.contains('sg-ck-in-view'),
             dcOpacity: dc ? getComputedStyle(dc).opacity : 'no card',
             band: [...document.querySelectorAll('[data-ck]')].map(e => e.dataset.ck + '=' + e.textContent).join(' | ') }; });
  console.log(tag, JSON.stringify(r));
};
await page.waitForTimeout(1500); await read('top-of-page');
await page.evaluate(() => document.querySelector('.sg-ck').scrollIntoView({ block: 'center' })); await page.waitForTimeout(9000); await read('band-in-view');
await page.waitForTimeout(3000); await read('band-3s-later');
await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight)); await page.waitForTimeout(3000); await read('scrolled-away');
await page.waitForTimeout(3000); await read('away-3s-later');
await page.evaluate(() => document.querySelector('.sg-ck').scrollIntoView({ block: 'center' })); await page.waitForTimeout(3000); await read('back-in-view');
if (rm) await page.screenshot({ path: 'shots/preview-reduced-motion.png' });
console.log('errors', JSON.stringify(errors));
await browser.close();
