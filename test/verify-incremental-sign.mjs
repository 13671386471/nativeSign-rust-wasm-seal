/* =============================================================================
 * verify-incremental-sign.mjs — 增量更新签章验证
 * -----------------------------------------------------------------------------
 * 需求背景：旧实现用 Document::save_to() **全量重写**，每保存一次就把整份文件
 * 从头重写，前一方已有的签名（ByteRange 覆盖旧字节）全部失效 —— 文档只能签一次。
 * PDF 规范的做法是**增量更新**：旧字节一字节不动，新版本追加到文件末尾，
 * trailer 的 /Prev 指回上一版 xref。这才让多方会签成立。
 *
 * 本脚本验证的核心不变量：
 *   A. 首次保存后
 *      A1 %%EOF 至少 1 次
 *      A2 产物以原文件字节为**前缀**（增量更新的定义，旧签名不失效的物理保证）
 *      A3 原文件长度之后确有新版本（含 %PDF- 头）
 *      A4 出现 /Prev 指回上一版
 *      A5 追加部分含 /Type /Sig 与 /Subtype /Widget
 *      A6 ByteRange 已填成非零（不再是 [0 0 0 0] 占位）
 *
 *   B. 二次落章后再保存（多方会签模拟）
 *      B1 第二次产物以第一次产物为前缀（第一方签名不被破坏）
 *      B2 %%EOF 计数比第一次多（又追加了一个版本）
 *      B3 第一枚签名域的 /Contents 一字未变（增量更新最硬的证据）
 *      B4 两个签名域都在
 *
 *   C. 已签章不重复嵌入（优先级 2 回归）
 *      C1 无新章时重复保存不追加版本
 *      C2 Widget 数量 == 落章数，不翻倍
 *
 *   D. 增量产物能被引擎重新加载渲染（结构完整性）
 *   E. 全程无页面异常
 *
 * 注意：SaveTo 的落盘是 <a download>，测试里拿不到文件，所以统一走
 *      GetDocumentData() 读引擎内存里的 raw_data（它就是写进下载文件的字节）。
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, readFileSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const results = [];
function check(name, ok, detail) {
  if (ok) { pass++; results.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; results.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
}
const section = (s) => results.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('incr'), port: 9570 });
const page = await browser.newPage();

const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
  if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') {
    errs.push('ERR: ' + (m.params.args || []).map((a) => a.value ?? a.description ?? a.type).join(' '));
  }
});

await page.send('Page.navigate', { url: URL });
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.OFD_Plugin').catch(() => false)),
  { timeout: 60000, label: 'engine ready' });

const countOf = (s, sub) => {
  let n = 0, i = 0;
  for (;;) {
    const p = s.indexOf(sub, i);
    if (p < 0) break;
    n++; i = p + sub.length;
  }
  return n;
};

/* 载入原始 PDF 的字节（Node 侧），作为「旧字节前缀」比对基准 */
const SRC = 'D:/workspace/self/rust-wasm-seal/test_labor_contract.pdf';
const srcBytes = readFileSync(SRC);

const loadFromUrl = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  const buf = await res.arrayBuffer();
  const f = new File([buf], ${JSON.stringify(name)});
  await window.__app.loadDocument(f);
  await new Promise(r => setTimeout(r, 800));
  return 'ok';
})()`);

/* 落一章。AddSeal 只写引擎状态，不会同步 JS 侧 S.seals，必须显式 refreshSeals()。
 * c_pages 格式 "page,x,y,w,h"（这里坐标单位是 1/1000 pt 量级的页面内偏移）。 */
const placeOneSeal = (spec) => page.eval(`(async () => {
  const p = window.OFD_Plugin;
  const b64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
  p.SetCurrentSealInfo('测试章', b64, '测试人', 'SM2');
  const ret = await p.AddSeal(${JSON.stringify(spec)}, '', '');
  await window.__app.refreshSeals();
  await p.SetPageMode(1, 100);
  await new Promise(r => setTimeout(r, 500));
  return JSON.stringify({ ret, seals: window.__app.state.seals.length });
})()`);

/* 取引擎内存中的文档字节（等价于下载到的文件） */
const getDocBytes = () => page.eval(`(async () => {
  const u8 = await window.OFD_Plugin.GetDocumentData();
  let s = '';
  const CH = 0x8000;
  for (let i = 0; i < u8.length; i += CH) {
    s += String.fromCharCode.apply(null, Array.from(u8.subarray(i, i + CH)));
  }
  return JSON.stringify({ len: u8.length, b64: btoa(s) });
})()`);

const doSave = (fmt = 'pdf') => page.eval(`(async () => {
  try {
    const ret = await window.OFD_Plugin.SaveTo('test_signed.${fmt}', '${fmt}', 0);
    return String(ret);
  } catch (e) { return 'THROW:' + String(e); }
})()`);

/* ═══════════ 前置 ═══════════ */
section('前置');
await loadFromUrl('/test_labor_contract.pdf', 'test_labor_contract.pdf');
const apiOk = await page.eval('!!(window.__app && window.OFD_Plugin)');
check('P1 引擎 API 可用', apiOk === true, String(apiOk));

/* ═══════════ A. 首次保存 ═══════════ */
section('A. 首次落章并保存（增量版本 1）');

const placed1 = await placeOneSeal('0,25000,0,0,25000');
let p1 = {}; try { p1 = JSON.parse(placed1); } catch { p1 = { ret: placed1 }; }
check('A0 落章成功', p1.ret === 1 && p1.seals >= 1, `AddSeal=${p1.ret}, seals=${p1.seals}`);

const saveRet1 = await doSave();
check('A0b SaveTo 返回成功', saveRet1 === '1', saveRet1);

const dump1 = JSON.parse(await getDocBytes());
const bytes1 = Buffer.from(dump1.b64, 'base64');
writeFileSync(`${OUT}/incr_after_1.pdf`, bytes1);

const str1 = bytes1.toString('latin1');
const eof1 = countOf(str1, '%%EOF');
check('A1 %%EOF 至少 1 次', eof1 >= 1, `%%EOF=${eof1}`);
check('A2 产物以原文件字节为前缀（增量更新的定义）',
  bytes1.length > srcBytes.length && bytes1.subarray(0, srcBytes.length).equals(srcBytes),
  `src=${srcBytes.length}, out=${bytes1.length}`);
check('A3 原文件长度之后确有新版本（含 %PDF- 头）',
  bytes1.subarray(srcBytes.length).toString('latin1').includes('%PDF-'),
  `追加 ${bytes1.length - srcBytes.length} bytes`);
check('A4 出现 /Prev 指回上一版', countOf(str1, '/Prev') >= 1, `/Prev=${countOf(str1, '/Prev')}`);
const sigCnt1 = countOf(str1, '/Type /Sig') + countOf(str1, '/Type/Sig');
const widCnt1 = countOf(str1, '/Subtype /Widget') + countOf(str1, '/Subtype/Widget');
check('A5 追加部分含 /Type /Sig 与 /Subtype /Widget', sigCnt1 >= 1 && widCnt1 >= 1,
  `/Type /Sig=${sigCnt1}, /Subtype /Widget=${widCnt1}`);

const brMatch = str1.match(/\/ByteRange\s*\[[^\]]*\]/g) || [];
const brValues = brMatch.map((m) => m.replace(/\/ByteRange\s*\[|\]/g, '').trim().split(/\s+/).map(Number));
const brOk = brValues.some((v) => v.length === 4 && v[0] === 0 && v[1] > 0 && v[3] > 0);
check('A6 ByteRange 已填成非零', brOk, JSON.stringify(brValues));

/* ═══════════ B. 二次落章并保存 ═══════════ */
section('B. 二次落章并保存（增量版本 2，验证第一方签名不被破坏）');

const grabContents = (s, objId) => {
  const at = s.indexOf(`${objId} 0 obj`);
  if (at < 0) return null;
  const cIdx = s.indexOf('/Contents', at);
  if (cIdx < 0) return null;
  const p = s.indexOf('<', cIdx);
  if (p < 0) return null;
  const end = s.indexOf('>', p);
  if (end < 0) return null;
  return s.slice(p + 1, end);
};
const sigObjIds1 = [...str1.matchAll(/(\d+) 0 obj\s*<<[\s\S]{0,300}?\/Type\s*\/Sig/g)].map((m) => Number(m[1]));
const firstSigId = sigObjIds1[sigObjIds1.length - 1];
const firstContents = firstSigId != null ? grabContents(str1, firstSigId) : null;
check('B0 第一版里定位到签名域', firstSigId != null && !!firstContents,
  `sig_obj=${firstSigId}, contents_len=${firstContents ? firstContents.length : 0}`);

const placed2 = await placeOneSeal('1,20000,30000,0,20000');
let p2 = {}; try { p2 = JSON.parse(placed2); } catch { p2 = { ret: placed2 }; }
// AddSeal 的返回值是**累计章数**（第一次 1、第二次 2），不是布尔成功标志
check('B0c 第二枚章落章成功', p2.ret === 2 && p2.seals >= 2, `AddSeal=${p2.ret}, seals=${p2.seals}`);

const saveRet2 = await doSave();
check('B0b 第二次保存返回成功', saveRet2 === '1', saveRet2);

const dump2 = JSON.parse(await getDocBytes());
const bytes2 = Buffer.from(dump2.b64, 'base64');
writeFileSync(`${OUT}/incr_after_2.pdf`, bytes2);
const str2 = bytes2.toString('latin1');

check('B1 第二次产物以第一版产物为前缀（第一方签名字节未动）',
  bytes2.length >= bytes1.length && bytes2.subarray(0, bytes1.length).equals(bytes1),
  `v1=${bytes1.length}, v2=${bytes2.length}`);
const eof2 = countOf(str2, '%%EOF');
check('B2 %%EOF 计数比第一次多（又追加一个版本）', eof2 > eof1, `${eof1} → ${eof2}`);

const firstContentsAfter = firstSigId != null ? grabContents(str2, firstSigId) : null;
check('B3 第一枚签名域的 /Contents 一字未变（增量更新最硬证据）',
  !!firstContents && firstContentsAfter === firstContents,
  firstContentsAfter === firstContents ? `len=${firstContents?.length}` : 'CHANGED');

const sigCnt2 = countOf(str2, '/Type /Sig') + countOf(str2, '/Type/Sig');
check('B4 两个签名域都在', sigCnt2 >= 2, `/Type /Sig=${sigCnt2}`);

/* ═══════════ C. 已签章不重复嵌入 ═══════════ */
section('C. 已签章不重复嵌入');

const saveRet3 = await doSave();
const dump3 = JSON.parse(await getDocBytes());
const bytes3 = Buffer.from(dump3.b64, 'base64');
check('C1 无新章时重复保存不追加版本（pending 为空即原样返回）',
  bytes3.length === bytes2.length, `v2=${bytes2.length}, v3=${bytes3.length}`);

const widCnt2 = countOf(str2, '/Subtype /Widget') + countOf(str2, '/Subtype/Widget');
check('C2 Widget 数量 == 落章数（未翻倍）', widCnt2 === 2, `Widget=${widCnt2}, 落章=2`);

/* ═══════════ D. 结构完整性 ═══════════ */
section('D. 结构完整性');
const reload = await page.eval(`(async () => {
  try {
    const u8 = await window.OFD_Plugin.GetDocumentData();
    const f = new File([u8], 'roundtrip.pdf');
    await window.__app.loadDocument(f);
    await new Promise(r => setTimeout(r, 900));
    return JSON.stringify({
      ok: true,
      canvases: document.querySelectorAll('#screen canvas[data-page]').length,
      seals: window.__app.state.seals.length
    });
  } catch (e) { return JSON.stringify({ ok: false, err: String(e) }); }
})()`);
let rl = {};
try { rl = JSON.parse(reload); } catch { rl = { ok: false, err: reload }; }
check('D1 增量产物可被引擎重新加载渲染', rl.ok === true && rl.canvases >= 1,
  `canvases=${rl.canvases ?? '?'}, seals=${rl.seals ?? '?'}${rl.err ? ', err=' + rl.err : ''}`);

/* 重开文档后验签应能进行：右键菜单的 verify 字段就是真实验签结果。
 * 没有独立的 VerifySealAt 导出，验签由 ShowSealContextMenu 内部驱动。 */
const verifyRes = await page.eval(`(async () => {
  const S = window.__app.state;
  if (!S.seals.length) return JSON.stringify({ skipped: true });
  const s = S.seals[0];
  const c = document.querySelector('#screen canvas[data-page="' + s.page + '"]');
  if (!c) return JSON.stringify({ err: 'no canvas' });
  const r = c.getBoundingClientRect();
  window.OFD_Plugin.ShowSealContextMenu(s.page, r.width, r.height, s.x + s.w / 2, s.y + s.h / 2,
                                       r.left + s.x + s.w / 2, r.top + s.y + s.h / 2);
  await new Promise(res => setTimeout(res, 300));
  const root = document.querySelector('#screen') && document.body;
  const prop = document.getElementById('__seal_menu_prop');
  const verifyItem = document.getElementById('__seal_menu_verify');
  const del = document.getElementById('__seal_menu_delete');
  return JSON.stringify({
    // 重开后的文档自带签章（builtin_seal_count>0），按需求「删除印章」应被隐藏，
    // 所以这里判「验证/属性」在就算菜单正常，「删除」应当**不存在**。
    hasMenu: !!(verifyItem && prop),
    delHidden: del === null,
    builtin: window.__app.state.builtinSeals,
    seal: { p: s.page, x: Math.round(s.x), y: Math.round(s.y) }
  });
})()`);
let vres = {};
try { vres = JSON.parse(verifyRes); } catch { vres = { err: verifyRes }; }
check('D2 重开后印章可被识别并弹出菜单（验证/属性在，删除隐藏）',
  vres.hasMenu === true && vres.delHidden === true,
  JSON.stringify(vres).slice(0, 260));

/* ═══════════ E. 运行时健康 ═══════════ */
section('E. 运行时健康');
const realErrs = errs.filter((e) => !/favicon|Font|font|Download the React|ERR:  #/i.test(e));
check('E1 全程无页面异常', realErrs.length === 0, realErrs.slice(0, 3).join(' | ') || 'none');

console.log(results.join('\n'));
console.log(`\n${'='.repeat(64)}`);
console.log(`  增量更新签名验证: ${pass} 通过 / ${fail} 失败`);
console.log(`  产物: ${OUT}/incr_after_1.pdf, ${OUT}/incr_after_2.pdf`);
console.log(`${'='.repeat(64)}`);

await browser.close();
process.exit(fail === 0 ? 0 : 1);
