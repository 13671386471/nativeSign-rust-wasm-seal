/* =============================================================================
 * verify-pdf-coverseof.mjs — PDF 验签补齐回归（SM2 验签 + coversToEof + 非末签不误报）
 * -----------------------------------------------------------------------------
 * 覆盖：
 *   A. 正常已签 PDF（.tmp/incr_after_2.pdf，SM2，两枚章都覆盖到各自增量尾）
 *      A1 两枚章都被载入
 *      A2 末签：签名有效（SM2 验签值通过）、coversToEof = 是
 *      A3 非末签：不误报「文档已被修改」，覆盖行注明「本枚不是最后一签」
 *   B. 签后追加增量（.tmp/coverseof_appended.pdf）
 *      B1 非末签**也**要报「文档已被修改」—— 追加是文档级事实
 *         （曾经断「非末签不误报」，那是把漏判固化成期望，已纠正）
 *      B2 末签报「文档已被修改」+ 尾部 N 字节未覆盖
 *      B2 末签报「文档已被修改」+ 尾部 N 字节未被签名覆盖 + coversToEof = 否
 *   C. 篡改签名值（.tmp/coverseof_badsig.pdf，改坏第二签 SM2 签名值）
 *      C1 末签报「签名无效」（说明 SM2 签名值校验真的在跑，而不是只比摘要）
 *      C2 第一签不受影响（未被改，仍不报签名无效）
 *
 * 运行：node test/verify-pdf-coverseof.mjs
 * 前置：127.0.0.1:8123 在跑（项目根目录静态服务），pkg/ 是最新产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, existsSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const ROOT = 'D:/workspace/self/rust-wasm-seal';

// 基础样本：两枚 SM2 签名的已签 PDF（.tmp/incr_after_2.pdf）
const BASE = `${ROOT}/.tmp/incr_after_2.pdf`;
const APPENDED = `${ROOT}/.tmp/coverseof_appended.pdf`;
const BADSIG = `${ROOT}/.tmp/coverseof_badsig.pdf`;
if (!existsSync(BASE)) {
  console.error(`缺少基础样本 ${BASE}（两枚 SM2 签名的已签 PDF）；请先运行相关签章用例生成。`);
  process.exit(2);
}
// 1) 签后追加尾部增量
const baseBuf = readFileSync(BASE);
writeFileSync(APPENDED, Buffer.concat([baseBuf, Buffer.from('\n% appended-after-signature 0123456789abcdef (untouched by any ByteRange)\n')]));
// 2) 篡改第二签 /Contents 中 SM2 签名值里的一个字节（保持 DER 长度与 hex 长度不变）
{
  const txt = baseBuf.toString('latin1');
  const re = /\/Contents\s*<([0-9A-Fa-f]+)>/g;
  const matches = [...txt.matchAll(re)];
  const m = matches[1];
  const hex = m[1];
  const b = Buffer.from(hex, 'hex');
  // 解析外层 SEQUENCE 长度，定位 DER 实长，翻转签名值尾部附近一个字节
  const lb = b[1];
  let derLen = 0;
  if (lb & 0x80) {
    const n = lb & 0x7f;
    for (let i = 0; i < n; i++) derLen = (derLen << 8) | b[2 + i];
    derLen += 2 + n;
  } else {
    derLen = 2 + lb;
  }
  const pos = derLen - 20;
  b[pos] ^= 0x01;
  const hex2 = b.toString('hex');
  if (hex2.length !== hex.length) throw new Error('hex 长度变化');
  writeFileSync(BADSIG, Buffer.from(txt.slice(0, m.index + m[0].indexOf('<') + 1) + hex2 + txt.slice(m.index + m[0].length - 1), 'latin1'));
}

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  ✓ ${n}${d ? ' — ' + d : ''}`); }
  else { fail++; lines.push(`  ✗ ${n}${d ? ' — ' + d : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('coverseof'), port: 9591 });
const page = await browser.newPage();

const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

const loadPdf = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], ${JSON.stringify(name)}, { type: 'application/pdf' }));
  await new Promise(r => setTimeout(r, 900));
  return 'ok';
})()`);

/* 在页面逻辑坐标（PDF pt）处派发 contextmenu（与 verify-seal-menu-readonly.mjs 一致） */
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
  return 'ok';
})()`);

const closeOverlays = () => page.eval(`(() => {
  const ok = document.getElementById('__seal_verify_ok');
  if (ok) ok.click();
  const m = document.getElementById('__seal_menu_root');
  if (m) m.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  return 1;
})()`);

const listSeals = () => page.eval(`JSON.stringify(window.__app.state.seals.map(s => ({
  id: s.id, page: s.page, x: s.x, y: s.y, w: s.w, h: s.h,
  signed: s.signed, sealId: s.sealId || (s.seal_info && s.seal_info.sealId) || '',
  name: s.name || (s.seal_info && s.seal_info.sealName) || ''
})))`);

/* 对第 idx 枚章走真实用户路径：右键 → 点「验证」→ 读弹窗文本 */
async function verifySeal(seals, idx) {
  await closeOverlays();
  await sleep(150);
  const s = seals[idx];
  const pg = s.page ?? 0;
  await rightClickAt(pg, s.x + s.w / 2, s.y + s.h / 2);
  await sleep(300);
  const hit = await page.eval(`(() => {
    const el = document.getElementById('__seal_menu_verify');
    if (!el) return false;
    el.click();
    return true;
  })()`);
  if (!hit) return { hit: false, text: '' };
  await sleep(700);
  const text = await page.eval(`(() => {
    const root = document.getElementById('__seal_verify_modal');
    return root ? (root.innerText || '') : '';
  })()`);
  await closeOverlays();
  await sleep(150);
  return { hit: true, text };
}

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  // ── A. 正常已签（SM2 两签）────────────────────────────
  section('A. 正常已签 PDF（SM2，两枚章）');
  await loadPdf('/.tmp/incr_after_2.pdf', 'incr_after_2.pdf');
  let seals = JSON.parse(await listSeals());
  check('A1 载入两枚已签章', seals.length === 2 && seals.every(s => s.signed),
    seals.map(s => `id=${s.id}/name=${s.sealId || s.name}`).join(', '));

  const a0 = await verifySeal(seals, 0);
  lines.push('  · 第一签弹窗: ' + a0.text.replace(/\s+/g, ' ').slice(0, 260));
  check('A3 第一签不误报「文档已被修改」', a0.hit && !a0.text.includes('文档已被修改'));
  check('A3 第一签不报「签名无效」', !a0.text.includes('签名无效'));
  check('A3 第一签覆盖行注明非最后一签', a0.text.includes('本枚不是最后一签'));
  check('A3 第一签确认「该文档没有修改」', a0.text.includes('该文档没有修改'));

  const a1 = await verifySeal(seals, 1);
  lines.push('  · 末签弹窗: ' + a1.text.replace(/\s+/g, ' ').slice(0, 260));
  check('A2 末签不报「签名无效」（SM2 签名值验签通过）', a1.hit && !a1.text.includes('签名无效'));
  check('A2 末签不误报「文档已被修改」', !a1.text.includes('文档已被修改'));
  check('A2 末签 coversToEof = 是', a1.text.includes('是（最后一枚签名覆盖到文件尾）'));
  check('A2 末签确认「该文档没有修改」', a1.text.includes('该文档没有修改'));

  // ── B. 签后追加增量 ────────────────────────────────────
  section('B. 签后追加增量');
  const appendedLen = readFileSync(`${ROOT}/.tmp/coverseof_appended.pdf`).length;
  const origLen = readFileSync(`${ROOT}/.tmp/incr_after_2.pdf`).length;
  const tailBytes = appendedLen - origLen;
  await loadPdf('/.tmp/coverseof_appended.pdf', 'coverseof_appended.pdf');
  seals = JSON.parse(await listSeals());
  check('B0 仍能载入两枚章', seals.length === 2);

  const b0 = await verifySeal(seals, 0);
  lines.push('  · 追加后第一签弹窗: ' + b0.text.replace(/\s+/g, ' ').slice(0, 260));
  // ⚠️ 这里曾经断言「非末签不误报」—— 那是把修复前的漏判固化成了期望。
  //
  // 区分两种「非末签 end < file_len」：
  //   A 段（正常多签）—— 第 2 枚章补上了尾部，文件没人动过 → 不报，是对的
  //   B 段（签后追加）—— 追加的字节没有任何签名罩住      → 必须报
  //
  // 只看「本枚是不是末签」无法区分两者；判据必须是**文档级**的追加检测。
  // 所以 B 段断言反过来：追加之后，连第一枚章也要报「文档已被修改」。
  check('B1 非末签也报「文档已被修改」（追加是文档级事实，不因点开哪一枚而变）',
    b0.hit && b0.text.includes('文档已被修改'));
  check('B1 不再出现「该文档没有修改」的绿勾', !b0.text.includes('该文档没有修改'));

  const b1 = await verifySeal(seals, 1);
  lines.push('  · 追加后末签弹窗: ' + b1.text.replace(/\s+/g, ' ').slice(0, 320));
  check('B2 末签报「文档已被修改」', b1.hit && b1.text.includes('文档已被修改'));
  check('B2 末签 coversToEof = 否', b1.text.includes('否（文件尾部'));
  check(`B2 指出尾部 ${tailBytes} 字节未被任何签名覆盖`,
    b1.text.includes(`${tailBytes} 字节未被任何签名覆盖`), `期望 ${tailBytes}`);
  check('B2 说明本签摘要/签名对已覆盖字节仍有效（不是误判签名无效）',
    b1.text.includes('签名值仍然有效') && !b1.text.includes('签名无效'));

  // ── C. 篡改第二签的 SM2 签名值 ─────────────────────────
  section('C. 篡改第二签签名值（SM2 签名值校验）');
  await loadPdf('/.tmp/coverseof_badsig.pdf', 'coverseof_badsig.pdf');
  seals = JSON.parse(await listSeals());
  check('C0 仍能载入两枚章', seals.length === 2);

  const c1 = await verifySeal(seals, 1);
  lines.push('  · 坏签名末签弹窗: ' + c1.text.replace(/\s+/g, ' ').slice(0, 300));
  check('C1 末签报「签名无效」（SM2 签名值校验生效）', c1.hit && c1.text.includes('签名无效'));
  check('C1 不是把格式不支持当无效（错误文案不含「暂不支持」）', !c1.text.includes('暂不支持'));

  const c0 = await verifySeal(seals, 0);
  lines.push('  · 坏签名场景第一签弹窗: ' + c0.text.replace(/\s+/g, ' ').slice(0, 240));
  check('C2 第一签不受影响（不报签名无效）', c0.hit && !c0.text.includes('签名无效'));

  check('无页面异常', errs.length === 0, errs.slice(0, 2).join(' | '));
} catch (e) {
  fail++;
  lines.push('\n  ✗ 脚本异常: ' + (e && e.stack ? e.stack : e));
} finally {
  console.log(lines.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
}
