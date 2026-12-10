// 不注册中文字体 → preprocess 直接原样返回，验证「原文档本身能否渲染」
import { writeFileSync, readFileSync, existsSync, mkdirSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, freshProfile } from './lib/cdp.mjs';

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

mkdirSync('out', { recursive: true });
const browser = await launch({ profileDir: freshProfile('noembed') });
const page = await browser.newPage();
const logs = [];
page.send = page.send.bind(page);
await page.send('Runtime.enable').catch(() => {});
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
for (let i = 0; i < 60; i++) { if (await page.eval('!!window._wasmReady').catch(() => false)) break; await sleep(500); }

const out = await page.eval(`(async () => {
  try {
    const mod = await import('/pkg/dianju_wasm_seal.js');
    await mod.default();
    const buf = new Uint8Array(await (await fetch('/__t.pdf')).arrayBuffer());
    // 【关键】不注册任何字体 → embed 应直接原样返回
    const out = mod.preprocess_pdf_for_cjk(buf);
    const same = out.length === buf.length && out.every((v, i) => v === buf[i]);
    // 用 PDFium 直接渲染第 1 页，统计非白像素
    const doc = mod.load_file ? null : null;
    let s = '';
    const CH = 0x8000;
    for (let i = 0; i < out.length; i += CH) s += String.fromCharCode.apply(null, out.subarray(i, i + CH));
    return JSON.stringify({ ok: true, inLen: buf.length, outLen: out.length, identical: same, b64: btoa(s) });
  } catch (e) { return JSON.stringify({ ok: false, err: String(e && e.stack || e) }); }
})()`);
const r = JSON.parse(out);
console.log('不注册字体时 preprocess 结果:', JSON.stringify({ ok: r.ok, inLen: r.inLen, outLen: r.outLen, identical: r.identical }));
if (r.ok) { writeFileSync('out/raw-returned.pdf', Buffer.from(r.b64, 'base64')); console.log('已写出 out/raw-returned.pdf'); }
else console.log('失败:', r.err);
browser.close();
server.close();
