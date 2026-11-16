/* 验证信任库：未配置根 → 身份未知；导入指定证书 → 身份有效（证书已信任） */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync, readFileSync } from 'node:fs';
mkdirSync('out', { recursive: true });
const URL = 'http://127.0.0.1:8123/index.html';

const LEAF = 'C:\\Users\\tempuser1\\AppData\\Roaming\\kingsoft\\PDF\\Security\\Trustworthy\\NJCARSA_69F6000000110DF7964CAD6B.cer';
const leafB64 = readFileSync(LEAF).toString('base64');

const browser = await launch({ profileDir: freshProfile('trust'), port: 9580 });
const page = await browser.newPage();
page.on((m) => { if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {}); });
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });

const verifyOnce = `(async () => {
  const p = window.OFD_Plugin;
  const seals = JSON.parse(await p.GetSealInfoJson());
  const s = seals[0];
  const c = document.querySelector('#screen canvas[data-page="0"]');
  const r = c.getBoundingClientRect();
  const cx = (s.x + s.width / 2) * (r.width / 841.9);
  const cy = (s.y + s.height / 2) * (r.height / 595.3);
  c.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: r.left + cx, clientY: r.top + cy }));
  await new Promise(r => setTimeout(r, 250));
  document.getElementById('__seal_menu_verify').click();
  await new Promise(r => setTimeout(r, 400));
  const v = document.getElementById('__seal_verify_modal');
  const stat = v ? v.querySelector('div[style*="border-radius:6px"]') : null;
  const text = stat ? stat.innerText : '';
  const close = document.getElementById('__seal_verify_close');
  if (close) close.click();
  await new Promise(r => setTimeout(r, 200));
  return text;
})()`;

try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }

  await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_sun.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'sun.pdf');
    await p.SetPageMode(2, 100);
    return 1;
  })()`);
  await sleep(700);

  const before = await E(verifyOnce);

  const added = await E(`window.OFD_Plugin.AddTrustAnchor(${JSON.stringify(leafB64)})`);
  const list = await E(`window.OFD_Plugin.ListTrustAnchors()`);

  const after = await E(verifyOnce);

  const shot = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/trust-verified.png', Buffer.from(shot.data, 'base64'));

  // 刷新后应仍保持信任（localStorage 持久化）
  await page.send('Page.reload');
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }
  await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_sun.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'sun.pdf');
    await p.SetPageMode(2, 100);
    return 1;
  })()`);
  await sleep(700);
  const afterReload = await E(verifyOnce);

  await E(`window.OFD_Plugin.ClearTrustAnchors()`);
  const afterClear = await E(verifyOnce);

  console.log(JSON.stringify({ before, added, trustList: JSON.parse(list), after, afterReload, afterClear }, null, 2));
} catch (e) { console.log('ERR:', String(e && e.message || e)); } finally { browser.close(); }
