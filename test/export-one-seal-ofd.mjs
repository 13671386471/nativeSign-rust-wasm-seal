/* =============================================================================
 * export-one-seal-ofd.mjs — 导出一份「只盖一枚章」的 OFD 供外部阅读器验证
 * -----------------------------------------------------------------------------
 * 用户需要在福昕里人工确认「管理数字签名」是否出现，脚本负责把产物落到
 * .tmp/for-foxit-one-seal.ofd，保证它是**走真实落章链路**生成的，
 * 不是手工拼的。
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('onefoxit'), port: 9579 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') errs.push(String(m.params.exceptionDetails.text));
});

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  await page.eval(`(() => {
    window.__wasmModule.set_sign_cert('sm2', '${b64(`${CERT_DIR}/sm2.crt.der`)}', '${b64(`${CERT_DIR}/sm2.key.der`)}');
    return 1;
  })()`);

  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.clearRect(0,0,240,240);
    x.strokeStyle = '#C8102E'; x.lineWidth = 10;
    x.beginPath(); x.arc(120,120,100,0,Math.PI*2); x.stroke();
    x.fillStyle = '#C8102E'; x.font = 'bold 40px sans-serif';
    x.textAlign='center'; x.textBaseline='middle';
    x.fillText('福昕', 120, 100);
    x.font = 'bold 22px sans-serif';
    x.fillText('验证章', 120, 150);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('福昕验证章', '${sealB64}', '张三', 'sm2');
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
      clientX: r.left + r.width * 0.62, clientY: r.top + r.height * 0.72
    }));
    return 1;
  })()`);
  await sleep(4500);

  const cnt = await page.eval(`(() => {
    const t = document.body.innerText || '';
    const m = /已签章\\s*(\\d+)\\s*枚/.exec(t);
    return m ? parseInt(m[1], 10) : -1;
  })()`);
  console.log('已签章数:', cnt);

  const b64Data = await page.eval(`(async () => {
    const data = await window.OFD_Plugin.GetDocumentData();
    const b = new Uint8Array(data);
    let s=''; const CH=0x8000;
    for (let i=0;i<b.length;i+=CH) s += String.fromCharCode.apply(null, b.subarray(i,i+CH));
    return btoa(s);
  })()`);
  const buf = Buffer.from(b64Data, 'base64');
  const p = `${OUT}/for-foxit-one-seal.ofd`;
  writeFileSync(p, buf);
  console.log(`已导出 ${buf.length} bytes → ${p}`);

  // 同时导出一份未签名的原件命名空间已归一的版本做对照？不需要，保持简单。

} catch (e) {
  console.error('失败:', e && e.stack ? e.stack : e);
  process.exitCode = 1;
} finally {
  try { await browser.closePage(page); } catch {}
  try { browser.close(); } catch {}
}
