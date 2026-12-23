/* 定位 sm2_sign 签名值为什么用随包证书验不过 */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('sm2diag'), port: 9588 });
const page = await browser.newPage();
const lines = [];
try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__wasmModule').catch(() => false)),
    { timeout: 60000, label: 'wasm' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);

  const r = await page.eval(`(async () => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const data = new TextEncoder().encode('hello-sm2-world');
    const sig = m.sm2_sign(data, new Uint8Array(0));
    // 也试直接传私钥
    let sig2 = null, err2 = null;
    try { sig2 = m.sm2_sign(data, new Uint8Array(${JSON.stringify(Array.from(readFileSync(`${CERT_DIR}/sm2.key.der`)))})); }
    catch (e) { err2 = String(e); }
    const ver1 = m.sm2_verify(data, sig, new Uint8Array(0));
    let ver2 = null;
    if (sig2) { try { ver2 = m.sm2_verify(data, sig2, new Uint8Array(0)); } catch (e) {} }
    const toB64 = (u8) => { let s=''; for (const b of u8) s += String.fromCharCode(b); return btoa(s); };
    return {
      sig: toB64(sig), sigLen: sig.length,
      ver1,
      sig2: sig2 ? toB64(sig2) : null, sig2Len: sig2 ? sig2.length : 0, ver2, err2,
      data: toB64(data),
    };
  })()`);

  lines.push(`sm2_sign(len)=${r.sigLen}  sm2_verify(内部)=${r.ver1}`);
  lines.push(`sm2_sign(带私钥) len=${r.sig2Len}  verify=${r.ver2}  err=${r.err2 || 'none'}`);

  writeFileSync(`${OUT}/diag-data.bin`, Buffer.from(r.data, 'base64'));
  writeFileSync(`${OUT}/diag-sig.bin`, Buffer.from(r.sig, 'base64'));
  if (r.sig2) writeFileSync(`${OUT}/diag-sig2.bin`, Buffer.from(r.sig2, 'base64'));

  execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${CERT_DIR}/sm2.crt.der`,
    '-pubkey', '-noout', '-out', `${OUT}/diag-pub.pem`]);

  const tryOpenSSL = (sigFile, label) => {
    try {
      const out = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/diag-pub.pem`,
        '-signature', sigFile, '-sigopt', 'distid:1234567812345678', `${OUT}/diag-data.bin`],
        { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
      lines.push(`${label}: ${/Verified OK/.test(out) ? 'Verified OK' : out.trim()}`);
    } catch (e) {
      lines.push(`${label}: FAIL ${((e.stdout || '') + (e.stderr || '')).trim().split('\n')[0]}`);
    }
  };
  tryOpenSSL(`${OUT}/diag-sig.bin`, 'OpenSSL 验 sm2_sign(空私钥) ');
  if (r.sig2) tryOpenSSL(`${OUT}/diag-sig2.bin`, 'OpenSSL 验 sm2_sign(带私钥)');

  // 用 openssl 自己签一次做基准
  execFileSync('openssl', ['pkey', '-inform', 'DER', '-in', `${CERT_DIR}/sm2.key.der`, '-out', `${OUT}/diag-key.pem`]);
  execFileSync('openssl', ['dgst', '-sm3', '-sign', `${OUT}/diag-key.pem`,
    '-sigopt', 'distid:1234567812345678', '-out', `${OUT}/diag-sig-openssl.bin`, `${OUT}/diag-data.bin`]);
  tryOpenSSL(`${OUT}/diag-sig-openssl.bin`, 'OpenSSL 自签自验基准      ');

  // 对比 DER 形态
  const hex = (p) => readFileSync(p).toString('hex');
  lines.push(`\nRust sig   : ${hex(`${OUT}/diag-sig.bin`).slice(0, 40)}... (${readFileSync(`${OUT}/diag-sig.bin`).length}B)`);
  if (r.sig2) lines.push(`Rust sig2  : ${hex(`${OUT}/diag-sig2.bin`).slice(0, 40)}... (${readFileSync(`${OUT}/diag-sig2.bin`).length}B)`);
  lines.push(`OpenSSL sig: ${hex(`${OUT}/diag-sig-openssl.bin`).slice(0, 40)}... (${readFileSync(`${OUT}/diag-sig-openssl.bin`).length}B)`);

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
