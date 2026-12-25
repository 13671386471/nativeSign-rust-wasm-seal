/* =============================================================================
 * verify-continuous-seal.mjs — 连续落章 + 落章即嵌入 + 删除「仅嵌入签名」验证
 * -----------------------------------------------------------------------------
 * 覆盖用户确认的 6 条断言：
 *   1. 连续左键点 4 次 → S.seals.length === 4，且 S.selecting 仍为 true（模式保持）
 *   2. 每次点击后文档字节增长（%%EOF 计数递增）—— 证明每次都在嵌入（方案 A）
 *   3. 右键一次 → S.selecting === false、监听已清、光标恢复 default、pickbar 隐藏
 *   4. 落章后 Undo 被拒、删除被拒（引擎侧守卫生效）
 *   5. 落章过程中 builtinSeals 仍为 0（自己落的章不锁死连续落章）
 *   6. 保存菜单只剩「保存为 PDF」「保存为 OFD」，无「仅嵌入签名」
 *
 * 前置：本地 HTTP 服务跑在 127.0.0.1:8123，且 pkg/ 是最新 wasm 产物。
 * 运行：node test/verify-continuous-seal.mjs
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

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('contseal'), port: 9541 });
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

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  const shot = async (name) => {
    const r = await page.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.data, 'base64'));
  };

  // 读页面状态：把落章模式相关的所有可观测点一次取回
  const state = () => page.eval(`(() => {
    const S = window.__app.state;
    const pickbar = document.getElementById('pickbar');
    return JSON.stringify({
      seals: S.seals.length,
      signedCount: S.seals.filter(s => s.signed).length,
      selecting: !!S.selecting,
      builtinSeals: S.builtinSeals,
      pickbarShown: !!pickbar && pickbar.classList.contains('show'),
      cursor: (document.getElementById('screen').style.cursor || ''),
      hasClickHandler: typeof window.__wasm_select_point_handler === 'function',
      hasCancelHandler: typeof window.__wasm_select_point_cancel === 'function',
      undoDisabled: document.getElementById('btnUndo').disabled,
      redoDisabled: document.getElementById('btnRedo').disabled
    });
  })()`);

  // 文档字节里 %%EOF 的出现次数 —— 增量签名每次追加一个版本，会多一个 %%EOF
  const eofCount = () => page.eval(`(async () => {
    const d = await window.OFD_Plugin.GetDocumentData();
    const bytes = new Uint8Array(d);
    const pat = [0x25, 0x25, 0x45, 0x4F, 0x46];  // %%EOF
    let n = 0;
    outer: for (let i = 0; i + 4 < bytes.length; i++) {
      for (let k = 0; k < 5; k++) if (bytes[i + k] !== pat[k]) continue outer;
      n++;
    }
    return n;
  })()`);

  const docSize = () => page.eval(`(async () => {
    const d = await window.OFD_Plugin.GetDocumentData();
    return d.byteLength || d.length || 0;
  })()`);

  // ---------------------------------------------------------------
  // 准备：打开一个干净的 PDF，通过真实 UI 流程进入落章模式
  // ---------------------------------------------------------------
  section('打开文档');
  await page.eval(`(async () => {
    const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
    const f = new File([buf], 'test_labor_contract.pdf', { type: 'application/pdf' });
    await window.__app.loadDocument(f);
    await new Promise(r => setTimeout(r, 900));
  })()`);
  await sleep(500);

  let st = JSON.parse(await state());
  check('文档已打开且无章', st.seals === 0, 'seals=' + st.seals);
  check('builtinSeals 为 0（非已签文件）', st.builtinSeals === 0, 'builtin=' + st.builtinSeals);

  const eof0 = await eofCount();
  const size0 = await docSize();
  results.push(`  · 初始文档 ${size0} bytes, %%EOF × ${eof0}`);

  // 走真实 UI：注入印章信息后进入 SelectPoint（等价于「选择印章 → 确认落章」）
  section('进入连续落章模式');
  await page.eval(`(async () => {
    const d = document.getElementById('docName');
    window.OFD_Plugin.SetCurrentSealInfo('连续测试章', '', '测试用户', 'sm2');
    // 模拟 confirmSeal() 的核心两步（不弹模态框，避免依赖 UI 细节）
    const S = window.__app.state;
    S.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==');
    return 1;
  })()`);
  await sleep(600);

  st = JSON.parse(await state());
  check('S.selecting 为 true', st.selecting === true);
  check('pickbar 提示条已显示', st.pickbarShown === true);
  check('已挂 click 监听', st.hasClickHandler === true);
  check('已挂 contextmenu 监听', st.hasCancelHandler === true);
  check('光标已改为 crosshair', st.cursor === 'crosshair', '"' + st.cursor + '"');
  const barText = await page.eval(`document.getElementById('pickbarText').textContent`);
  check('提示文案含「左键连续落章」', barText.indexOf('左键连续落章') >= 0, barText);
  check('提示文案含「右键结束」', barText.indexOf('右键结束') >= 0, barText);
  await shot('60-picking');

  // ---------------------------------------------------------------
  // 断言 1 + 2：连续点 4 次左键，每次都在落章且立即嵌入
  // ---------------------------------------------------------------
  section('连续左键落章 4 次（断言 1、2）');
  const eofSeq = [eof0];
  const sizeSeq = [size0];
  const nSeq = [];

  // 直接派发真实 click 事件到 #screen，走 Rust 挂的监听 → window.SelectPoint
  const clickAt = async (px, py) => page.eval(`(() => {
    const screen = document.getElementById('screen');
    const sr = screen.getBoundingClientRect();
    const canvas = document.querySelector('#screen canvas[data-page="0"]');
    if (!canvas) return 'no canvas';
    const r = canvas.getBoundingClientRect();
    const x = r.left + r.width * ${px};
    const y = r.top + r.height * ${py};
    screen.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, button: 0,
      clientX: x, clientY: y
    }));
    return JSON.stringify({x: Math.round(x), y: Math.round(y)});
  })()`);

  for (let i = 0; i < 4; i++) {
    await clickAt(0.30 + i * 0.12, 0.35 + i * 0.10);
    // 等落章 + 嵌入签名 + refreshSeals 全部走完（嵌入是同步的 PKCS#7，很快）
    await sleep(1200);
    st = JSON.parse(await state());
    nSeq.push(st.seals);
    eofSeq.push(await eofCount());
    sizeSeq.push(await docSize());
    results.push(`  · 第 ${i + 1} 次点击 → 章 ${st.seals} 枚（已嵌入 ${st.signedCount}）, `
      + `${sizeSeq[i + 1]} bytes (+${sizeSeq[i + 1] - sizeSeq[i]}), %%EOF × ${eofSeq[i + 1]}`);
  }

  st = JSON.parse(await state());
  check('连续 4 次点击后共 4 枚章', st.seals === 4, 'seals=' + st.seals);
  check('4 枚章全部已嵌入', st.signedCount === 4, 'signed=' + st.signedCount);
  check('落章模式仍保持（S.selecting === true）', st.selecting === true);
  check('pickbar 仍显示', st.pickbarShown === true);
  check('cursor 仍为 crosshair', st.cursor === 'crosshair', '"' + st.cursor + '"');

  // 每点一次都必须产生新的 PDF 版本（增量追加），因此 %%EOF 应严格递增
  let eofIncremented = true;
  for (let i = 1; i < eofSeq.length; i++) if (eofSeq[i] <= eofSeq[i - 1]) eofIncremented = false;
  check('每次点击后 %%EOF 计数递增（每次都在嵌入）', eofIncremented,
    eofSeq.join(' → '));

  let sizeGrew = true;
  for (let i = 1; i < sizeSeq.length; i++) if (sizeSeq[i] <= sizeSeq[i - 1]) sizeGrew = false;
  check('每次点击后文档字节增长', sizeGrew, sizeSeq.join(' → '));
  await shot('61-four-seals');

  // ---------------------------------------------------------------
  // 断言 5：自己落的章不能把自己锁进只读态
  // ---------------------------------------------------------------
  section('连续落章不被自己落的章锁死（断言 5）');
  check('builtinSeals 仍为 0', st.builtinSeals === 0, 'builtin=' + st.builtinSeals);
  check('只读提示条未出现', await page.eval(
    `!document.getElementById('signedBar').classList.contains('show')`) === true);

  // ---------------------------------------------------------------
  // 断言 4：已嵌入 → 撤销/删除被拒
  // ---------------------------------------------------------------
  section('已嵌入章的撤销与删除被拒（断言 4）');
  check('撤销按钮已禁用', st.undoDisabled === true);

  // 绕过按钮直接调 doUndo()，验证前端第二道拦截
  const undoRes = await page.eval(`(async () => {
    const before = window.__app.state.seals.length;
    await window.__app.doUndo();
    await new Promise(r => setTimeout(r, 600));
    return JSON.stringify({ before, after: window.__app.state.seals.length });
  })()`);
  const ur = JSON.parse(undoRes);
  check('doUndo() 直调后章数不变', ur.after === ur.before, `${ur.before} → ${ur.after}`);

  // 绕过前端直接调引擎导出函数，验证引擎侧守卫
  const engineUndo = await page.eval(`(async () => {
    const before = window.__app.state.seals.length;
    const ok = await window.OFD_Plugin.Undo();
    await new Promise(r => setTimeout(r, 300));
    return JSON.stringify({ ok: String(ok), before, after: window.__app.state.seals.length });
  })()`);
  const eu = JSON.parse(engineUndo);
  check('引擎 Undo() 返回 false（被守卫拒绝）', eu.ok === 'false' || eu.ok === '0', 'ret=' + eu.ok);
  check('引擎 Undo() 后章数不变', eu.after === eu.before, `${eu.before} → ${eu.after}`);

  // 引擎侧删除也必须被拒（对外返回 -1，不抛异常；原因打到 console.warn）
  const engineDel = await page.eval(`(async () => {
    const S = window.__app.state;
    const id = S.seals[0] ? S.seals[0].id : null;
    const before = S.seals.length;
    let ret = null, err = '';
    try { ret = await window.OFD_Plugin.DeleteSealById(id); }
    catch (e) { err = String(e && e.message ? e.message : e); }
    await new Promise(r => setTimeout(r, 300));
    return JSON.stringify({ before, after: window.__app.state.seals.length, ret: String(ret), err });
  })()`);
  const ed = JSON.parse(engineDel);
  check('引擎 DeleteSealById() 后章数不变', ed.after === ed.before, `${ed.before} → ${ed.after}`);
  check('引擎 DeleteSealById() 返回 -1（被守卫拒绝）', ed.ret === '-1', 'ret=' + ed.ret);

  // delete_note（下标版）同样要有守卫
  const engineDelNote = await page.eval(`(async () => {
    const S = window.__app.state;
    const before = S.seals.length;
    let ret = null;
    try { ret = await window.OFD_Plugin.DeleteNote('0'); } catch (e) { ret = 'throw'; }
    await new Promise(r => setTimeout(r, 300));
    return JSON.stringify({ before, after: window.__app.state.seals.length, ret: String(ret) });
  })()`);
  const edn = JSON.parse(engineDelNote);
  check('引擎 DeleteNote() 后章数不变', edn.after === edn.before, `${edn.before} → ${edn.after}`);
  check('引擎 DeleteNote() 返回 -1（被守卫拒绝）', edn.ret === '-1', 'ret=' + edn.ret);

  // 已嵌入 → 右键菜单不该出现「删除印章」
  const menuHasDelete = await page.eval(`(async () => {
    const S = window.__app.state;
    const seal = S.seals[0];
    window.__app.gotoPage(seal.page, false);
    await new Promise(r => setTimeout(r, 700));
    const canvas = document.querySelector('#screen canvas[data-page="' + seal.page + '"]');
    if (!canvas) return 'no canvas';
    const r = canvas.getBoundingClientRect();
    const pw = await window.OFD_Plugin.GetPageWidth(seal.page);
    const ph = await window.OFD_Plugin.GetPageHeight(seal.page);
    const cx = r.left + ((seal.x + 60) / pw) * r.width;
    const cy = r.top + ((seal.y + 60) / ph) * r.height;
    canvas.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2, clientX: cx, clientY: cy
    }));
    await new Promise(r => setTimeout(r, 400));
    const el = document.getElementById('__seal_menu_delete');
    const has = !!el;
    const root = document.getElementById('__seal_menu_root');
    if (root && root.parentNode) root.parentNode.removeChild(root);
    return has ? 'yes' : 'no';
  })()`);
  check('已嵌入后右键菜单无「删除印章」项', menuHasDelete === 'no', menuHasDelete);

  // ---------------------------------------------------------------
  // 断言 3：右键结束落章
  // ---------------------------------------------------------------
  section('右键结束落章（断言 3）');
  await page.eval(`(() => {
    const screen = document.getElementById('screen');
    const r = screen.getBoundingClientRect();
    screen.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2,
      clientX: r.left + r.width * 0.5, clientY: r.top + r.height * 0.5
    }));
    return 1;
  })()`);
  await sleep(700);

  st = JSON.parse(await state());
  check('S.selecting 已置 false', st.selecting === false);
  check('pickbar 已隐藏', st.pickbarShown === false);
  check('click 监听已清除', st.hasClickHandler === false);
  check('contextmenu 监听已清除', st.hasCancelHandler === false);
  check('光标已恢复 default', st.cursor === 'default' || st.cursor === '', '"' + st.cursor + '"');
  check('章数仍为 4（右键不落章）', st.seals === 4, 'seals=' + st.seals);
  await shot('62-after-rightclick');

  // 右键之后再点左键不应再落章
  const sizeBeforeExtra = await docSize();
  await page.eval(`(() => {
    const screen = document.getElementById('screen');
    const canvas = document.querySelector('#screen canvas[data-page="0"]');
    const r = canvas.getBoundingClientRect();
    screen.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, button: 0,
      clientX: r.left + r.width * 0.5, clientY: r.top + r.height * 0.5
    }));
    return 1;
  })()`);
  await sleep(900);
  st = JSON.parse(await state());
  check('退出后左键不再落章', st.seals === 4, 'seals=' + st.seals);
  check('退出后文档字节不再增长', (await docSize()) === sizeBeforeExtra);

  // ---------------------------------------------------------------
  // 断言 6：保存入口已收敛为单一按钮（下拉已删除）
  // ---------------------------------------------------------------
  // 历史：这里原本验的是「保存菜单在删掉『仅嵌入签名』后只剩 pdf/ofd 两项」。
  // 后来整个下拉都下线了 —— 格式由文档类型自动决定，不再让用户选（那个下拉提供的
  // 是假自由度：saveAs() 里的格式守卫只认一个答案，选错只会报错）。
  // 断言随之改为：下拉相关的 DOM 必须全部不存在，只剩一个 #btnSave。
  section('保存入口已收敛为单按钮（断言 6）');
  const saveUI = JSON.parse(await page.eval(`(() => {
    const btn = document.getElementById('btnSave');
    return JSON.stringify({
      saveBtns: document.querySelectorAll('.actions button#btnSave').length,
      hasCaret: !!document.getElementById('btnSaveMenu'),
      hasMenu: !!document.getElementById('saveMenu'),
      menuItems: document.querySelectorAll('#saveMenu button[data-act]').length,
      label: btn ? btn.textContent.replace(/\\s+/g, ' ').trim() : null
    });
  })()`));
  results.push('  · 保存按钮文案: ' + saveUI.label);
  check('存在唯一 #btnSave', saveUI.saveBtns === 1, 'n=' + saveUI.saveBtns);
  check('下拉箭头按钮已删除', saveUI.hasCaret === false);
  check('保存菜单已删除', saveUI.hasMenu === false);
  check('无遗留 data-act 菜单项', saveUI.menuItems === 0, 'n=' + saveUI.menuItems);
  check('按钮文案标明格式（保存 PDF / 保存 OFD）',
    /^保存 (PDF|OFD)$/.test(saveUI.label || ''), 'label=' + saveUI.label);
  check('无 embedOnly 函数残留', await page.eval(
    `typeof window.__app.embedOnly !== 'function'`) === true);
  check('无 setEmbedSignatureMenu 残留', await page.eval(
    `typeof window.__app.setEmbedSignatureMenu !== 'function'`) === true);

  // ---------------------------------------------------------------
  // 收尾：全程无页面错误
  // ---------------------------------------------------------------
  section('全程无页面错误');
  check('无未捕获异常 / console.error', errs.length === 0, errs.slice(0, 3).join(' | '));

} catch (e) {
  fail++;
  results.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  console.log(results.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
  process.exit(fail === 0 ? 0 : 1);
}
