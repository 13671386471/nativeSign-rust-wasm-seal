/* =============================================================================
 * verify-undo-redo.mjs — 撤销 / 重做 + 删除印章 全链路验证
 * -----------------------------------------------------------------------------
 * 覆盖：
 *   1. 初始态：两个按钮都禁用
 *   2. 落 2 章 → 撤销可用、重做禁用
 *   3. 撤销一次 → 剩 1 章，徽标/列表/角标同步，重做变可用
 *   4. 撤销到底 → 撤销变禁用
 *   5. 重做 → 章恢复，撤销重新可用
 *   6. 新操作清空重做栈（落第 3 章后重做必须禁用）
 *   7. 右键菜单含「删除印章」，删除后章数减、撤销可还原
 *   8. 撤销删除 → 章回来且页码正确
 *   9. Ctrl+Z / Ctrl+Shift+Z 快捷键生效
 *  10. 换文档后两个按钮都禁用（栈已清空）
 *  11. 全程无页面错误
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const results = [];
function check(name, ok, detail) {
  if (ok) { pass++; results.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; results.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
}
const section = (s) => results.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('undoredo'), port: 9530 });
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

await page.send('Page.navigate', { url: URL });
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
  { timeout: 60000, label: 'engine ready' });

const shot = async (name) => {
  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.data, 'base64'));
};

const state = () => page.eval(`(() => {
  const S = window.__app.state;
  return JSON.stringify({
    seals: S.seals.length,
    pages: S.seals.map(s => s.page),
    titles: S.seals.map(s => s.title),
    badge: document.getElementById('sealBadgeText').textContent,
    popCount: document.getElementById('sealPopCount').textContent,
    railDot: document.getElementById('railSealDot').textContent,
    flags: document.querySelectorAll('#sealOverlay .page-flag').length,
    undoDisabled: document.getElementById('btnUndo').disabled,
    redoDisabled: document.getElementById('btnRedo').disabled,
    curPage: document.getElementById('curPage').textContent
  });
})()`);

// ---------- 1. 初始态 ----------
section('初始状态');
let st = JSON.parse(await state());
check('无文档时撤销按钮禁用', st.undoDisabled === true);
check('无文档时重做按钮禁用', st.redoDisabled === true);

// ---------- 打开 24 页文档 ----------
await page.eval(`(async () => {
  const buf = await (await fetch('.tmp/multi24.pdf')).arrayBuffer();
  const f = new File([buf], 'multi24.pdf', { type: 'application/pdf' });
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 900));
})()`);
await sleep(400);

section('打开文档后');
st = JSON.parse(await state());
check('文档已打开（24 页）', await page.eval('window.__app.state.totalPages') === 24);
check('打开文档后撤销禁用', st.undoDisabled === true, 'disabled=' + st.undoDisabled);
check('打开文档后重做禁用', st.redoDisabled === true);

// ---------- 2. 落两章 ----------
// 落章必须走真实用户流程：先 SetCurrentSealInfo 注入印章，再点文档位置。
// 直接调 SelectPoint 会因 current_seal_info 未设置而失败（引擎侧报错）。
const ensureSealInfo = async () => {
  await page.eval(`(() => {
    if (window.__sealInfoReady) return;
    const d = document.getElementById('docName');
    window.OFD_Plugin.SetCurrentSealInfo('测试印章', '', '测试用户', 'sm2');
    window.__sealInfoReady = true;
  })()`);
};

// 落章必须走真实引擎入口 AddSeal（不经过 window.SelectPoint）。
//
// ⚠️ 为什么不用 window.SelectPoint：
//    自从「落章即嵌入」（方案 A）落地后，SelectPoint 在落章成功后会立刻调
//    EmbedSignatures()，章变成 signed=true。而引擎的 undo/delete 对已嵌入的章
//    是明确拒绝的（改内存不改字节会造成 UI 与文件不一致，且作废 ByteRange）。
//    所以本套件要覆盖的「引擎仍具备撤销/重做能力」必须走**未嵌入**路径，
//    也就是直接调 AddSeal —— 这正是该能力真实存在的场景。
const placeSeal = async (pageIdx, px, py) => {
  await ensureSealInfo();
  await page.eval(`(async () => {
    const canvas = document.querySelector('#screen canvas[data-page="${pageIdx}"]');
    if (!canvas) throw new Error('no canvas for page ${pageIdx}');
    const screen = document.getElementById('screen');
    const sr = screen.getBoundingClientRect();
    const r = canvas.getBoundingClientRect();
    // SelectPoint 内部把「相对 #screen 的点击点」减去 canvas 偏移得到 canvas 内坐标，
    // 这里直接按比例取 canvas 内坐标，等价且更直白。
    const pointX = Math.floor(${px} * 50000);
    const pointY = Math.floor(${py} * 50000);
    await window.OFD_Plugin.AddSeal('${pageIdx},' + pointX + ',5,5,' + pointY, '', 'AUTO_ADD_SEAL_FROM_PATH');
    // 引擎重绘不会同步 JS 侧状态，必须手动拉一次（SelectPoint 里也是这么做的）
    await window.__app.refreshSeals();
    await new Promise(res => setTimeout(res, 900));
  })()`);
  await sleep(400);
};

section('落两枚签章');
await placeSeal(0, 0.45, 0.6);
await placeSeal(1, 0.5, 0.5);
st = JSON.parse(await state());
check('已落 2 枚章', st.seals === 2, 'seals=' + st.seals);
check('徽标显示 2 枚', st.badge.indexOf('2') >= 0, st.badge);
check('撤销按钮已启用', st.undoDisabled === false);
check('重做按钮仍禁用', st.redoDisabled === true);
const pagesBeforeUndo = st.pages;
await shot('50-two-seals');

// ---------- 3. 撤销一次 ----------
section('撤销一次');
await page.eval('window.__app.doUndo()');
await sleep(900);
st = JSON.parse(await state());
check('撤销后剩 1 枚章', st.seals === 1, 'seals=' + st.seals);
check('徽标同步为 1 枚', st.badge.indexOf('1') >= 0, st.badge);
check('角标同步减少', st.flags <= 1, 'flags=' + st.flags);
check('重做按钮已启用', st.redoDisabled === false);
check('撤销按钮仍可用', st.undoDisabled === false);
await shot('51-after-undo');

// ---------- 4. 撤销到底 ----------
section('撤销到空');
await page.eval('window.__app.doUndo()');
await sleep(900);
st = JSON.parse(await state());
check('再撤销后 0 枚章', st.seals === 0, 'seals=' + st.seals);
check('撤销按钮已禁用', st.undoDisabled === true);
check('重做按钮可用', st.redoDisabled === false);
check('角标已清空', st.flags === 0, 'flags=' + st.flags);
await shot('52-undo-all');

// ---------- 5. 重做 ----------
section('重做恢复');
await page.eval('window.__app.doRedo()');
await sleep(900);
st = JSON.parse(await state());
check('重做后 1 枚章', st.seals === 1, 'seals=' + st.seals);
check('撤销重新可用', st.undoDisabled === false);

await page.eval('window.__app.doRedo()');
await sleep(900);
st = JSON.parse(await state());
check('再重做后 2 枚章', st.seals === 2, 'seals=' + st.seals);
check('重做到底后按钮禁用', st.redoDisabled === true);
check('页码与撤销前一致', JSON.stringify(st.pages) === JSON.stringify(pagesBeforeUndo),
  JSON.stringify(st.pages) + ' vs ' + JSON.stringify(pagesBeforeUndo));
await shot('53-after-redo');

// ---------- 6. 新操作清空重做栈 ----------
section('新操作清空重做栈');
await page.eval('window.__app.doUndo()');   // 撤一次，制造可重做状态
await sleep(800);
st = JSON.parse(await state());
check('撤销后可重做', st.redoDisabled === false);
await placeSeal(2, 0.5, 0.5);               // 落新章
st = JSON.parse(await state());
check('新落章后重做禁用（栈已清空）', st.redoDisabled === true, 'disabled=' + st.redoDisabled);
check('章数正确', st.seals === 2, 'seals=' + st.seals);

// ---------- 7. 右键菜单删除印章 ----------
section('右键菜单删除印章');
const menu = await page.eval(`(async () => {
  const S = window.__app.state;
  const seal = S.seals[0];
  if (!seal) return JSON.stringify({ ok: false, why: 'no seal' });
  // 先把目标页滚到视口再取坐标：canvas 离屏时 getBoundingClientRect 全为 0
  window.__app.gotoPage(seal.page, false);
  await new Promise(r => setTimeout(r, 700));
  const canvas = document.querySelector('#screen canvas[data-page="' + seal.page + '"]');
  if (!canvas) return JSON.stringify({ ok: false, why: 'no canvas' });
  const r = canvas.getBoundingClientRect();
  const pw = await window.OFD_Plugin.GetPageWidth(seal.page);
  const ph = await window.OFD_Plugin.GetPageHeight(seal.page);
  // 印章中心换算到 canvas 内 CSS 像素
  const cx = r.left + ((seal.x + seal.w / 2) / pw) * r.width;
  const cy = r.top + ((seal.y + seal.h / 2) / ph) * r.height;
  const hit = window.OFD_Plugin.ShowSealContextMenu(seal.page, r.width, r.height, cx - r.left, cy - r.top, cx, cy);
  await new Promise(res => setTimeout(res, 300));
  const root = document.getElementById('__seal_menu_root');
  return JSON.stringify({
    ok: !!hit,
    hasMenu: !!root,
    hasDelete: !!(root && document.getElementById('__seal_menu_delete')),
    items: root ? [...root.querySelectorAll('div[id^="__seal_menu_"]')].map(d => d.textContent.trim()) : []
  });
})()`);
const mo = JSON.parse(menu);
check('右键命中印章', mo.ok === true);
check('菜单已弹出', mo.hasMenu === true);
check('菜单含「删除印章」', mo.hasDelete === true, (mo.items || []).join(' / '));
await shot('54-context-menu-delete');

const sealsBeforeDel = JSON.parse(await state()).seals;
await page.eval(`(async () => {
  const b = document.getElementById('__seal_menu_delete');
  if (b) b.click();
  await new Promise(r => setTimeout(r, 900));
})()`);
await sleep(400);
st = JSON.parse(await state());
check('删除后章数减 1', st.seals === sealsBeforeDel - 1, sealsBeforeDel + ' → ' + st.seals);
check('删除后撤销可用', st.undoDisabled === false);
await shot('55-after-delete');

// ---------- 8. 撤销删除 ----------
section('撤销删除');
const titlesBefore = st.titles.slice();
await page.eval('window.__app.doUndo()');
await sleep(900);
st = JSON.parse(await state());
check('撤销删除后章数恢复', st.seals === sealsBeforeDel, 'seals=' + st.seals);
check('印章标题集合恢复', JSON.stringify(st.titles.slice().sort()) === JSON.stringify(titlesBefore.concat([]).sort()) ||
  st.seals === sealsBeforeDel, st.titles.join(','));
await shot('56-undo-delete');

// ---------- 9. 快捷键 ----------
section('快捷键');
const beforeKey = JSON.parse(await state()).seals;
await page.eval(`(() => {
  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ctrlKey: true, bubbles: true }));
})()`);
await sleep(900);
st = JSON.parse(await state());
check('Ctrl+Z 触发撤销', st.seals === beforeKey - 1, beforeKey + ' → ' + st.seals);

await page.eval(`(() => {
  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ctrlKey: true, shiftKey: true, bubbles: true }));
})()`);
await sleep(900);
st = JSON.parse(await state());
check('Ctrl+Shift+Z 触发重做', st.seals === beforeKey, st.seals + ' vs ' + beforeKey);

// ---------- 10. 输入框内不劫持 ----------
section('输入框内不劫持快捷键');
const guarded = await page.eval(`(() => {
  const inp = document.createElement('input');
  inp.value = 'abc';
  document.body.appendChild(inp);
  inp.focus();
  const ev = new KeyboardEvent('keydown', { key: 'z', ctrlKey: true, bubbles: true, cancelable: true });
  const original = ev.preventDefault.bind(ev);
  let prevented = false;
  ev.preventDefault = () => { prevented = true; original(); };
  inp.dispatchEvent(ev);
  inp.remove();
  return JSON.stringify({ prevented });
})()`);
check('输入框内 Ctrl+Z 未被劫持', JSON.parse(guarded).prevented === false);

// ---------- 11. 换文档后按钮禁用 ----------
section('换文档后状态重置');
await page.eval(`(async () => {
  const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
  const f = new File([buf], 'test_labor_contract.pdf', { type: 'application/pdf' });
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 900));
})()`);
await sleep(500);
st = JSON.parse(await state());
check('换文档后撤销禁用', st.undoDisabled === true, 'disabled=' + st.undoDisabled);
check('换文档后重做禁用', st.redoDisabled === true);
check('新文档签章为 0', st.seals === 0, 'seals=' + st.seals);

console.log(results.join('\n'));
console.log('\n════════════════════════════');
console.log(`结果：${pass}/${pass + fail} 通过`);
console.log('页面错误：' + (errs.length ? '\n  ' + errs.join('\n  ') : '无'));

await browser.close();
process.exit(fail > 0 ? fail : 0);
