/* 用 getBoundingClientRect 精确定位缝隙，避开 offsetTop + scrollTop 的坐标系坑 */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { copyFileSync, mkdirSync, writeFileSync } from 'node:fs';

const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });
copyFileSync('D:/工作文档/自测试文档.pdf', OUT + '/selftest.pdf');

const browser = await launch({ width: 1440, height: 1000, profileDir: freshProfile('gapwho2'), port: 9564 });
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
await sleep(1200);

// 1) 先看 canvas 的 CSS 尺寸 vs 属性尺寸
const sizes = await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const c1 = screen.querySelector('canvas[data-page="1"]');
  const s0 = getComputedStyle(c0), s1 = getComputedStyle(c1);
  return JSON.stringify({
    c0: { attrW: c0.width, attrH: c0.height,
          cssW: s0.width, cssH: s0.height,
          rectW: c0.getBoundingClientRect().width, rectH: c0.getBoundingClientRect().height,
          offsetH: c0.offsetHeight, mb: s0.marginBottom, mt: s0.marginTop,
          display: s0.display, boxSizing: s0.boxSizing },
    c1: { cssW: s1.width, cssH: s1.height, mt: s1.marginTop,
          rectW: c1.getBoundingClientRect().width, rectH: c1.getBoundingClientRect().height }
  }, null, 1);
})()`);
console.log('=== canvas 尺寸 ===');
console.log(sizes);

// 2) 滚到缝隙，用 getBoundingClientRect 精确定位
const probe = await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const c1 = screen.querySelector('canvas[data-page="1"]');
  const vr = document.getElementById('viewer');

  const r0 = c0.getBoundingClientRect();
  const r1 = c1.getBoundingClientRect();
  // 让缝隙落在视口中部
  const gapCenterAbs = vr.scrollTop + (r0.bottom - vr.getBoundingClientRect().top);
  vr.scrollTop = Math.max(0, gapCenterAbs - vr.clientHeight / 2);
  return JSON.stringify({ scrolled: vr.scrollTop });
})()`);
await sleep(600);

// 3) 重新读 rect（滚动后），逐行采样
const sample = await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const c1 = screen.querySelector('canvas[data-page="1"]');
  const vr = document.getElementById('viewer');
  const vRect = vr.getBoundingClientRect();
  const r0 = c0.getBoundingClientRect();
  const r1 = c1.getBoundingClientRect();
  const midX = r0.left + r0.width / 2;
  const gapTop = r0.bottom, gapBot = r1.top;
  const rows = [];
  for (let dy = -6; dy <= 6; dy += 1) {
    const y = Math.round((gapTop + gapBot) / 2 + dy);
    const e = document.elementFromPoint(midX, y);
    rows.push({ y, dy, tag: e && e.tagName, id: e && e.id,
      bg: e && getComputedStyle(e).backgroundColor });
  }
  return JSON.stringify({
    vRectTop: Math.round(vRect.top),
    r0: { top: Math.round(r0.top), bottom: Math.round(r0.bottom), h: Math.round(r0.height) },
    r1: { top: Math.round(r1.top), bottom: Math.round(r1.bottom) },
    gapTop: Math.round(gapTop), gapBot: Math.round(gapBot),
    gapVisual: Math.round(gapBot - gapTop),
    midX: Math.round(midX), midY: Math.round((gapTop + gapBot) / 2),
    rows
  }, null, 1);
})()`);
console.log('=== 缝隙采样 ===');
console.log(sample);

await browser.close();
