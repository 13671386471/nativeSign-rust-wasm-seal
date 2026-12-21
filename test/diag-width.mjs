/* 诊断默认渲染宽度：100% 时页面占视口多宽、四周留白多少
   只读诊断，不做任何改动 */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { copyFileSync, mkdirSync, writeFileSync } from 'node:fs';

const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });
copyFileSync('D:/工作文档/自测试文档.pdf', OUT + '/selftest.pdf');

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('widthdiag'), port: 9565 });
const page = await browser.newPage();
await page.send('Page.navigate', { url: 'http://127.0.0.1:8123/index.html' });
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
  { timeout: 60000, label: 'ready' });

await page.eval(`(async () => {
  const res = await fetch('/.tmp/selftest.pdf');
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], 'selftest.pdf'));
  await new Promise(r => setTimeout(r, 3000));
})()`);
await sleep(1500);

const info = await page.eval(`(() => {
  const S = window.__app.state;
  const screen = document.getElementById('screen');
  const viewer = document.getElementById('viewer');
  const stage = document.getElementById('stage');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const r0 = c0.getBoundingClientRect();
  const vRect = viewer.getBoundingClientRect();
  const stRect = stage.getBoundingClientRect();

  const stageCs = getComputedStyle(stage);
  const viewerCs = getComputedStyle(viewer);

  return JSON.stringify({
    zoomPct: S.zoomPct,
    zoomMode: S.zoomMode,
    window: { w: window.innerWidth, h: window.innerHeight },
    viewer: { w: viewer.clientWidth, h: viewer.clientHeight, top: Math.round(vRect.top) },
    stage: {
      w: stage.clientWidth,
      paddingL: stageCs.paddingLeft, paddingR: stageCs.paddingRight,
      paddingT: stageCs.paddingTop, paddingB: stageCs.paddingBottom
    },
    screen: { w: screen.clientWidth, h: screen.clientHeight },
    // 单页逻辑尺寸(PDF 点) vs 渲染像素
    pageLogical: S.pageSize[0] || null,
    pageRendered: {
      w: Math.round(r0.width), h: Math.round(r0.height),
      left: Math.round(r0.left), top: Math.round(r0.top)
    },
    // 关键比例
    pageRatioToViewer: +(r0.width / viewer.clientWidth * 100).toFixed(1),
    pageRatioToWindow: +(r0.width / window.innerWidth * 100).toFixed(1),
    leftGutter: Math.round(r0.left),
    rightGutter: Math.round(window.innerWidth - r0.right),
    // 可用宽度
    availW: screen.clientWidth || (viewer.clientWidth - 168),
    availH: Math.max(320, viewer.clientHeight - 56)
  }, null, 1);
})()`);
console.log(info);

// 算一下 fit 模式会是多少
const calc = await page.eval(`(() => {
  const S = window.__app.state;
  const sz = S.pageSize[0];
  const screen = document.getElementById('screen');
  const viewer = document.getElementById('viewer');
  const availW = screen.clientWidth || (viewer.clientWidth - 168);
  const availH = Math.max(320, viewer.clientHeight - 56);
  if (!sz) return JSON.stringify({ err: 'no pageSize' });
  const fitW = availW / sz.w * 100;
  const fitH = availH / sz.h * 100;
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const r0 = c0.getBoundingClientRect();
  // 100% 下每 1% 缩放对应多少像素宽
  const pxPerPct = r0.width / S.zoomPct;
  return JSON.stringify({
    pageSizePt: sz,
    availW, availH,
    fitWidthPct: +fitW.toFixed(1),
    fitHeightPct: +fitH.toFixed(1),
    fitPagePct: +Math.min(fitW, fitH).toFixed(1),
    pxAt100: Math.round(pxPerPct * 100),
    pxAtFitWidth: Math.round(pxPerPct * fitW),
    pxAtFitPage: Math.round(pxPerPct * Math.min(fitW, fitH)),
    widthGainIfFitWidth: Math.round(pxPerPct * fitW - r0.width)
  }, null, 1);
})()`);
console.log('=== 缩放测算 ===');
console.log(calc);

const r = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(OUT + '/95-width-100.png', Buffer.from(r.data, 'base64'));

// 再截一张 fitWidth 作对比
await page.eval(`window.__app.fitWidth()`);
await sleep(1500);
const info2 = await page.eval(`(() => {
  const S = window.__app.state;
  const c0 = document.querySelector('#screen canvas[data-page="0"]');
  const r0 = c0.getBoundingClientRect();
  return JSON.stringify({
    zoomPct: S.zoomPct, zoomMode: S.zoomMode,
    w: Math.round(r0.width), h: Math.round(r0.height),
    left: Math.round(r0.left),
    ratio: +(r0.width / window.innerWidth * 100).toFixed(1)
  });
})()`);
console.log('=== fitWidth 后 ===');
console.log(info2);
const r2 = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(OUT + '/96-width-fit.png', Buffer.from(r2.data, 'base64'));

await browser.close();
