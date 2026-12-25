/* =============================================================================
 * verify-pdf-sm2.mjs — PDF SM2 验签 + 签名算法分派回归
 * -----------------------------------------------------------------------------
 * 背景：`pdf_verify.rs` 原来按**摘要算法**决定怎么验签
 *       （SHA1/SHA256 → RSA，SM3 → SM2）。这是错的分派维度：
 *
 *         | 证书公钥     | 摘要   | 原实现走到  | 结果              |
 *         |--------------|--------|-------------|-------------------|
 *         | EC(P-256)    | SHA256 | verify_rsa  | ❌ 报「签名无效」 |
 *
 *       拿 RSA 公钥解析器解析 EC 公钥必然失败 → 界面红色「签名无效 ·
 *       签名数据可能已被篡改」。这是把「算法不支持」说成「文件被篡改」，
 *       方向性错误。
 *
 * 本用例验证三件事：
 *   A. SM2 签名的 PDF 真的能验过（不是"不报错"，是"报有效"）
 *   B. 签名值被篡改时必须报「签名无效」（算法真的在算，不是恒真）
 *   C. ECDSA / 未知算法 → 报「未知 / 暂不支持」，**不得**报「签名无效」
 *
 * 运行：node test/verify-pdf-sm2.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 是最新产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const ROOT = 'D:/workspace/self/rust-wasm-seal';
const TMP = `${ROOT}/.tmp`;
if (!existsSync(TMP)) mkdirSync(TMP, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  ✓ ${n}${d ? ' — ' + d : ''}`); }
  else { fail++; lines.push(`  ✗ ${n}${d ? ' — ' + d : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('sm2'), port: 9599 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

const loadPdf = (relPath, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify('/' + relPath)});
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], ${JSON.stringify(name)}, { type: 'application/pdf' }));
  await new Promise(r => setTimeout(r, 900));
  try { await window.__app.refreshSeals(); } catch (e) {}
  await new Promise(r => setTimeout(r, 300));
  return 'ok';
})()`);

const addSealAt = (rawX, rawY) => page.eval(`(async () => {
  const p = window.OFD_Plugin;
  function makeSealB64() {
    const size = 240;
    const c = document.createElement('canvas');
    c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    ctx.strokeStyle = '#D81E06'; ctx.lineWidth = 6;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2-10, 0, Math.PI*2); ctx.stroke();
    ctx.fillStyle = '#D81E06';
    ctx.font = 'bold 56px sans-serif';
    ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    ctx.fillText('测试', size/2, size/2);
    return c.toDataURL('image/png').split(',')[1];
  }
  p.SetCurrentSealInfo('SM2测试章', makeSealB64(), '测试签署人', 'sm2');
  const r = await p.AddSeal(${JSON.stringify('0,' + rawX + ',5,5,' + rawY)}, '', 'AUTO_ADD_SEAL_FROM_PATH');
  let emb = -99;
  try { emb = await p.EmbedSignatures(); } catch (e) { emb = 'ERR:' + e; }
  try { await window.__app.refreshSeals(); } catch (e) {}
  return JSON.stringify({ add: r, emb });
})()`);

const getBytesB64 = () => page.eval(`(async () => {
  const data = await window.OFD_Plugin.GetDocumentData();
  const u8 = new Uint8Array(data);
  let s = '';
  const CH = 0x8000;
  for (let i = 0; i < u8.length; i += CH) {
    s += String.fromCharCode.apply(null, u8.subarray(i, Math.min(i + CH, u8.length)));
  }
  return btoa(s);
})()`);

const listSeals = () => page.eval(`JSON.stringify(window.__app.state.seals.map(s => ({
  id: s.id, page: s.page, x: s.x, y: s.y, w: s.w, h: s.h
})))`);

const rightClickAt = (pageIdx, ptX, ptY) => page.eval(`(() => {
  const c = document.querySelector('#screen canvas[data-page="${pageIdx}"]');
  if (!c) return 'no canvas';
  const r = c.getBoundingClientRect();
  c.dispatchEvent(new MouseEvent('contextmenu', {
    bubbles: true, cancelable: true, button: 2,
    clientX: r.left + ${ptX} * (r.width / 595.3),
    clientY: r.top + ${ptY} * (r.height / 841.9)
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

async function verifySeal(seals, idx) {
  await closeOverlays();
  await sleep(150);
  const s = seals[idx];
  await rightClickAt(s.page ?? 0, s.x + s.w / 2, s.y + s.h / 2);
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

/* 从 PDF 字节里读 signatureAlgorithm / digest 的 OID，确认确实是 SM2
 *
 * ⚠️ 不要在 `/Contents` 之后找第一个 `<` —— 签名字典里 `/Contents` 是
 * **间接引用**（`/Contents 9 0 R`），第一个 `<` 会跑到下一个对象的 `<<`，
 * 取到的 hex 是垃圾。直接全文搜 DER 字节最稳（`/Contents` 的 hex 串
 * 本来就是 DER 的十六进制展开，OID 原样在里面）。 */
const readSigAlg = (buf) => {
  const OIDS = {
    'sm2-with-sm3': [0x06, 0x08, 0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x83, 0x75],
    'sm3': [0x06, 0x08, 0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x83, 0x11],
    'sha256': [0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
  };
  const latin = buf.toString('latin1');
  // 两种形态都认：DER 裸字节（未压缩对象流）与 hex 串（/Contents<...>）
  const hexAll = latin.replace(/[^0-9a-fA-F]/g, '').toLowerCase();
  const found = [];
  for (const [k, v] of Object.entries(OIDS)) {
    const der = Buffer.from(v);
    const hexStr = der.toString('hex');
    if (buf.indexOf(der) >= 0 || hexAll.indexOf(hexStr) >= 0) found.push(k);
  }
  return found;
};

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  /* ── A. SM2 签名 PDF 能验过 ── */
  section('A. SM2 签名的 PDF 必须验过（不是"不报错"，是"报有效"）');
  await loadPdf('test_helvetica.pdf', 'sm2_base.pdf');
  const r1 = JSON.parse(await addSealAt(25000, 40000));
  check('A0 落章 + 嵌入成功', r1.add > 0 && r1.emb >= 1, `AddSeal=${r1.add}, Embed=${r1.emb}`);

  const b1 = Buffer.from(await getBytesB64(), 'base64');
  writeFileSync(`${TMP}/sm2_signed.pdf`, b1);
  const algs = readSigAlg(b1);
  lines.push('  · 签名容器里的 OID: ' + (algs || []).join(', '));
  check('A1 签名算法确实是 SM2（sm2-with-sm3）', (algs || []).includes('sm2-with-sm3'));
  check('A2 摘要确实是 SM3', (algs || []).includes('sm3'));

  const sealsA = JSON.parse(await listSeals());
  if (sealsA.length === 0) throw new Error('A 段落章失败');
  const vA = await verifySeal(sealsA, 0);
  lines.push('  · 弹窗: ' + vA.text.replace(/\s+/g, ' ').slice(0, 240));
  check('A3 SM2 验签通过 —— 主结论是「签名有效」', vA.text.includes('签名有效'));
  check('A4 不是「签名无效」', !vA.text.includes('签名无效'));
  check('A5 不是「暂不支持」', !vA.text.includes('暂不支持') && !vA.text.includes('无法验签'));

  /* ── B. 篡改签名值 → 必须报「签名无效」（证明真在算） ── */
  section('B. 篡改 SM2 签名值 → 必须报「签名无效」（证明算法真在算）');
  const s1 = b1.toString('latin1');
  const ci = s1.indexOf('/Contents');
  const lp = s1.indexOf('<', ci);
  const rp = s1.indexOf('>', lp);
  const hexStr = s1.slice(lp + 1, rp);
  // 在签名值尾部区域翻一位：签名值在 DER 最后，往前留足余量避开证书
  const flipAt = hexStr.length - 40;
  const origCh = hexStr[flipAt];
  const newCh = origCh === '0' ? '1' : '0';
  const badHex = hexStr.slice(0, flipAt) + newCh + hexStr.slice(flipAt + 1);
  const bad = Buffer.from(s1.slice(0, lp + 1) + badHex + s1.slice(rp), 'latin1');
  writeFileSync(`${TMP}/sm2_badsig.pdf`, bad);
  check('B0 篡改未破坏文件长度', bad.length === b1.length, `${b1.length} → ${bad.length}`);

  await loadPdf('.tmp/sm2_badsig.pdf', 'sm2_badsig.pdf');
  const sealsB = JSON.parse(await listSeals());
  if (sealsB.length === 0) throw new Error('B 段载入篡改件后无章可验');
  const vB = await verifySeal(sealsB, sealsB.length - 1);
  lines.push('  · 弹窗: ' + vB.text.replace(/\s+/g, ' ').slice(0, 240));
  check('B1 篡改后报「签名无效」', vB.text.includes('签名无效'));
  check('B2 不是「暂不支持」（算法确实跑到了）',
    !vB.text.includes('暂不支持') && !vB.text.includes('暂不支持该签名算法'));

  /* ── C. 算法分派：ECDSA 不得被误报为「签名无效」 ── */
  section('C. 签名算法按 signatureAlgorithm 分派，不按摘要');
  // 静态检查：直接读源码，确认分派用的是 classify_sig_alg 而不是摘要 if-else
  const src = readFileSync(`${ROOT}/src/pdf_verify.rs`, 'utf8');
  check('C1 存在 SigAlg 枚举（Rsa/Sm2/Ecdsa/Unknown）',
    /enum SigAlg[\s\S]{0,300}?Rsa[\s\S]{0,200}?Sm2[\s\S]{0,200}?Ecdsa[\s\S]{0,200}?Unknown/.test(src));
  check('C2 分派走 classify_sig_alg(sig_alg_oid, digest_oid)',
    /classify_sig_alg\s*\(\s*sig_alg_oid\s*,\s*digest_oid\s*\)/.test(src));
  check('C3 ECDSA 分支置 signature_checked = false（不判无效）',
    /SigAlg::Ecdsa\s*=>[\s\S]{0,200}?signature_checked\s*=\s*false/.test(src));
  check('C4 不再用「digest_oid == OID_SM3 就验 SM2」的旧分派',
    !/else if digest_oid == OID_SM3 \{[\s\S]{0,120}?sm2_point_from_spki/.test(src));
  check('C5 sm2_point_from_spki 校验 sm2p256v1 曲线 OID',
    /fn sm2_point_from_spki[\s\S]{0,900}?OID_SM2_CURVE/.test(src));
  check('C6 定义了 SM2 曲线 OID 常量 1.2.156.10197.1.301',
    /OID_SM2_CURVE[\s\S]{0,120}?0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x82, 0x2d/.test(src));

  /* ── D. ByteRange 结构合法性 ── */
  section('D. ByteRange 结构校验（防"文件头没人签"）');
  check('D1 extract_content 要求 o1 == 0',
    /fn extract_content[\s\S]{0,1200}?if o1 != 0 \{/.test(src));
  check('D2 extract_content 拒绝两段反向重叠（b1 > a2）',
    /fn extract_content[\s\S]{0,1400}?if b1 > a2 \{/.test(src));
  check('D3 extract_content 不要求 o2+l2 == 文件长度（否则非末签全废）',
    !/fn extract_content[\s\S]{0,1500}?b2\s*!=\s*pdf\.len\(\)/.test(src));

} catch (e) {
  lines.push(`\n!!! 异常: ${e && e.stack || e}`);
  fail++;
} finally {
  lines.push('');
  if (errs.length) {
    lines.push('页面异常:');
    for (const e of errs.slice(0, 6)) lines.push('  ' + e);
  }
  lines.push(`\n结果: ${pass} 通过 / ${fail} 失败`);
  console.log(lines.join('\n'));
  try { browser.close(); } catch {}
  process.exit(fail === 0 ? 0 : 1);
}
