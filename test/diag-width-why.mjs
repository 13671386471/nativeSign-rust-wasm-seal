/* 追查首次打开的自动适配为何没生效：
   在 loadDocument 各阶段打点，看 ensurePageSize / availWidth / availHeight 的实际值 */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { copyFileSync, mkdirSync } from 'node:fs';

const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });
copyFileSync('D:/工作文档/自测试文档.pdf', OUT + '/selftest.pdf');

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('wdiag2'), port: 9566 });
const page = await browser.newPage();
await page.send('Page.navigate', { url: 'http://127.0.0.1:8123/index.html' });
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
  { timeout: 60000, label: 'ready' });

// 打点：包一层 applyZoomPct 记录调用
await page.eval(`(() => {
  window.__callLog = [];
  const orig = window.__app.applyZoomPct;
  window.__zoomCalls = [];
  // 无法直接劫持闭包，改为在加载前后读状态
  return 1;
})()`);

const before = await page.eval(`(() => {
  const S = window.__app.state;
  return JSON.stringify({
    zoomPct: S.zoomPct, zoomMode: S.zoomMode, totalPages: S.totalPages,
    pageSizeLen: S.pageSize.length,
    screenW: document.getElementById('screen').clientWidth,
    viewerH: document.getElementById('viewer').clientHeight
  });
})()`);
console.log('加载前:', before);

// 加载并追踪每次 SetPageMode 的 pct
await page.eval(`(async () => {
  const p = window.OFD_Plugin;
  window.__setPageModeLog = [];
  const orig = p.SetPageMode;
  p.SetPageMode = function(mode, pct) {
    window.__setPageModeLog.push({ mode, pct, t: performance.now() });
    return orig.apply(p, arguments);
  };
  const res = await fetch('/.tmp/selftest.pdf');
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], 'selftest.pdf'));
  await new Promise(r => setTimeout(r, 3000));
})()`);
await sleep(1200);

const after = await page.eval(`(() => {
  const S = window.__app.state;
  const screen = document.getElementById('screen');
  const viewer = document.getElementById('viewer');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const r0 = c0.getBoundingClientRect();
  const sz0 = S.pageSize[0];
  return JSON.stringify({
    zoomPct: S.zoomPct, zoomMode: S.zoomMode,
    setPageModeLog: window.__setPageModeLog,
    sz0: sz0,
    availW: screen.clientWidth || (viewer.clientWidth - 168),
    availH: Math.max(320, viewer.clientHeight - 56),
    calcFit: sz0 ? +(Math.min((screen.clientWidth || (viewer.clientWidth-168)) / sz0.w,
                              Math.max(320, viewer.clientHeight-56) / sz0.h) * 100).toFixed(1) : null,
    renderedW: Math.round(r0.width),
    pageSizeLen: S.pageSize.length
  }, null, 1);
})()`);
console.log('加载后:');
console.log(after);

// 手动重跑一次"首次打开"的判断逻辑
const manual = await page.eval(`(async () => {
  const S = window.__app.state;
  const sz0 = await window.__app.applyZoomPct ? S.pageSize[0] : null;
  const screen = document.getElementById('screen');
  const viewer = document.getElementById('viewer');
  const availW = screen.clientWidth || (viewer.clientWidth - 168);
  const availH = Math.max(320, viewer.clientHeight - 56);
  if (!S.pageSize[0]) return JSON.stringify({ err: 'no pageSize[0]' });
  const fit = Math.min(availW / S.pageSize[0].w, availH / S.pageSize[0].h) * 100;
  return JSON.stringify({
    availW, availH, fit: +fit.toFixed(1),
    absDiff: +Math.abs(fit - 100).toFixed(1),
    wouldTrigger: Math.abs(fit - 100) >= 8,
    curZoom: S.zoomPct
  });
})()`);
console.log('现在的判断逻辑会算成:');
console.log(manual);

await browser.close();
