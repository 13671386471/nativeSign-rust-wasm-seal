// 路线 C 可行性验证：禁用 JS 字体提供器，只靠 Rust font_embed 能否正确渲染未内嵌 CJK 字体
//
// 做法：用 CDP 的 addScriptToEvaluateOnNewDocument 在页面脚本执行前把
// installChineseFontProvider 换成空函数，这样 PDFium 的字体映射只能落到
// Rust 的 font_embed（把字体真正嵌进 PDF）这条路径上。
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile, attachCollector } from './lib/cdp.mjs';

const ROOT = process.cwd();
const PDF = process.argv[2] || 'out/cjk-noembed.pdf';
const DISABLE_JS_PROVIDER = process.argv[3] !== 'keep';
const PAGE = DISABLE_JS_PROVIDER ? '_route-c-nojs.html' : 'index.html';

if (!existsSync(PDF)) { console.error('缺少样本:', PDF); process.exit(2); }

const MIME = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8',
  '.wasm': 'application/wasm', '.otf': 'font/otf', '.ttf': 'font/ttf', '.pdf': 'application/pdf',
};
const server = createServer((req, res) => {
  try {
    let p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/') p = '/' + PAGE;
    const buf = readFileSync(normalize(join(ROOT, p)));
    res.writeHead(200, { 'Content-Type': MIME[extname(p).toLowerCase()] || 'application/octet-stream', 'Cache-Control': 'no-store' });
    res.end(buf);
  } catch { res.writeHead(404).end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const browser = await launch({ profileDir: freshProfile(DISABLE_JS_PROVIDER ? 'routeC' : 'routeKeep') });
const page = await browser.newPage();
const log = attachCollector(page);
const all = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    const t = (m.params.args || []).map((a) => (a.value !== undefined ? a.value : a.description || '')).join(' ');
    if (t) all.push(String(t));
  }
  if (m.method === 'Page.javascriptDialogOpening')
    page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
});

// 关键：在页面任何脚本运行前布置拦截
await page.send('Page.addScriptToEvaluateOnNewDocument', {
  source:
    `window.__errs=[];
     addEventListener('error',e=>__errs.push('error: '+e.message));
     addEventListener('unhandledrejection',e=>__errs.push('rejection: '+(e.reason&&e.reason.message||e.reason)));
     window.__DISABLE_JS_FONT_PROVIDER = ${DISABLE_JS_PROVIDER ? 'true' : 'false'};
     // 用一个 getter/setter 拦下函数的定义，装成空实现
     (function(){
       let real = undefined;
       Object.defineProperty(window, 'installChineseFontProvider', {
         configurable: true,
         get: function(){
           if (window.__DISABLE_JS_FONT_PROVIDER) {
             return function(){ console.log('[TEST] JS 字体提供器已被禁用(路线C验证)'); };
           }
           return real;
         },
         set: function(v){ real = v; }
       });
     })();`,
});

await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/${PAGE}` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'),
  { label: '引擎就绪', timeout: 90000 });

const b64 = readFileSync(PDF).toString('base64');
const loadInfo = JSON.parse(await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(b64)});
  const d = new Uint8Array(bin.length);
  for (let i=0;i<bin.length;i++) d[i]=bin.charCodeAt(i);
  const t0 = performance.now();
  await window.OFD_Plugin.SetPageMode(1, 100);
  await window.OFD_Plugin.LoadFile(d, 'cjk-noembed.pdf');
  return JSON.stringify({ ms: Math.round(performance.now()-t0), pages: await window.OFD_Plugin.GetPageCount() });
})()`));
await sleep(1200);

// 检查渲染出来的像素：区分"矩形(证明内容流生效)"与"文字笔画(证明字体可用)"
const pixel = JSON.parse(await page.eval(`(function(){
  const c = document.querySelector('canvas[data-page="0"]');
  if (!c) return JSON.stringify({err:'no canvas'});
  const ctx = c.getContext('2d');
  const w = c.width, h = c.height;
  const d = ctx.getImageData(0,0,w,h).data;
  const at = (x,y) => { const i=(y*w+x)*4; return [d[i],d[i+1],d[i+2],d[i+3]]; };

  // 全页非白像素（含浅灰矩形）
  let nonWhite = 0;
  for (let i=0;i<d.length;i+=4){
    if (d[i+3] > 0 && (d[i] < 245 || d[i+1] < 245 || d[i+2] < 245)) nonWhite++;
  }
  // 矩形区域中心点采样（PDF 坐标 y=700..810 距顶部，即画布上部）
  const rectSample = at(Math.round(w*0.5), Math.round(h*0.12));
  // 文字区域：统计 <200 的深色像素（文字笔画）
  let dark = 0;
  const rows = new Set();
  for (let y=0;y<h;y++){
    let has = false;
    for (let x=0;x<w;x++){
      const i=(y*w+x)*4;
      if (d[i+3]>0 && d[i]<190 && d[i+1]<190 && d[i+2]<190){ dark++; has = true; }
    }
    if (has) rows.add(y);
  }
  return JSON.stringify({ w, h, nonWhite, dark, textRows: rows.size, rectSample });
})()`));

const shot = await page.send('Page.captureScreenshot', { format: 'png' });
const shotName = DISABLE_JS_PROVIDER ? 'out/routeC-nojs.png' : 'out/routeC-withjs.png';
writeFileSync(join(ROOT, shotName), Buffer.from(shot.data, 'base64'));

const errs = JSON.parse(await page.eval('JSON.stringify(window.__errs||[])'));
const fontEmbedLogs = all.filter((l) => l.includes('[font_embed]'));
const jsFontLogs = all.filter((l) => l.includes('[font] '));
const rsFontLogs = all.filter((l) => l.includes('[font_provider]'));
const testLogs = all.filter((l) => l.includes('[TEST]'));

console.log('\n========== 路线 C 验证 ==========');
console.log('JS 字体提供器:', DISABLE_JS_PROVIDER ? '已禁用' : '启用(对照组)');
console.log('文件:', PDF, ' 页数:', loadInfo.pages, ' 加载:', loadInfo.ms, 'ms');
console.log('\n--- font_embed 日志 ---');
fontEmbedLogs.forEach((l) => console.log('  ', l.slice(0, 200)));
console.log('\n--- Rust font_provider 日志 ---');
if (rsFontLogs.length) rsFontLogs.slice(0,6).forEach((l) => console.log('  ', l.slice(0,180)));
else console.log('   (无)');
console.log('\n--- JS [font] 日志 ---');
if (jsFontLogs.length) jsFontLogs.slice(0,6).forEach((l) => console.log('  ', l.slice(0,180)));
else console.log('   (无)');
if (testLogs.length) console.log('\n--- TEST 标记 ---'), testLogs.forEach((l)=>console.log('  ', l));

console.log('\n--- 渲染像素 ---');
console.log('  canvas:', pixel.w, 'x', pixel.h);
console.log('  非白像素:', pixel.nonWhite, '（含浅灰矩形）');
console.log('  矩形中心采样:', pixel.rectSample);
console.log('  深色像素(文字笔画):', pixel.dark);
console.log('  有深色内容的文本行数:', pixel.textRows);
console.log('\n页面错误:', errs.length ? errs : '(无)');
console.log('控制台错误:', log.errors.length ? log.errors.slice(0,5) : '(无)');
console.log('截图:', shotName);

const hasRect = pixel.nonWhite > 5000;
const hasText = pixel.dark > 500 && pixel.textRows > 20;
console.log('\n内容流(矩形):', hasRect ? '✅ 生效' : '❌ 未生效');
console.log('文字渲染:', hasText ? '✅ 有文字' : '❌ 空白/豆腐块');
console.log('判定:', hasText ? '✅ 字体可用' : '❌ 字体缺失');

browser.close(); server.close();
