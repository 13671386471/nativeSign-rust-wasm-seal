// 惰性渲染验证：20 页文档应只渲染可视页，滚动后补画，且内容正确
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, attachCollector, sleep, waitFor, freshProfile } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF = process.argv[2] || 'out/multi20.pdf';
if (!existsSync(PDF)) { console.error('缺少样本:', PDF); process.exit(2); }

const MIME = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8', '.wasm': 'application/wasm',
  '.otf': 'font/otf', '.ttf': 'font/ttf', '.pdf': 'application/pdf',
};
const server = createServer((req, res) => {
  try {
    let p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/') p = '/index.html';
    const fp = normalize(join(ROOT, p));
    const buf = readFileSync(fp);
    res.writeHead(200, { 'Content-Type': MIME[extname(fp).toLowerCase()] || 'application/octet-stream', 'Cache-Control': 'no-store' });
    res.end(buf);
  } catch { res.writeHead(404).end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const browser = await launch({ profileDir: freshProfile('lazy') });
const page = await browser.newPage();
const log = attachCollector(page);
const logs = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    const t = (m.params.args || []).map((a) => (a.value !== undefined ? a.value : a.description || '')).join(' ');
    if (t) logs.push(String(t));
  }
  if (m.method === 'Page.javascriptDialogOpening')
    page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
});
await page.send('Page.addScriptToEvaluateOnNewDocument', {
  source: `window.__errs=[];addEventListener('error',e=>__errs.push('error: '+e.message));
           addEventListener('unhandledrejection',e=>__errs.push('rejection: '+(e.reason&&e.reason.message||e.reason)));`,
});

await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const b64 = readFileSync(PDF).toString('base64');
const name = PDF.split(/[\\/]/).pop();

// 统计"某页 canvas 是否真的画了内容"：取该 canvas 的像素非白比例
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
    out.push({ page: +c.dataset.page, w, h, painted, top: c.offsetTop });
  });
  return JSON.stringify(out);
})()`;

const t = await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(b64)});
  const data = new Uint8Array(bin.length);
  for (let i=0;i<bin.length;i++) data[i]=bin.charCodeAt(i);
  const t0 = performance.now();
  await window.OFD_Plugin.SetPageMode(1, 100);
  await window.OFD_Plugin.LoadFile(data, ${JSON.stringify(name)});
  const ms = performance.now() - t0;
  const pages = await window.OFD_Plugin.GetPageCount();
  return JSON.stringify({ ms: Math.round(ms), pages });
})()`);
const loadInfo = JSON.parse(t);
await sleep(1200);

const afterLoad = JSON.parse(await page.eval(probe));
const paintedAfterLoad = afterLoad.filter((x) => x.painted).length;

// 滚到第 15 页（未渲染区域）再触发补画
const scrollInfo = await page.eval(`(async () => {
  const sc = document.querySelector('.doc-body');
  const c = document.querySelector('canvas[data-page="14"]');
  if (!sc || !c) return JSON.stringify({ok:false});
  sc.scrollTop = c.offsetTop;
  sc.dispatchEvent(new Event('scroll'));
  await new Promise(r => setTimeout(r, 1500));
  return JSON.stringify({ ok: true, scrollTop: sc.scrollTop, scrollHeight: sc.scrollHeight, clientHeight: sc.clientHeight });
})()`);

const afterScroll = JSON.parse(await page.eval(probe));
const paintedAfterScroll = afterScroll.filter((x) => x.painted).length;

// 滚动容器可滚动性（两端可达）
const scrollCheck = JSON.parse(await page.eval(`(function(){
  const sc = document.querySelector('.doc-body');
  const max = sc.scrollHeight - sc.clientHeight;
  sc.scrollTop = max;
  const atBottom = sc.scrollTop;
  sc.scrollTop = 0;
  const atTop = sc.scrollTop;
  return JSON.stringify({ scrollHeight: sc.scrollHeight, clientHeight: sc.clientHeight, max, atBottom, atTop });
})()`));

const shot = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(join(ROOT, 'out', 'lazy.png'), Buffer.from(shot.data, 'base64'));

const errs = JSON.parse(await page.eval('JSON.stringify(window.__errs||[])'));
const lazyLogs = logs.filter((l) => l.includes('[lazy]') || l.includes('预排版') || l.includes('[layout]'));

console.log('\n===== 惰性渲染验证 =====');
console.log('总页数:', loadInfo.pages, ' 加载耗时:', loadInfo.ms, 'ms');
console.log('canvas 占位总数:', afterLoad.length);
console.log('首屏已绘制页数:', paintedAfterLoad, '→', afterLoad.filter(x=>x.painted).map(x=>x.page).join(','));
console.log('滚动到第 15 页后已绘制:', paintedAfterScroll, '→', afterScroll.filter(x=>x.painted).map(x=>x.page).join(','));
console.log('滚动容器:', JSON.stringify(scrollCheck));
console.log('\n惰性渲染日志:');
lazyLogs.slice(0, 12).forEach((l) => console.log('  ', l));
console.log('\n页面错误:', errs.length ? errs : '(无)');
console.log('控制台错误:', log.errors.length ? log.errors : '(无)');
console.log('截图: out/lazy.png');

const ok = errs.length === 0 && log.errors.length === 0
  && afterLoad.length === loadInfo.pages
  && paintedAfterLoad > 0 && paintedAfterLoad < loadInfo.pages
  && paintedAfterScroll > paintedAfterLoad
  && scrollCheck.atBottom === scrollCheck.max && scrollCheck.atTop === 0;
console.log('\n判定:', ok ? '✅ 通过' : '❌ 不通过');

browser.close(); server.close();
process.exit(ok ? 0 : 1);
