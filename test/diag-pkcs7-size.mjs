/* =============================================================================
 * diag-pkcs7-size.mjs — 量出 SM2 / RSA 两种算法下 PKCS#7 的实际字节数
 * -----------------------------------------------------------------------------
 * 目的：评估把 SIGNATURE_CONTENTS_SIZE 从 16384 降到 4096 hex (= 2048 bytes)
 *      是否安全。必须两种算法都测，因为 RSA 证书通常比 SM2 证书大得多。
 *
 * 走真实 UI 路径切换算法：点设置 → 点算法卡片 → 点「应用配置」。
 * （window.OFD_Plugin 是白名单包装，不含 SetSignConfig）
 * ========================================================================== */
import { launch, freshProfile } from './cdp.mjs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const browser = await launch({ width: 1280, height: 860, profileDir: freshProfile('pk'), port: 9585 });
const page = await browser.newPage();
await page.send('Page.navigate', { url: URL });
const t0 = Date.now();
while (Date.now() - t0 < 60000) {
  if (await page.eval('!!window._wasmReady && !!window.OFD_Plugin').catch(() => false)) break;
  await new Promise((r) => setTimeout(r, 300));
}

const load = (p, n) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(p)});
  await window.__app.loadDocument(new File([await res.arrayBuffer()], ${JSON.stringify(n)}));
  await new Promise(r => setTimeout(r, 700)); return 'ok';
})()`);

/* 通过设置面板切换算法（真实用户路径） */
const setAlgo = (algo) => page.eval(`(async () => {
  const btn = document.getElementById('btnSettings');
  if (btn) btn.click();
  await new Promise(r => setTimeout(r, 250));
  const card = document.querySelector('.cards[data-group="algorithm"] .card[data-val="${algo}"]');
  if (!card) return 'no card';
  card.click();
  await new Promise(r => setTimeout(r, 120));
  const apply = document.getElementById('settingsApply');
  if (apply) apply.click();
  await new Promise(r => setTimeout(r, 250));
  return window.__app.state.cfg.algorithm;
})()`);

async function measure(algo) {
  const applied = await setAlgo(algo);
  await load('/test_labor_contract.pdf', 'm.pdf');
  await page.eval(`(async () => {
    const p = window.OFD_Plugin;
    p.SetCurrentSealInfo('测试章','iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==','测试人','SM2');
    await p.AddSeal('0,25000,0,0,25000','','');
    await window.__app.refreshSeals();
    await p.SetPageMode(1,100);
    await new Promise(x=>setTimeout(x,400));
  })()`);
  const saveMs = await page.eval(`(async () => {
    const t = performance.now();
    await window.OFD_Plugin.SaveTo('p.pdf','pdf',0);
    return Math.round(performance.now()-t);
  })()`);
  const info = await page.eval(`(async () => {
    const u8 = await window.OFD_Plugin.GetDocumentData();
    let s=''; const CH=0x8000;
    for (let i=0;i<u8.length;i+=CH) s+=String.fromCharCode.apply(null, Array.from(u8.subarray(i,i+CH)));
    const out=[];
    const re=/([0-9]+) 0 obj[\\s\\S]{0,400}?\\/Contents\\s*<([0-9a-fA-F]+)>/g;
    let m;
    while ((m=re.exec(s))) {
      const hex=m[2];
      const real=hex.replace(/0+$/,'');
      out.push({ obj: +m[1], placeholder: hex.length/2, real: Math.ceil(real.length/2) });
    }
    return JSON.stringify({ total: u8.length, contents: out });
  })()`);
  const j = JSON.parse(info);
  const c = j.contents[0] || {};
  return { applied, saveMs, total: j.total, placeholder: c.placeholder, real: c.real };
}

const rows = [];
for (const algo of ['sm2', 'rsa']) {
  const m = await measure(algo);
  rows.push({ algo, ...m });
  console.log(`${algo.toUpperCase()}: 切换=${m.applied} | 保存 ${m.saveMs}ms | 文件 ${m.total} B | /Contents 占位 ${m.placeholder} B, 实际 ${m.real} B, 余量 ${m.placeholder - m.real} B`);
}

console.log('\n─── 降到 4096 hex (2048 bytes) 是否可行 ───');
const cap = 2048;
for (const r of rows) {
  const ok = r.real <= cap;
  console.log(`  ${r.algo.toUpperCase()}: 需要 ${r.real} B / 上限 ${cap} B → ${ok ? '放得下, 余 ' + (cap - r.real) + ' B' : '放不下, 超 ' + (r.real - cap) + ' B'}`);
}

await browser.close();
