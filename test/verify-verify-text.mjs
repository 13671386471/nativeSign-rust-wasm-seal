/* 验证"签章验证结果"提示语按实际情况分条显示（已签 / 未签 两种） */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';
mkdirSync('out', { recursive: true });
const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';

const browser = await launch({ profileDir: freshProfile('vtext'), port: 9530 });
const page = await browser.newPage();
page.on((m) => { if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {}); });
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });

const rightClickAt = (px, py, pw, ph) => `(() => {
  const c = document.querySelector('#screen canvas[data-page="0"]');
  if (!c) return 'no canvas';
  const r = c.getBoundingClientRect();
  const cx = ${px} * (r.width / ${pw});
  const cy = ${py} * (r.height / ${ph});
  c.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: r.left + cx, clientY: r.top + cy }));
  return 'ok';
})()`;

const readVerify = `(() => {
  const v = document.getElementById('__seal_verify_modal');
  const stat = v ? v.querySelector('div[style*="background:#fffbe6"]') : null;
  return JSON.stringify({ modal: !!v, statusText: stat ? stat.innerText : (v ? v.innerText.slice(0, 200) : '') });
})()`;

try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }

  // A. 已签署的 PDF（真实 OpenSign 文件）
  await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_signed.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), '1.劳动合同（2份）-3.26-opensign.pdf');
    await p.SetPageMode(1, 100);
    return 1;
  })()`);
  await sleep(700);
  await E(rightClickAt(120.3, 115.0, 595.3, 841.9));
  await sleep(300);
  const menuSigned = await E(`!!document.getElementById('__seal_menu_root')`);
  await E(`(() => { const b = document.getElementById('__seal_menu_verify'); if (b) b.click(); return 1; })()`);
  await sleep(350);
  const signedText = await E(readVerify);
  const shot1 = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/seal-verify-signed.png', Buffer.from(shot1.data, 'base64'));
  await E(`(() => { const b = document.getElementById('__seal_verify_close'); if (b) b.click(); return 1; })()`);
  await sleep(200);

  // B. 未签署：新放一枚章
  await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'test_labor_contract.pdf');
    const b64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
    p.SetCurrentSealInfo('测试章', b64, '测试人', 'SM2');
    await p.AddSeal('0,25000,0,0,25000', '', '');
    await p.SetPageMode(1, 100);
    return 1;
  })()`);
  await sleep(600);
  await E(rightClickAt(297.5, 421.0, 595.3, 841.9));
  await sleep(300);
  const menuUnsigned = await E(`!!document.getElementById('__seal_menu_root')`);
  await E(`(() => { const b = document.getElementById('__seal_menu_verify'); if (b) b.click(); return 1; })()`);
  await sleep(350);
  const unsignedText = await E(readVerify);
  const shot2 = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/seal-verify-unsigned.png', Buffer.from(shot2.data, 'base64'));

  console.log(JSON.stringify({
    signed: { menu: menuSigned, ...JSON.parse(signedText) },
    unsigned: { menu: menuUnsigned, ...JSON.parse(unsignedText) }
  }, null, 2));
} catch (e) {
  console.log('ERR:', String(e && e.message || e));
} finally {
  browser.close();
}
