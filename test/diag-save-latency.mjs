/* =============================================================================
 * diag-save-latency.mjs — 拆解首轮保存 12s 的来源，判断是否增量更新引入
 * -----------------------------------------------------------------------------
 * 疑问：路径 A 显示首轮 SaveTo 12.4s、后续 18~32ms，差 400 倍。
 * 需要确认：
 *   1. 首轮慢是否可复现（每次新会话首次保存都慢？）
 *   2. 慢在哪一步（load_mem？多轮重建？还是首次 JIT？）
 *   3. 是否与「增量」有关 —— 若把多轮重建的轮次利用起来，第 2 轮也会慢才对；
 *      但实测第 2 轮仅 32ms，说明慢在首次一次性开销（解析/wasm 预热），
 *      与增量本身无关。
 * ========================================================================== */
import { launch, freshProfile } from './cdp.mjs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('lat'), port: 9582 });
const page = await browser.newPage();
await page.send('Page.navigate', { url: URL });

const t0 = Date.now();
while (Date.now() - t0 < 60000) {
  if (await page.eval('!!window._wasmReady && !!window.OFD_Plugin').catch(() => false)) break;
  await new Promise((r) => setTimeout(r, 300));
}

const loadFromUrl = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  await window.__app.loadDocument(new File([await res.arrayBuffer()], ${JSON.stringify(name)}));
  await new Promise(r => setTimeout(r, 800));
  return 'ok';
})()`);

const addSeal = (spec) => page.eval(`(async () => {
  const p = window.OFD_Plugin;
  p.SetCurrentSealInfo('测试章', 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', '测试人', 'SM2');
  const ret = await p.AddSeal(${JSON.stringify(spec)}, '', '');
  await window.__app.refreshSeals();
  await p.SetPageMode(1, 100);
  await new Promise(r => setTimeout(r, 400));
  return ret;
})()`);

/* 抓 wasm 内部的分阶段日志耗时 */
const saveTimed = (label) => page.eval(`(async () => {
  const marks = [];
  const origLog = console.log;
  console.log = function(...a) {
    const s = a.join(' ');
    if (s.includes('[embed_pdf]')) marks.push({ t: performance.now(), s: s.slice(0, 80) });
    origLog.apply(console, a);
  };
  window.console.log = console.log;
  const t0 = performance.now();
  const ret = await window.OFD_Plugin.SaveTo('t.pdf', 'pdf', 0);
  const total = Math.round(performance.now() - t0);
  console.log = origLog;
  const base = marks.length ? marks[0].t : t0;
  return JSON.stringify({
    total,
    marks: marks.map(m => ({ dt: Math.round(m.t - t0), s: m.s }))
  });
})()`);

const log = (s) => console.log(s);

/* 会话 1：首轮 与 次轮 */
log('════ 会话 1 ════');
await loadFromUrl('/test_labor_contract.pdf', 'test_labor_contract.pdf');
await addSeal('0,25000,0,0,25000');
const m1 = JSON.parse(await saveTimed('首轮'));
log(`首轮保存: ${m1.total}ms`);
m1.marks.forEach((m) => log(`   +${String(m.dt).padStart(6)}ms  ${m.s}`));

await addSeal('1,20000,30000,0,20000');
const m2 = JSON.parse(await saveTimed('次轮'));
log(`次轮保存: ${m2.total}ms`);
m2.marks.forEach((m) => log(`   +${String(m.dt).padStart(6)}ms  ${m.s}`));

/* 会话 2：重新加载同一文档（模拟第二次打开），看首轮是否还慢 */
log('\n════ 会话 2：重新加载文档后首轮 ════');
await loadFromUrl('/test_labor_contract.pdf', 'test_labor_contract.pdf');
await addSeal('0,25000,0,0,25000');
const m3 = JSON.parse(await saveTimed('重载后首轮'));
log(`重载后首轮保存: ${m3.total}ms`);
m3.marks.forEach((m) => log(`   +${String(m.dt).padStart(6)}ms  ${m.s}`));

await addSeal('1,20000,30000,0,20000');
const m4 = JSON.parse(await saveTimed('重载后次轮'));
log(`重载后次轮保存: ${m4.total}ms`);

/* 会话 3：小文件（只有 1 页）对比，判断是否与文档大小相关 */
log('\n════ 会话 3：较小文件对照 ════');
await loadFromUrl('/sample.embedded.pdf', 'sample.embedded.pdf');
await addSeal('0,25000,0,0,25000');
const m5 = JSON.parse(await saveTimed('小文件首轮'));
log(`小文件首轮: ${m5.total}ms`);
m5.marks.forEach((m) => log(`   +${String(m.dt).padStart(6)}ms  ${m.s}`));

await browser.close();
