/* 直接测 wasm 导出的 build_ses_signature，绕过整条签署链路 */
import { launch, freshProfile, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1200, height: 800, profileDir: freshProfile('sesses'), port: 9591 });
const page = await browser.newPage();
const lines = [];
try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__wasmModule').catch(() => false)),
    { timeout: 60000, label: 'wasm' });

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);

  const r = await page.eval(`(() => {
    const m = window.__wasmModule;
    m.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    const data = new TextEncoder().encode('<ofd:Signature>test</ofd:Signature>');
    const b64d = btoa(String.fromCharCode(...data));
    const derB64 = m.build_ses_signature(b64d, 'sm2');
    const der = Uint8Array.from(atob(derB64), c => c.charCodeAt(0));
    const toB64 = (u8) => { let s=''; for (const b of u8) s += String.fromCharCode(b); return btoa(s); };
    return { der: toB64(der), len: der.length, data: toB64(data) };
  })()`);

  lines.push(`build_ses_signature → ${r.len} bytes`);
  writeFileSync(`${OUT}/setest.dat`, Buffer.from(r.der, 'base64'));
  writeFileSync(`${OUT}/setest.xml`, Buffer.from(r.data, 'base64'));

  // 用 py 工具解析 + 验
  try {
    const out = execFileSync('python', ['tools/verify_ses_openssl.py', `${OUT}/setest.dat`],
      { encoding: 'utf8', cwd: 'D:/workspace/self/rust-wasm-seal' });
    lines.push(out);
  } catch (e) {
    lines.push(((e.stdout || '') + (e.stderr || '')).trim());
  }

  console.log(lines.join('\n'));
} catch (e) {
  console.log(lines.join('\n'));
  console.log('EXC: ' + (e && e.message ? e.message : e));
} finally {
  await browser.close();
}
