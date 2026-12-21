/* =============================================================================
 * verify-seal-menu-readonly.mjs — 「自带签章文档右键不出现删除印章」验证
 * -----------------------------------------------------------------------------
 * 需求：文档**本身**就带签章时，右键点中印章弹出的菜单不显示「删除印章」，
 *       「验证」「属性」保留。未签文档（本次会话落的章）仍三项齐全。
 *
 * 覆盖：
 *   A. 已签文档（.tmp/signed_sample.pdf）
 *      A1 菜单根节点存在
 *      A2 「验证」项存在
 *      A3 「属性」项存在
 *      A4 **「删除印章」项不存在**
 *      A5 菜单文本不含「删除」二字
 *      A6 菜单高度≈两项（无残留的空槽）
 *      A7 「验证」可点，弹框正常（功能未被误伤）
 *      A8 菜单在屏幕底部右键时，底部钳制按两项高度算，不出现过大的上方偏移
 *   B. 未签文档（test_labor_contract.pdf 现场盖一章）
 *      B1 三项齐全
 *      B2 点「删除印章」真能把章删掉（印章数 -1）
 *   C. 引擎侧硬守卫（控制台直接调，绕过 UI）
 *      C1 已签文档 DeleteSealById → 返回 -1（被拒）
 *      C2 已签文档 DeleteNote → 返回 -1（被拒）
 *      C3 已签文档 Undo → 返回 "0"（被拒），且印章数不变
 *      C4 已签文档印章数在 C1~C3 之后仍未变
 *   D. 运行时健康：全程无页面错误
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

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('menuro'), port: 9560 });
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

const loadFromUrl = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  const buf = await res.arrayBuffer();
  const f = new File([buf], ${JSON.stringify(name)});
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 800));
  return 'ok';
})()`);

/* 在第 pageIdx 页的**页面逻辑坐标** (ptX, ptY) 处派发 contextmenu。
 * 印章命中测试走 canvas 尺寸换算，所以这里按 595.3 x 841.9 的 A4 逻辑尺寸
 * 折算成 canvas 内的 CSS 像素，与 compute_seal_hit 的算式一致。 */
const rightClickAt = (pageIdx, ptX, ptY) => page.eval(`(() => {
  const c = document.querySelector('#screen canvas[data-page="${pageIdx}"]');
  if (!c) return 'no canvas';
  const r = c.getBoundingClientRect();
  const cx = ${ptX} * (r.width / 595.3);
  const cy = ${ptY} * (r.height / 841.9);
  c.dispatchEvent(new MouseEvent('contextmenu', {
    bubbles: true, cancelable: true, button: 2,
    clientX: r.left + cx, clientY: r.top + cy
  }));
  return JSON.stringify({ cx: Math.round(cx), cy: Math.round(cy),
                          cw: Math.round(r.width), ch: Math.round(r.height) });
})()`);

/* 菜单快照：是否存在、几项、文本、高度、贴底钳制后的 top */
const menuSnap = () => page.eval(`(() => {
  const root = document.getElementById('__seal_menu_root');
  if (!root) return JSON.stringify({ exists: false });
  const box = root.firstElementChild;
  const cs = getComputedStyle(box);
  const S = window.__app.state;
  return JSON.stringify({
    exists: true,
    verify: !!document.getElementById('__seal_menu_verify'),
    prop: !!document.getElementById('__seal_menu_prop'),
    del: !!document.getElementById('__seal_menu_delete'),
    text: (root.innerText || '').replace(/\\s+/g, ' ').trim(),
    boxH: Math.round(box.getBoundingClientRect().height),
    boxTop: Math.round(box.getBoundingClientRect().top),
    boxBottom: Math.round(box.getBoundingClientRect().bottom),
    vpH: window.innerHeight,
    builtin: S.builtinSeals,
    readonly: window.__app.isSignedReadonly(),
    seals: S.seals.length,
    itemH: cs.paddingTop
  });
})()`);

const closeMenu = () => page.eval(`(() => {
  const r = document.getElementById('__seal_menu_root');
  if (r) r.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  return 1;
})()`);

const sealCount = () => page.eval(`window.__app.state.seals.length`);

try {
  // =============================================================
  // A. 已签文档
  // =============================================================
  section('A. 已签文档（自带签章）右键菜单');
  await loadFromUrl('/.tmp/signed_sample.pdf', 'signed_sample.pdf');

  const base = JSON.parse(await page.eval(`JSON.stringify({
    builtin: window.__app.state.builtinSeals,
    readonly: window.__app.isSignedReadonly(),
    seals: window.__app.state.seals.map(s => ({ id: s.id, page: s.page, x: s.x, y: s.y, w: s.w, h: s.h }))
  })`));
  check('A0 前置：文档被识别为已签', base.builtin > 0 && base.readonly === true,
    `builtin=${base.builtin} readonly=${base.readonly}`);

  const s0 = base.seals[0];
  check('A0b 前置：存在可右键的印章', !!s0,
    s0 ? `id=${s0.id} page=${s0.page} rect=(${Math.round(s0.x)},${Math.round(s0.y)},${Math.round(s0.w)}x${Math.round(s0.h)})` : 'none');

  // 点印章矩形中心
  const cx = s0 ? s0.x + s0.w / 2 : 260;
  const cy = s0 ? s0.y + s0.h / 2 : 440;
  await rightClickAt(s0 ? s0.page : 0, cx, cy);
  await sleep(350);

  let m = JSON.parse(await menuSnap());
  check('A1 菜单已弹出', m.exists === true);
  check('A2 「验证」项存在', m.verify === true);
  check('A3 「属性」项存在', m.prop === true);
  check('A4 「删除印章」项不存在', m.del === false);
  check('A5 菜单文本不含「删除」', !!m.text && m.text.indexOf('删除') < 0, JSON.stringify(m.text));
  check('A6 菜单高度≈两项（约 75px，非三项 113px）',
    m.exists && m.boxH >= 60 && m.boxH <= 90, 'boxH=' + m.boxH);
  await shot('a1-signed-menu');

  // A7 验证项功能未被误伤
  await page.eval(`(() => { document.getElementById('__seal_menu_verify').click(); return 1; })()`);
  await sleep(400);
  const vModal = await page.eval(`JSON.stringify({
    modal: !!document.getElementById('__seal_verify_modal'),
    menuGone: !document.getElementById('__seal_menu_root')
  })`);
  const vM = JSON.parse(vModal);
  check('A7 「验证」仍可点并弹框', vM.modal === true && vM.menuGone === true);
  await page.eval(`(() => {
    const b = document.getElementById('__seal_verify_close');
    if (b) b.click();
    return 1;
  })()`);
  await sleep(250);

  // A8 底部钳制：在接近视口底部的位置右键，菜单底边不应超出视口。
  // 这里直接用 ShowSealContextMenu(…, clientY) 指定贴近底部的锚点，
  // 而不是在 canvas 上派发事件 —— 后者 clientY 会被页面坐标系影响，坐标落不到印章上。
  await page.eval(`(async () => {
    const p = window.OFD_Plugin;
    const c = document.querySelector('#screen canvas[data-page="${s0.page}"]');
    const rect = c.getBoundingClientRect();
    const sx = ${cx} / 595.3 * rect.width;
    const sy = ${cy} / 841.9 * rect.height;
    p.ShowSealContextMenu(${s0.page}, rect.width, rect.height, sx, sy,
                          rect.left + sx, window.innerHeight - 30);
    await new Promise(r => setTimeout(r, 350));
  })()`);
  const vpH0 = await page.eval('window.innerHeight');
  m = JSON.parse(await menuSnap());
  check('A8 贴底右键菜单不超出视口',
    m.exists && m.boxBottom <= vpH0 + 1, m.exists ? `bottom=${m.boxBottom} vpH=${vpH0}` : 'no menu');
  check('A8b 贴底时未被多推一整项（顶边≈vpH-菜单高-8）',
    m.exists && Math.abs(m.boxTop - (vpH0 - m.boxH - 8)) <= 4,
    m.exists ? `top=${m.boxTop} expect≈${vpH0 - m.boxH - 8} boxH=${m.boxH}` : 'no menu');
  check('A8c 贴底菜单仍只有两项', m.exists && m.del === false, m.exists ? JSON.stringify(m.text) : 'no menu');
  await closeMenu();
  await sleep(150);

  // =============================================================
  // B. 未签文档 —— 三项齐全且能真删
  // =============================================================
  section('B. 未签文档（现场落章）右键菜单');
  await loadFromUrl('/test_labor_contract.pdf', 'test_labor_contract.pdf');
  // AddSeal 只写引擎状态，不会自动同步 JS 侧 S.seals —— 必须显式 refreshSeals()，
  // 否则后面读 S.seals 得到空数组（前端正常流程是在 SelectPoint 回调里刷的）。
  const addRet = await page.eval(`(async () => {
    const p = window.OFD_Plugin;
    const b64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
    p.SetCurrentSealInfo('测试章', b64, '测试人', 'SM2');
    const ret = await p.AddSeal('0,25000,0,0,25000', '', '');
    await window.__app.refreshSeals();
    await p.SetPageMode(1, 100);
    await new Promise(r => setTimeout(r, 700));
    return ret;
  })()`);
  check('B0a 落章返回成功', addRet === 1, 'AddSeal ret=' + addRet);
  const unsigned = JSON.parse(await page.eval(`JSON.stringify({
    builtin: window.__app.state.builtinSeals,
    readonly: window.__app.isSignedReadonly(),
    seals: window.__app.state.seals.map(s => ({ id: s.id, page: s.page, x: s.x, y: s.y, w: s.w, h: s.h }))
  })`));
  check('B0 前置：未签文档 + 已落 1 章',
    unsigned.builtin === 0 && unsigned.seals.length >= 1,
    `builtin=${unsigned.builtin} seals=${unsigned.seals.length}`);

  const u0 = unsigned.seals[0];
  await rightClickAt(u0.page, u0.x + u0.w / 2, u0.y + u0.h / 2);
  await sleep(350);
  m = JSON.parse(await menuSnap());
  check('B1 未签文档三项齐全', m.exists && m.verify && m.prop && m.del === true,
    `verify=${m.verify} prop=${m.prop} del=${m.del}`);
  check('B1b 未签文档菜单高≈三项', m.exists && m.boxH >= 100 && m.boxH <= 130, 'boxH=' + m.boxH);
  await shot('b1-unsigned-menu');

  const beforeDel = await sealCount();
  await page.eval(`(() => { document.getElementById('__seal_menu_delete').click(); return 1; })()`);
  await sleep(500);
  const afterDel = await sealCount();
  check('B2 「删除印章」真能删掉', afterDel === beforeDel - 1, `${beforeDel} → ${afterDel}`);

  // =============================================================
  // C. 引擎侧硬守卫（绕过 UI，控制台直调）
  // =============================================================
  section('C. 引擎侧硬守卫（自带签章文档）');
  await loadFromUrl('/.tmp/signed_sample.pdf', 'signed_sample.pdf');
  const cBase = await sealCount();
  const c0 = JSON.parse(await page.eval(`JSON.stringify({
    builtin: window.__app.state.builtinSeals,
    seals: window.__app.state.seals.length,
    firstId: window.__app.state.seals[0] ? window.__app.state.seals[0].id : null
  })`));
  check('C0 前置：已签文档且能读到印章', c0.builtin > 0 && c0.seals > 0,
    `builtin=${c0.builtin} seals=${c0.seals}`);

  // C1 DeleteSealById —— 按 id 删
  const c1 = await page.eval(`window.OFD_Plugin.DeleteSealById(${c0.firstId})`);
  await sleep(300);
  check('C1 DeleteSealById 被拒（返回 -1）', c1 === -1, 'ret=' + c1);

  // C2 DeleteNote —— 按下标删
  const c2 = await page.eval(`window.OFD_Plugin.DeleteNote('0')`);
  await sleep(300);
  check('C2 DeleteNote 被拒（返回 -1）', c2 === -1, 'ret=' + c2);

  // C3 Undo —— 撤销
  const c3 = await page.eval(`window.OFD_Plugin.Undo()`);
  await sleep(300);
  check('C3 Undo 被拒（返回 "0"）', String(c3) === '0', 'ret=' + JSON.stringify(c3));

  // C4 印章数全程未变
  const cAfter = await sealCount();
  check('C4 三道校验后印章数未变', cAfter === cBase, `${cBase} → ${cAfter}`);

  await shot('c1-guard');

  // =============================================================
  // D. 运行时健康
  // =============================================================
  section('D. 运行时健康');
  const fatal = errs.filter((e) =>
    !/Failed to load resource|favicon|net::ERR|Aborted\(/.test(e));
  check('D1 全程无未捕获异常 / 控制台 error', fatal.length === 0,
    fatal.length ? fatal.slice(0, 3).join(' | ') : 'clean');

  await shot('d1-final');
} catch (e) {
  fail++;
  results.push(`\n  ✗ 脚本异常：${String(e && e.message || e)}`);
  try { await shot('err'); } catch (_) {}
} finally {
  console.log('\n===== 自带签章右键菜单（隐藏删除项）=====');
  console.log(results.join('\n'));
  console.log(`\n合计：${pass} 通过 / ${fail} 失败`);
  if (errs.length) {
    console.log('\n--- 页面错误（原始，含被过滤的）---');
    console.log(errs.slice(0, 12).join('\n'));
  }
  browser.close();
  process.exit(fail ? 1 : 0);
}
