/* =============================================================================
 * verify-new-index-multi.mjs — 多页文档验证（24 页）
 * -----------------------------------------------------------------------------
 * 2 页文档验证不出"翻页 / 惰性渲染 / 覆盖层随滚动"的问题，用 24 页重跑一遍：
 *   · 打开耗时不因页数爆炸
 *   · 首屏只画 2~4 页（惰性渲染）
 *   · gotoPage / 页码胶囊 / 上一页下一页
 *   · 缩放后视口能回到原页（pendingRestore）
 *   · 覆盖层角标落在 canvas 内
 *   · 落章坐标精确
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

const shot = async (page, name) => {
  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.data, 'base64'));
  console.log('  📷 ' + name + '.png');
};

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('multi'), port: 9580 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') errs.push('ERR: ' + (m.params.args || []).map(a => a.value ?? a.description ?? a.type).join(' '));
});

const step = (s) => console.log('\n── ' + s);

await page.send('Page.navigate', { url: URL });
await waitFor(async () => page.eval('!!window._wasmReady').catch(() => false), { timeout: 60000, label: 'ready' });

step('1. 打开 24 页 PDF');
console.log('  ' + await page.eval(`(async () => {
  const t0 = performance.now();
  const buf = await (await fetch('.tmp/multi24.pdf')).arrayBuffer();
  await window.__app.loadDocument(new File([buf], 'multi24.pdf', { type: 'application/pdf' }));
  const ms = Math.round(performance.now() - t0);
  await new Promise(r => setTimeout(r, 800));
  const S = window.__app.state;
  return JSON.stringify({
    ms, totalPages: S.totalPages, uiTotal: document.getElementById('totalPages').textContent,
    zoom: document.getElementById('zoomVal').textContent,
    painted: [...document.querySelectorAll('#screen canvas[data-page]')].filter(c => c.width > 4).map(c => +c.dataset.page),
  });
})()`));

step('2. 拖到第 12 页');
console.log('  ' + await page.eval(`(async () => {
  window.__app.gotoPage(11, false);
  await new Promise(r => setTimeout(r, 900));
  await window.OFD_Plugin.RenderVisiblePages();
  await new Promise(r => setTimeout(r, 400));
  window.__app.measureGeometry();
  return JSON.stringify({
    uiCur: document.getElementById('curPage').textContent,
    scrollTop: Math.round(document.getElementById('viewer').scrollTop),
    painted: [...document.querySelectorAll('#screen canvas[data-page]')].filter(c => c.width > 4).map(c => +c.dataset.page),
  });
})()`));
await shot(page, '20-multi-p12');

step('3. 缩放 140% → 应仍停在第 12 页');
console.log('  ' + await page.eval(`(async () => {
  await window.__app.applyZoomPct(140);
  await new Promise(r => setTimeout(r, 1800));
  window.__app.measureGeometry();
  return JSON.stringify({
    zoom: document.getElementById('zoomVal').textContent,
    uiCur: document.getElementById('curPage').textContent,
    canvasW: (document.querySelector('#screen canvas[data-page="11"]') || {}).offsetWidth,
  });
})()`));
await shot(page, '21-multi-zoom140');

step('4. 落章 → 覆盖层 + 坐标精度');
console.log('  ' + await page.eval(`(async () => {
  const app = window.__app, plugin = window.OFD_Plugin;
  await app.applyZoomPct(100);
  await new Promise(r => setTimeout(r, 1800));
  app.gotoPage(11, false);
  await new Promise(r => setTimeout(r, 900));
  await plugin.RenderVisiblePages();
  await new Promise(r => setTimeout(r, 300));
  app.measureGeometry();

  const c = document.querySelector('#screen canvas[data-page="11"]');
  const sr = document.getElementById('screen').getBoundingClientRect();
  const cr = c.getBoundingClientRect();

  // 走进行一次真实点击坐标换算（模拟引擎回调的入参口径：相对 #screen）
  plugin.SetCurrentSealInfo('合同专用章', 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', '张三', 'SM2');
  const px = cr.left + cr.width * 0.5;
  const py = cr.top + cr.height * 0.42;
  await window.SelectPoint(JSON.stringify({ left: px - sr.left, top: py - sr.top, pageindex: 11 }));
  await new Promise(r => setTimeout(r, 1600));
  await app.refreshSeals();

  const pw = await plugin.GetPageWidth(11);
  const ph = await plugin.GetPageHeight(11);
  const s = app.state.seals[0];
  const c2 = document.querySelector('#screen canvas[data-page="11"]');
  const cr2 = c2.getBoundingClientRect();
  const flag = document.querySelector('#sealOverlay .page-flag');
  const fr = flag ? flag.getBoundingClientRect() : null;

  return JSON.stringify({
    sealCount: app.state.seals.length,
    sealCenterRatio: { x: +((s.x + s.w / 2) / pw).toFixed(4), y: +((s.y + s.h / 2) / ph).toFixed(4) },
    expectRatio: { x: 0.5, y: 0.42 },
    flagInsideCanvas: fr ? (fr.left >= cr2.left - 1 && fr.right <= cr2.right + 1 && fr.top >= cr2.top - 1 && fr.bottom <= cr2.bottom + 1) : null,
    flagText: flag ? flag.textContent.trim() : null,
    badge: document.getElementById('sealBadgeText').textContent,
  });
})()`));
await shot(page, '22-multi-seal');

step('5. 签章列表 → 跳到第 1 页再跳回');
console.log('  ' + await page.eval(`(async () => {
  const app = window.__app;
  app.gotoPage(0, false);
  await new Promise(r => setTimeout(r, 700));
  const before = document.getElementById('curPage').textContent;
  app.gotoSeal(app.state.seals[0].id);
  await new Promise(r => setTimeout(r, 1600));
  return JSON.stringify({
    before,
    after: document.getElementById('curPage').textContent,
    expect: String(app.state.seals[0].page + 1),
    pulses: document.querySelectorAll('#sealOverlay .pulse').length,
  });
})()`));

step('6. 适应页面');
console.log('  ' + await page.eval(`(async () => {
  await window.__app.fitPage();
  await new Promise(r => setTimeout(r, 1800));
  const c = document.querySelector('#screen canvas[data-page="11"]');
  return JSON.stringify({
    zoom: document.getElementById('zoomVal').textContent,
    canvasH: c ? c.offsetHeight : 0,
    viewerH: document.getElementById('viewer').clientHeight,
    uiCur: document.getElementById('curPage').textContent,
  });
})()`));
await shot(page, '23-multi-fitpage');

console.log('\n════════════════════════');
console.log(errs.length ? '页面错误:\n  ' + errs.slice(0, 20).join('\n  ') : '页面错误：无');
browser.close();
process.exit(0);
