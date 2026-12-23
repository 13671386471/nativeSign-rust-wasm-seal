/* =============================================================================
 * diag-incremental-ux2.mjs — 修正版：分别测「不重开」与「重开」两条路径
 * -----------------------------------------------------------------------------
 * 上一版脚本每轮都重开，导致第二轮起 builtin>0 → AddSeal 返回 -2，
 * 测不出增量累积。这一版严格分开两条路径：
 *   路径 A（不重开）：同一会话连续「落章 → 保存」多次，测增量累积与可继续性
 *   路径 B（重开）：保存后重开，测是否自动只读、还能不能继续落章
 * ========================================================================== */
import { launch, freshProfile } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('ux2'), port: 9581 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') errs.push('ERR: ' + (m.params.args || []).map((a) => a.value ?? a.description ?? a.type).join(' '));
});
await page.send('Page.navigate', { url: URL });
await waitForReady();

async function waitForReady() {
  const t0 = Date.now();
  while (Date.now() - t0 < 60000) {
    const ok = await page.eval('!!window._wasmReady && !!window.OFD_Plugin').catch(() => false);
    if (ok) return;
    await new Promise((r) => setTimeout(r, 300));
  }
  throw new Error('ready timeout');
}

const loadFromUrl = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  await window.__app.loadDocument(new File([await res.arrayBuffer()], ${JSON.stringify(name)}));
  await new Promise(r => setTimeout(r, 800));
  return 'ok';
})()`);

const bytesLen = () => page.eval(`(async () => (await window.OFD_Plugin.GetDocumentData()).length)()`);

const addSeal = (spec) => page.eval(`(async () => {
  const p = window.OFD_Plugin;
  const b64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
  p.SetCurrentSealInfo('测试章', b64, '测试人', 'SM2');
  const ret = await p.AddSeal(${JSON.stringify(spec)}, '', '');
  await window.__app.refreshSeals();
  await p.SetPageMode(1, 100);
  await new Promise(r => setTimeout(r, 400));
  return ret;
})()`);

const save = () => page.eval(`(async () => {
  const t0 = performance.now();
  const ret = await window.OFD_Plugin.SaveTo('t.pdf', 'pdf', 0);
  const ms = Math.round(performance.now() - t0);
  const len = (await window.OFD_Plugin.GetDocumentData()).length;
  const s = window.__app.state;
  return JSON.stringify({ ret: String(ret), ms, len, seals: s.seals.length, readonly: window.__app.isSignedReadonly() });
})()`);

const state = () => page.eval(`JSON.stringify({
  seals: window.__app.state.seals.length,
  builtin: window.__app.state.builtinSeals,
  readonly: window.__app.isSignedReadonly()
})`);

const lines = [];
const log = (s) => { lines.push(s); console.log(s); };

/* ═══ 路径 A：同一会话，落章 → 保存，重复 4 次（不重开）═══ */
log('════ 路径 A：同一会话连续「落章 → 保存」4 次（不重开）════');
await loadFromUrl('/test_labor_contract.pdf', 'test_labor_contract.pdf');
const origLen = await bytesLen();
log(`原始文件 ${origLen} bytes\n`);
log('轮次 | AddSeal | 保存ms | 保存后体积 | 增幅 | 累计章数 | 保存后只读?');

const specs = ['0,25000,0,0,25000', '1,20000,30000,0,20000', '1,40000,60000,0,20000', '0,60000,100000,0,20000'];
let prevLen = origLen;
for (let i = 0; i < specs.length; i++) {
  const add = await addSeal(specs[i]);
  const sv = JSON.parse(await save());
  const delta = sv.len - prevLen;
  log(`${String(i + 1).padStart(2)}   | ${String(add).padStart(3)}     | ${String(sv.ms).padStart(5)}  | ${String(sv.len).padStart(9)} | +${String(delta).padStart(6)} | ${sv.seals}        | ${sv.readonly}`);
  prevLen = sv.len;
}

/* ═══ 路径 B：保存后重开 ═══ */
log('\n════ 路径 B：保存后重开文档 ═══');
const reload = await page.eval(`(async () => {
  const t0 = performance.now();
  const u8 = await window.OFD_Plugin.GetDocumentData();
  await window.__app.loadDocument(new File([u8], 'reopened.pdf'));
  await new Promise(r => setTimeout(r, 900));
  const s = window.__app.state;
  return JSON.stringify({
    ms: Math.round(performance.now() - t0),
    seals: s.seals.length, builtin: s.builtinSeals,
    readonly: window.__app.isSignedReadonly(),
    size: u8.length
  });
})()`);
const rb = JSON.parse(reload);
log(`  重开耗时 ${rb.ms}ms，体积 ${rb.size} bytes`);
log(`  印章 ${rb.seals} 枚，其中自带 ${rb.builtin} 枚，只读模式 = ${rb.readonly}`);

const addAfterReload = await addSeal('0,80000,140000,0,20000');
log(`  重开后尝试落新章 → AddSeal 返回 ${addAfterReload}  ${addAfterReload < 0 ? '（被拒）' : '（成功）'}`);

/* ═══ 空保存是否膨胀 ═══ */
log('\n════ 无变更时反复保存 3 次 ═══');
await loadFromUrl('/test_labor_contract.pdf', 'test_labor_contract.pdf');
const before = await bytesLen();
for (let i = 1; i <= 3; i++) {
  const sv = JSON.parse(await save());
  log(`  第 ${i} 次: ${sv.ms}ms, ${sv.len} bytes`);
}
log(`  未落章的空保存: ${before} → ${(await bytesLen())} bytes`);

log('\n【页面错误】' + (errs.length ? [...new Set(errs)].slice(0, 4).join(' | ') : '无'));

const r = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync(`${OUT}/ux2-final.png`, Buffer.from(r.data, 'base64'));
await browser.close();
