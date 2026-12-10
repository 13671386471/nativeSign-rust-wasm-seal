// 量化：占位 canvas 实际分配了多少位图内存？创建 68 个 canvas 本身要多久？
import { readFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile, attachCollector } from './lib/cdp.mjs';

const ROOT = process.cwd();
const LOCAL = process.argv[2];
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

const browser = await launch({ profileDir: freshProfile('mem') });
const page = await browser.newPage();
const log = attachCollector(page);
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

// ---- 1) 纯 DOM 开销基准：建 68 个真实尺寸 canvas vs 1x1 占位 ----
const domBench = JSON.parse(await page.eval(`(function(){
  function buildReal(n, w, h, useFragment){
    const host = document.createElement('div');
    host.style.cssText = 'position:absolute;left:-99999px;top:0;width:1160px';
    document.body.appendChild(host);
    const t0 = performance.now();
    const frag = useFragment ? document.createDocumentFragment() : null;
    for (let i=0;i<n;i++){
      const c = document.createElement('canvas');
      c.width = w; c.height = h;
      c.setAttribute('style','display:block;margin:0 auto 8px auto;width:'+w+'px;height:'+h+'px;background:#fff;');
      (frag||host).appendChild(c);
    }
    if (frag) host.appendChild(frag);
    const dt = performance.now() - t0;
    // 强制布局
    const _ = host.scrollHeight;
    const dt2 = performance.now() - t0;
    const mem = n * w * h * 4;
    host.remove();
    return { dt: Math.round(dt), dtWithLayout: Math.round(dt2), memMB: +(mem/1048576).toFixed(1) };
  }
  function buildTiny(n, w, h){
    const host = document.createElement('div');
    host.style.cssText = 'position:absolute;left:-99999px;top:0;width:1160px';
    document.body.appendChild(host);
    const t0 = performance.now();
    const frag = document.createDocumentFragment();
    for (let i=0;i<n;i++){
      const c = document.createElement('canvas');
      c.width = 1; c.height = 1;              // 不分配页面级位图
      c.setAttribute('style','display:block;margin:0 auto 8px auto;width:'+w+'px;height:'+h+'px;background:#fff;');
      frag.appendChild(c);
    }
    host.appendChild(frag);
    const dt = performance.now() - t0;
    const _ = host.scrollHeight;
    const dt2 = performance.now() - t0;
    host.remove();
    return { dt: Math.round(dt), dtWithLayout: Math.round(dt2), memMB: +(n*1*1*4/1048576).toFixed(3) };
  }
  return JSON.stringify({
    real68:      buildReal(68, 595, 841, false),
    real68Frag:  buildReal(68, 595, 841, true),
    tiny68Frag:  buildTiny(68, 595, 841),
  });
})()`));

console.log('\n===== canvas 创建开销基准 (68 页 @595x841) =====');
for (const [k, v] of Object.entries(domBench)) {
  console.log(`  ${k.padEnd(12)} 建DOM ${String(v.dt).padStart(4)}ms  含强制布局 ${String(v.dtWithLayout).padStart(4)}ms  位图内存 ${String(v.memMB).padStart(7)} MB`);
}

// ---- 2) 加载后实测所有 canvas 的后备缓冲总量 ----
await page.eval(`(async () => {
  const resp = await fetch('/__t.pdf');
  const buf = await resp.arrayBuffer();
  await window.OFD_Plugin.SetPageMode(1, 100);
  await window.OFD_Plugin.LoadFile(new Uint8Array(buf), 'self-test.pdf');
  return 'ok';
})()`);
await sleep(800);

const actual = JSON.parse(await page.eval(`(function(){
  let total=0, arr=[];
  document.querySelectorAll('canvas[data-page]').forEach(c=>{
    const b = c.width*c.height*4;
    total += b;
    arr.push({page:+c.dataset.page, w:c.width, h:c.height, mb:+(b/1048576).toFixed(2)});
  });
  const sc = document.querySelector('.doc-body');
  return JSON.stringify({ count: arr.length, totalMB:+(total/1048576).toFixed(1),
    sample: arr.slice(0,3), scrollHeight: sc?sc.scrollHeight:0 });
})()`));

console.log('\n===== 加载后实测 canvas 后备缓冲 =====');
console.log('  canvas 数量:', actual.count);
console.log('  位图内存合计:', actual.totalMB, 'MB');
console.log('  前 3 个:', JSON.stringify(actual.sample));
console.log('  滚动高度:', actual.scrollHeight);
console.log('  控制台错误:', log.errors.length ? log.errors : '(无)');

browser.close(); server.close();
