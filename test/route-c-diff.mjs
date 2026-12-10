// 严格对比：启用 vs 禁用 JS 字体提供器，渲染结果是否逐像素一致
// 若一致，说明 JS 提供器对最终画面零贡献 → 路线 C 安全
import { readFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile, attachCollector } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF = process.argv[2];
if (!PDF || !existsSync(PDF)) { console.error('用法: node test/route-c-diff.mjs <pdf>'); process.exit(2); }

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
const b64 = readFileSync(PDF).toString('base64');
const port2 = port;

async function run(pageName, tag) {
  const browser = await launch({ profileDir: freshProfile('diff' + tag) });
  const page = await browser.newPage();
  const log = attachCollector(page);
  await page.send('Page.navigate', { url: `http://127.0.0.1:${port2}/${pageName}` });
  await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
    { label: '引擎就绪', timeout: 90000 });

  await page.eval(`(async () => {
    const bin = atob(${JSON.stringify(b64)});
    const d = new Uint8Array(bin.length);
    for (let i=0;i<bin.length;i++) d[i]=bin.charCodeAt(i);
    await window.OFD_Plugin.SetPageMode(1, 100);
    await window.OFD_Plugin.LoadFile(d, 'cmp.pdf');
    return 'ok';
  })()`);
  await sleep(1500);

  // 取首屏所有已绘制 canvas 的完整像素指纹
  const fp = JSON.parse(await page.eval(`(function(){
    const res = [];
    document.querySelectorAll('canvas[data-page]').forEach(c => {
      if (c.width <= 1 || c.height <= 1) return;   // 未绘制的占位
      const ctx = c.getContext('2d');
      const d = ctx.getImageData(0,0,c.width,c.height).data;
      let h1 = 2166136261, h2 = 0, dark = 0;
      for (let i=0;i<d.length;i+=4){
        // FNV-1a 变体：足够区分不同画面
        h1 = (h1 ^ d[i]) * 16777619 >>> 0;
        h2 = (h2 + d[i] + d[i+1]*3 + d[i+2]*7) >>> 0;
        if (d[i+3]>0 && d[i]<190) dark++;
      }
      res.push({ page: +c.dataset.page, w: c.width, h: c.height, h1, h2, dark });
    });
    return JSON.stringify(res);
  })()`));

  const errs = log.errors.length;
  await browser.close();
  return { fp, errs };
}

console.log('\n===== 逐像素对比：JS 字体提供器 启用 vs 禁用 =====');
console.log('样本:', PDF);
const a = await run('index.html', 'with');
const b = await run('_route-c-nojs.html', 'nojs');

console.log('\n启用 侧已绘制页:', a.fp.map((x) => x.page).join(','), ' 错误数:', a.errs);
console.log('禁用 侧已绘制页:', b.fp.map((x) => x.page).join(','), ' 错误数:', b.errs);

let same = a.fp.length === b.fp.length;
const diffs = [];
for (let i = 0; i < Math.min(a.fp.length, b.fp.length); i++) {
  const x = a.fp[i], y = b.fp[i];
  if (x.page !== y.page || x.h1 !== y.h1 || x.h2 !== y.h2) {
    same = false;
    diffs.push({ page: x.page, withDark: x.dark, nojsDark: y.dark });
  }
}
// 空白检测：两侧都必须有足够多的深色像素
const withDark = a.fp.reduce((s, x) => s + x.dark, 0);
const nojsDark = b.fp.reduce((s, x) => s + x.dark, 0);

console.log('\n两侧深色像素合计:  启用=' + withDark + '  禁用=' + nojsDark);
if (diffs.length) {
  console.log('\n不一致的页:');
  diffs.slice(0, 10).forEach((d) => console.log('  page', d.page, '启用dark=' + d.withDark, '禁用dark=' + d.nojsDark));
} else {
  console.log('逐页像素指纹: 完全一致 ✅');
}

const ok = same && withDark > 500 && nojsDark > 500 && a.errs === 0 && b.errs === 0;
console.log('\n结论:', ok
  ? '✅ 禁用 JS 字体提供器后渲染结果字节级一致 → 路线 C 安全'
  : '⚠️ 存在差异，需进一步确认');

server.close();
process.exit(ok ? 0 : 1);
