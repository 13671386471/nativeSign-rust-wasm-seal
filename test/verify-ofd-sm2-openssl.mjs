/* =============================================================================
 * verify-ofd-sm2-openssl.mjs — OFD 签章的 SES_Signature 用 OpenSSL 独立复验
 * -----------------------------------------------------------------------------
 * ## 为什么要做这一步
 *
 * `tools/verify_ofd_sign_xml.py` 只核对**XML 结构**（GB/T 33190）。
 * 结构对 ≠ 签名有效。`SignedValue.dat` 里到底装的是什么东西、
 * 那几十字节签名值是否真能对上证书公钥，只有拿 OpenSSL 重算才能证明。
 *
 * ## 关键变更（P0-4）：不要再按 PKCS#7 解析
 *
 * `GM/T 0099-2020` 7.2.2：签名类型 `Type="Seal"` 时，签名值必须遵循
 * GB/T 38540-2020，即 `SES_Signature`，**不能是 PKCS#7 ContentInfo**。
 *
 * 因此本脚本按 `GM/T 0031` V4 结构解析：
 * ```
 * SES_Signature ::= SEQUENCE { tbsSign, certificate OCTET STRING,
 *                              signatureAlgorithm OID, signData BIT STRING }
 * TBS_Sign     ::= SEQUENCE { version INTEGER(4), eseal SESeal,
 *                             timeInfo GeneralizedTime, dataHash BIT STRING,
 *                             propertyInfo IA5String }
 * SESeal       ::= SEQUENCE { esealInfo, cert OCTET STRING,
 *                             signatureAlgorithm OID, signData BIT STRING }
 * ```
 *
 * ## 断言分组
 *
 *   A. 顶层 4 项结构 + 各字段 tag
 *   B. TBS_Sign V4 五字段类型
 *   C. SES_Header 固定值（id="ES", version=4）
 *   D. 内嵌证书 ASN1 OID = SM2（不是 prime256v1）
 *   E. dataHash == SM3(Signature.xml)
 *   F. 包内 Seal.esl 与 TBS_Sign.eseal 字节一致（防"算两次"回归）
 *   G. OpenSSL 验 SES_Signature.signData / SESeal.signData → Verified OK
 *   H. 反证：不带 distid 应失败（证明 Z 值确实参与）
 *   I. r/s 的 INTEGER 符合 DER 最小长度规则（防"前导零"回归）
 *
 * 运行：node test/verify-ofd-sm2-openssl.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 最新
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, readFileSync, existsSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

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

// ---------------------------------------------------------------------------
// 纯 JS 的 DER 解析 —— 刻意不复用 Rust 任何代码，独立实现才叫"外部验证"
// ---------------------------------------------------------------------------

function tlv(buf, pos) {
  const tag = buf[pos];
  const first = buf[pos + 1];
  let len, hdr;
  if (first < 0x80) { len = first; hdr = 2; }
  else if (first === 0x81) { len = buf[pos + 2]; hdr = 3; }
  else if (first === 0x82) { len = (buf[pos + 2] << 8) | buf[pos + 3]; hdr = 4; }
  else if (first === 0x83) { len = (buf[pos + 2] << 16) | (buf[pos + 3] << 8) | buf[pos + 4]; hdr = 5; }
  else if (first === 0x84) {
    len = ((buf[pos + 2] << 24) | (buf[pos + 3] << 16) | (buf[pos + 4] << 8) | buf[pos + 5]) >>> 0;
    hdr = 6;
  } else throw new Error('bad DER len @' + pos + ' 0x' + first.toString(16));
  return { contentStart: pos + hdr, total: hdr + len, len, tag, offset: pos };
}

/** 顺序遍历同级 TLV（total<=0 立即中断，防死循环） */
function walk(buf, start, end) {
  const out = [];
  let pos = start;
  while (pos < end) {
    const t = tlv(buf, pos);
    if (t.total <= 0) break;
    out.push(t);
    pos += t.total;
  }
  return out;
}

const derBytes = (buf, t) => buf.subarray(t.offset, t.offset + t.total);
const content = (buf, t) => buf.subarray(t.contentStart, t.contentStart + t.len);

function decodeOid(raw) {
  if (!raw.length) return '';
  const parts = [Math.floor(raw[0] / 40), raw[0] % 40];
  let v = 0;
  for (let i = 1; i < raw.length; i++) {
    v = (v << 7) | (raw[i] & 0x7f);
    if (!(raw[i] & 0x80)) { parts.push(v); v = 0; }
  }
  return parts.join('.');
}

const decodeInt = (raw) => {
  let v = 0;
  for (const b of raw) v = (v << 8) | b;
  return v;
};

/** 解析 SES_Signature（GM/T 0031 V4） */
function parseSes(der) {
  const root = tlv(der, 0);
  if (root.tag !== 0x30) throw new Error('顶层不是 SEQUENCE');
  const kids = walk(der, root.contentStart, root.contentStart + root.len);
  if (kids.length !== 4) {
    throw new Error(`SES_Signature 应为 4 项，实际 ${kids.length} 项`);
  }
  if (kids[1].tag === 0xa0) {
    throw new Error(
      '第二项是 [0] —— 这是 PKCS#7 ContentInfo，不是 SES_Signature。' +
      'GM/T 0099-2020 7.2.2 要求 Type="Seal" 时必须用 SES_Signature'
    );
  }

  const [tbsT, certT, algT, sigT] = kids;
  const sigContent = content(der, sigT);

  const r = {
    tbsDer: derBytes(der, tbsT),
    certDer: content(der, certT),
    sigAlgorithm: decodeOid(content(der, algT)),
    sigUnusedBits: sigContent[0],
    signature: sigContent.subarray(1),
    types: { cert: certT.tag, alg: algT.tag, sig: sigT.tag },
  };

  // ---- TBS_Sign ----
  const tbsKids = walk(der, tbsT.contentStart, tbsT.contentStart + tbsT.len);
  if (tbsKids.length !== 5) {
    throw new Error(`TBS_Sign 应为 5 项，实际 ${tbsKids.length} 项`);
  }
  const [verT, esealT, timeT, hashT, propT] = tbsKids;
  r.tbsVersion = decodeInt(content(der, verT));
  r.tbsTags = {
    version: verT.tag, eseal: esealT.tag, timeInfo: timeT.tag,
    dataHash: hashT.tag, propertyInfo: propT.tag,
  };
  r.timeInfo = content(der, timeT).toString('ascii');
  r.dataHash = content(der, hashT).subarray(1);
  r.propertyInfo = content(der, propT).toString('ascii');
  r.esealDer = derBytes(der, esealT);

  // ---- SESeal ----
  const sealKids = walk(der, esealT.contentStart, esealT.contentStart + esealT.len);
  if (sealKids.length !== 4) {
    throw new Error(`SESeal 应为 4 项，实际 ${sealKids.length} 项`);
  }
  const [infoT, sealCertT, sealAlgT, sealSigT] = sealKids;
  r.esealInfoDer = derBytes(der, infoT);
  r.esealCertDer = content(der, sealCertT);
  r.esealAlgorithm = decodeOid(content(der, sealAlgT));
  r.esealSignature = content(der, sealSigT).subarray(1);

  // ---- SES_Seal_Info ----
  const infoKids = walk(der, infoT.contentStart, infoT.contentStart + infoT.len);
  const hdrKids = walk(der, infoKids[0].contentStart, infoKids[0].contentStart + infoKids[0].len);
  r.headerId = content(der, hdrKids[0]).toString('ascii');
  r.headerVersion = decodeInt(content(der, hdrKids[1]));
  r.headerVid = content(der, hdrKids[2]).toString('ascii');
  r.esId = content(der, infoKids[1]).toString('ascii');

  const propKids = walk(der, infoKids[2].contentStart, infoKids[2].contentStart + infoKids[2].len);
  r.sealType = decodeInt(content(der, propKids[0]));
  r.sealName = content(der, propKids[1]).toString('utf8');

  return r;
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('ofdsm2openssl'), port: 9574 });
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

  lines.push('【注入真 SM2 证书】');
  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);
  check('证书文件存在', existsSync(`${CERT_DIR}/sm2.crt.der`));
  check('私钥文件存在', existsSync(`${CERT_DIR}/sm2.key.der`));

  const injected = await page.eval(`(() => {
    try {
      window.__wasmModule.set_sign_cert('sm2', '${certB64}', '${keyB64}');
      return 'ok';
    } catch (e) { return 'ERR: ' + (e && e.message ? e.message : e); }
  })()`);
  check('set_sign_cert 注入成功', injected === 'ok', injected);

  lines.push('\n【落章并取已签字节】');
  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#18A058';
    x.beginPath(); x.arc(120, 120, 110, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 40px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('SM2', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('SM2验证章', '${sealB64}', '测试', 'sm2');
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
  await sleep(2200);

  const signedB64 = await page.eval(`(async () => {
    const d = await window.OFD_Plugin.GetDocumentData();
    const u8 = new Uint8Array(d);
    let s = ''; const CH = 0x8000;
    for (let i = 0; i < u8.length; i += CH) s += String.fromCharCode.apply(null, u8.subarray(i, i + CH));
    return btoa(s);
  })()`);

  const ofdPath = `${OUT}/verify-ofd-sm2-openssl.ofd`;
  writeFileSync(ofdPath, Buffer.from(signedB64, 'base64'));
  lines.push(`  · 已签产物 ${ofdPath}`);

  // ---------- 抽包内文件 ----------
  //
  // 交给 python 一次做完「定位 + 抽取」，Node 只拿结果 ——
  // 不要用 `python -c "print('\n'.join(...))"`：反斜杠经 shell/execFile
  // 两层转义会变成真换行，`split('\n')` 切不出条目。
  const SV = `${OUT}/sm2-sv.dat`;
  const ESL = `${OUT}/sm2-seal.esl`;
  const SIGXML = `${OUT}/sm2-signature.xml`;
  let svOk = false;
  try {
    const py = [
      `import zipfile,sys`,
      `z=zipfile.ZipFile(sys.argv[1])`,
      `names=z.namelist()`,
      `sv=[n for n in names if n.endswith('SignedValue.dat')]`,
      `if not sv: print('NOSV'); sys.exit(0)`,
      `open(sys.argv[2],'wb').write(z.read(sv[0]))`,
      `esl=[n for n in names if n.endswith('Seal.esl')]`,
      `if esl: open(sys.argv[3],'wb').write(z.read(esl[0]))`,
      `sx=[n for n in names if n.endswith('/Signature.xml')]`,
      `if sx: open(sys.argv[4],'wb').write(z.read(sx[0]))`,
      `print(sv[0])`,
    ].join('\n');
    execFileSync('python', ['-c', py, ofdPath, SV, ESL, SIGXML], { encoding: 'utf8' });
    svOk = existsSync(SV) && readFileSync(SV).length > 0;
  } catch (e) {
    lines.push('  · python 抽取失败: ' + (e.message || e));
  }
  check('产物含 SignedValue.dat', svOk, svOk ? `${readFileSync(SV).length} bytes` : '未找到');

  if (svOk) {
    const der = readFileSync(SV);
    let ses = null;
    try {
      ses = parseSes(der);
    } catch (e) {
      check('SignedValue.dat 是 SES_Signature', false, e.message);
    }

    if (ses) {
      lines.push(`  · SES_Signature ${der.length}B, tbsSign ${ses.tbsDer.length}B, signData ${ses.signature.length}B`);

      lines.push('\n【A. 顶层结构（4 项）】');
      check('certificate 是 OCTET STRING (0x04)', ses.types.cert === 0x04, '0x' + ses.types.cert.toString(16));
      check('signatureAlgorithm 是 OID (0x06)', ses.types.alg === 0x06, '0x' + ses.types.alg.toString(16));
      check('signData 是 BIT STRING (0x03)', ses.types.sig === 0x03, '0x' + ses.types.sig.toString(16));
      check('signData unused-bits == 0', ses.sigUnusedBits === 0, String(ses.sigUnusedBits));
      check('signatureAlgorithm == SM2-with-SM3', ses.sigAlgorithm === '1.2.156.10197.1.501', ses.sigAlgorithm);

      lines.push('\n【B. TBS_Sign V4 字段】');
      check('version == 4', ses.tbsVersion === 4, String(ses.tbsVersion));
      check('eseal 是 SEQUENCE (0x30)', ses.tbsTags.eseal === 0x30, '0x' + ses.tbsTags.eseal.toString(16));
      check('timeInfo 是 GeneralizedTime (0x18)', ses.tbsTags.timeInfo === 0x18, '0x' + ses.tbsTags.timeInfo.toString(16));
      check('dataHash 是 BIT STRING (0x03)', ses.tbsTags.dataHash === 0x03, '0x' + ses.tbsTags.dataHash.toString(16));
      check('propertyInfo 是 IA5String (0x16)', ses.tbsTags.propertyInfo === 0x16, '0x' + ses.tbsTags.propertyInfo.toString(16));
      check('propertyInfo 指向 Signature.xml', /Signature\.xml$/.test(ses.propertyInfo), ses.propertyInfo);
      check('timeInfo 是 14 位 + Z（无 ISO 分隔符）', /^\d{14}Z$/.test(ses.timeInfo), ses.timeInfo);
      lines.push(`  · timeInfo = ${ses.timeInfo}`);
      lines.push(`  · 印章名称 = ${ses.sealName}`);
      lines.push(`  · 印章类型 = ${ses.sealType}`);

      lines.push('\n【C. SES_Header 固定值】');
      check('SES_Header.id == "ES"', ses.headerId === 'ES', JSON.stringify(ses.headerId));
      check('SES_Header.version == 4', ses.headerVersion === 4, String(ses.headerVersion));
      lines.push(`  · vid  = ${ses.headerVid}`);
      lines.push(`  · esID = ${ses.esId}`);

      lines.push('\n【D. 内嵌证书】');
      writeFileSync(`${OUT}/sm2-embedded.crt.der`, ses.certDer);
      let certText = '';
      try {
        certText = execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${OUT}/sm2-embedded.crt.der`, '-noout', '-text'],
          { encoding: 'utf8' });
      } catch (e) { certText = 'ERR: ' + e.message; }
      check('内嵌证书 ASN1 OID = SM2', /ASN1 OID:\s*SM2/.test(certText),
        (/ASN1 OID:\s*(\S+)/.exec(certText) || [, '?'])[1]);
      check('内嵌证书不是 prime256v1', !/prime256v1/.test(certText));
      check('SESeal.cert 与 certificate 字节一致',
        Buffer.compare(Buffer.from(ses.certDer), Buffer.from(ses.esealCertDer)) === 0);

      lines.push('\n【E. dataHash == SM3(Signature.xml)】');
      let signXmlSha = '';
      if (existsSync(SIGXML)) {
        signXmlSha = execFileSync('python', ['-c',
          `import hashlib,sys\nprint(hashlib.new('sm3',open(sys.argv[1],'rb').read()).hexdigest().upper())`,
          SIGXML], { encoding: 'utf8' }).trim();
      }
      const mdHex = Buffer.from(ses.dataHash).toString('hex').toUpperCase();
      check('dataHash == SM3(Signature.xml)', !!signXmlSha && mdHex === signXmlSha,
        `decl=${mdHex.slice(0, 24)}… calc=${(signXmlSha || '?').slice(0, 24)}…`);

      lines.push('\n【F. 包内 Seal.esl 与 TBS_Sign.eseal 必须字节一致】');
      //
      // ⚠️ 回归防线：`SESeal` 内含 SM2 签名（随机 k），
      // 若 `build_mock_ses_seal()` 被算两次，两份字节必然不同 ——
      // 那正是本轮修掉的 P0 bug（实测 11074 vs 11073 字节，r/s 完全不同）。
      if (existsSync(ESL)) {
        const eslBytes = readFileSync(ESL);
        const same = Buffer.compare(eslBytes, Buffer.from(ses.esealDer)) === 0;
        check('Seal.esl == TBS_Sign.eseal', same,
          same ? `${eslBytes.length} bytes 一致`
               : `包内 ${eslBytes.length}B / 内嵌 ${ses.esealDer.length}B`);
      } else {
        check('包内含 Seal.esl', false);
      }

      lines.push('\n【G. OpenSSL 独立验签】');
      writeFileSync(`${OUT}/sm2-tbs.der`, ses.tbsDer);
      writeFileSync(`${OUT}/sm2-sig.der`, ses.signature);
      writeFileSync(`${OUT}/sm2-esealinfo.der`, ses.esealInfoDer);
      writeFileSync(`${OUT}/sm2-esealsig.der`, ses.esealSignature);
      execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${OUT}/sm2-embedded.crt.der`,
        '-pubkey', '-noout', '-out', `${OUT}/sm2-embedded.pub.pem`]);

      // ## SM2 必须显式带 `distid`
      //
      // SM2 签的是 `SM3(Z ‖ M)` 不是 `SM3(M)`：
      //   Z = SM3(ENTL ‖ ID ‖ a ‖ b ‖ Gx ‖ Gy ‖ Px ‖ Py)
      // 其中 ID 默认 `1234567812345678`（GM/T 0003-2012 推荐值）。
      // OpenSSL 的 `dgst -sm3` **默认不注入 distid**，算出来是纯 SM3(M)，
      // 与签名对象差一个 Z 前缀 → 必然 `SM2 digest_verify_final` 失败。
      // 这条坑极易被误判成"签名算法实现错了"，实际签名完全正确。
      const DIST_ID = '1234567812345678';

      const tryVerify = (dataFile, sigFile) => {
        try {
          const o = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/sm2-embedded.pub.pem`,
            '-signature', sigFile, '-sigopt', `distid:${DIST_ID}`, dataFile],
            { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
          return /Verified OK/.test(o);
        } catch (e) { return false; }
      };

      check('OpenSSL 验 SES_Signature.signData 对 TBS_Sign',
        tryVerify(`${OUT}/sm2-tbs.der`, `${OUT}/sm2-sig.der`));
      check('OpenSSL 验 SESeal.signData 对 esealInfo',
        tryVerify(`${OUT}/sm2-esealinfo.der`, `${OUT}/sm2-esealsig.der`));

      lines.push('\n【H. 反证：不带 distid 应失败】');
      let noIdOk = false;
      try {
        const o = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/sm2-embedded.pub.pem`,
          '-signature', `${OUT}/sm2-sig.der`, `${OUT}/sm2-tbs.der`],
          { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
        noIdOk = /Verified OK/.test(o);
      } catch (e) { noIdOk = false; }
      check('不带 distid 验签失败（证明 Z 值参与）', !noIdOk,
        noIdOk ? '意外通过，说明签名对象不含 Z 前缀' : '按预期失败');

      lines.push('\n【I. r/s 的 INTEGER 符合 DER 最小长度规则】');
      //
      // ⚠️ 本轮修掉的第二个 P0 bug：`der::integer_bytes()` 没剥多余前导 0x00。
      // SM2 的 r/s 定长 32 字节、高位常为 0 → 编码出 `02 20 00 13 f1 …`，
      // OpenSSL 严格拒绝，而 Rust 侧 `sm2_sig_der_to_raw` 会把前导零吞掉
      // 照样验过 —— 典型的"自己全绿、第三方全红"，且极难定位。
      const sigRaw = Buffer.from(ses.signature);
      const sigRoot = tlv(sigRaw, 0);
      const sigKids = walk(sigRaw, sigRoot.contentStart, sigRoot.contentStart + sigRoot.len);
      let minimalOk = sigKids.length === 2 && sigKids.every(k => k.tag === 0x02);
      for (const k of sigKids) {
        const v = content(sigRaw, k);
        // DER：首字节是 0x00 时，次字节最高位必须为 1（否则是冗余前导零）
        if (v.length > 1 && v[0] === 0x00 && !(v[1] & 0x80)) minimalOk = false;
      }
      check('r/s 无冗余前导零', minimalOk,
        sigKids.map(k => `${content(sigRaw, k).length}B`).join(' / '));
    }
  }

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
