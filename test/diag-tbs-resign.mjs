/* 拿 OFD 里真实 tbs_der，用 wasm 的 sm2_sign 重签，看是否能被证书验证 */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('tbsdiag'), port: 9595 });
const page = await browser.newPage();
const lines = [];
try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__wasmModule').catch(() => false)),
    { timeout: 60000, label: 'wasm' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);
  const tbsHex = readFileSync(`${OUT}/tbs.bin`).toString('hex');

  const r = await page.eval(`(() => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const hex = '${tbsHex}';
    const tbs = new Uint8Array(hex.match(/../g).map(h => parseInt(h, 16)));
    const toB64 = (u8) => { let s=''; const CH=0x8000; for (let i=0;i<u8.length;i+=CH) s += String.fromCharCode.apply(null, u8.subarray(i,i+CH)); return btoa(s); };
    const sigEmpty = m.sm2_sign(tbs, new Uint8Array(0));
    const sigWithKey = m.sm2_sign(tbs, new Uint8Array(${JSON.stringify(Array.from(readFileSync(`${CERT_DIR}/sm2.key.der`)))}));
    return {
      tbsLen: tbs.length,
      sigEmpty: toB64(sigEmpty), sigEmptyLen: sigEmpty.length,
      sigWithKey: toB64(sigWithKey), sigWithKeyLen: sigWithKey.length,
      verEmpty: m.sm2_verify(tbs, sigEmpty, new Uint8Array(0)),
      verKey: m.sm2_verify(tbs, sigWithKey, new Uint8Array(0)),
    };
  })()`);

  lines.push(`tbs ${r.tbsLen} bytes`);
  lines.push(`sm2_sign(空私钥)   ${r.sigEmptyLen}B  内部验=${r.verEmpty}`);
  lines.push(`sm2_sign(带私钥)   ${r.sigWithKeyLen}B  内部验=${r.verKey}`);

  writeFileSync(`${OUT}/tbs-resig-empty.bin`, Buffer.from(r.sigEmpty, 'base64'));
  writeFileSync(`${OUT}/tbs-resig-key.bin`, Buffer.from(r.sigWithKey, 'base64'));
  writeFileSync(`${OUT}/tbs.bin`, readFileSync(`${OUT}/tbs.bin`));

  execFileSync('openssl', ['x509', '-inform', 'DER', '-in', `${CERT_DIR}/sm2.crt.der`,
    '-pubkey', '-noout', '-out', `${OUT}/tbs-pub.pem`]);

  for (const [f, label] of [['tbs-resig-empty.bin', 'OpenSSL 验 重签(空私钥)'], ['tbs-resig-key.bin', 'OpenSSL 验 重签(带私钥)']]) {
    try {
      const o = execFileSync('openssl', ['dgst', '-sm3', '-verify', `${OUT}/tbs-pub.pem`,
        '-signature', `${OUT}/${f}`, '-sigopt', 'distid:1234567812345678', `${OUT}/tbs.bin`],
        { encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] });
      lines.push(`${label}: ${/Verified OK/.test(o) ? 'Verified OK' : o.trim()}`);
    } catch (e) {
      lines.push(`${label}: FAIL ${((e.stdout || '') + (e.stderr || '')).trim().split('\n')[0]}`);
    }
  }

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
