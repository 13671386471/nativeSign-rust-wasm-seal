/* 检验 Rust sm2_verify 是否真在验签：篡改签名/数据应返回 false */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('vercheck'), port: 9599 });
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

  const r = await page.eval(`(() => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const hx = (s) => new Uint8Array(s.match(/../g).map(h => parseInt(h, 16)));
    const tbs = hx('${tbsHex}'), sig = hx('${sigHex}');

    const res = {};
    // 1. 原始
    try { res.orig = m.sm2_verify(tbs, sig, new Uint8Array(0)); } catch (e) { res.orig = 'ERR ' + e; }
    // 2. 篡改数据末字节
    const badData = Uint8Array.from(tbs); badData[badData.length - 1] ^= 0xFF;
    try { res.badData = m.sm2_verify(badData, sig, new Uint8Array(0)); } catch (e) { res.badData = 'ERR ' + e; }
    // 3. 篡改签名末字节
    const badSig = Uint8Array.from(sig); badSig[badSig.length - 1] ^= 0xFF;
    try { res.badSig = m.sm2_verify(tbs, badSig, new Uint8Array(0)); } catch (e) { res.badSig = 'ERR ' + e; }
    // 4. 篡改数据首字节
    const badFirst = Uint8Array.from(tbs); badFirst[0] ^= 0x01;
    try { res.badFirst = m.sm2_verify(badFirst, sig, new Uint8Array(0)); } catch (e) { res.badFirst = 'ERR ' + e; }
    return res;
  })()`);

  lines.push(`原始          : ${r.orig}   （期望 true）`);
  lines.push(`数据末字节改  : ${r.badData}   （期望 false）`);
  lines.push(`数据首字节改  : ${r.badFirst}   （期望 false）`);
  lines.push(`签名末字节改  : ${r.badSig}   （期望 false）`);
  const sane = r.orig === true && r.badData === false && r.badFirst === false && r.badSig === false;
  lines.push(`\n结论：Rust sm2_verify ${sane ? '确实在真实验签' : '有问题（对篡改不敏感）'}`);

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
