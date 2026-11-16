import { launch, sleep, freshProfile } from './cdp.mjs';
const URL = 'http://127.0.0.1:8123/index.html';
const browser = await launch({ profileDir: freshProfile('sun'), port: 9550 });
const page = await browser.newPage();
const logs = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') logs.push((m.params.args || []).map(a => a.value ?? a.description ?? a.type).join(' '));
  if (m.method === 'Page.javascriptDialogOpening') page.send('Page.handleJavaScriptDialog', { accept: true }).catch(() => {});
});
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
    await new Promise(r => setTimeout(r, 800));
    const seals = JSON.parse(await p.GetSealInfoJson());
    const c = document.querySelector('#screen canvas[data-page="0"]');
    const rect = c ? c.getBoundingClientRect() : null;
    const s = seals[0] || null;
    let hitLandscape = null, hitPortrait = null, selRet = null;
    if (s && rect) {
      const cx = (s.x + s.width / 2) * (rect.width / 841.9);
      const cy = (s.y + s.height / 2) * (rect.height / 595.3);
      hitLandscape = p.HitTestSeal(0, rect.width, rect.height, cx, cy);
      const cx2 = (s.x + s.width / 2) * (rect.width / 595.3);
      const cy2 = (s.y + s.height / 2) * (rect.height / 841.9);
      hitPortrait = p.HitTestSeal(0, rect.width, rect.height, cx2, cy2);
      selRet = p.SelectSealAt(0, rect.width, rect.height, cx, cy);
    }
    return JSON.stringify({
      seals: seals.map(s => ({ page: s.page_index, x: +s.x.toFixed(1), y: +s.y.toFixed(1), w: +s.width.toFixed(1), h: +s.height.toFixed(1), signed: s.signed })),
      canvas: rect ? { cssW: rect.width, cssH: rect.height, w: c.width, h: c.height } : null,
      hitLandscape: hitLandscape ? 'HIT' : 'miss',
      hitPortrait: hitPortrait ? 'HIT' : 'miss',
      selRet: !!selRet
    }, null, 1);
  })()`);
  console.log(out);
  console.log('--- logs (parse_seals) ---');
  console.log(logs.filter(l => l.includes('parse_seals') || l.includes('render_pdf] page_count')).slice(-15).join('\n'));
} catch (e) { console.log('ERR:', String(e && e.message || e)); } finally { browser.close(); }
