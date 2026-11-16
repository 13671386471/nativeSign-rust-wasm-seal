/* 验证国密 PDF：应显示"签章验证结果未知 / 文档没有修改"，而不是"已修改" */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';
mkdirSync('out', { recursive: true });
const URL = 'http://127.0.0.1:8123/index.html';

const browser = await launch({ profileDir: freshProfile('gm'), port: 9590 });
const page = await browser.newPage();
page.on((m) => { if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {}); });
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });

try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }

  const res = await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_gm.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'gm.pdf');
    await p.SetPageMode(2, 100);
    await new Promise(r => setTimeout(r, 800));
    const seals = JSON.parse(await p.GetSealInfoJson());
    const s = seals[0];
    const c = document.querySelector('#screen canvas[data-page="0"]');
    const r = c.getBoundingClientRect();
    const cands = [[595.3, 841.9], [841.9, 595.3]];
    let pt = null;
    for (const [pw, ph] of cands) {
      const cx = (s.x + s.width / 2) * (r.width / pw);
      const cy = (s.y + s.height / 2) * (r.height / ph);
      if (p.HitTestSeal(0, r.width, r.height, cx, cy)) { pt = { cx, cy }; break; }
    }
    if (!pt) return JSON.stringify({ error: 'no hit', seal: s, canvas: { w: r.width, h: r.height } });
    c.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: r.left + pt.cx, clientY: r.top + pt.cy }));
    await new Promise(r => setTimeout(r, 300));
    const menu = !!document.getElementById('__seal_menu_root');
    document.getElementById('__seal_menu_verify').click();
    await new Promise(r => setTimeout(r, 500));
    const v = document.getElementById('__seal_verify_modal');
    const stat = v ? v.querySelector('div[style*="border-radius:6px"]') : null;
    return JSON.stringify({ menu, status: stat ? stat.innerText : (v ? v.innerText.slice(0, 300) : ''), seal: { x: s.x, y: s.y, w: s.width, h: s.height } });
  })()`);

  const shot = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/gm-verify.png', Buffer.from(shot.data, 'base64'));
  console.log(res);
} catch (e) { console.log('ERR:', String(e && e.message || e)); } finally { browser.close(); }
