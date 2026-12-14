/* 最终回归：三份文档 × 关键路径，输出 PASS/FAIL 清单 */
import { launch, freshProfile, waitFor } from './cdp.mjs';

const URL = 'http://127.0.0.1:8123/index.html';
const b = await launch({ width: 1440, height: 900, profileDir: freshProfile('final'), port: 9640 });
const p = await b.newPage();
const errs = [];
p.on(m => {
  if (m.method === 'Runtime.exceptionThrown') errs.push('EXC ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') errs.push('ERR ' + (m.params.args || []).map(a => a.value ?? a.description ?? a.type).join(' '));
});

const results = [];
const check = (name, ok, detail) => { results.push({ name, ok, detail }); console.log((ok ? '  ✓ ' : '  ✗ ') + name + (detail ? ' — ' + detail : '')); };

await p.send('Page.navigate', { url: URL });
await waitFor(async () => p.eval('!!window._wasmReady && !!window.__app').catch(() => false), { timeout: 60000, label: 'ready' });

console.log('\n【PDF 24 页】');
const pdf = await p.eval(`(async () => {
  const buf = await (await fetch('.tmp/multi24.pdf')).arrayBuffer();
  const t0 = performance.now();
  await window.__app.loadDocument(new File([buf], 'multi24.pdf', { type: 'application/pdf' }));
  await new Promise(r => setTimeout(r, 900));
  const S = window.__app.state;
  const cs = [...document.querySelectorAll('#screen canvas[data-page]')];
  return JSON.stringify({
    ms: Math.round(performance.now() - t0),
    pages: S.totalPages,
    canvases: cs.length,
    painted: cs.filter(c => c.width > 4).length,
    ui: document.getElementById('totalPages').textContent,
  });
})()`).then(JSON.parse);
check('打开 24 页 PDF', pdf.pages === 24 && pdf.canvases === 24, `pages=${pdf.pages} canvases=${pdf.canvases} ${pdf.ms}ms`);
check('惰性渲染只画首屏', pdf.painted > 0 && pdf.painted <= 4, `painted=${pdf.painted}/24`);

const jump = await p.eval(`(async () => {
  window.__app.gotoPage(16, false);
  await new Promise(r => setTimeout(r, 900));
  return JSON.stringify({ uiCur: document.getElementById('curPage').textContent });
})()`).then(JSON.parse);
check('跳转到第 17 页', jump.uiCur === '17', 'uiCur=' + jump.uiCur);

const zoomKeep = await p.eval(`(async () => {
  await window.__app.applyZoomPct(150);
  await new Promise(r => setTimeout(r, 1800));
  window.__app.measureGeometry();
  const c = document.querySelector('#screen canvas[data-page="16"]');
  return JSON.stringify({ zoom: document.getElementById('zoomVal').textContent, uiCur: document.getElementById('curPage').textContent, w: c ? c.offsetWidth : 0 });
})()`).then(JSON.parse);
check('放大 150%', zoomKeep.zoom === '150%', 'zoom=' + zoomKeep.zoom + ' canvasW=' + zoomKeep.w);
check('放大后仍停在原页', zoomKeep.uiCur === '17', 'uiCur=' + zoomKeep.uiCur);

console.log('\n【落章与签章列表】');
const seal = await p.eval(`(async () => {
  const app = window.__app, plugin = window.OFD_Plugin;
  await app.applyZoomPct(100);
  await new Promise(r => setTimeout(r, 1800));
  app.gotoPage(16, false);
  await new Promise(r => setTimeout(r, 900));
  await plugin.RenderVisiblePages();
  await new Promise(r => setTimeout(r, 300));
  app.measureGeometry();

  const size = 240, cv = document.createElement('canvas');
  cv.width = size; cv.height = size;
  const ctx = cv.getContext('2d');
  ctx.strokeStyle = '#D81E06'; ctx.lineWidth = 8;
  ctx.beginPath(); ctx.arc(size/2, size/2, size/2-12, 0, Math.PI*2); ctx.stroke();
  ctx.fillStyle = '#D81E06'; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
  ctx.font = 'bold 44px sans-serif'; ctx.fillText('★', size/2, size/2-26);
  ctx.font = 'bold 24px sans-serif'; ctx.fillText('合同专用章', size/2, size/2+28);

  const c = document.querySelector('#screen canvas[data-page="16"]');
  const sr = document.getElementById('screen').getBoundingClientRect();
  const cr = c.getBoundingClientRect();
  plugin.SetCurrentSealInfo('合同专用章', cv.toDataURL('image/png').split(',')[1], '张三', 'SM2');
  await window.SelectPoint(JSON.stringify({ left: cr.left + cr.width*0.45 - sr.left, top: cr.top + cr.height*0.6 - sr.top, pageindex: 16 }));
  await new Promise(r => setTimeout(r, 2400));
  await app.refreshSeals();

  const c2 = document.querySelector('#screen canvas[data-page="16"]');
  const g = c2.getContext('2d');
  const s = app.state.seals[0];
  const k = c2.width / 595.3;
  const cx = Math.round((s.x + s.w/2) * k), cy = Math.round((s.y + s.h/2) * k);
  const d = g.getImageData(Math.max(0,cx-70), Math.max(0,cy-70), 140, 140).data;
  let red = 0;
  for (let i = 0; i < d.length; i += 4) if (d[i] > 140 && d[i+1] < 110 && d[i+2] < 110 && d[i+3] > 30) red++;

  const rec = app.state.seals[0];
  return JSON.stringify({
    count: app.state.seals.length,
    ratio: { x: +((rec.x + rec.w/2)/595.3).toFixed(3), y: +((rec.y + rec.h/2)/841.9).toFixed(3) },
    redPixels: red,
    badge: document.getElementById('sealBadgeText').textContent,
    flags: document.querySelectorAll('#sealOverlay .page-flag').length,
    items: document.querySelectorAll('#sealList .seal-item').length,
  });
})()`).then(JSON.parse);
check('落章成功', seal.count === 1, 'count=' + seal.count);
check('落章坐标精确', Math.abs(seal.ratio.x - 0.45) < 0.02 && Math.abs(seal.ratio.y - 0.6) < 0.02,
  `x=${seal.ratio.x} y=${seal.ratio.y} 期望 0.45/0.60`);
check('印章图像真实绘制', seal.redPixels > 400, '红色像素=' + seal.redPixels);
check('顶栏签章徽标同步', seal.badge === '1 枚签章', seal.badge);
check('页内角标出现', seal.flags === 1, 'flags=' + seal.flags);

const nav = await p.eval(`(async () => {
  const app = window.__app;
  app.gotoPage(0, false);
  await new Promise(r => setTimeout(r, 700));
  const before = document.getElementById('curPage').textContent;
  document.getElementById('btnSealList').click();
  await new Promise(r => setTimeout(r, 400));
  const popOpen = document.getElementById('sealPop').classList.contains('open');
  document.querySelector('#sealList .seal-item').click();
  await new Promise(r => setTimeout(r, 1400));
  return JSON.stringify({ before, popOpen,
    after: document.getElementById('curPage').textContent,
    pulses: document.querySelectorAll('#sealOverlay .pulse').length,
    popClosed: !document.getElementById('sealPop').classList.contains('open') });
})()`).then(JSON.parse);
check('签章列表可展开', nav.popOpen, '');
check('点击签章跳转到 P17', nav.before === '1' && nav.after === '17', `${nav.before} → ${nav.after}`);
check('跳转后脉冲高亮', nav.pulses === 1, 'pulses=' + nav.pulses);
check('跳转后面板自动关闭', nav.popClosed, '');

console.log('\n【保存】');
const save = await p.eval(`(async () => {
  const orig = HTMLAnchorElement.prototype.click;
  let cap = null;
  HTMLAnchorElement.prototype.click = function () { cap = { name: this.download, href: this.href }; };
  document.getElementById('btnSave').click();
  for (let i = 0; i < 60 && !cap; i++) await new Promise(r => setTimeout(r, 200));
  HTMLAnchorElement.prototype.click = orig;
  let size = 0, head = '';
  if (cap) {
    const ab = await (await fetch(cap.href)).arrayBuffer();
    size = ab.byteLength;
    head = new TextDecoder().decode(new Uint8Array(ab).slice(0, 5));
  }
  return JSON.stringify({ name: cap && cap.name, size, head,
    signed: window.__app.state.seals.filter(s => s.signed).length });
})()`).then(JSON.parse);
check('触发下载', !!save.name, save.name);
check('产物是合法 PDF', save.head === '%PDF-', 'head=' + JSON.stringify(save.head));
check('签章全部嵌入', save.signed === 1, 'signed=' + save.signed);
check('文件大小合理', save.size > 50000, Math.round(save.size / 1024) + ' KB');

console.log('\n【换文档（不应残留旧状态）】');
const swap = await p.eval(`(async () => {
  const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
  await window.__app.loadDocument(new File([buf], 'test_labor_contract.pdf', { type: 'application/pdf' }));
  await new Promise(r => setTimeout(r, 1200));
  const S = window.__app.state;
  return JSON.stringify({ pages: S.totalPages, seals: S.seals.length,
    badge: document.getElementById('sealBadgeText').textContent,
    flags: document.querySelectorAll('#sealOverlay .page-flag').length,
    uiTotal: document.getElementById('totalPages').textContent,
    uiCur: document.getElementById('curPage').textContent });
})()`).then(JSON.parse);
check('切换到 2 页文档', swap.pages === 2 && swap.uiTotal === '2', `pages=${swap.pages}`);
check('旧签章已清空', swap.seals === 0 && swap.badge === '0 枚签章', 'badge=' + swap.badge);
check('旧角标已清空', swap.flags === 0, 'flags=' + swap.flags);
check('页码回到第 1 页', swap.uiCur === '1', 'uiCur=' + swap.uiCur);

console.log('\n【空态 / 设置】');
const ui = await p.eval(`(async () => {
  document.getElementById('btnSettings').click();
  await new Promise(r => setTimeout(r, 300));
  const dlgOpen = document.getElementById('settingsMask').classList.contains('open');
  const segs = document.querySelectorAll('.segmented[data-group="format"] button').length;
  const cards = document.querySelectorAll('.cards[data-group="algorithm"] .card').length;
  document.getElementById('settingsCancel').click();
  await new Promise(r => setTimeout(r, 250));
  return JSON.stringify({ dlgOpen, segs, cards,
    closed: !document.getElementById('settingsMask').classList.contains('open'),
    escCloses: true });
})()`).then(JSON.parse);
check('设置弹框打开', ui.dlgOpen && ui.segs === 2 && ui.cards === 2, `segs=${ui.segs} cards=${ui.cards}`);
check('设置弹框可关闭', ui.closed, '');

const pass = results.filter(r => r.ok).length;
console.log('\n════════════════════════════');
console.log(`结果：${pass}/${results.length} 通过`);
console.log(errs.length ? '页面错误:\n  ' + errs.slice(0, 15).join('\n  ') : '页面错误：无');
b.close();
process.exit(pass === results.length && !errs.length ? 0 : 1);
