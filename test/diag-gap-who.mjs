/* 精确定位：8px 缝隙处到底是哪个元素在显白 */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { copyFileSync, mkdirSync } from 'node:fs';

const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });
copyFileSync('D:/工作文档/自测试文档.pdf', OUT + '/selftest.pdf');

const browser = await launch({ width: 1440, height: 1000, profileDir: freshProfile('gapwho'), port: 9563 });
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

const out = await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const c1 = screen.querySelector('canvas[data-page="1"]');
  const vr = document.getElementById('viewer');
  const sRect = screen.getBoundingClientRect(), vRect = vr.getBoundingClientRect();

  // 把缝隙滚到视口中部
  const gapAbsTop = (sRect.top - vRect.top) + c0.offsetTop + c0.offsetHeight;
  vr.scrollTop = Math.max(0, gapAbsTop - vr.clientHeight / 2);
  const sRect2 = screen.getBoundingClientRect(), vRect2 = vr.getBoundingClientRect();
  const gapTopV = (sRect2.top - vRect2.top) + c0.offsetTop + c0.offsetHeight - vr.scrollTop;
  const gapBotV = (sRect2.top - vRect2.top) + c1.offsetTop - vr.scrollTop;
  const midY = vRect2.top + (gapTopV + gapBotV) / 2;
  const midX = screen.getBoundingClientRect().left + c0.offsetLeft + c0.offsetWidth / 2;

  // 从缝隙点向上找整条元素链，记录各自背景
  const chain = [];
  let el = document.elementFromPoint(midX, midY);
  while (el && el !== document.documentElement) {
    const cs = getComputedStyle(el);
    chain.push({
      tag: el.tagName, id: el.id || '', cls: String(el.className || '').slice(0, 40),
      bg: cs.backgroundColor, bgImg: cs.backgroundImage.slice(0, 30),
      z: cs.zIndex, pos: cs.position, boxShadow: cs.boxShadow.slice(0, 40)
    });
    el = el.parentElement;
  }

  // 缝隙上下各 6px 逐行采样 elementFromPoint
  const rows = [];
  for (let dy = -10; dy <= 10; dy += 2) {
    const e = document.elementFromPoint(midX, midY + dy);
    rows.push({
      dy,
      tag: e && e.tagName,
      id: e && e.id,
      cls: e && String(e.className || '').slice(0, 30),
      bg: e && getComputedStyle(e).backgroundColor
    });
  }

  return JSON.stringify({
    gapTopV: Math.round(gapTopV), gapBotV: Math.round(gapBotV),
    gapH: Math.round(gapBotV - gapTopV),
    midX: Math.round(midX), midY: Math.round(midY),
    chain, rows,
    screenBg: getComputedStyle(screen).backgroundColor,
    stageBg: getComputedStyle(document.getElementById('stage')).backgroundColor,
    viewerBg: getComputedStyle(vr).backgroundColor,
    canvasBg: getComputedStyle(c0).backgroundColor
  }, null, 1);
})()`);
console.log(out);

await browser.close();
