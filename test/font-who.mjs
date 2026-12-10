// 验证：JS 端字体提供器 vs Rust 端字体提供器，究竟谁在工作？
// 用一个"字体不内嵌的 CJK 文档"来触发兜底路径。
import { readFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile, attachCollector } from './lib/cdp.mjs';

const ROOT = process.cwd();
const MIME = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8',
  '.wasm': 'application/wasm', '.otf': 'font/otf', '.ttf': 'font/ttf', '.pdf': 'application/pdf',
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

const browser = await launch({ profileDir: freshProfile('fontwho') });
const page = await browser.newPage();
const log = attachCollector(page);
const all = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    const t = (m.params.args || []).map((a) => (a.value !== undefined ? a.value : a.description || '')).join(' ');
    if (t) all.push(String(t));
  }
});

await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const pdf = process.argv[2];
if (pdf && existsSync(pdf)) {
  const b64 = readFileSync(pdf).toString('base64');
  await page.eval(`(async () => {
    const bin = atob(${JSON.stringify(b64)});
    const d = new Uint8Array(bin.length);
    for (let i=0;i<bin.length;i++) d[i]=bin.charCodeAt(i);
    await window.OFD_Plugin.SetPageMode(1, 100);
    await window.OFD_Plugin.LoadFile(d, 'probe.pdf');
    return 'ok';
  })()`);
  await sleep(1500);
}

const state = JSON.parse(await page.eval(`(function(){
  return JSON.stringify({
    jsProviderInstalled: !!window.__fontProviderInstalled,
    embeddedNames: window.__embeddedFontNames ? window.__embeddedFontNames.size : -1,
    registryNames: window.__fontRegistryNames ? window.__fontRegistryNames.size : -1,
    customFontBytes: window.__customFontBytes ? window.__customFontBytes.length : 0,
    fontDebugVisible: (function(){ const e=document.getElementById('fontDebug'); return e ? e.style.display : 'no-el'; })(),
    canvasCount: document.querySelectorAll('canvas[data-page]').length,
  });
})()`));

console.log('\n===== 字体提供器归属诊断 =====');
console.log('状态:', JSON.stringify(state, null, 2));

const jsFont = all.filter((l) => l.includes('[font]'));
const rsFont = all.filter((l) => l.includes('[font_provider]'));
console.log('\nJS 侧 [font] 日志条数:', jsFont.length);
jsFont.slice(-8).forEach((l) => console.log('   ', l.slice(0, 150)));
console.log('\nRust 侧 [font_provider] 日志条数:', rsFont.length);
rsFont.slice(-8).forEach((l) => console.log('   ', l.slice(0, 150)));

console.log('\n控制台错误:', log.errors.length ? log.errors.slice(0, 5) : '(无)');
browser.close(); server.close();
