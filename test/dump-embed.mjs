// 导出 font_embed 预处理后的 PDF 字节，供本地比对内容流是否被改坏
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
const browser = await launch({ profileDir: freshProfile('dumpembed') });
const page = await browser.newPage();
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
for (let i = 0; i < 60; i++) { if (await page.eval('!!window._wasmReady').catch(() => false)) break; await sleep(500); }

// 找到 wasm 导出：优先用页面已 init 的模块
const out = await page.eval(`(async () => {
  try {
    const mod = await import("/pkg/dianju_wasm_seal.js");
    await mod.default();
    const buf = new Uint8Array(await (await fetch('/__t.pdf')).arrayBuffer());
    // 注册中文字体（与 index.html 一致的路径）
    const fr = await fetch('/fonts/NotoSansSC-Regular.otf');
    const fb = new Uint8Array(await fr.arrayBuffer());
    mod.register_font('NotoSansSC', fb);
    const t0 = performance.now();
    const out = mod.preprocess_pdf_for_cjk(buf);
    const ms = performance.now() - t0;
    let s = '';
    const CH = 0x8000;
    for (let i = 0; i < out.length; i += CH) s += String.fromCharCode.apply(null, out.subarray(i, i + CH));
    return JSON.stringify({ ok: true, inLen: buf.length, outLen: out.length, ms: Math.round(ms), b64: btoa(s) });
  } catch (e) { return JSON.stringify({ ok: false, err: String(e && e.stack || e) }); }
})()`);
const r = JSON.parse(out);
if (!r.ok) { console.log('失败:', r.err); browser.close(); server.close(); process.exit(1); }
console.log(`预处理: ${r.inLen} -> ${r.outLen} 字节, ${r.ms} ms`);
writeFileSync('out/after-embed.pdf', Buffer.from(r.b64, 'base64'));
console.log('已写出 out/after-embed.pdf');
browser.close();
server.close();
