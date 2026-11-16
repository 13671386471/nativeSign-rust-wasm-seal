/* 验证横向页（阳光电源）：已盖章可命中/选中；落章按实际页宽夹取 */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';
mkdirSync('out', { recursive: true });
const URL = 'http://127.0.0.1:8123/index.html';

const browser = await launch({ profileDir: freshProfile('sun2'), port: 9560 });
const page = await browser.newPage();
page.on((m) => { if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {}); });
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });

try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }

  const out = await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_sun.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'sun.pdf');
    await p.SetPageMode(1, 100);
    await new Promise(r => setTimeout(r, 700));
    const seals = JSON.parse(await p.GetSealInfoJson());
    const s = seals[0];
    const c = document.querySelector('#screen canvas[data-page="0"]');
    const rect = c.getBoundingClientRect();
    const cx = (s.x + s.width / 2) * (rect.width / 841.9);
    const cy = (s.y + s.height / 2) * (rect.height / 595.3);
    const hit = p.HitTestSeal(0, rect.width, rect.height, cx, cy);
    const sel = p.SelectSealAt(0, rect.width, rect.height, cx, cy);
    // 真实点击事件
    c.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: rect.left + cx, clientY: rect.top + cy }));
    await new Promise(r => setTimeout(r, 300));
    // 落章：横向页右侧偏下（归一化 45000,30000）
    p.SetCurrentSealInfo('测试章', 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', '测试人', 'SM2');
    await p.AddSeal('0,45000,0,0,30000', '', '');
    const after = JSON.parse(await p.GetSealInfoJson());
    const added = after[after.length - 1];
    return JSON.stringify({
      canvas: { w: rect.width, h: rect.height },
      seal: { x: +s.x.toFixed(1), y: +s.y.toFixed(1), w: +s.width.toFixed(1), h: +s.height.toFixed(1) },
      hit: !!hit, sel: !!sel, selPreview: sel ? sel.slice(0, 80) : null,
      added: { x: +added.x.toFixed(1), y: +added.y.toFixed(1), w: added.width, h: added.height }
    }, null, 1);
  })()`);
  const shot = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/sun-select.png', Buffer.from(shot.data, 'base64'));
  console.log(out);
} catch (e) { console.log('ERR:', String(e && e.message || e)); } finally { browser.close(); }
