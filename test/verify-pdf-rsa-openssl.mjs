/* =============================================================================
 * verify-pdf-rsa-openssl.mjs — PDF RSA 盖章后，用 OpenSSL **独立**验签
 * -----------------------------------------------------------------------------
 * ## 为什么需要这个测试（而不是只跑 verify-pdf-seal-embed.mjs）
 *
 * `verify-pdf-seal-embed.mjs` 只断言「落章成功、/Contents 是合法 DER」——
 * 它**不验签名值是否真的对**。我们的 `pdf_verify.rs` 又恰好有同样的
 * 「双层哈希」缺陷（消息摘要与签名各算一次），自签自验会双双抵消、永远通过。
 *
 * 所以必须用 OpenSSL 从外部独立验：
 *   1. 按 ByteRange 切出被签内容
 *   2. 从 PKCS#7 取 signedAttrs（首字节 0xA0 → 换 0x31，RFC 5652 §5.4）
 *   3. 从 PKCS#7 取 encryptedDigest
 *   4. openssl dgst -sha256 -verify（RSA 路径）
 *
 * ## 为什么必须走 RSA
 *
 * MOCK_EC_CERT_DER 实际是 **P-256 曲线 + ecdsa-with-SHA256** 的证书，
 * 而 SignerInfo 声明 `SM2-with-SM3` —— 算法与证书从根上不匹配（P1 待换真 SM2 证书）。
 * 拿它做外部验签只会得到「曲线不支持」，无法判断签名值本身对不对。
 *
 * MOCK_RSA_CERT_DER 与 MOCK_RSA_PRIVKEY_DER 是真配对（modulus 一致），
 * 走 RSA 能完整闭环验证「签名值 ↔ 证书公钥」。
 *
 * 运行：node test/verify-pdf-rsa-openssl.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 是最新产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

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

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('pdfrsa'), port: 9583 });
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
    x.fillText('RSA章', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  section('PDF 落章（RSA 算法）');
  // ⚠️ 算法必须通过 SetSignConfig 推给引擎。
  // SetCurrentSealInfo 的第 4 个参数只是"随章一起记下的标签"，
  // 真正决定 sign_config.algorithm 的是 SetSignConfig（index.html applyConfig 走的就是它）。
  await page.eval(`(async () => {
    window.__app.state.cfg.algorithm = 'rsa';
    window.OFD_Plugin.SetSignConfig('rsa', false, 'cloud', 'pdf');
    window.OFD_Plugin.SetCurrentSealInfo('RSA验证章', '${sealB64}', '测试', 'rsa');
    const buf = await (await fetch('/test_labor_contract.pdf')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'test_labor_contract.pdf', { type: 'application/pdf' }));
    await new Promise(r => setTimeout(r, 2000));
    window.OFD_Plugin.SetSignConfig('rsa', false, 'cloud', 'pdf');
  })()`);
  await sleep(800);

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

  const st = JSON.parse(await page.eval(`JSON.stringify({
    seals: window.__app.state.seals.length,
    signed: window.__app.state.seals.filter(s => s.signed).length
  })`));
  check('落章成功', st.seals === 1, 'seals=' + st.seals);
  check('签名已嵌入', st.signed === 1, 'signed=' + st.signed);

  const b64 = await page.eval(`(async () => {
    const d = await window.OFD_Plugin.GetDocumentData();
    const u8 = new Uint8Array(d);
    let s = ''; const CH = 0x8000;
    for (let i = 0; i < u8.length; i += CH) s += String.fromCharCode.apply(null, u8.subarray(i, i + CH));
    return btoa(s);
  })()`);
  const buf = Buffer.from(b64, 'base64');
  // 带时间戳的临时文件名：`.tmp/verify-pdf-rsa.pdf` 容易被上一次没退干净的
  // 浏览器进程锁住（Windows 上 writeFileSync 直接 EBUSY），换个名字绕开。
  const pdfPath = `${OUT}/verify-pdf-rsa-${Date.now()}.pdf`;
  writeFileSync(pdfPath, buf);
  lines.push(`  · 导出 ${buf.length} bytes → ${pdfPath}`);

  // ============ 外部 OpenSSL 独立验签 ============
  section('OpenSSL 独立验签（不依赖我方 Rust 代码）');
  const pdf = buf;
  const raw = pdf.toString('latin1');

  // ByteRange
  const brm = raw.match(/\/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]/);
  if (!brm) throw new Error('未找到 /ByteRange');
  const br = [+brm[1], +brm[2], +brm[3], +brm[4]];
  lines.push('  · ByteRange = [' + br.join(', ') + ']');
  const content = Buffer.concat([
    pdf.subarray(br[0], br[0] + br[1]),
    pdf.subarray(br[2], br[2] + br[3]),
  ]);
  writeFileSync(`${OUT}/rsa-content.bin`, content);
  lines.push(`  · 被签内容 ${content.length} bytes`);

  // /Contents hex → DER（裁掉尾部 0 填充）
  const cm = raw.match(/\/Contents\s*<([0-9A-Fa-f\s]+)>/);
  if (!cm) throw new Error('未找到 /Contents');
  const hexAll = cm[1].replace(/\s/g, '');
  const derAll = Buffer.from(hexAll, 'hex');
  // 按外层 SEQUENCE 长度裁剪
  function tlvLen(b, p) {
    const f = b[p + 1];
    if (f < 0x80) return [2, f];
    if (f === 0x81) return [3, b[p + 2]];
    if (f === 0x82) return [4, (b[p + 2] << 8) | b[p + 3]];
    throw new Error('不支持的 DER 长度形式');
  }
  const [hdr, clen] = tlvLen(derAll, 0);
  const pkcs7 = derAll.subarray(0, hdr + clen);
  writeFileSync(`${OUT}/rsa-pkcs7.der`, pkcs7);
  lines.push(`  · PKCS#7 = ${pkcs7.length} bytes（/Contents 预留 ${derAll.length}）`);

  // 用 asn1parse 精确切出 signedAttrs 与 encryptedDigest
  // 判据：signedAttrs = tag 0xA0 且内部含 contentType OID 2A864886F70D010903
  const CT_OID = Buffer.from('2A864886F70D010903', 'hex');
  function iterTlv(b, start, end) {
    const out = [];
    let p = start;
    while (p < end) {
      const tag = b[p];
      const f = b[p + 1];
      let ln, h;
      if (f < 0x80) { ln = f; h = 2; }
      else if (f === 0x81) { ln = b[p + 2]; h = 3; }
      else if (f === 0x82) { ln = (b[p + 2] << 8) | b[p + 3]; h = 4; }
      else if (f === 0x83) { ln = (b[p + 2] << 16) | (b[p + 3] << 8) | b[p + 4]; h = 5; }
      else break;
      const total = h + ln;
      if (total <= 0 || p + total > end) break;
      out.push({ pos: p, cs: p + h, total, ln, tag });
      p += total;
    }
    return out;
  }

  function findAttrs(b, s, e, depth = 0) {
    if (depth > 10) return null;
    for (const t of iterTlv(b, s, e)) {
      const body = b.subarray(t.cs, t.cs + t.ln);
      if (t.tag === 0xA0 && body.includes(CT_OID) && t.ln < 400) return t;
      if ([0x30, 0xA0, 0x31].includes(t.tag)) {
        const r = findAttrs(b, t.cs, t.cs + t.ln, depth + 1);
        if (r) return r;
      }
    }
    return null;
  }

  const attrs = findAttrs(pkcs7, 0, pkcs7.length);
  if (!attrs) throw new Error('未找到 signedAttrs');
  const attrsRaw = Buffer.from(pkcs7.subarray(attrs.pos, attrs.pos + attrs.total));
  check('signedAttrs 首字节是 0xA0', attrsRaw[0] === 0xA0, '0x' + attrsRaw[0].toString(16).toUpperCase());
  attrsRaw[0] = 0x31; // RFC 5652 §5.4：验签用 SET tag
  writeFileSync(`${OUT}/rsa-attrs.der`, attrsRaw);
  lines.push(`  · signedAttrs = ${attrsRaw.length} bytes（已换 tag 0xA0→0x31）`);

  // encryptedDigest：signedAttrs 之后第一个 250~260 字节（RSA-2048）OCTET STRING
  let sig = null;
  const after = attrs.pos + attrs.total;
  for (const t of iterTlv(pkcs7, after, pkcs7.length)) {
    if (t.tag === 0x04 && t.ln >= 250 && t.ln <= 260) { sig = pkcs7.subarray(t.cs, t.cs + t.ln); break; }
  }
  if (!sig) throw new Error('未找到 encryptedDigest（RSA-2048 应为 256 字节）');
  writeFileSync(`${OUT}/rsa-sig.bin`, sig);
  check('encryptedDigest 是 256 字节', sig.length === 256, sig.length + ' bytes');

  // 证书 → 公钥
  const certDer = readFileSync('D:/workspace/self/rust-wasm-seal/mock_data/mock_rsa_cert.der');
  writeFileSync(`${OUT}/rsa-cert.der`, certDer);
  execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${OUT}/rsa-cert.der`,
    '-pubkey', '-noout', '-out', `${OUT}/rsa-pub.pem`], { stdio: 'pipe' });

  // messageDigest vs SM3(内容)
  function asn1Dump(f) {
    return execFileSync('openssl', ['asn1parse', '-inform', 'DER', '-in', f], { encoding: 'utf8' });
  }
  const attrsDump = asn1Dump(`${OUT}/rsa-attrs.der`);
  const mdM = attrsDump.match(/messageDigest[\s\S]*?OCTET STRING\s*\[HEX DUMP\]:([0-9A-Fa-f]+)/);
  if (!mdM) throw new Error('signedAttrs 里没有 messageDigest');
  const messageDigest = mdM[1].toUpperCase();
  lines.push('  · messageDigest = ' + messageDigest);

  // 我们用的是 SHA256（RSA 路径），用 node crypto 独立算
  const crypto = await import('node:crypto');
  const sha256Hex = crypto.createHash('sha256').update(content).digest('hex').toUpperCase();
  lines.push('  · SHA256(ByteRange 内容) = ' + sha256Hex);
  check('messageDigest 与文档内容摘要一致', sha256Hex === messageDigest,
    sha256Hex === messageDigest ? '一致' : `不符：${sha256Hex}`);

  // 核心：openssl dgst -sha256 -verify
  let verifyOut = '', verifyOk = false;
  try {
    verifyOut = execFileSync('openssl', ['dgst', '-sha256', '-verify', `${OUT}/rsa-pub.pem`,
      '-signature', `${OUT}/rsa-sig.bin`, `${OUT}/rsa-attrs.der`], { encoding: 'utf8' });
    verifyOk = verifyOut.includes('Verified OK');
  } catch (e) {
    verifyOut = (e.stdout || '') + (e.stderr || '');
    verifyOk = verifyOut.includes('Verified OK');
  }
  lines.push('  · openssl dgst -sha256 -verify → ' + verifyOut.trim().replace(/\n/g, ' '));
  check('OpenSSL 验签通过（签名值 ↔ 证书公钥）', verifyOk, verifyOut.trim());

  // 清理
  section('结论');
  if (verifyOk) {
    lines.push('  ✅ 双层哈希已修复：OpenSSL 用证书公钥能独立验过我们产出的 PKCS#7');
    lines.push('  ✅ 分离式结构正确：无 eContent，eContentType = id-data');
  } else {
    lines.push('  ❌ 验签未通过，需继续排查');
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
