/* =============================================================================
 * verify-pathA-cert.mjs — 路径 A：注入真实 SM2 自签证书，验证签名算法正确性
 * -----------------------------------------------------------------------------
 * ## 分工
 *
 *   本脚本只做「浏览器里注入证书 + 落章 + 导出字节」，
 *   验签交给 `tools/verify_pkcs7_sm2.py`（外部 OpenSSL 独立验，不自我验证）。
 *
 * ## 为什么这样分
 *
 *   我方 Rust 代码自己签、自己验 = 自证，说明不了算法对不对。
 *   必须用外部 OpenSSL 拿证书公钥验，才是硬证据。
 *   而 DER 走位解析放在 Python 里比在 Node 模板字符串里写正则可靠得多
 *   （模板字符串还要二次转义反斜杠，极易出错，第一版就栽在这）。
 *
 * 运行：node test/verify-pathA-cert.mjs
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const PATH_A = `${OUT}/pathA`;
const PY = 'C:/Users/tempuser1/.workbuddy/binaries/python/versions/3.13.12/python.exe';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  ✓ ${n}${d ? ' — ' + d : ''}`); }
  else { fail++; lines.push(`  ✗ ${n}${d ? ' — ' + d : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const certB64 = readFileSync(`${PATH_A}/sm2_cert.b64`, 'utf8').trim();
const keyB64 = readFileSync(`${PATH_A}/sm2_key.b64`, 'utf8').trim();

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('pathA'), port: 9591 });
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

  // ============================================================
  // 1. 注入 SM2 证书
  // ============================================================
  section('注入 SM2 自签证书');
  const inject = await page.eval(`(() => {
    try {
      const fn = window.__wasmModule && window.__wasmModule.set_sign_cert;
      if (!fn) return JSON.stringify({ ok: false, err: 'set_sign_cert 未暴露' });
      fn('sm2', '${certB64}', '${keyB64}');
      const pub = window.__wasmModule.get_sm2_pubkey();
      const hex = Array.from(new Uint8Array(pub))
        .map(b => b.toString(16).padStart(2, '0')).join('');
      return JSON.stringify({ ok: true, pub: hex });
    } catch (e) { return JSON.stringify({ ok: false, err: String(e) }); }
  })()`);
  const inj = JSON.parse(inject);
  check('set_sign_cert 调用成功', inj.ok, inj.err || 'ok');
  lines.push('  · WASM 公钥 = ' + String(inj.pub || '').slice(0, 40) + '...');
  check('公钥为 65 字节且 04 开头',
    typeof inj.pub === 'string' && inj.pub.length === 130 && inj.pub.startsWith('04'),
    'len=' + String(inj.pub || '').length);

  // 与证书里的公钥比对
  let certPubHex = '';
  try {
    const pem = execFileSync('openssl', ['x509', '-in', `${PATH_A}/sm2.crt.der`,
      '-inform', 'DER', '-pubkey', '-noout'], { encoding: 'utf8' });
    const der = execFileSync('openssl', ['ec', '-pubin', '-outform', 'DER'], { input: pem });
    certPubHex = der.subarray(der.length - 65).toString('hex');
  } catch (e) {
    lines.push('  · 提取证书公钥失败: ' + e.message.slice(0, 100));
  }
  if (certPubHex) {
    lines.push('  · 证书公钥   = ' + certPubHex.slice(0, 40) + '...');
    const same = String(inj.pub || '').toLowerCase() === certPubHex.toLowerCase();
    check('WASM 公钥 == 证书公钥（配对正确）', same, same ? '一致' : '不一致');
  }

  // ============================================================
  // 2. OFD 落章
  // ============================================================
  section('OFD 落章');
  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#7B2FBE';
    x.beginPath(); x.arc(120, 120, 110, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 42px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('路径A', 120, 124);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('路径A测试章', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch('/sample.ofd')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'sample.ofd', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
  })()`);
  await sleep(700);

  await page.eval(`(async () => {
    window.__app.state.selecting = true;
    document.getElementById('pickbar')?.classList.add('show');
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
      clientX: r.left + r.width * 0.55, clientY: r.top + r.height * 0.55
    }));
    return 1;
  })()`);
  await sleep(2500);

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
  writeFileSync(`${OUT}/verify-pathA-signed.ofd`, Buffer.from(b64, 'base64'));
  lines.push(`  · 已签产物 ${Buffer.from(b64, 'base64').length} bytes`);

} catch (e) {
  fail++;
  lines.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}

// ============================================================
// 3. 外部独立验签（浏览器已关，纯 Python + OpenSSL）
// ============================================================
const ofdPath = `${OUT}/verify-pathA-signed.ofd`;

section('L1 结构自洽（CheckValue vs 实际摘要）');
try {
  const py = [
    'import zipfile, hashlib, base64, re',
    `z = zipfile.ZipFile(r'${ofdPath}')`,
    `sign = z.read('Doc_0/Signs/Sign_0/Sign_0.xml').decode()`,
    `doc = z.read('Doc_0/Document.xml')`,
    'decl = {}',
    "for m in re.finditer(r'FileRef=\"([^\"]+)\"[^>]*>\\s*<(?:ofd:)?CheckValue>([^<]+)<', sign):",
    '    decl[m.group(1)] = m.group(2)',
    "actual = base64.b64encode(hashlib.new('sm3', doc).digest()).decode()",
    "d = decl.get('../../Document.xml')",
    "print('DECL ' + str(d))",
    "print('ACT  ' + actual)",
    "print('OK' if d == actual else 'MISMATCH')",
  ].join('\n');
  const r = execFileSync(PY, ['-c', py], { encoding: 'utf8' }).trim();
  r.split('\n').forEach(l => lines.push('  · ' + l));
  const ok = r.split('\n').some(l => l.trim() === 'OK');
  check('CheckValue 与实际 Document.xml 摘要一致', ok, ok ? '一致' : '不一致');
} catch (e) {
  check('CheckValue 校验', false, String(e.message).slice(0, 120));
}

section('L2 外部 OpenSSL 独立验签');
try {
  const out = execFileSync(PY, [
    'D:/workspace/self/rust-wasm-seal/tools/verify_pkcs7_sm2.py',
    ofdPath, `${PATH_A}/sm2.crt.der`,
  ], { encoding: 'utf8', timeout: 60000 });
  out.trim().split('\n').forEach(l => lines.push('  ' + l));
  check('OpenSSL 验签通过', /✅/.test(out), /✅/.test(out) ? 'Signature Verified' : '未通过');
} catch (e) {
  const msg = String((e.stdout || '') + (e.stderr || '') + e.message);
  msg.trim().split('\n').slice(-14).forEach(l => lines.push('  ' + l));
  check('OpenSSL 验签通过', false, '见上方输出');
}

section('运行时健康');
check('无未捕获异常', errs.length === 0, errs.slice(0, 2).join(' | ') || 'clean');

console.log(lines.join('\n'));
console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
process.exit(fail === 0 ? 0 : 1);
