// 打开索引页，直接调用引擎 API 加载测试 PDF，核对:
//   1. 控制台无报错
//   2. 字体未被替换(内嵌字体全被跳过)
//   3. 渲染出 canvas
// 用法: node test/browser-check.mjs <pdf绝对路径>
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, attachCollector, sleep, waitFor, freshProfile } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF_PATH = process.argv[2];
if (!PDF_PATH || !existsSync(PDF_PATH)) {
  console.error('用法: node test/browser-check.mjs <pdf绝对路径>');
  process.exit(2);
}

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.wasm': 'application/wasm',
  '.otf': 'font/otf',
  '.ttf': 'font/ttf',
  '.pdf': 'application/pdf',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
};

const server = createServer((req, res) => {
  try {
    let p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/') p = '/index.html';
    const fp = normalize(join(ROOT, p));
    if (!fp.startsWith(ROOT)) { res.writeHead(403).end(); return; }
    const buf = readFileSync(fp);
    res.writeHead(200, {
      'Content-Type': MIME[extname(fp).toLowerCase()] || 'application/octet-stream',
      'Cache-Control': 'no-store',
    });
    res.end(buf);
  } catch (e) {
    res.writeHead(404).end('not found: ' + req.url);
  }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
console.log('[server] http://127.0.0.1:' + port);

const browser = await launch({ profileDir: freshProfile('seal') });
const page = await browser.newPage();
const log = attachCollector(page);

page.on((m) => {
  if (m.method === 'Page.javascriptDialogOpening') {
    console.log('[dialog]', m.params.message);
    page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
  }
});

// 页面侧兜底错误采集
await page.send('Page.addScriptToEvaluateOnNewDocument', {
  source: `
    window.__errs = [];
    window.addEventListener('error', e => window.__errs.push('error: ' + e.message));
    window.addEventListener('unhandledrejection', e =>
      window.__errs.push('rejection: ' + (e.reason && e.reason.message || String(e.reason))));
  `,
});

await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const pdfB64 = readFileSync(PDF_PATH).toString('base64');
const pdfName = PDF_PATH.split(/[\\/]/).pop();

const t0 = Date.now();
const info = await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(pdfB64)});
  const data = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) data[i] = bin.charCodeAt(i);
  const t = performance.now();
  await window.OFD_Plugin.SetPageMode(1, 100);
  await window.OFD_Plugin.LoadFile(data, ${JSON.stringify(pdfName)});
  const loadMs = performance.now() - t;
  const pages = await window.OFD_Plugin.GetPageCount();
  return JSON.stringify({
    loadMs: Math.round(loadMs),
    pages,
    embedded: Array.from(window.__embeddedFontNames || []),
    stats: JSON.parse(JSON.stringify(window.__fontStats || {})),
    canvases: document.querySelectorAll('canvas[id^="__pg_"]').length,
  });
})()`);
const loadWall = Date.now() - t0;

await sleep(1500);
const result = JSON.parse(info);
const finalErrs = JSON.parse(await page.eval('JSON.stringify(window.__errs || [])'));

const shot = await page.send('Page.captureScreenshot', { format: 'png' });
const shotPath = join(ROOT, 'out', 'seal-check.png');
writeFileSync(shotPath, Buffer.from(shot.data, 'base64'));

console.log('\n===== 结果 =====');
console.log('加载耗时(引擎内部):', result.loadMs, 'ms   墙钟:', loadWall, 'ms');
console.log('页数:', result.pages);
console.log('canvas 数量:', result.canvases);
console.log('已内嵌字体名单 (' + result.embedded.length + '):', result.embedded.join(', '));
console.log('字体统计:', JSON.stringify(result.stats));
console.log('\n页面内错误:', finalErrs.length ? finalErrs : '(无)');
console.log('控制台错误:', log.errors.length ? log.errors : '(无)');
console.log('中断请求(ERR_ABORTED, 通常正常):', log.aborted.length);
console.log('失败请求:', log.failedRequests.length ? log.failedRequests : '(无)');
console.log('截图:', shotPath);

browser.close();
server.close();

const ok = finalErrs.length === 0 && log.errors.length === 0 && result.canvases > 0;
process.exit(ok ? 0 : 1);
