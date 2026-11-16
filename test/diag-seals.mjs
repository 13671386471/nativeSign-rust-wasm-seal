import { launch, sleep, freshProfile } from './cdp.mjs';
const URL = 'http://127.0.0.1:8123/index.html';
const browser = await launch({ profileDir: freshProfile('seals'), port: 9540 });
const page = await browser.newPage();
const E = (expr, ms = 90000) => page.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, ms)
  .then(r => { if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; });
try {
  await page.send('Page.navigate', { url: URL });
  await sleep(1500);
  for (let i = 0; i < 60; i++) { if (await E('!!window._wasmReady', 5000).catch(() => false)) break; await sleep(500); }
  const out = await E(`(async () => {
    const p = window.OFD_Plugin;
    const b = await (await fetch('_probe_signed.pdf')).arrayBuffer();
    await p.LoadFile(new Uint8Array(b), 'signed.pdf');
    const arr = JSON.parse(await p.GetSealInfoJson());
    return JSON.stringify(arr.map(s => ({
      page: s.page_index, x: Math.round(s.x), y: Math.round(s.y), w: Math.round(s.width), h: Math.round(s.height),
      signed: s.signed, name: s.seal_info && s.seal_info.sealName,
      signTime: s.seal_info && s.seal_info.signTime,
      issuer: s.seal_info && s.seal_info.certIssuer
    })), null, 1);
  })()`);
  console.log(out);
} catch (e) { console.log('ERR:', String(e && e.message || e)); } finally { browser.close(); }
