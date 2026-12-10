// 诊断：Rust 端 find_scroll_parent 会选中哪个元素？视口范围算出多少？
import { readFileSync } from 'node:fs';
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

const browser = await launch({ profileDir: freshProfile('probe') });
const page = await browser.newPage();
const log = attachCollector(page);
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const b64 = readFileSync(PDF).toString('base64');
await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(b64)});
  const data = new Uint8Array(bin.length);
  for (let i=0;i<bin.length;i++) data[i]=bin.charCodeAt(i);
  await window.OFD_Plugin.SetPageMode(1, 100);
  await window.OFD_Plugin.LoadFile(data, 'multi20.pdf');
  return 'ok';
})()`);
await sleep(1500);

const info = JSON.parse(await page.eval(`(function(){
  const c = document.getElementById('screen');
  if (!c) return JSON.stringify({err:'no #screen'});
  const chain = [];
  let el = c, guard = 0;
  let picked = null;
  while (el && guard++ < 16) {
    const sh = el.scrollHeight, ch = el.clientHeight;
    const scrollable = sh > ch + 1;
    chain.push({
      tag: el.tagName, id: el.id || '', cls: (el.className||'').toString().slice(0,40),
      scrollHeight: sh, clientHeight: ch, scrollTop: el.scrollTop,
      scrollable, overflowY: getComputedStyle(el).overflowY
    });
    if (scrollable && !picked) picked = chain.length - 1;
    el = el.parentElement;
  }
  // 第一页 canvas 的实际文档位置
  const c0 = document.querySelector('canvas[data-page="0"]');
  const c7 = document.querySelector('canvas[data-page="7"]');
  const r0 = c0 ? c0.getBoundingClientRect() : null;
  const r7 = c7 ? c7.getBoundingClientRect() : null;
  return JSON.stringify({
    chain, picked,
    pickedEl: picked === null ? null : chain[picked],
    canvas0: r0 ? {top: Math.round(r0.top), h: Math.round(r0.height), offsetTop: c0.offsetTop} : null,
    canvas7: r7 ? {top: Math.round(r7.top), h: Math.round(r7.height), offsetTop: c7.offsetTop} : null,
    dpr: window.devicePixelRatio,
    winInner: window.innerHeight,
  });
})()`));

console.log('\n===== 滚动容器祖先链 =====');
info.chain.forEach((x, i) => {
  console.log(`[${i}] ${x.tag} #${x.id} .${x.cls} | sh=${x.scrollHeight} ch=${x.clientHeight} st=${x.scrollTop} overflowY=${x.overflowY} scrollable=${x.scrollable}`);
});
console.log('\npicked index:', info.picked, JSON.stringify(info.pickedEl));
console.log('canvas0:', JSON.stringify(info.canvas0));
console.log('canvas7:', JSON.stringify(info.canvas7));
console.log('dpr:', info.dpr, 'innerHeight:', info.winInner);
console.log('控制台错误:', log.errors.length ? log.errors : '(无)');

browser.close(); server.close();
