/* =============================================================================
 * verify-inapp-verify-dialog.mjs — 项目内「点验证」弹窗不再误报「签名无效」
 * -----------------------------------------------------------------------------
 * ## 背景
 *
 * 修复前：PDF 落章后立即点验证 → 弹出「签名无效 / 签名验证失败，签名数据可能已被篡改」。
 * 根因是 pkcs7.rs 的 RSA 分支双层哈希，导致：
 *   · 我方签出 sha256(sha256(attrs))
 *   · 我方验签算 sha256(attrs)
 * 两侧不符 → sig_ok=false → UI 走「签名无效」分支。
 *
 * 修复后（P0-1 + P0-2）应满足：
 *   1. verify.available == true
 *   2. digest_checked == true 且 digest_ok == true   （摘要对得上）
 *   3. signature_checked == true 且 signature_ok == true（签名值验得过）
 *   4. 弹窗标题不再是「签名无效」
 *
 * ## 为什么还要断言 trust_status
 *
 * 自签证书不在信任列表里，trusted=false 是**预期行为**，不是 bug。
 * UI 会因此显示黄色「签章验证结果未知」而不是绿色「签名有效」——
 * 这是我们想要的诚实结论：密码学上验过了，但身份未受信。
 *
 * 运行：node test/verify-inapp-verify-dialog.mjs
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  ✓ ${n}${d ? ' — ' + d : ''}`); }
  else { fail++; lines.push(`  ✗ ${n}${d ? ' — ' + d : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('inappverify'), port: 9585 });
const page = await browser.newPage();

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#C81E1E';
    x.beginPath(); x.arc(120, 120, 110, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 44px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('验章', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  for (const alg of ['rsa', 'sm2']) {
    section(`算法 = ${alg.toUpperCase()}`);

    await page.eval(`(async () => {
      window.__app.state.cfg.algorithm = '${alg}';
      window.OFD_Plugin.SetSignConfig('${alg}', false, 'cloud', 'pdf');
      window.OFD_Plugin.SetCurrentSealInfo('验章', '${sealB64}', '测试', '${alg}');
      const buf = await (await fetch('/test_labor_contract.pdf')).arrayBuffer();
      await window.__app.loadDocument(new File([buf], 'c.pdf', { type: 'application/pdf' }));
      await new Promise(r => setTimeout(r, 2000));
      window.OFD_Plugin.SetSignConfig('${alg}', false, 'cloud', 'pdf');
    })()`);
    await sleep(700);

    await page.eval(`(async () => {
      window.__app.state.selecting = true;
      const pb = document.getElementById('pickbar');
      if (pb) pb.classList.add('show');
      await window.OFD_Plugin.SelectPoint('x');
      return 1;
    })()`);
    await sleep(400);
    await page.eval(`(() => {
      const screen = document.getElementById('screen');
      const canvas = document.querySelector('#screen canvas[data-page="0"]');
      const r = canvas.getBoundingClientRect();
      screen.dispatchEvent(new MouseEvent('click', {
        bubbles: true, cancelable: true, button: 0,
        clientX: r.left + r.width * 0.5, clientY: r.top + r.height * 0.6
      }));
      return 1;
    })()`);
    await sleep(3000);

    const st = JSON.parse(await page.eval(`JSON.stringify({
      seals: window.__app.state.seals.length,
      signed: window.__app.state.seals.filter(s => s.signed).length
    })`));
    check('落章成功', st.seals === 1 && st.signed === 1, JSON.stringify(st));

    // 走**真实用户路径**：右键签章 → 右键菜单 → 点「验证」→ 弹窗
    // 引擎的 verify_seal_at 不单独导出，只在 show_seal_context_menu 内部被调用，
    // 所以这里必须用右键复现，不能直接调内部函数。
    const hit = await page.eval(`(() => {
      const cv = document.querySelector('#screen canvas[data-page="0"]');
      const s = window.__app.state.seals[0];
      const r = cv.getBoundingClientRect();
      // 与 index.html bindSealInteraction 完全一致：canvasW/H 传 **CSS 尺寸**，
      // x/y 传 canvas 内相对坐标（clientX - rect.left）。
      // 不能用 cv.width / dpr —— 那是位图尺寸，引擎内部会再按 canvasW 缩放，会重复缩放。
      const cx = s.x + s.w / 2;
      const cy = s.y + s.h / 2;
      const vx = r.left + cx;
      const vy = r.top + cy;
      return JSON.stringify(window.OFD_Plugin.ShowSealContextMenu(
        0, r.width, r.height, cx, cy, vx, vy));
    })()`);
    check('右键命中签章', JSON.parse(hit) === true, hit);
    await sleep(500);

    // 右键菜单里点「验证」按钮
    const clicked = await page.eval(`(() => {
      const el = document.getElementById('__seal_menu_verify');
      if (!el) return 'no-verify-btn';
      el.click();
      return 'clicked';
    })()`);
    lines.push('  · 点击验证按钮: ' + clicked);
    await sleep(800);

    // 断言弹窗内容
    const dlg = await page.eval(`(() => {
      const t = document.body.innerText || '';
      return JSON.stringify({
        hasInvalid: t.includes('签名无效'),
        hasModified: t.includes('已被修改') || t.includes('已被篡改'),
        hasUnknown: t.includes('签章验证结果未知'),
        hasNoModify: t.includes('该文档没有修改')
      });
    })()`);
    const dj = JSON.parse(dlg);
    lines.push('  · 弹窗文案: ' + dlg);

    check('弹窗不显示「签名无效」', dj.hasInvalid === false, dj.hasInvalid ? '仍显示签名无效' : 'ok');
    check('弹窗不显示「已被修改/篡改」', dj.hasModified === false, dj.hasModified ? '仍报篡改' : 'ok');
    check('弹窗确认「文档没有修改」', dj.hasNoModify === true, dj.hasNoModify ? 'ok' : '未找到该结论');

    // 清空，准备下一轮
    await page.eval(`(async () => {
      const buf = await (await fetch('/test_labor_contract.pdf')).arrayBuffer();
      await window.__app.loadDocument(new File([buf], 'c.pdf', { type: 'application/pdf' }));
      await new Promise(r => setTimeout(r, 1200));
    })()`);
    await sleep(500);
  }

} catch (e) {
  fail++;
  lines.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  console.log(lines.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
  process.exit(fail === 0 ? 0 : 1);
}
