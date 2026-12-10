// 精确计时：页面内 performance.now 全程打点，走真实二进制路径(不经 base64)，
// 一直量到"首屏位图真正画到 canvas 上 + 浏览器完成一次绘制"
import { writeFileSync, existsSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile, attachCollector } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF_URL = process.argv[2] || '/__t.pdf';
const LOCAL = process.argv[3];
const MIME = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8', '.wasm': 'application/wasm',
  '.otf': 'font/otf', '.ttf': 'font/ttf', '.pdf': 'application/pdf',
};
const server = createServer((req, res) => {
  try {
    let p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/') p = '/index.html';
    if (p === '/__t.pdf' && LOCAL && existsSync(LOCAL)) {
      res.writeHead(200, { 'Content-Type': 'application/pdf', 'Cache-Control': 'no-store' });
      res.end(readFileSync(LOCAL));
      return;
    }
    const buf = readFileSync(normalize(join(ROOT, p)));
    res.writeHead(200, { 'Content-Type': MIME[extname(p).toLowerCase()] || 'application/octet-stream', 'Cache-Control': 'no-store' });
    res.end(buf);
  } catch { res.writeHead(404).end(); }
});

await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const browser = await launch({ profileDir: freshProfile('precise') });
const page = await browser.newPage();
const log = attachCollector(page);
await page.send('Page.addScriptToEvaluateOnNewDocument', {
  source: `window.__errs=[];addEventListener('error',e=>__errs.push('error: '+e.message));
           addEventListener('unhandledrejection',e=>__errs.push('rejection: '+(e.reason&&e.reason.message||e.reason)));
           // 用页面侧 performance.now 给所有 console 打点，避免 Node 侧时钟混入 IPC 延迟
           window.__TL = [];
           const _log = console.log.bind(console);
           console.log = function(...a){
             try { window.__TL.push([performance.now(), a.map(x=>String(x)).join(' ').slice(0,200)]); } catch(_){}
             return _log(...a);
           };`,
});
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

// 清空启动期日志，只保留本次 LoadFile
await page.eval('window.__TL = []; "ok"');

const t = await page.eval(`(async () => {
  const M = {};
  const mark = (k) => { M[k] = performance.now(); };
  mark('t0');

  // 真实路径：fetch 拿二进制（与 <input type=file> / 拖放得到的 ArrayBuffer 等价）
  const resp = await fetch('/__t.pdf');
  const buf = await resp.arrayBuffer();
  const data = new Uint8Array(buf);
  mark('fetched');

  await window.OFD_Plugin.SetPageMode(1, 100);
  mark('pageModeSet');

  await window.OFD_Plugin.LoadFile(data, 'self-test.pdf');
  mark('loadFileReturned');

  const pages = await window.OFD_Plugin.GetPageCount();
  mark('pageCount');

  // 等两帧，确认首屏位图已被浏览器真正合成
  await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  mark('firstPaint');

  const T = performance.now();
  const rel = {};
  for (const k in M) rel[k] = Math.round(M[k] - M.t0);
  return JSON.stringify({ pages, rel, bytes: data.length, total: Math.round(T - M.t0),
    TL: (window.__TL||[]).map(([ms,txt]) => [Math.round(ms - M.t0), txt]) });
})()`);
const res = JSON.parse(t);

// canvas 状态
const canvases = JSON.parse(await page.eval(`(function(){
  const out=[]; document.querySelectorAll('canvas[data-page]').forEach(c=>{
    const ctx=c.getContext('2d'); let painted=false;
    if(c.width>0&&c.height>0){ const d=ctx.getImageData(0,0,Math.min(c.width,400),Math.min(c.height,400)).data;
      for(let i=0;i<d.length;i+=4){ if(d[i+3]!==0&&(d[i]<250||d[i+1]<250||d[i+2]<250)){painted=true;break;} } }
    out.push({page:+c.dataset.page, painted, w:c.width, h:c.height});
  });
  return JSON.stringify(out);
})()`));
const paintedPages = canvases.filter((c) => c.painted).map((c) => c.page);

const shot = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(join(ROOT, 'out', 'precise.png'), Buffer.from(shot.data, 'base64'));
const errs = JSON.parse(await page.eval('JSON.stringify(window.__errs||[])'));

console.log('\n===== 精确计时（页面内 performance.now）=====');
console.log('文件大小:', (res.bytes / 1048576).toFixed(2), 'MB', ' 页数:', res.pages);
console.log('总耗时(t0→首帧合成):', res.total, 'ms');
console.log('\n分段:');
const r = res.rel;
console.log('  fetch 取二进制      ', String(r.fetched).padStart(6), 'ms');
console.log('  SetPageMode          ', String(r.pageModeSet - r.fetched).padStart(6), 'ms');
console.log('  LoadFile (全流程)    ', String(r.loadFileReturned - r.pageModeSet).padStart(6), 'ms');
console.log('  GetPageCount         ', String(r.pageCount - r.loadFileReturned).padStart(6), 'ms');
console.log('  等两帧到首屏合成     ', String(r.firstPaint - r.pageCount).padStart(6), 'ms');

console.log('\n===== 引擎内部时间线（页面侧时钟）=====');
for (const [ms, txt] of res.TL) console.log(String(ms).padStart(6), txt);

console.log('\ncanvas 总数:', canvases.length, ' 首屏已绘制:', paintedPages.length, '→', paintedPages.join(','));
console.log('页面错误:', errs.length ? errs : '(无)');
console.log('控制台错误:', log.errors.length ? log.errors : '(无)');

browser.close(); server.close();
