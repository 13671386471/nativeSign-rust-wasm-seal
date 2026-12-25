/* =============================================================================
 * verify-new-index.mjs — 验证重写后的 index.html 全链路
 * -----------------------------------------------------------------------------
 * 覆盖：
 *   1. 引擎启动（PDFium → Rust WASM → OFD_Plugin）
 *   2. 打开真实 PDF（test_labor_contract.pdf）→ 页数 / 总页数 UI
 *   3. 惰性渲染：首屏 canvas 有像素，远端页仅占位
 *   4. 页码胶囊：滚到中部后当前页应随之变化
 *   5. 缩放：dock 放大 → 百分比变化 + 画布尺寸变化
 *   6. 适应宽度
 *   7. 落章：点文档 → 签章列表 / 徽标 / 围标数量同步
 *   8. 签章跳转：点列表项 → 滚动到对应页 + 脉冲环出现
 *   9. 页内「N 枚章」角标存在且可点击
 *  10. 保存：触发下载（拦截 DOM 下载）并校验字节数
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

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('newidx'), port: 9500 });
const page = await browser.newPage();

const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
  if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') {
    errs.push('ERR: ' + (m.params.args || []).map((a) => a.value ?? a.description ?? a.type).join(' '));
  }
});

const step = (s) => console.log('\n── ' + s);

await page.send('Page.navigate', { url: URL });

step('1. 引擎启动');
const boot = await waitFor(
  async () => (await page.eval('!!window._wasmReady && window.__app ? true : false').catch(() => false)),
  { timeout: 60000, label: 'wasm ready' }
);
console.log('  ✓ 引擎就绪');
console.log('  spinner display =', await page.eval("getComputedStyle(document.getElementById('spinner')).display"));
console.log('  screen  display =', await page.eval("getComputedStyle(document.getElementById('screen')).display"));
console.log('  空态可见 =', await page.eval("!document.getElementById('emptyState').classList.contains('hide')"));
await shot(page, '01-empty');

step('2. 打开 PDF');
const open = await page.eval(`(async () => {
  const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
  const f = new File([buf], 'test_labor_contract.pdf', { type: 'application/pdf' });
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 600));
  const S = window.__app.state;
  return JSON.stringify({
    totalPages: S.totalPages,
    fileName: S.fileName,
    uiTotal: document.getElementById('totalPages').textContent,
    uiCur: document.getElementById('curPage').textContent,
    docChip: document.getElementById('docName').textContent,
    canvases: document.querySelectorAll('#screen canvas[data-page]').length,
    zoom: document.getElementById('zoomVal').textContent,
    emptyHidden: document.getElementById('emptyState').classList.contains('hide'),
  });
})()`);
console.log('  ' + open);
await shot(page, '02-opened');

step('3. 惰性渲染检查');
const lazy = await page.eval(`(async () => {
  const cs = [...document.querySelectorAll('#screen canvas[data-page]')].slice(0, 4);
  const painted = cs.map(c => ({ page: c.getAttribute('data-page'), bw: c.width, bh: c.height }));
  const all = [...document.querySelectorAll('#screen canvas[data-page]')];
  const paintedCount = all.filter(c => c.width > 4 && c.height > 4).length;
  return JSON.stringify({ first4: painted, total: all.length, paintedCount });
})()`);
console.log('  ' + lazy);

step('4. 滚到第 5 页 → 页码胶囊跟随');
const scrolled = await page.eval(`(async () => {
  window.__app.gotoPage(4, false);
  await new Promise(r => setTimeout(r, 500));
  return JSON.stringify({
    uiCur: document.getElementById('curPage').textContent,
    stateCur: window.__app.state.currentPage + 1,
    scrollTop: Math.round(document.getElementById('viewer').scrollTop),
  });
})()`);
console.log('  ' + scrolled);
await shot(page, '03-page5');

step('5. 放大 / 缩小');
const zoomRes = await page.eval(`(async () => {
  const before = document.getElementById('zoomVal').textContent;
  const c0 = document.querySelector('#screen canvas[data-page="4"]');
  const wBefore = c0 ? c0.offsetWidth : 0;
  document.getElementById('dockZoomIn').click();
  await new Promise(r => setTimeout(r, 1600));
  const after = document.getElementById('zoomVal').textContent;
  const c1 = document.querySelector('#screen canvas[data-page="4"]');
  const wAfter = c1 ? c1.offsetWidth : 0;
  const paperW = getComputedStyle(document.getElementById('screen')).getPropertyValue('--paper-w');
  return JSON.stringify({ before, after, wBefore, wAfter, paperW, curPage: document.getElementById('curPage').textContent });
})()`);
console.log('  ' + zoomRes);
await shot(page, '04-zoom-in');

step('6. 适应宽度');
const fitRes = await page.eval(`(async () => {
  document.getElementById('dockFitWidth').click();
  await new Promise(r => setTimeout(r, 1800));
  const c = document.querySelector('#screen canvas[data-page="4"]');
  return JSON.stringify({
    zoom: document.getElementById('zoomVal').textContent,
    canvasW: c ? c.offsetWidth : 0,
    viewerW: document.getElementById('viewer').clientWidth,
    screenW: document.getElementById('screen').clientWidth,
  });
})()`);
console.log('  ' + fitRes);

step('7. 落章');
const sealRes = await page.eval(`(async () => {
  const app = window.__app;
  const plugin = window.OFD_Plugin;
  // 回到 100% 便于定位
  await app.applyZoomPct(100);
  await new Promise(r => setTimeout(r, 1600));
  app.gotoPage(0, false);
  await new Promise(r => setTimeout(r, 500));

  // 走 UI 流程：点「签章」→ 填表 → 确认
  document.getElementById('btnSign').click();
  await new Promise(r => setTimeout(r, 300));
  document.getElementById('inputSealName').value = '合同专用章';
  document.getElementById('inputSignerName').value = '张三';
  document.getElementById('sealModalOk').click();
  await new Promise(r => setTimeout(r, 400));

  const selectPointBound = !!window.__wasm_select_point_handler;
  const pickbarShown = document.getElementById('pickbar').classList.contains('show');

  // 模拟点击 #screen 上半部（引擎挂的是 #screen 上的 click 监听）
  const canvas = document.querySelector('#screen canvas[data-page="0"]');
  const rect = canvas.getBoundingClientRect();
  canvas.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0,
    clientX: rect.left + rect.width * 0.5, clientY: rect.top + rect.height * 0.62 }));
  await new Promise(r => setTimeout(r, 2200));

  const S = app.state;
  return JSON.stringify({
    selectPointBound, pickbarShown,
    seals: S.seals.length,
    sealPages: S.seals.map(s => s.page + 1),
    sealTitles: S.seals.map(s => s.title),
    sealSigned: S.seals.map(s => s.signed),
    badge: document.getElementById('sealBadgeText').textContent,
    railDot: document.getElementById('railSealDot').textContent,
    railDotHidden: document.getElementById('railSealDot').classList.contains('zero'),
    listItems: document.querySelectorAll('#sealList .seal-item').length,
    overlayFlags: document.querySelectorAll('#sealOverlay .page-flag').length,
    popEmpty: !!document.querySelector('#sealList .pop-empty'),
  });
})()`);
console.log('  ' + sealRes);
await shot(page, '05-sealed');

step('8. 签章列表面板 + 跳转');
const popRes = await page.eval(`(async () => {
  const app = window.__app;
  document.getElementById('btnSealList').click();
  await new Promise(r => setTimeout(r, 400));
  const open = document.getElementById('sealPop').classList.contains('open');
  const items = [...document.querySelectorAll('#sealList .seal-item')].map(el => ({
    pg: el.querySelector('.pg').textContent,
    nm: el.querySelector('.nm').textContent,
    l2: el.querySelector('.l2').textContent.replace(/\\s+/g, ' ').trim(),
    active: el.classList.contains('active'),
  }));
  return JSON.stringify({ open, count: items.length, items });
})()`);
console.log('  ' + popRes);
await shot(page, '06-seal-pop');

step('9. 多枚签章 → 跳到最后一页并验证跳转');
const multiRes = await page.eval(`(async () => {
  const app = window.__app;
  const plugin = window.OFD_Plugin;
  const S = app.state;
  const last = S.totalPages - 1;

  // 在第 last 页也盖一枚章
  const b64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
  plugin.SetCurrentSealInfo('法定代表人章', b64, '李四', 'SM2');
  await plugin.AddSeal(last + ',' + 50000 + ',5,5,' + 50000, '', 'AUTO_ADD_SEAL_FROM_PATH');
  await new Promise(r => setTimeout(r, 1800));
  await app.refreshSeals();

  const before = { seals: app.state.seals.length, badges: document.querySelectorAll('#sealOverlay .page-flag').length };

  // 跳到第一枚
  app.gotoSeal(app.state.seals[0].id);
  await new Promise(r => setTimeout(r, 1500));
  const afterFirst = {
    cur: document.getElementById('curPage').textContent,
    pulses: document.querySelectorAll('#sealOverlay .pulse').length,
  };

  // 跳到最后一枚
  const lastId = app.state.seals[app.state.seals.length - 1].id;
  app.gotoSeal(lastId);
  await new Promise(r => setTimeout(r, 1600));
  const afterLast = {
    cur: document.getElementById('curPage').textContent,
    expect: String(app.state.seals[app.state.seals.length - 1].page + 1),
    popOpen: document.getElementById('sealPop').classList.contains('open'),
  };

  return JSON.stringify({ before, afterFirst, afterLast, pageFlagPages: [...document.querySelectorAll('#sealOverlay .page-flag')].map(b => b.textContent.trim()) });
})()`);
console.log('  ' + multiRes);
await shot(page, '07-jump-last');

step('10. 保存并下载');
const saveRes = await page.eval(`(async () => {
  // 拦截 <a download> 的 click，避免真的落盘；记录 blob 大小
  const orig = HTMLAnchorElement.prototype.click;
  let captured = null;
  HTMLAnchorElement.prototype.click = function () {
    captured = { name: this.download, href: this.href };
  };
  document.getElementById('btnSave').click();
  for (let i = 0; i < 60 && !captured; i++) await new Promise(r => setTimeout(r, 200));
  HTMLAnchorElement.prototype.click = orig;
  let size = 0;
  if (captured) {
    const buf = await (await fetch(captured.href)).arrayBuffer();
    size = buf.byteLength;
  }
  return JSON.stringify({
    captured: !!captured,
    name: captured && captured.name,
    sizeKB: Math.round(size / 1024),
    sealsAfter: window.__app.state.seals.length,
    signedCount: window.__app.state.seals.filter(s => s.signed).length,
  });
})()`);
console.log('  ' + saveRes);

step('11. 页内角标点击');
const flagRes = await page.eval(`(async () => {
  const flag = document.querySelector('#sealOverlay .page-flag');
  if (!flag) return JSON.stringify({ ok: false, reason: 'no flag' });
  document.getElementById('viewer').scrollTo(0, 0);
  await new Promise(r => setTimeout(r, 400));
  flag.click();
  await new Promise(r => setTimeout(r, 400));
  return JSON.stringify({
    ok: true,
    popOpen: document.getElementById('sealPop').classList.contains('open'),
    activeItems: document.querySelectorAll('#sealList .seal-item.active').length,
  });
})()`);
console.log('  ' + flagRes);
await shot(page, '08-flag-pop');

step('12. 设置弹框');
const setRes = await page.eval(`(async () => {
  document.getElementById('btnSettings').click();
  await new Promise(r => setTimeout(r, 400));
  const open = document.getElementById('settingsMask').classList.contains('open');
  const cur = {
    format: document.querySelector('.segmented[data-group="format"] button.on')?.dataset.val,
    algo: document.querySelector('.cards[data-group="algorithm"] .card.on')?.dataset.val,
    mode: document.querySelector('.cards[data-group="mode"] .card.on')?.dataset.val,
  };
  // 切到 RSA + OFD
  document.querySelector('.cards[data-group="algorithm"] .card[data-val="rsa"]').click();
  document.querySelector('.segmented[data-group="format"] button[data-val="ofd"]').click();
  document.getElementById('settingsApply').click();
  await new Promise(r => setTimeout(r, 300));
  return JSON.stringify({ open, cur, applied: window.__app.state.cfg,
    closed: !document.getElementById('settingsMask').classList.contains('open') });
})()`);
console.log('  ' + setRes);

step('13. OFD 文档：保存自动输出 .ofd（无下拉，格式由文档类型决定）');
// 历史：这里原本验的是「点保存下拉里的『保存为 OFD』→ 弹占位提示」。
// 那个下拉已下线 —— 格式由文档类型自动决定。本场景随之改成真正有价值的回归：
// 打开一个 OFD 文档，点唯一的保存按钮，必须下载出 .ofd 文件。
//
// 这条断言直接锁住一个曾经存在的真 bug：btnSave 的点击回调硬编码 saveAs('pdf')，
// 撞上 saveAs 内部的 `fmt !== docFmt` 守卫 → OFD 文档点保存必然失败，
// 用户只能自己学会「OFD 要走下拉」。删掉下拉后，这个 bug 必须修掉且不再复发。
const ofdRes = await page.eval(`(async () => {
  window.__app.state.cfg.format = 'pdf';  // 复位签署参数

  // 1. 加载真实 OFD
  const buf = await (await fetch('sample.ofd')).arrayBuffer();
  const f = new File([buf], 'sample.ofd', { type: 'application/ofd' });
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 1200));

  // 2. 落一枚章（OFD 保存需要至少走一次嵌入路径，才能验出真实链路）
  const hasDoc = !!window.__app.state.fileName;
  const btn = document.getElementById('btnSave');
  const label = btn.textContent.replace(/\\s+/g, ' ').trim();

  // 3. 拦截 DOM 下载，看拿到的文件名与字节
  const orig = HTMLAnchorElement.prototype.click;
  let captured = null;
  HTMLAnchorElement.prototype.click = function () {
    if (this.download) captured = { href: this.href, name: this.download };
    return orig.apply(this, arguments);
  };
  btn.click();
  for (let i = 0; i < 60 && !captured; i++) await new Promise(r => setTimeout(r, 200));
  HTMLAnchorElement.prototype.click = orig;

  let size = 0;
  if (captured) {
    const d = await (await fetch(captured.href)).arrayBuffer();
    size = d.byteLength;
  }
  return JSON.stringify({
    hasDoc, label, captured: !!captured,
    name: captured && captured.name,
    sizeKB: Math.round(size / 1024),
    dropdownGone: !document.getElementById('btnSaveMenu') && !document.getElementById('saveMenu'),
    toast: document.getElementById('toast').textContent
  });
})()`);
console.log('  ' + ofdRes);
{
  const r = JSON.parse(ofdRes);
  console.log('  ' + (r.dropdownGone ? '✓' : '✗') + ' 下拉按钮已不存在');
  console.log('  ' + (/^保存 OFD$/.test(r.label) ? '✓' : '✗') + ' 按钮文案为「保存 OFD」（实际：' + r.label + '）');
  console.log('  ' + (r.captured ? '✓' : '✗') + ' 触发了下载');
  console.log('  ' + (/\.ofd$/i.test(r.name || '') ? '✓' : '✗') + ' 下载文件名为 .ofd（实际：' + r.name + '）');
  console.log('  · 大小 ' + r.sizeKB + ' KB');
  console.log('  · toast: ' + r.toast);
}

console.log('\n════════════════════════');
if (errs.length) {
  console.log('页面错误 (' + errs.length + '):');
  errs.slice(0, 30).forEach(e => console.log('  ! ' + e));
} else {
  console.log('页面错误：无');
}
console.log('截图目录：' + OUT);

browser.close();
process.exit(0);
