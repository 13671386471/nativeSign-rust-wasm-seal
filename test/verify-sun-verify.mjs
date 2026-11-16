/* 验证阳光电源 PDF：真实验签结果应显示"签名有效" */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';
mkdirSync('out', { recursive: true });
const URL = 'http://127.0.0.1:8123/index.html';

const browser = await launch({ profileDir: freshProfile('sunv'), port: 9570 });
const page = await browser.newPage();
page.on((m) => { if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {}); });
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });

try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }

  const info = await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_sun.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'sun.pdf');
    await p.SetPageMode(2, 100);
    await new Promise(r => setTimeout(r, 700));
    const seals = JSON.parse(await p.GetSealInfoJson());
    const s = seals[0];
    const c = document.querySelector('#screen canvas[data-page="0"]');
    const rect = c.getBoundingClientRect();
    const cx = (s.x + s.width / 2) * (rect.width / 841.9);
    const cy = (s.y + s.height / 2) * (rect.height / 595.3);
    c.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: rect.left + cx, clientY: rect.top + cy }));
    await new Promise(r => setTimeout(r, 300));
    const menu = !!document.getElementById('__seal_menu_root');
    const vbtn = document.getElementById('__seal_menu_verify');
    if (vbtn) vbtn.click();
    await new Promise(r => setTimeout(r, 500));
    const v = document.getElementById('__seal_verify_modal');
    const stat = v ? v.querySelector('div[style*="border-radius:6px"]') : null;
    return JSON.stringify({ menu, modal: !!v, status: stat ? stat.innerText : (v ? v.innerText.slice(0, 300) : '') });
  })()`);

  const shot = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/sun-verify.png', Buffer.from(shot.data, 'base64'));
  console.log(info);
} catch (e) { console.log('ERR:', String(e && e.message || e)); } finally { browser.close(); }
