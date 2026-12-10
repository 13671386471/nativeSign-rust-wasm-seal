// 逐阶段计时：分别测 SetPageMode / LoadFile / 首次渲染，并抓 Rust 侧日志时间戳
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF_PATH = process.argv[2];
if (!PDF_PATH || !existsSync(PDF_PATH)) {
  console.error('用法: node test/perf-probe.mjs <pdf>');
  process.exit(2);
}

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

const browser = await launch({ profileDir: freshProfile('perf') });
const page = await browser.newPage();

const timeline = [];
const t0 = Date.now();
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    const text = (m.params.args || []).map((a) => (a.value !== undefined ? a.value : a.description || '')).join(' ');
    if (text) timeline.push({ ms: Date.now() - t0, text: String(text).slice(0, 180) });
  }
  if (m.method === 'Page.javascriptDialogOpening') {
    page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
  }
});

await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const pdfB64 = readFileSync(PDF_PATH).toString('base64');
const name = PDF_PATH.split(/[\\/]/).pop();

timeline.push({ ms: Date.now() - t0, text: '===== 开始 LoadFile =====' });
const r = await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(pdfB64)});
  const data = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) data[i] = bin.charCodeAt(i);
  window.__T = [];
  const mark = (k) => window.__T.push([k, Math.round(performance.now())]);
  mark('start');
  await window.OFD_Plugin.SetPageMode(1, 100);
  mark('afterSetPageMode');
  await window.OFD_Plugin.LoadFile(data, ${JSON.stringify(name)});
  mark('afterLoadFile');
  const pages = await window.OFD_Plugin.GetPageCount();
  mark('afterGetPageCount');
  return JSON.stringify({ pages, T: window.__T });
})()`);
await sleep(2500);
const res = JSON.parse(r);
timeline.push({ ms: Date.now() - t0, text: '===== LoadFile 结束 =====' });

console.log('\n===== 阶段耗时(页面内 performance.now) =====');
const T = res.T;
console.log('基线 start =', T[0][1]);
for (let i = 1; i < T.length; i++) {
  console.log(`  ${T[i][0]}: 累计 ${T[i][1] - T[0][1]} ms  (本段 ${T[i][1] - T[i - 1][1]} ms)`);
}
console.log('页数:', res.pages);

console.log('\n===== Rust/JS 日志时间线 =====');
for (const t of timeline) console.log(String(t.ms).padStart(6), t.text);

const shot = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(join(ROOT, 'out', 'perf.png'), Buffer.from(shot.data, 'base64'));
browser.close(); server.close();
