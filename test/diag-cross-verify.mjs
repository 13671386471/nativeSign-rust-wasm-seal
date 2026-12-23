/* 交叉裁决：OpenSSL 签 → Rust 验；Rust 签 → OpenSSL 验。找出谁的验签有问题 */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('crossver'), port: 9601 });
const page = await browser.newPage();
const lines = [];
try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__wasmModule').catch(() => false)),
    { timeout: 60000, label: 'wasm' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);
  const tbs = readFileSync(`${OUT}/tbs.bin`);
  const prodSig = readFileSync(`${OUT}/prod-sig.bin`);

  // 1) OpenSSL 对 tbs 签名
  execFileSync('openssl', ['pkey', '-inform', 'DER', '-in', `${CERT_DIR}/sm2.key.der`, '-out', `${OUT}/x-key.pem`]);
  execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${CERT_DIR}/sm2.crt.der`,
    '-pubkey', '-noout', '-out', `${OUT}/x-pub.pem`]);
  execFileSync('openssl', ['dgst', '-sm3', '-sign', `${OUT}/x-key.pem`,
    '-sigopt', 'distid:1234567812345678', '-out', `${OUT}/x-ossl-sig.bin`, `${OUT}/tbs.bin`]);
  const osslSig = readFileSync(`${OUT}/x-ossl-sig.bin`);
  lines.push(`OpenSSL 签名 ${osslSig.length}B, 产物签名 ${prodSig.length}B`);

  // 2) 让 Rust 验 OpenSSL 的签名
  const r = await page.eval(`(async () => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const toU8 = (b64s) => Uint8Array.from(atob(b64s), c => c.charCodeAt(0));
    const tbs = toU8('${tbs.toString('base64')}');
    const osslSig = toU8('${osslSig.toString('base64')}');
    const prodSig = toU8('${prodSig.toString('base64')}');
    const res = {};
    try { res.rustVerifyOssl = m.sm2_verify(tbs, osslSig, new Uint8Array(0)); } catch (e) { res.rustVerifyOssl = 'ERR ' + e; }
    try { res.rustVerifyProd = m.sm2_verify(tbs, prodSig, new Uint8Array(0)); } catch (e) { res.rustVerifyProd = 'ERR ' + e; }
    // 也重新签一次给 OpenSSL 验
    const resig = m.sm2_sign(tbs, new Uint8Array(0));
    if (resig.length) {
      let s = ''; const CH = 0x8000;
      for (let i = 0; i < resig.length; i += CH) s += String.fromCharCode.apply(null, resig.subarray(i, i + CH));
      res.resig = btoa(s);
    }
    return res;
  })()`);

  lines.push(`Rust 验 OpenSSL 签名 : ${r.rustVerifyOssl}`);
  lines.push(`Rust 验 产物签名     : ${r.rustVerifyProd}`);

  if (r.resig) {
    writeFileSync(`${OUT}/x-rust-resig.bin`, Buffer.from(r.resig, 'base64'));
    let ov = 'FAIL';
    try {
      const o = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/x-pub.pem`,
        '-signature', `${OUT}/x-rust-resig.bin`, '-sigopt', 'distid:1234567812345678', `${OUT}/tbs.bin`],
        { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
      ov = /Verified OK/.test(o) ? 'OK' : 'FAIL';
    } catch (e) { ov = 'FAIL'; }
    lines.push(`OpenSSL 验 Rust 重签 : ${ov}`);
  }

  // OpenSSL 自签自验
  let selfOk = 'FAIL';
  try {
    const o = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/x-pub.pem`,
      '-signature', `${OUT}/x-ossl-sig.bin`, '-sigopt', 'distid:1234567812345678', `${OUT}/tbs.bin`],
      { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
    selfOk = /Verified OK/.test(o) ? 'OK' : 'FAIL';
  } catch (e) { selfOk = 'FAIL'; }
  lines.push(`OpenSSL 自签自验     : ${selfOk}`);

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
