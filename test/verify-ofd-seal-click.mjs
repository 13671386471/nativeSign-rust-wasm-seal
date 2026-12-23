/* =============================================================================
 * verify-ofd-seal-click.mjs — 签署后立即点章验签（问题 1 的回归防线）
 * -----------------------------------------------------------------------------
 * ## 这个脚本守的是什么
 *
 * 用户报的问题 1：「OFD 文件签署后立即验证，显示『无法获取该签章的签名数据』」。
 *
 * 根因：`verify_seal_at` 只有 PDF 一套逻辑（读 `seal.byte_range` +
 * `seal.pkcs7`），而 OFD 的内嵌函数**从不回传**这两个字段 ——
 * 签名信息写在 `SignedValue.dat` 里，于是 `(None, None)` 直接落到
 * `available: false`，菜单文案正是「无法获取该签章的签名数据」。
 *
 * 修法：`verify_seal_at` 按 `doc_type` 分流，OFD 走
 * `ofd_verify::verify_ofd_signature`（解 ZIP → 逐文件比 SM3 → 用内嵌证书验 SM2）。
 *
 * ## 走真实交互路径
 *
 * 不直接调 `verify_seal_at`（它没导出给 JS），而是调
 * `OFD_Plugin.ShowSealContextMenu(...)` —— 那是用户右键/点击签章的真实入口，
 * 内部会 `verify_seal_at` 并把结果注入菜单 DOM。
 * 然后从弹出的菜单里读文案，才算真的验证了「用户看得见什么」。
 *
 * ## 断言
 *
 *   A. 菜单弹出且含「验证」相关条目
 *   B. 菜单文案里**没有**「无法获取该签章的签名数据」
 *   C. 菜单文案里有「没有修改」或「签名有效」类正向结论
 *   D. 无「签名无效」「已被修改」类负向结论
 *
 * 运行：node test/verify-ofd-seal-click.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 最新
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { mkdirSync, readFileSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (name, ok, detail) => {
  if (ok) { pass++; lines.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; lines.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
};
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('ofdsealclick'), port: 9576 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);

  await page.eval(`(() => {
    window.__wasmModule.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    return 1;
  })()`);

  lines.push('【落章】');
  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#C8102E';
    x.beginPath(); x.arc(120, 120, 108, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 38px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('验章', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('点击验证章', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch('sample.ofd')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'sample.ofd', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
    window.__app.state.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('x');
    return 1;
  })()`);
  await sleep(500);

  await page.eval(`(() => {
    const screen = document.getElementById('screen');
    const canvas = document.querySelector('#screen canvas[data-page="0"]');
    const r = canvas.getBoundingClientRect();
    screen.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, button: 0,
      clientX: r.left + r.width * 0.55, clientY: r.top + r.height * 0.55
    }));
    return 1;
  })()`);
  await sleep(2500);

  // 确认签章确实落上了（GetSealData 的签名与别处不同，用印章数量兜底）
  const sealCount = await page.eval(`(() => {
    try {
      // 侧栏「已签章 N 枚」是最稳的读数来源
      const t = document.body.innerText || '';
      const m = /已签章\\s*(\\d+)\\s*枚/.exec(t);
      if (m) return parseInt(m[1], 10);
      const top = /(\\d+)\\s*枚签章/.exec(t);
      if (top) return parseInt(top[1], 10);
      return -1;
    } catch (e) { return -2; }
  })()`);
  check('落章成功', sealCount > 0, `${sealCount} 枚`);

  lines.push('\n【点章弹菜单（问题 1 的真实交互路径）】');
  //
  // 通过 ShowSealContextMenu 触发 —— 它就是「点中签章」那一瞬间的入口，
  // 内部会调 verify_seal_at 并把结果写进菜单上下文。
  const menuRes = await page.eval(`(() => {
    const canvas = document.querySelector('#screen canvas[data-page="0"]');
    if (!canvas) return JSON.stringify({ __err: 'canvas 不存在' });
    const r = canvas.getBoundingClientRect();
    const px = r.width * 0.55;
    const py = r.height * 0.55;
    let hit = null;
    try {
      hit = window.OFD_Plugin.ShowSealContextMenu(0, r.width, r.height, px, py,
        r.left + px, r.top + py);
    } catch (e) { return JSON.stringify({ __err: String(e) }); }

    // 菜单项 id 是固定的 __seal_menu_verify
    const verifyBtn = document.getElementById('__seal_menu_verify');
    return JSON.stringify({
      hit: hit,
      hasVerifyBtn: !!verifyBtn,
      menuText: verifyBtn ? (verifyBtn.parentElement.innerText || '').replace(/\\s+/g, ' ').trim() : '',
    });
  })()`);

  let m = null;
  try { m = JSON.parse(menuRes); } catch (e) { m = { __err: 'JSON 解析失败: ' + menuRes }; }
  if (m && m.__err) {
    check('ShowSealContextMenu 可调用', false, m.__err);
  } else {
    check('命中签章（ShowSealContextMenu 返回 true）', m.hit === true, String(m.hit));
    check('菜单里有「验证」项', m.hasVerifyBtn === true);
    lines.push(`  · 菜单文案: ${m.menuText}`);
  }

  lines.push('\n【点「验证」→ 读验签弹窗（这才是用户最终看到的）】');
  //
  // 问题 1 的文案「无法获取该签章的签名数据」出现在**验证弹窗**里，
  // 不在右键菜单上。所以必须真的点一下「验证」，再读弹窗 DOM。
  const verifyRes = await page.eval(`(async () => {
    const btn = document.getElementById('__seal_menu_verify');
    if (!btn) return JSON.stringify({ __err: '菜单里没有「验证」项' });
    btn.click();
    await new Promise(r => setTimeout(r, 600));
    const modal = document.getElementById('__seal_verify_modal');
    if (!modal) return JSON.stringify({ __err: '验证弹窗未出现' });
    return JSON.stringify({
      text: (modal.innerText || '').replace(/\\s+/g, ' ').trim(),
      html: modal.innerHTML.slice(0, 2500),
    });
  })()`);

  let vd = null;
  try { vd = JSON.parse(verifyRes); } catch (e) { vd = { __err: 'JSON 解析失败: ' + verifyRes }; }
  if (vd && vd.__err) {
    check('验证弹窗出现', false, vd.__err);
  } else {
    const text = (vd.text || '') + ' ' + (vd.html || '');
    lines.push(`  · 弹窗文案: ${String(vd.text).slice(0, 500)}`);

    // ---- 问题 1 的核心断言 ----
    check('弹窗**没有**「无法获取该签章的签名数据」',
      !/无法获取该签章的签名数据/.test(text));
    check('弹窗给出正向结论（没有修改 / 签名有效）',
      /没有修改|签名有效/.test(text),
      (/没有修改|签名有效/.exec(text) || ['未找到'])[0]);
    check('弹窗**没有**「签名无效」', !/签名无效/.test(text));
    check('弹窗**没有**「已被修改」', !/已被修改/.test(text));
    check('弹窗**没有**「暂不支持该签名格式」', !/暂不支持该签名格式/.test(text));
  }

  lines.push('\n【直接读菜单 DOM 再做一次交叉确认】');
  const domText = await page.eval(`(() => {
    const all = document.body.innerText || '';
    return all.replace(/\\s+/g, ' ').trim().slice(0, 1200);
  })()`);
  check('整页文本里没有「无法获取该签章的签名数据」',
    !/无法获取该签章的签名数据/.test(domText));
  lines.push(`  · 页面可见文本片段: ${String(domText).slice(0, 300)}`);

  lines.push('\n【全程无页面异常】');
  check('无未捕获异常', errs.length === 0, errs.slice(0, 3).join(' | '));

} catch (e) {
  fail++;
  lines.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  console.log(lines.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
  process.exit(fail === 0 ? 0 : 1);
}
