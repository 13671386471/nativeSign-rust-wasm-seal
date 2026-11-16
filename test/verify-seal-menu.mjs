/* 验证 Rust 层右键菜单 + 验证/属性弹框 */
import { launch, sleep, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';
mkdirSync('out', { recursive: true });
const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';

const browser = await launch({ profileDir: freshProfile('menu'), port: 9520 });
const page = await browser.newPage();
page.on((m) => { if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {}); });
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });

const RIGHT_CLICK = `(() => {
  const c = document.querySelector('#screen canvas[data-page="0"]');
  if (!c) return 'no canvas';
  const r = c.getBoundingClientRect();
  const cx = (237.5 + 60) * (r.width / 595.3);
  const cy = (361 + 60) * (r.height / 841.9);
  c.dispatchEvent(new MouseEvent('contextmenu', {
    bubbles: true, cancelable: true, button: 2,
    clientX: r.left + cx, clientY: r.top + cy
  }));
  return JSON.stringify({ cx: Math.round(cx), cy: Math.round(cy) });
})()`;

try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }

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

  // 1. 右键印章 → Rust 菜单
  await E(RIGHT_CLICK);
  await sleep(300);
  const menu = await E(`JSON.stringify({
    root: !!document.getElementById('__seal_menu_root'),
    verify: !!document.getElementById('__seal_menu_verify'),
    prop: !!document.getElementById('__seal_menu_prop'),
    text: (document.getElementById('__seal_menu_root') || {}).innerText || ''
  })`);

  // 2. 点"验证"
  await E(`(() => { document.getElementById('__seal_menu_verify').click(); return 1; })()`);
  await sleep(350);
  const verify = await E(`JSON.stringify({
    modal: !!document.getElementById('__seal_verify_modal'),
    text: (document.getElementById('__seal_verify_modal') || {}).innerText || '',
    menuGone: !document.getElementById('__seal_menu_root')
  })`);
  const shot = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync('out/seal-menu-verify.png', Buffer.from(shot.data, 'base64'));

  // 关闭验证弹框
  await E(`(() => { document.getElementById('__seal_verify_close').click(); return 1; })()`);
  await sleep(200);
  const verifyClosed = await E(`!document.getElementById('__seal_verify_modal')`);

  // 3. 再次右键 → 点"属性"
  await E(RIGHT_CLICK);
  await sleep(250);
  await E(`(() => { document.getElementById('__seal_menu_prop').click(); return 1; })()`);
  await sleep(350);
  const prop = await E(`JSON.stringify({
    modal: !!document.getElementById('__seal_prop_modal'),
    text: (document.getElementById('__seal_prop_modal') || {}).innerText || ''
  })`);
  await E(`(() => { document.getElementById('__seal_prop_close').click(); return 1; })()`);
  await sleep(200);

  // 4. 右键后点空白 → 菜单关闭
  await E(RIGHT_CLICK);
  await sleep(250);
  const menuBeforeBlank = await E(`!!document.getElementById('__seal_menu_root')`);
  await E(`(() => { const r = document.getElementById('__seal_menu_root'); r.dispatchEvent(new MouseEvent('click', {bubbles:true})); return 1; })()`);
  await sleep(200);
  const menuAfterBlank = await E(`!!document.getElementById('__seal_menu_root')`);

  console.log(JSON.stringify({
    menu: JSON.parse(menu),
    verify: { modal: JSON.parse(verify).modal, menuGone: JSON.parse(verify).menuGone, textHead: JSON.parse(verify).text.slice(0, 120) },
    verifyClosed,
    prop: { modal: JSON.parse(prop).modal, textHead: JSON.parse(prop).text.slice(0, 120) },
    menuBeforeBlank, menuAfterBlank
  }, null, 2));
} catch (e) {
  console.log('ERR:', String(e && e.message || e));
} finally {
  browser.close();
}
