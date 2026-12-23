/* =============================================================================
 * verify-pdf-seal-embed.mjs — PDF 左键盖章必须成功嵌入（不再报 PKCS#7 过大）
 * -----------------------------------------------------------------------------
 * ## 为什么需要这个测试
 *
 * 2026-12-14 把 SM2 从假实现换成 libsm 真实现后，签名值从「64 字节裸 r||s」
 * 变成「DER 编码 SEQUENCE{r,s}」（70~72 字节），PKCS#7 从 1568B 涨到 2738B，
 * 超过 src/seal.rs 里 4096 hex（2048B）的 /Contents 预留 → PDF 盖章直接报错：
 *
 *   「落章失败：印章未能嵌入文档（PKCS#7 签名值过大 (5476 hex chars = 2738 bytes),
 *     超过预留 4096 hex chars (2048 bytes)...）」
 *
 * 已把 SIGNATURE_CONTENTS_SIZE 上调到 12288（6KB）。
 *
 * ## 断言
 *   1. 落章后 signed == true（不再回滚）
 *   2. 无「PKCS#7 签名值过大」错误
 *   3. 导出字节里 /Contents 是**合法 hex**（偶数长度、只含 0-9A-F）
 *   4. 导出的 PDF 能被 PDFium 重新打开且页数不变
 *
 * 运行：node test/verify-pdf-seal-embed.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 是最新产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  ✓ ${n}${d ? ' — ' + d : ''}`); }
  else { fail++; lines.push(`  ✗ ${n}${d ? ' — ' + d : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('pdfseal'), port: 9581 });
const page = await browser.newPage();

// 收集所有 console 文本（用于断言「PKCS#7 过大」不出现）
const consoleTexts = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    const t = (m.params.args || []).map(a => a.value ?? a.description ?? '').join(' ');
    if (t) consoleTexts.push(t);
  }
  if (m.method === 'Runtime.exceptionThrown') {
    consoleTexts.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  // ---------------- 准备一枚测试章 ----------------
  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#C81E1E';
    x.beginPath(); x.arc(120, 120, 110, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 44px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('PDF章', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);
  check('测试章已生成', sealB64.length > 1000, 'b64len=' + sealB64.length);

  // ---------------- 加载 PDF ----------------
  section('PDF 落章（test_labor_contract.pdf）');
  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('PDF回归章', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch('/test_labor_contract.pdf')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'test_labor_contract.pdf', { type: 'application/pdf' }));
    await new Promise(r => setTimeout(r, 2000));
  })()`);
  await sleep(1000);

  const st0 = JSON.parse(await page.eval(`JSON.stringify({
    fmt: window.__app.state.format || '',
    pages: window.__app.state.pages || 0,
    seals: window.__app.state.seals.length,
    canvases: document.querySelectorAll('#screen canvas[data-page]').length
  })`));
  lines.push('  · 加载后状态: ' + JSON.stringify(st0));
  check('PDF 已加载', st0.canvases > 0, 'canvas=' + st0.canvases);
  check('初始无章', st0.seals === 0, 'seals=' + st0.seals);

  // ---------------- 左键点章 ----------------
  consoleTexts.length = 0;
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
  await sleep(3500);

  const st1 = JSON.parse(await page.eval(`JSON.stringify({
    seals: window.__app.state.seals.length,
    signed: window.__app.state.seals.filter(s => s.signed).length,
    toast: (document.querySelector('.toast')?.textContent || '')
  })`));
  lines.push('  · 落章后状态: ' + JSON.stringify(st1));

  const pkcsErr = consoleTexts.filter(t => t.includes('PKCS#7 签名值过大'));
  const embedErr = consoleTexts.filter(t => t.includes('印章未能嵌入文档'));

  check('落章成功（章数=1）', st1.seals === 1, 'seals=' + st1.seals);
  check('签名已嵌入（signed=1）', st1.signed === 1, 'signed=' + st1.signed);
  check('无「PKCS#7 签名值过大」', pkcsErr.length === 0, pkcsErr[0] || 'clean');
  check('无「印章未能嵌入文档」', embedErr.length === 0, embedErr[0] || 'clean');
  check('无回滚提示', !st1.toast.includes('回滚'), st1.toast || 'no toast');

  // ---------------- 导出并检查 /Contents ----------------
  section('导出字节校验');
  const b64 = await page.eval(`(async () => {
    const d = await window.OFD_Plugin.GetDocumentData();
    const u8 = new Uint8Array(d);
    let s = ''; const CH = 0x8000;
    for (let i = 0; i < u8.length; i += CH) s += String.fromCharCode.apply(null, u8.subarray(i, i + CH));
    return btoa(s);
  })()`);
  const buf = Buffer.from(b64, 'base64');
  writeFileSync(`${OUT}/verify-pdf-seal-embed.pdf`, buf);
  lines.push(`  · 导出 ${buf.length} bytes`);

  check('导出字节非空', buf.length > 10000, buf.length + ' bytes');

  // /Contents <hex> —— 取实际写入的那段（非全 0）
  const raw = buf.toString('latin1');
  const m = raw.match(/\/Contents\s*<([0-9A-Fa-f\s]+)>/);
  if (!m) {
    check('/Contents 存在', false, '未找到');
  } else {
    const hex = m[1].replace(/\s/g, '');
    check('/Contents 存在', true, hex.length + ' hex chars');
    check('/Contents 长度为偶数', hex.length % 2 === 0, 'len=' + hex.length);
    // 实际签名值 = 去掉尾部 0 填充
    const trimmed = hex.replace(/0+$/, '');
    check('签名值非空', trimmed.length > 100, trimmed.length + ' chars');
    // DER SEQUENCE 头应为 30 82 / 30 81（PKCS#7 ContentInfo）
    check('/Contents 以 DER SEQUENCE 开头 (30 82)',
      trimmed.startsWith('3082') || trimmed.startsWith('3081'), trimmed.slice(0, 8));
    lines.push(`  · 实际签名 ${trimmed.length / 2} bytes（预留 ${12288 / 2} bytes，占用 ${(trimmed.length / 12288 * 100).toFixed(1)}%）`);
  }

  // ---------------- 重新打开导出的 PDF ----------------
  section('重开导出文件');
  const reload = await page.eval(`(async () => {
    const bin = atob('${b64}');
    const u8 = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
    await window.__app.loadDocument(new File([u8], 'verify-pdf-seal-embed.pdf', { type: 'application/pdf' }));
    await new Promise(r => setTimeout(r, 2000));
    const cvs = document.querySelectorAll('#screen canvas[data-page]').length;
    return JSON.stringify({
      canvases: cvs,
      builtin: window.__app.state.builtinSeals,
      seals: window.__app.state.seals.length
    });
  })()`);
  const rl = JSON.parse(reload);
  lines.push('  · 重开状态: ' + JSON.stringify(rl));
  check('导出 PDF 能重新打开', rl.canvases > 0, 'canvas=' + rl.canvases);
  check('重开后识别到自带签章', rl.builtin >= 1, 'builtin=' + rl.builtin);

  section('运行时健康');
  const excs = consoleTexts.filter(t => t.startsWith('EXC:'));
  check('无未捕获异常', excs.length === 0, excs.slice(0, 2).join(' | ') || 'clean');

} catch (e) {
  fail++;
  lines.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  console.log(lines.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
  process.exit(fail === 0 ? 0 : 1);
}
