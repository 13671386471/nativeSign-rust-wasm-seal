// 惰性渲染完整性：逐页滚过全部页面，确认每页最终都能被画出来（无漏画）
import { readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, attachCollector, sleep, waitFor, freshProfile } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF = process.argv[2] || 'out/multi20.pdf';
const MIME = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8', '.wasm': 'application/wasm',
  '.otf': 'font/otf', '.ttf': 'font/ttf', '.pdf': 'application/pdf',
};
const server = createServer((req, res) => {
  try {
    let p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/') p = '/index.html';
    const buf = readFileSync(normalize(join(ROOT, p)));
    res.writeHead(200, { 'Content-Type': MIME[extname(p).toLowerCase()] || 'application/octet-stream', 'Cache-Control': 'no-store' });
    res.end(buf);
  } catch { res.writeHead(404).end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const browser = await launch({ profileDir: freshProfile('full') });
const page = await browser.newPage();
const log = attachCollector(page);
await page.send('Page.addScriptToEvaluateOnNewDocument', {
  source: `window.__errs=[];addEventListener('error',e=>__errs.push('error: '+e.message));
           addEventListener('unhandledrejection',e=>__errs.push('rejection: '+(e.reason&&e.reason.message||e.reason)));`,
});
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const b64 = readFileSync(PDF).toString('base64');
const t = await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(b64)});
  const data = new Uint8Array(bin.length);
  for (let i=0;i<bin.length;i++) data[i]=bin.charCodeAt(i);
  const t0 = performance.now();
  await window.OFD_Plugin.SetPageMode(1, 100);
  await window.OFD_Plugin.LoadFile(data, 'multi20.pdf');
  const ms = performance.now() - t0;
  return JSON.stringify({ ms: Math.round(ms), pages: await window.OFD_Plugin.GetPageCount() });
})()`);
const loadInfo = JSON.parse(t);
await sleep(900);

const probe = `(function(){
  const out = [];
  document.querySelectorAll('canvas[data-page]').forEach(c => {
    const ctx = c.getContext('2d');
    const w = c.width, h = c.height;
    let painted = false;
    if (w > 0 && h > 0) {
      const d = ctx.getImageData(0, 0, Math.min(w,400), Math.min(h,400)).data;
      for (let i = 0; i < d.length; i += 4) {
        if (d[i+3] !== 0 && (d[i] < 250 || d[i+1] < 250 || d[i+2] < 250)) { painted = true; break; }
      }
    }
    out.push({ page: +c.dataset.page, painted });
  });
  return JSON.stringify(out);
})()`;

const afterLoad = JSON.parse(await page.eval(probe));
const firstBatch = afterLoad.filter((x) => x.painted).map((x) => x.page);

// 逐页滚过全部页面
const N = loadInfo.pages;
const walked = [];
for (let i = 0; i < N; i++) {
  const r = await page.eval(`(async () => {
    const sc = document.querySelector('.doc-body');
    const c = document.querySelector('canvas[data-page="${i}"]');
    if (!sc || !c) return 'no';
    sc.scrollTop = c.offsetTop;
    sc.dispatchEvent(new Event('scroll'));
    await new Promise(r => setTimeout(r, 320));
    return 'ok';
  })()`);
  walked.push(r);
}

await sleep(600);
const afterWalk = JSON.parse(await page.eval(probe));
const paintedAll = afterWalk.filter((x) => x.painted).map((x) => x.page);
const missed = [];
for (let i = 0; i < N; i++) if (!paintedAll.includes(i)) missed.push(i);

// 滚回顶部再截图
await page.eval(`(function(){ const sc=document.querySelector('.doc-body'); sc.scrollTop=0; sc.dispatchEvent(new Event('scroll')); return 'ok'; })()`);
await sleep(900);
const shot = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(join(ROOT, 'out', 'lazy-full.png'), Buffer.from(shot.data, 'base64'));

const errs = JSON.parse(await page.eval('JSON.stringify(window.__errs||[])'));

console.log('\n===== 惰性渲染完整性 =====');
console.log('总页数:', N, ' 加载耗时:', loadInfo.ms, 'ms');
console.log('首屏绘制:', firstBatch.length, '页 →', firstBatch.join(','));
console.log('逐页滚过后绘制:', paintedAll.length, '页 →', paintedAll.join(','));
console.log('漏画页码:', missed.length ? missed.join(',') : '(无)');
console.log('页面错误:', errs.length ? errs : '(无)');
console.log('控制台错误:', log.errors.length ? log.errors : '(无)');
console.log('截图: out/lazy-full.png');

const ok = errs.length === 0 && log.errors.length === 0 && missed.length === 0 && firstBatch.length < N;
console.log('\n判定:', ok ? '✅ 通过（逐页滚过后全部画满）' : '❌ 不通过');

browser.close(); server.close();
process.exit(ok ? 0 : 1);
