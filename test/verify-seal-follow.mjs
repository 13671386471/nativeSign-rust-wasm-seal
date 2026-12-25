/* E2E: 落章模式印章跟手 —— 确认落章后印章跟随鼠标
 *
 * 验证真入口：走 index.html 的 confirmSeal()，不直接调 SelectPoint。
 *   1. 加载 PDF
 *   2. 打开印章弹框 → 点「确认落章」
 *   3. 派发真实 mousemove 到 #screen 的不同位置
 *   4. 每次断言：印章跟手可见、尺寸 == 120pt 换算后的 px、中心对齐鼠标
 *   5. 靠近页边 → 断言被夹取（中心偏离鼠标，但章不出页）
 *   6. 鼠标移到页缝 → 断言隐藏
 *   7. 右键退出 → 断言隐藏且监听清理
 */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { mkdirSync } from 'node:fs';

mkdirSync('out', { recursive: true });
const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';

const pass = [];
const fail = [];
function ok(name, cond, detail) {
  (cond ? pass : fail).push(name + (detail ? ' :: ' + detail : ''));
  console.log((cond ? '  PASS ' : '  FAIL ') + name + (detail ? '  [' + detail + ']' : ''));
}

const browser = await launch({ profileDir: freshProfile('follow'), port: 9421 });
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
await sleep(1800);
for (let i = 0; i < 40; i++) {
  if (await page.eval('!!window._wasmReady').catch(() => false)) break;
  await sleep(500);
}

/* ---------- 1. 加载文档 ---------- */
const loaded = await page.eval(`(async () => {
  const p = window.OFD_Plugin;
  const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
  await p.LoadFile(new Uint8Array(buf), 'test_labor_contract.pdf');
  await p.SetPageMode(1, 100);
  await new Promise(r => setTimeout(r, 1500));
  const c = document.querySelector('#screen canvas[data-page="0"]');
  if (!c) return JSON.stringify({ ok: false });
  const r = c.getBoundingClientRect();
  return JSON.stringify({
    ok: true,
    pages: await p.GetPageCount(),
    pw: Number(await p.GetPageWidth(0)) || 595,
    ph: Number(await p.GetPageHeight(0)) || 842,
    rw: r.width, rh: r.height, rl: r.left, rt: r.top
  });
})()`);
const L = JSON.parse(loaded);
ok('文档加载 + canvas 就绪', L.ok, loaded);
if (!L.ok) { console.log('中止'); process.exit(1); }

/* ---------- 2. 走真入口：打开弹框 → 点确认落章 ---------- */
const entered = await page.eval(`(async () => {
  // 弹框里必须有印章图片，否则 confirmSeal 会用 generateDefaultSeal 造一个，
  // 那也是合法路径 —— 这里走默认章，避免依赖外部图片
  document.getElementById('sealModal').classList.add('open');
  const btn = document.getElementById('sealModalOk');
  if (!btn) return JSON.stringify({ ok: false, why: 'no sealModalOk' });
  btn.click();
  await new Promise(r => setTimeout(r, 900));
  return JSON.stringify({
    ok: true,
    selecting: !!window.__app?.state?.selecting,
    followExists: !!document.getElementById('sealFollow'),
    followDisplay: document.getElementById('sealFollow')?.style.display,
    hasMove: typeof window.__wasm_follow_handler === 'function',
    hasCancel: typeof window.__wasm_select_point_cancel === 'function'
  });
})()`);
const E = JSON.parse(entered);
ok('confirmSeal 进入落章模式', E.selecting === true, entered);
ok('印章跟手 DOM 节点存在', E.followExists === true);
ok('mousemove 监听已挂', E.hasMove === true);
ok('contextmenu 监听已挂', E.hasCancel === true);

/* ---------- 3. 派发真实 mousemove，断言跟随 ---------- */
// 目标：页中心 (rw/2, rh/2) → 印章跟手中心应落在同一点
const follow = await page.eval(`(async () => {
  function fire(x, y) {
    document.dispatchEvent(new MouseEvent('mousemove', { clientX: x, clientY: y, bubbles: true }));
    document.getElementById('screen').dispatchEvent(new MouseEvent('mousemove', { clientX: x, clientY: y, bubbles: true }));
  }
  const g = document.getElementById('sealFollow');
  const c = document.querySelector('#screen canvas[data-page="0"]');
  const r = c.getBoundingClientRect();

  // 页中心
  const tx = r.left + r.width / 2;
  const ty = r.top + r.height / 2;
  fire(tx, ty);
  await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));

  const gr = g.getBoundingClientRect();
  const sr = document.getElementById('screen').getBoundingClientRect();
  return JSON.stringify({
    display: g.style.display,
    gw: Math.round(gr.width * 10) / 10,
    gh: Math.round(gr.height * 10) / 10,
    gcx: Math.round((gr.left + gr.width / 2) * 10) / 10,
    gcy: Math.round((gr.top + gr.height / 2) * 10) / 10,
    // 期望宽度：120pt * (canvas显示宽/page宽)
    expW: Math.round(120 * (r.width / ${L.pw}) * 10) / 10,
    tx: Math.round(tx * 10) / 10,
    ty: Math.round(ty * 10) / 10,
    // 印章跟手的 translate 是否相对 #screen
    screenLeft: Math.round(sr.left * 10) / 10,
    screenTop: Math.round(sr.top * 10) / 10
  });
})()`);
const F = JSON.parse(follow);
ok('鼠标在页内时印章跟手可见', F.display === 'block', follow);
ok('宽度 = 120pt 换算结果', Math.abs(F.gw - F.expW) <= 1.5, '实测 ' + F.gw + ' 期望 ' + F.expW);
ok('高度与宽度一致（正方章）', Math.abs(F.gw - F.gh) <= 1.0, F.gw + ' vs ' + F.gh);
ok('章中心对齐鼠标 X', Math.abs(F.gcx - F.tx) <= 1.5, '章中心 ' + F.gcx + ' 鼠标 ' + F.tx);
ok('章中心对齐鼠标 Y', Math.abs(F.gcy - F.ty) <= 1.5, '章中心 ' + F.gcy + ' 鼠标 ' + F.ty);

/* ---------- 4. 靠近左上角 → 断言被夹取（章不出页） ---------- */
const clamped = await page.eval(`(async () => {
  const screen = document.getElementById('screen');
  const c = document.querySelector('#screen canvas[data-page="0"]');
  const r = c.getBoundingClientRect();
  // 鼠标点在页左上角向内 3px —— 章会发现中心在页外，必须夹回页内
  const x = r.left + 3, y = r.top + 3;
  screen.dispatchEvent(new MouseEvent('mousemove', { clientX: x, clientY: y, bubbles: true }));
  await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));
  const g = document.getElementById('sealFollow');
  const gr = g.getBoundingClientRect();
  return JSON.stringify({
    display: g.style.display,
    // 印章跟手左上角相对页左上角的偏移，必须 >= -0.5（不出页）
    offX: Math.round((gr.left - r.left) * 10) / 10,
    offY: Math.round((gr.top - r.top) * 10) / 10,
    gw: Math.round(gr.width * 10) / 10
  });
})()`);
const C = JSON.parse(clamped);
ok('靠左上角时章仍可见', C.display === 'block', clamped);
ok('靠左上角时章未溢出页左边界', C.offX >= -0.6, 'offX=' + C.offX);
ok('靠左上角时章未溢出页上边界', C.offY >= -0.6, 'offY=' + C.offY);

/* ---------- 5. 右下角同理 ---------- */
const clampedBR = await page.eval(`(async () => {
  const screen = document.getElementById('screen');
  const c = document.querySelector('#screen canvas[data-page="0"]');
  const r = c.getBoundingClientRect();
  const x = r.right - 3, y = r.bottom - 3;
  screen.dispatchEvent(new MouseEvent('mousemove', { clientX: x, clientY: y, bubbles: true }));
  await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));
  const g = document.getElementById('sealFollow');
  const gr = g.getBoundingClientRect();
  return JSON.stringify({
    display: g.style.display,
    overR: Math.round((gr.right - r.right) * 10) / 10,
    overB: Math.round((gr.bottom - r.bottom) * 10) / 10
  });
})()`);
const CB = JSON.parse(clampedBR);
ok('靠右下角时章仍可见', CB.display === 'block', clampedBR);
ok('靠右下角时章未溢出页右边界', CB.overR <= 0.6, 'overR=' + CB.overR);
ok('靠右下角时章未溢出页下边界', CB.overB <= 0.6, 'overB=' + CB.overB);

/* ---------- 6. 鼠标移到页面外 → 隐藏 ---------- */
const hidden = await page.eval(`(async () => {
  const g = document.getElementById('sealFollow');
  // 视口左上角，肯定不在任何页上
  document.getElementById('screen').dispatchEvent(
    new MouseEvent('mousemove', { clientX: 2, clientY: 2, bubbles: true }));
  await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));
  return JSON.stringify({ display: g.style.display });
})()`);
ok('鼠标在页面外时印章跟手隐藏', JSON.parse(hidden).display === 'none', hidden);

/* ---------- 7. 右键退出 → 清理 ---------- */
const exited = await page.eval(`(async () => {
  const screen = document.getElementById('screen');
  // 先让章重新出现，确认退出后确实被关掉
  const c = document.querySelector('#screen canvas[data-page="0"]');
  const r = c.getBoundingClientRect();
  screen.dispatchEvent(new MouseEvent('mousemove', {
    clientX: r.left + r.width / 2, clientY: r.top + r.height / 2, bubbles: true }));
  await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));
  const before = document.getElementById('sealFollow').style.display;

  screen.dispatchEvent(new MouseEvent('contextmenu', { clientX: 10, clientY: 10, bubbles: true, cancelable: true }));
  await new Promise(r2 => setTimeout(r2, 400));

  return JSON.stringify({
    before,
    after: document.getElementById('sealFollow').style.display,
    selecting: !!window.__app?.state?.selecting,
    hasMove: typeof window.__wasm_follow_handler === 'function' && window.__wasm_follow_handler !== null,
    hasCancel: !!window.__wasm_select_point_cancel,
    cursor: screen.style.cursor
  });
})()`);
const X = JSON.parse(exited);
ok('退出前印章跟手可见', X.before === 'block', exited);
ok('右键退出后印章跟手隐藏', X.after === 'none');
ok('右键退出后 selecting=false', X.selecting === false);
ok('mousemove 监听已清理', X.hasMove === false);
ok('contextmenu 监听已清理', X.hasCancel === false);
ok('光标已恢复', X.cursor === 'default' || X.cursor === '');

/* ---------- 8. 二次进入 → 不应叠加监听 ---------- */
const reentered = await page.eval(`(async () => {
  document.getElementById('sealModal').classList.add('open');
  document.getElementById('sealModalOk').click();
  await new Promise(r2 => setTimeout(r2, 800));
  const c = document.querySelector('#screen canvas[data-page="0"]');
  const r = c.getBoundingClientRect();
  const x = r.left + r.width / 2, y = r.top + r.height / 2;
  document.getElementById('screen').dispatchEvent(new MouseEvent('mousemove', { clientX: x, clientY: y, bubbles: true }));
  await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));
  const g = document.getElementById('sealFollow');
  const gr = g.getBoundingClientRect();
  return JSON.stringify({
    selecting: !!window.__app?.state?.selecting,
    display: g.style.display,
    gw: Math.round(gr.width),
    // 只应有一个印章跟手节点，重复进入不该造出第二个
    count: document.querySelectorAll('#sealFollow').length
  });
})()`);
const R = JSON.parse(reentered);
ok('二次进入落章模式成功', R.selecting === true, reentered);
ok('二次进入印章跟手仍工作', R.display === 'block');
ok('印章跟手节点未重复创建', R.count === 1, 'count=' + R.count);

/* ---------- 9. Esc 退出（前端唯一出口） ---------- */
const escExit = await page.eval(`(async () => {
  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  await new Promise(r2 => setTimeout(r2, 300));
  return JSON.stringify({
    selecting: !!window.__app?.state?.selecting,
    display: document.getElementById('sealFollow').style.display
  });
})()`);
const ES = JSON.parse(escExit);
ok('Esc 退出落章模式', ES.selecting === false, escExit);
ok('Esc 退出后印章跟手隐藏', ES.display === 'none');

/* ---------- 汇总 ---------- */
console.log('\n==== 结果 ====');
console.log('PASS ' + pass.length + ' / FAIL ' + fail.length);
if (fail.length) {
  console.log('\n失败项：');
  fail.forEach((f) => console.log('  - ' + f));
}
if (errs.length) {
  console.log('\n页面报错：');
  errs.slice(0, 10).forEach((e) => console.log('  ! ' + e));
}
await browser.close();
process.exit(fail.length ? 1 : 0);
