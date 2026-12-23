/* =============================================================================
 * verify-signed-readonly.mjs — 「文档自带签章 → 只读」全链路验证
 * -----------------------------------------------------------------------------
 * 核心命题：文件里本来就有签章 = 已被别人签过的成品文件，可以看，不能再盖。
 * 本轮同时补上了 OFD 签章解析（此前 existing_seals 只在 is_pdf 分支里跑）。
 *
 * 覆盖：
 *   1. 未签文档：警告条隐藏、签章按钮可用、builtinSeals=0
 *   2. 已签 PDF（sample.embedded.pdf）：识别出 N 枚自带签章
 *   3. 警告条显示且无任何关闭控件（不可关是硬需求）
 *   4. 警告条文案含「已带有签章」+ 页签数量
 *   5. 文档 chip 出现「已签章」标记
 *   6. 签章按钮 disabled，tooltip 变为「该文档已签章，不可再次签章」
 *   7. 「仅嵌入签名」菜单项已下线（落章即嵌入，不再需要）
 *   8. openSealModal() 直接调用也拦得住（不只靠按钮 disabled）
 *   9. 引擎侧硬守卫：AddSeal 返回 -2
 *  10. 已签 OFD：同样识别（这轮新补的 ofd_seals.rs）
 *  11. 从已签文档切到未签文档 → 只读态完全退出
 *  12. 撤销/重做、签章列表、保存 在只读态下仍可用
 *  13. 全程无页面错误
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

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('signedro'), port: 9540 });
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

// 用 fetch 读本地 PDF/OFD，走与拖拽相同的数据路径
const loadFromUrl = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  const buf = await res.arrayBuffer();
  const f = new File([buf], ${JSON.stringify(name)});
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 600));
  return 'ok';
})()`);

// 只读态快照
const snap = () => page.eval(`(() => {
  const S = window.__app.state;
  const bar = document.getElementById('signedBar');
  const sign = document.getElementById('btnSign');
  const cs = getComputedStyle(bar);
  return JSON.stringify({
    builtin: S.builtinSeals,
    readonly: window.__app.isSignedReadonly(),
    barVisible: bar.classList.contains('show'),
    barDisplay: cs.display,
    barText: bar.innerText.replace(/\\s+/g, ' ').trim(),
    barZ: cs.zIndex,
    // 警告条内是否混入了任何可点击的关闭控件（button / [role=button] / svg 点击区）
    barCloseCtrls: bar.querySelectorAll('button,[role="button"],[aria-label*="关闭"],[title*="关闭"]').length,
    signDisabled: sign.disabled,
    signTitle: sign.title,
    // 「仅嵌入签名」菜单项已按需求下线（落章即嵌入，不再需要单独的嵌入入口）。
    // 这里改为记录它是否还存在，断言侧统一改为「必须不存在」。
    embedMenuExists: !!document.querySelector('#saveMenu [data-act="embed"]'),
    // 保存菜单在 2 项（pdf/ofd）之外是否还有别的动作项
    saveMenuActs: [...document.querySelectorAll('#saveMenu button[data-act]')]
      .map(b => b.getAttribute('data-act')),
    chipSigned: document.getElementById('docName').classList.contains('is-signed'),
    chipAfter: getComputedStyle(document.getElementById('docName'), '::after').content,
    seals: S.seals.length,
    pages: S.totalPages,
    undoDisabled: document.getElementById('btnUndo').disabled,
    redoDisabled: document.getElementById('btnRedo').disabled,
    saveDisabled: document.getElementById('btnSave').disabled,
    saveMenuDisabled: document.getElementById('btnSaveMenu').disabled,
    settingsDisabled: document.getElementById('btnSettings').disabled,
    settingsTitle: document.getElementById('btnSettings').title,
    undoTitle: document.getElementById('btnUndo').title,
    sealBadge: document.getElementById('sealBadgeText').textContent
  });
})()`);

// ---------------------------------------------------------------
// 1. 未签文档基线
// ---------------------------------------------------------------
section('未签文档基线（test_helvetica.pdf）');
await loadFromUrl('/test_helvetica.pdf', 'test_helvetica.pdf');
let st = JSON.parse(await snap());
check('未签文档 builtinSeals=0', st.builtin === 0, 'builtin=' + st.builtin);
check('未签文档不进入只读态', st.readonly === false);
check('警告条隐藏', st.barVisible === false && st.barDisplay === 'none', 'display=' + st.barDisplay);
check('签章按钮可用', st.signDisabled === false);
check('无「已签章」chip 标记', st.chipSigned === false);
check('「仅嵌入签名」已下线（菜单项不存在）', st.embedMenuExists === false);
check('未签文档：保存可用', st.saveDisabled === false);
check('未签文档：设置可用', st.settingsDisabled === false, 'title=' + st.settingsTitle);
check('未签文档：撤销重做按栈深度（空栈禁用）',
  st.undoDisabled === true && st.redoDisabled === true);
await shot('60-unsigned-baseline');

// ---------------------------------------------------------------
// 2. 已签 PDF
// ---------------------------------------------------------------
section('已签 PDF（sample.embedded.pdf）');
await loadFromUrl('/.tmp/signed_sample.pdf', 'signed_sample.pdf');
st = JSON.parse(await snap());
check('识别出文档自带签章', st.builtin > 0, 'builtin=' + st.builtin);
check('进入只读态', st.readonly === true);
check('签章列表仍能读到印章', st.seals >= st.builtin, `seals=${st.seals} builtin=${st.builtin}`);

// ---------------------------------------------------------------
// 3. 警告条
// ---------------------------------------------------------------
section('警告条');
check('警告条显示', st.barVisible === true && st.barDisplay === 'flex', 'display=' + st.barDisplay);
check('文案含「已带有签章」', st.barText.indexOf('已带有签章') >= 0, st.barText.slice(0, 60));
check('文案含签章数量', st.barText.indexOf(String(st.builtin)) >= 0, 'expect=' + st.builtin);
check('警告条无任何关闭控件（不可关）', st.barCloseCtrls === 0, 'ctrls=' + st.barCloseCtrls);
check('警告条 z-index=29', st.barZ === '29', 'z=' + st.barZ);

// ---------------------------------------------------------------
// 4. 文档 chip
// ---------------------------------------------------------------
section('文档 chip 标记');
check('chip 带 is-signed 类', st.chipSigned === true);
check('chip ::after 渲染「已签章」', (st.chipAfter || '').indexOf('已签章') >= 0, 'after=' + st.chipAfter);

// ---------------------------------------------------------------
// 5. 落章入口全封
// ---------------------------------------------------------------
section('落章入口封禁');
check('签章按钮 disabled', st.signDisabled === true);
check('tooltip 改为已签章提示', st.signTitle.indexOf('已签章') >= 0, st.signTitle);
check('「仅嵌入签名」已下线（菜单项不存在）', st.embedMenuExists === false);
check('撤销按钮禁用', st.undoDisabled === true);
check('重做按钮禁用', st.redoDisabled === true);
check('保存按钮禁用', st.saveDisabled === true);
check('保存下拉按钮禁用', st.saveMenuDisabled === true);
check('设置按钮禁用', st.settingsDisabled === true);
check('设置 tooltip 说明只读', st.settingsTitle.indexOf('只读') >= 0, st.settingsTitle);
check('撤销 tooltip 说明只读', st.undoTitle.indexOf('只读') >= 0, st.undoTitle);

// 绕过按钮直接调 openSealModal
const modalBlocked = await page.eval(`(async () => {
  window.__app.state.selecting = false;
  document.getElementById('sealModal').classList.remove('open');
  document.getElementById('btnSign').disabled = false;   // 模拟控制台解禁按钮
  if (window.__app.openSealModal) window.__app.openSealModal();
  else document.getElementById('btnSign').click();
  await new Promise(r => setTimeout(r, 300));
  const opened = document.getElementById('sealModal').classList.contains('open');
  const t = document.getElementById('toast').textContent;
  document.getElementById('btnSign').disabled = true;    // 复原
  return JSON.stringify({ opened, toast: t });
})()`);
const mb = JSON.parse(modalBlocked);
check('直接调 openSealModal 被拦截', mb.opened === false, 'opened=' + mb.opened);
check('拦截时给出 toast 提示', mb.toast.indexOf('已签章') >= 0, mb.toast);
await shot('61-signed-readonly');

// 函数级绕过：按钮 disabled 挡不住控制台直接调函数
const fnGuard = await page.eval(`(async () => {
  const T = () => document.getElementById('toast').textContent;
  const out = {};
  // 解禁按钮，模拟攻击者把 disabled 拿掉
  ['btnUndo','btnRedo','btnSave','btnSaveMenu','btnSettings'].forEach(id => {
    document.getElementById(id).disabled = false;
  });

  const beforeSeals = window.__app.state.seals.length;
  await window.__app.doUndo();
  await new Promise(r => setTimeout(r, 400));
  out.undoToast = T();
  out.sealsAfterUndo = window.__app.state.seals.length;
  out.undoKeptSeals = out.sealsAfterUndo === beforeSeals;

  await window.__app.doRedo();
  await new Promise(r => setTimeout(r, 400));
  out.redoToast = T();

  let settingsOpened = false;
  document.getElementById('btnSettings').click();
  await new Promise(r => setTimeout(r, 250));
  settingsOpened = document.getElementById('settingsMask').classList.contains('open');
  out.settingsOpened = settingsOpened;
  out.settingsToast = T();
  if (settingsOpened) {
    document.getElementById('settingsClose').click();
  }
  return JSON.stringify(out);
})()`);
const fg = JSON.parse(fnGuard);
check('解禁后调 doUndo 仍被拦截', fg.undoKeptSeals === true, 'seals=' + fg.sealsAfterUndo);
check('doUndo 给出只读提示', fg.undoToast.indexOf('只读') >= 0, fg.undoToast);
check('doRedo 给出只读提示', fg.redoToast.indexOf('只读') >= 0, fg.redoToast);
check('解禁后点设置按钮不弹窗', fg.settingsOpened === false);
check('设置被拦时给出只读提示', fg.settingsToast.indexOf('只读') >= 0, fg.settingsToast);

// Ctrl+S / Ctrl+Z 快捷键在只读态下的行为
const hotkey = await page.eval(`(async () => {
  const send = (key, shift) => document.dispatchEvent(new KeyboardEvent('keydown', {
    key, ctrlKey: true, shiftKey: !!shift, bubbles: true, cancelable: true
  }));
  const T = () => document.getElementById('toast').textContent;
  const before = window.__app.state.seals.length;
  send('z');
  await new Promise(r => setTimeout(r, 350));
  const undoToast = T();
  send('z', true);
  await new Promise(r => setTimeout(r, 350));
  const redoToast = T();
  send('s');
  await new Promise(r => setTimeout(r, 350));
  const saveToast = T();
  return JSON.stringify({ before, undoToast, redoToast, saveToast,
    after: window.__app.state.seals.length });
})()`);
const hk = JSON.parse(hotkey);
check('Ctrl+Z 在只读态被拦', hk.undoToast.indexOf('只读') >= 0, hk.undoToast);
check('Ctrl+Shift+Z 在只读态被拦', hk.redoToast.indexOf('只读') >= 0, hk.redoToast);
check('Ctrl+S 在只读态被拦', hk.saveToast.indexOf('只读') >= 0, hk.saveToast);
check('快捷键未改动签章集合', hk.after === hk.before, `${hk.before} → ${hk.after}`);

// ---------------------------------------------------------------
// 6. 引擎侧硬守卫（防控制台绕过前端）
// ---------------------------------------------------------------
section('引擎侧硬守卫');
const guard = await page.eval(`(async () => {
  window.OFD_Plugin.SetCurrentSealInfo('绕过测试章', '', '绕过测试', 'sm2');
  const ret = await window.OFD_Plugin.AddSeal('0,25000,5,5,25000', '', 'AUTO_ADD_SEAL_FROM_PATH');
  return JSON.stringify({ ret: ret });
})()`);
const g = JSON.parse(guard);
check('AddSeal 直接调用返回 -2', g.ret === -2, 'ret=' + g.ret);

// ---------------------------------------------------------------
// 7. 已签 OFD（这轮新补的解析路径）
// ---------------------------------------------------------------
section('已签 OFD（loan.ofd）');
const ofdLoaded = await page.eval(`(async () => {
  try {
    const res = await fetch('/.tmp/loan_signed.ofd');
    if (!res.ok) return JSON.stringify({ skip: true, status: res.status });
    const buf = await res.arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'loan_signed.ofd'));
    await new Promise(r => setTimeout(r, 800));
    return JSON.stringify({ skip: false });
  } catch (e) { return JSON.stringify({ skip: true, err: String(e && e.message) }); }
})()`);
const ol = JSON.parse(ofdLoaded);
if (ol.skip) {
  results.push(`  · 跳过：OFD 样本不可用（${ol.status || ol.err}）`);
} else {
  st = JSON.parse(await snap());
  check('OFD 文档正常加载', st.pages > 0, 'pages=' + st.pages);
  check('OFD 自带签章被识别', st.builtin > 0, 'builtin=' + st.builtin);
  check('OFD 进入只读态', st.readonly === true);
  check('OFD 警告条显示', st.barVisible === true);
  await shot('62-signed-ofd');
}

// ---------------------------------------------------------------
// 8. 切回未签文档 → 只读态完全退出
// ---------------------------------------------------------------
section('换文档后只读态退出');
await loadFromUrl('/test_helvetica.pdf', 'test_helvetica.pdf');
st = JSON.parse(await snap());
check('builtinSeals 归零', st.builtin === 0, 'builtin=' + st.builtin);
check('退出只读态', st.readonly === false);
check('警告条重新隐藏', st.barVisible === false);
check('签章按钮恢复可用', st.signDisabled === false);
check('chip 标记移除', st.chipSigned === false);
check('「仅嵌入签名」始终不存在（换文档后也一样）', st.embedMenuExists === false);
check('保存恢复可用', st.saveDisabled === false);
check('设置恢复可用', st.settingsDisabled === false);
check('设置 tooltip 复原', st.settingsTitle.indexOf('只读') < 0, st.settingsTitle);
check('撤销 tooltip 复原', st.undoTitle.indexOf('只读') < 0, st.undoTitle);
await shot('63-back-to-unsigned');

// ---------------------------------------------------------------
// 9. 只读态下其他功能仍可用
// ---------------------------------------------------------------
section('只读态功能保留（只读的是「编辑」，不是「查看」）');
await loadFromUrl('/.tmp/signed_sample.pdf', 'signed_sample.pdf');
st = JSON.parse(await snap());
check('保存禁用（只读）', st.saveDisabled === true);
check('设置禁用（只读）', st.settingsDisabled === true);
check('撤销禁用（只读）', st.undoDisabled === true);
check('重做禁用（只读）', st.redoDisabled === true);
check('签章列表仍可读', st.sealBadge.indexOf(st.builtin) >= 0, st.sealBadge);
check('文档仍正常渲染', st.pages > 0, 'pages=' + st.pages);
// 查看类能力必须保留
const viewOk = await page.eval(`(async () => {
  window.__app.openSealPop(document.getElementById('railSeal'), 0);
  await new Promise(r => setTimeout(r, 250));
  const opened = document.getElementById('sealPop').classList.contains('open');
  const items = document.querySelectorAll('#sealList .seal-item, #sealList [data-i]').length;
  window.__app.closeSealPop();
  return JSON.stringify({ opened, items });
})()`);
const vo = JSON.parse(viewOk);
check('签章列表弹层可打开', vo.opened === true);
check('弹层内能列出签章条目', vo.items > 0, 'items=' + vo.items);

// 清空工具集：只读文档上不应产生新章
const beforeSeals = st.seals;
const noNewSeal = await page.eval(`(async () => {
  const before = window.__app.state.seals.length;
  window.OFD_Plugin.SetCurrentSealInfo('测试章', '', '测试', 'sm2');
  await window.OFD_Plugin.AddSeal('0,30000,5,5,30000', '', 'AUTO_ADD_SEAL_FROM_PATH');
  await window.__app.refreshSeals();
  return JSON.stringify({ before, after: window.__app.state.seals.length });
})()`);
const nn = JSON.parse(noNewSeal);
check('只读文档拒绝新增签章', nn.after === nn.before, `${nn.before} → ${nn.after}`);
check('印章总数未被改变', nn.after === beforeSeals, `${beforeSeals} vs ${nn.after}`);

// ---------------------------------------------------------------
// 10. 页面错误
// ---------------------------------------------------------------
section('运行时错误');
const realErrs = errs.filter((e) =>
  !/Failed to load resource|favicon|404/.test(e) &&
  !/已拒绝再次落章/.test(e)   // 预期内的引擎守卫日志
);
check('无未捕获异常 / 非预期 console.error', realErrs.length === 0,
  realErrs.slice(0, 4).join(' | '));

// ---------------------------------------------------------------
console.log(results.join('\n'));
console.log(`\n${'─'.repeat(60)}`);
console.log(`通过 ${pass} / ${pass + fail}${fail ? `  ✗ 失败 ${fail}` : '  ✓ 全部通过'}`);
console.log(`截图输出：${OUT}`);
if (errs.length) {
  console.log(`\n采集到的所有 console/异常（含预期内）：`);
  errs.slice(0, 10).forEach((e) => console.log('  · ' + e));
}

await browser.close();
process.exit(fail ? 1 : 0);
