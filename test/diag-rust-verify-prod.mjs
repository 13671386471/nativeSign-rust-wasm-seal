/* 用 Rust 自身 sm2_verify 验产物签名 —— 区分「不配对」还是「Z 值/distid 不一致」 */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('rusver'), port: 9597 });
const page = await browser.newPage();
const lines = [];
try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__wasmModule').catch(() => false)),
    { timeout: 60000, label: 'wasm' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);
  const tbsHex = readFileSync(`${OUT}/tbs.bin`).toString('hex');
  const sigHex = readFileSync(`${OUT}/prod-sig.bin`).toString('hex');
  const esealHex = readFileSync(`${OUT}/prod-eseal-info.bin`).toString('hex');
  const esealSigHex = readFileSync(`${OUT}/prod-eseal-sig.bin`).toString('hex');

  const r = await page.eval(`(() => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const hx = (s) => new Uint8Array(s.match(/../g).map(h => parseInt(h, 16)));
    const pub = m.get_sm2_pubkey();
    const tbs = hx('${tbsHex}'), sig = hx('${sigHex}');
    const ei = hx('${esealHex}'), esig = hx('${esealSigHex}');
    const res = {
      pubLen: pub.length, pubHex: Array.from(pub.slice(0, 8)).map(b => b.toString(16).padStart(2,'0')).join(''),
      verProdSig: null, verEsealSig: null, errProd: null, errEseal: null,
    };
    try { res.verProdSig = m.sm2_verify(tbs, sig, new Uint8Array(0)); } catch (e) { res.errProd = String(e); }
    try { res.verEsealSig = m.sm2_verify(ei, esig, new Uint8Array(0)); } catch (e) { res.errEseal = String(e); }
    return res;
  })()`);

  lines.push(`get_sm2_pubkey() ${r.pubLen}B 前缀 ${r.pubHex}`);
  lines.push(`Rust 验 产物 TBS_Sign 签名     : ${r.verProdSig}  ${r.errProd || ''}`);
  lines.push(`Rust 验 产物 esealInfo 签名    : ${r.verEsealSig}  ${r.errEseal || ''}`);

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
