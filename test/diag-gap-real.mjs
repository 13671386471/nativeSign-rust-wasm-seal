/* 诊断多页文档页间间隙：区分「间隙没创建」还是「间隙被白纸盖住」 */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, copyFileSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

// 把样本复制到可被 http 访问的位置
copyFileSync('D:/工作文档/自测试文档.pdf', OUT + '/selftest.pdf');

const browser = await launch({ width: 1440, height: 1000, profileDir: freshProfile('gapdiag2'), port: 9561 });
const page = await browser.newPage();
await page.send('Page.navigate', { url: URL });
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
  { timeout: 60000, label: 'engine ready' });

await page.eval(`(async () => {
  const res = await fetch('/.tmp/selftest.pdf');
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], 'selftest.pdf'));
  await new Promise(r => setTimeout(r, 3000));
})()`);
await sleep(1500);

const diag = await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const cs = getComputedStyle(screen);
  const before = getComputedStyle(screen, '::before');
  const canvases = [...screen.querySelectorAll('canvas[data-page]')];
  const pages = canvases.slice(0, 4).map(c => {
    const s = getComputedStyle(c);
    return {
      page: c.getAttribute('data-page'),
      offsetTop: c.offsetTop, offsetLeft: c.offsetLeft,
      offsetHeight: c.offsetHeight, offsetWidth: c.offsetWidth,
      mb: s.marginBottom, boxShadow: s.boxShadow, z: s.zIndex
    };
  });
  const gaps = [];
  for (let i = 0; i < Math.min(canvases.length - 1, 3); i++) {
    const a = canvases[i], b = canvases[i + 1];
    gaps.push({
      pair: a.getAttribute('data-page') + '->' + b.getAttribute('data-page'),
      gapPx: b.offsetTop - (a.offsetTop + a.offsetHeight)
    });
  }
  // 白纸矩形
  const px = cs.getPropertyValue('--paper-x').trim();
  const py = cs.getPropertyValue('--paper-y').trim();
  const pw = cs.getPropertyValue('--paper-w').trim();
  const ph = cs.getPropertyValue('--paper-h').trim();
  return JSON.stringify({
    total: canvases.length,
    paper: { x: px, y: py, w: pw, h: ph, bg: before.backgroundColor,
             top: before.top, left: before.left, height: before.height },
    pages, gaps,
    screenH: screen.offsetHeight,
    viewerBg: getComputedStyle(document.getElementById('viewer')).backgroundColor
  });
})()`);
const d = JSON.parse(diag);
console.log('canvas 总数 =', d.total);
console.log('白纸 =', d.paper);
console.log('screen 高 =', d.screenH, ' viewer 背景 =', d.viewerBg);
console.log('\n前 4 页:');
d.pages.forEach(p => console.log('  p' + p.page, 'top=' + p.offsetTop,
  'h=' + p.offsetHeight, 'mb=' + p.mb, 'shadow=' + p.boxShadow, 'z=' + p.z));
console.log('\n相邻页间距:');
d.gaps.forEach(g => console.log('  ' + g.pair + ' = ' + g.gapPx + 'px'));

// 缝隙处命中什么元素
const hit = await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const cs = [...screen.querySelectorAll('canvas[data-page]')];
  const a = cs[0], b = cs[1];
  const gapTop = a.offsetTop + a.offsetHeight, gapBottom = b.offsetTop;
  const sRect = screen.getBoundingClientRect();
  const x = sRect.left + a.offsetLeft + a.offsetWidth / 2;
  const y = sRect.top + (gapTop + gapBottom) / 2;
  const el = document.elementFromPoint(x, y);
  return JSON.stringify({
    gapTop, gapBottom, gapH: gapBottom - gapTop,
    tag: el && el.tagName, id: el && el.id, cls: el && String(el.className || ''),
    bg: el && getComputedStyle(el).backgroundColor
  });
})()`);
console.log('\n缝隙中心命中 =', hit);

await page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c = screen.querySelector('canvas[data-page="0"]');
  const vr = document.getElementById('viewer');
  const sRect = screen.getBoundingClientRect(), vRect = vr.getBoundingClientRect();
  vr.scrollTop = Math.max(0, (sRect.top - vRect.top) + c.offsetTop + c.offsetHeight - 260);
  return 1;
})()`);
await sleep(700);
const r = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(OUT + '/81-gap-real.png', Buffer.from(r.data, 'base64'));

await browser.close();
