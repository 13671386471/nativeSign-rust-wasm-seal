/* 测长数据 SM2 签名：11166 字节 vs 短数据 */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('sm2len'), port: 9593 });
const page = await browser.newPage();
const lines = [];
try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__wasmModule').catch(() => false)),
    { timeout: 60000, label: 'wasm' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);

  // 测多个长度，找拐点
  const sizes = [15, 63, 64, 65, 127, 128, 129, 1000, 2007, 4096, 8192, 10452, 11166, 20000];
  const r = await page.eval(`(() => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const toB64 = (u8) => { let s=''; const CH=0x8000; for (let i=0;i<u8.length;i+=CH) s += String.fromCharCode.apply(null, u8.subarray(i,i+CH)); return btoa(s); };
    const out = [];
    for (const n of ${JSON.stringify(sizes)}) {
      // 确定性填充，便于复现
      const d = new Uint8Array(n);
      for (let i = 0; i < n; i++) d[i] = (i * 37 + 11) & 0xFF;
      let sig = null, err = null, ver = null;
      try {
        sig = m.sm2_sign(d, new Uint8Array(0));
        ver = m.sm2_verify(d, sig, new Uint8Array(0));
      } catch (e) { err = String(e); }
      out.push({ n, sigLen: sig ? sig.length : 0, sig: sig ? toB64(sig) : null, ver, err, data: toB64(d) });
    }
    return out;
  })()`);

  execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${CERT_DIR}/sm2.crt.der`,
    '-pubkey', '-noout', '-out', `${OUT}/len-pub.pem`]);

  lines.push('len      sigLen  内部验  OpenSSL验');
  for (const it of r) {
    if (!it.sig) { lines.push(`${String(it.n).padEnd(8)} ${it.err || 'FAIL'}`); continue; }
    const dp = `${OUT}/len-d-${it.n}.bin`, sp = `${OUT}/len-s-${it.n}.bin`;
    writeFileSync(dp, Buffer.from(it.data, 'base64'));
    writeFileSync(sp, Buffer.from(it.sig, 'base64'));
    let ov = 'FAIL';
    try {
      const o = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/len-pub.pem`,
        '-signature', sp, '-sigopt', 'distid:1234567812345678', dp],
        { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
      ov = /Verified OK/.test(o) ? 'OK' : 'FAIL';
    } catch (e) { ov = 'FAIL'; }
    lines.push(`${String(it.n).padEnd(8)} ${String(it.sigLen).padEnd(7)} ${String(it.ver).padEnd(7)} ${ov}`);
  }

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
