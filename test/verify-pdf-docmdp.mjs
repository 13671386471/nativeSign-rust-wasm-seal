/* =============================================================================
 * verify-pdf-docmdp.mjs — PDF DocMDP 封口 + 尾部追加检测回归
 * -----------------------------------------------------------------------------
 * 覆盖：
 *   A. 原始未签 PDF（无签名）
 *   B. 盖第 1 枚章 —— 第一签必须是**认证签名**
 *      B1 签名字典带 /Reference /TransformMethod /DocMDP /TransformParams /P 2
 *      B2 Catalog 带 /Perms << /DocMDP N 0 R >>，且 N 指向第一签
 *      B3 弹窗显示「认证签名(DocMDP) P=2」
 *      B4 coversToEof = 是，doc_verdict = clean，修订数 2 / 签名 1 自洽
 *   C. 盖第 2 枚章 —— 第二签**不得**再带 DocMDP
 *      C1 全文件 /TransformMethod /DocMDP 只有 1 处
 *      C2 /Perms 仍指向第一签
 *      C3 修订数 3 / 签名 2 自洽
 *   D. 签后追加伪造增量（P=2）
 *      D1 coversToEof = 否，尾部 N 字节未覆盖
 *      D2 报「文档已被修改」
 *   E. 把认证签名改成 P=1 后再追加 → 组态最严重的一档
 *      E1 弹窗出现「认证签名声明了「不允许任何修改」」
 *
 * 运行：node test/verify-pdf-docmdp.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 是最新产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const ROOT = 'D:/workspace/self/rust-wasm-seal';
const TMP = `${ROOT}/.tmp`;
if (!existsSync(TMP)) mkdirSync(TMP, { recursive: true });
const BASE_PDF = `${ROOT}/test_helvetica.pdf`;

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  ✓ ${n}${d ? ' — ' + d : ''}`); }
  else { fail++; lines.push(`  ✗ ${n}${d ? ' — ' + d : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('docmdp'), port: 9594 });
const page = await browser.newPage();

const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

/* 载入本地 PDF 文件（走 fetch + loadDocument，与既有用例一致） */
const loadPdf = (relPath, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify('/' + relPath)});
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], ${JSON.stringify(name)}, { type: 'application/pdf' }));
  await new Promise(r => setTimeout(r, 900));
  try { await window.__app.refreshSeals(); } catch (e) { /* ignore */ }
  await new Promise(r => setTimeout(r, 300));
  return 'ok';
})()`);

/* 落章：直接调 wasm 导出（AddSeal 坐标单位 = 页面宽高 / 50000） */
const addSealAt = (pageIdx, rawX, rawY) => page.eval(`(async () => {
  const p = window.OFD_Plugin;
  // 必须先把 current_seal_info 设好（含合法 PNG），否则 AddSeal 返 -1
  // 用 canvas 现场画一枚红圈印章，走与前端 generateDefaultSeal 相同的路子
  function makeSealB64() {
    const size = 240;
    const c = document.createElement('canvas');
    c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    ctx.strokeStyle = '#D81E06';
    ctx.lineWidth = 6;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2-10, 0, Math.PI*2); ctx.stroke();
    ctx.lineWidth = 2;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2-26, 0, Math.PI*2); ctx.stroke();
    ctx.fillStyle = '#D81E06';
    ctx.font = 'bold 56px sans-serif';
    ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    ctx.fillText('测试', size/2, size/2);
    const url = c.toDataURL('image/png');
    return url.split(',')[1];
  }
  const b64 = makeSealB64();
  p.SetCurrentSealInfo('测试印章', b64, '测试签署人', 'sm2');
  const r = await p.AddSeal(${JSON.stringify(`${0},${rawX},5,5,${rawY}`)}, '', 'AUTO_ADD_SEAL_FROM_PATH');
  let emb = -99;
  try { emb = await p.EmbedSignatures(); } catch (e) { emb = 'ERR:' + e; }
  // 直接调 wasm 绕过了前端封装，S.seals 不会自动同步，必须手动 refresh
  try { await window.__app.refreshSeals(); } catch (e) { /* ignore */ }
  return JSON.stringify({ add: r, emb });
})()`);

/* 读当前文档字节（base64） */
const getBytesB64 = () => page.eval(`(async () => {
  const p = window.OFD_Plugin;
  const data = await p.GetDocumentData();
  const u8 = new Uint8Array(data);
  let s = '';
  const CH = 0x8000;
  for (let i = 0; i < u8.length; i += CH) {
    s += String.fromCharCode.apply(null, u8.subarray(i, Math.min(i + CH, u8.length)));
  }
  return btoa(s);
})()`);

const listSeals = () => page.eval(`JSON.stringify(window.__app.state.seals.map(s => ({
  id: s.id, page: s.page, x: s.x, y: s.y, w: s.w, h: s.h,
  signed: s.signed, sealId: s.sealId || (s.seal_info && s.seal_info.sealId) || ''
})))`);

const rightClickAt = (pageIdx, ptX, ptY) => page.eval(`(() => {
  const c = document.querySelector('#screen canvas[data-page="${pageIdx}"]');
  if (!c) return 'no canvas';
  const r = c.getBoundingClientRect();
  const cx = ${ptX} * (r.width / 595.3);
  const cy = ${ptY} * (r.height / 841.9);
  c.dispatchEvent(new MouseEvent('contextmenu', {
    bubbles: true, cancelable: true, button: 2,
    clientX: r.left + cx, clientY: r.top + cy
  }));
  return 'ok';
})()`);

const closeOverlays = () => page.eval(`(() => {
  const ok = document.getElementById('__seal_verify_ok');
  if (ok) ok.click();
  const m = document.getElementById('__seal_menu_root');
  if (m) m.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  return 1;
})()`);

/* 右键某枚章 → 点「验证」→ 读弹窗文本（真实用户路径） */
async function verifySeal(seals, idx) {
  await closeOverlays();
  await sleep(150);
  const s = seals[idx];
  const pg = s.page ?? 0;
  await rightClickAt(pg, s.x + s.w / 2, s.y + s.h / 2);
  await sleep(300);
  const hit = await page.eval(`(() => {
    const el = document.getElementById('__seal_menu_verify');
    if (!el) return false;
    el.click();
    return true;
  })()`);
  if (!hit) return { hit: false, text: '' };
  await sleep(700);
  const text = await page.eval(`(() => {
    const root = document.getElementById('__seal_verify_modal');
    return root ? (root.innerText || '') : '';
  })()`);
  await closeOverlays();
  await sleep(150);
  return { hit: true, text };
}

/* 从 PDF 字节里做结构断言 */
const countDocMdpRefs = (buf) => (buf.toString('latin1').match(/\/TransformMethod\s*\/DocMDP/g) || []).length;
const findPermsRef = (buf) => {
  const m = buf.toString('latin1').match(/\/Perms\s*<<\s*\/DocMDP\s+(\d+)\s+\d+\s+R/);
  return m ? Number(m[1]) : null;
};
/* 逐对象扫描 /Type /Sig（不能用跨对象的懒匹配，会把下一个 obj 的 /Type /Sig 认成当前对象） */
const findSigObjIds = (buf) => {
  const s = buf.toString('latin1');
  const re = /(\d+)\s+0\s+obj([\s\S]*?)endobj/g;
  const out = [];
  let m;
  while ((m = re.exec(s))) {
    if (/\/Type\s*\/Sig\b/.test(m[2])) out.push(Number(m[1]));
  }
  return out;
};

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  /* ── A. 原始 PDF ── */
  section('A. 原始未签 PDF');
  await loadPdf('test_helvetica.pdf', 'docmdp_base.pdf');
  const sealsA = JSON.parse(await listSeals());
  check('A1 载入原始 PDF（无章）', sealsA.length === 0, `seals=${sealsA.length}`);

  /* ── B. 第一签 = 认证签名 ── */
  section('B. 盖第 1 枚章 → 第一签必须是认证签名 (P=2)');
  const r1 = JSON.parse(await addSealAt(0, 25000, 40000));
  check('B0 落章 + 嵌入成功', r1.add > 0 && r1.emb >= 1, `AddSeal=${r1.add}, Embed=${r1.emb}`);
  const b1 = Buffer.from(await getBytesB64(), 'base64');
  writeFileSync(`${TMP}/docmdp_1sign.pdf`, b1);

  check('B1 签名字典带 /TransformMethod /DocMDP', countDocMdpRefs(b1) === 1, `count=${countDocMdpRefs(b1)}`);
  check('B2 TransformParams 带 /P 2（允许多方续签）',
    /\/TransformParams[\s\S]{0,140}\/P\s+2/.test(b1.toString('latin1')));
  const permsRef1 = findPermsRef(b1);
  const sigIds1 = findSigObjIds(b1);
  check('B3 Catalog 带 /Perms /DocMDP', permsRef1 !== null, `DocMDP → ${permsRef1} 0 R`);
  check('B4 /Perms 指向的正是这条签名对象',
    permsRef1 !== null && sigIds1.includes(permsRef1), `perms=${permsRef1}, sigObjs=[${sigIds1}]`);

  const sealsB = JSON.parse(await listSeals());
  if (sealsB.length === 0) throw new Error('B 段落章失败，无章可验（先排查 AddSeal 返回码）');
  const vB = await verifySeal(sealsB, 0);
  lines.push('  · 第1签弹窗: ' + vB.text.replace(/\s+/g, ' ').slice(0, 340));
  check('B5 弹窗显示认证签名 P=2', vB.text.includes('认证签名(DocMDP)') && vB.text.includes('P=2'));
  check('B6 coversToEof = 是', vB.text.includes('是（最后一枚签名覆盖到文件尾）'));
  check('B7 修订数自洽', /2 个修订 \/ 1 条签名（自洽）/.test(vB.text), '期望 "2 个修订 / 1 条签名（自洽）"');
  check('B8 主结论不是「文档已被修改」', !vB.text.includes('文档已被修改'));

  /* ── C. 第二签不得带 DocMDP ── */
  section('C. 盖第 2 枚章 → 第二签不得再带 DocMDP');
  // 第二枚落在另一处，避免与第一枚重叠导致右键命中歧义
  const r2 = JSON.parse(await addSealAt(0, 10000, 15000));
  check('C0 第二枚章落章成功', r2.add > 0 && r2.emb >= 2, `AddSeal=${r2.add}, Embed=${r2.emb}`);
  const b2 = Buffer.from(await getBytesB64(), 'base64');
  writeFileSync(`${TMP}/docmdp_2sign.pdf`, b2);

  check('C1 全文件 /DocMDP 仍只有 1 处', countDocMdpRefs(b2) === 1, `count=${countDocMdpRefs(b2)}`);
  const permsRef2 = findPermsRef(b2);
  check('C2 /Perms 仍指向第一签（未被覆盖）', permsRef2 === permsRef1,
    `第1签后=${permsRef1}, 第2签后=${permsRef2}`);

  const sealsC = JSON.parse(await listSeals());
  // 取「后落的那一枚」—— 按 id 最大者（id 单调递增）
  const lastIdx = sealsC.map((s, i) => ({ i, id: Number(s.id) })).sort((a, b) => a.id - b.id).pop().i;
  const vC = await verifySeal(sealsC, lastIdx);
  lines.push('  · 末签弹窗: ' + vC.text.replace(/\s+/g, ' ').slice(0, 340));
  check('C3 覆盖行：末签显示"是"，非末签显示"—"（不误报）',
    vC.text.includes('是（最后一枚签名覆盖到文件尾）') || vC.text.includes('—（本枚不是最后一签'));
  check('C4 修订数自洽（3 修订 / 2 签名）', /3 个修订 \/ 2 条签名（自洽）/.test(vC.text));
  check('C5 认证签名仍显示 P=2', vC.text.includes('认证签名(DocMDP)') && vC.text.includes('P=2'));
  check('C6 主结论不是「文档已被修改」', !vC.text.includes('文档已被修改'));

  /* ── D. 签后追加伪造增量 ── */
  section('D. 签后追加伪造增量（认证签名 P=2）');
  // 追加一个**能正常打开**的伪造增量：新增一个对象 + 新 xref + trailer /Prev 指回旧 xref。
  // 关键点：/Root 必须沿用原值，否则文件解析不出来，"能看见但被改过"这个场景就不成立。
  const oldStr = b2.toString('latin1');
  const prevXref = (() => {
    const i = oldStr.lastIndexOf('startxref');
    const m = oldStr.slice(i).match(/startxref\s+(\d+)/);
    return m ? Number(m[1]) : 0;
  })();
  const rootRef = (() => {
    // 取最后一个 trailer 的 /Root
    const i = oldStr.lastIndexOf('/Root');
    const m = oldStr.slice(i).match(/\/Root\s+(\d+)\s+(\d+)\s+R/);
    return m ? `${m[1]} ${m[2]} R` : null;
  })();
  const maxObj = (() => {
    let mx = 0;
    for (const m of oldStr.matchAll(/(\d+)\s+0\s+obj/g)) mx = Math.max(mx, Number(m[1]));
    return mx;
  })();
  const newObjNo = maxObj + 1;
  const forgedObj = `\n${newObjNo} 0 obj\n<< /Producer (forged-incr) >>\nendobj\n`;
  const xrefStart = b2.length + forgedObj.length;
  const forgedTail = Buffer.from(
    forgedObj +
    `xref\n${newObjNo} 1\n${String(b2.length + 1).padStart(10, '0')} 00000 n \n` +
    `trailer\n<< /Size ${newObjNo + 1}${rootRef ? ` /Root ${rootRef}` : ''} /Prev ${prevXref} >>\n` +
    `startxref\n${xrefStart}\n%%EOF\n`,
    'latin1'
  );
  const forged = Buffer.concat([b2, forgedTail]);
  writeFileSync(`${TMP}/docmdp_appended.pdf`, forged);
  const tailBytes = forged.length - b2.length;
  await loadPdf('.tmp/docmdp_appended.pdf', 'docmdp_appended.pdf');
  lines.push(`  · 追加件: ${b2.length} → ${forged.length} bytes (+${tailBytes}), /Root=${rootRef}, /Prev=${prevXref}`);

  const sealsD = JSON.parse(await listSeals());
  if (sealsD.length === 0) throw new Error('D 段载入追加件后无章可验');
  // 取「后落的那一枚」（id 最大）—— 它才是覆盖到文件尾、能代表末签的章
  const lastIdxD = sealsD.map((s, i) => ({ i, id: Number(s.id) })).sort((a, b) => a.id - b.id).pop().i;
  const vD = await verifySeal(sealsD, lastIdxD);
  lines.push('  · 追加后末签弹窗: ' + vD.text.replace(/\s+/g, ' ').slice(0, 420));
  // P=2 只允许「填表单 / 继续签名 / 批注」，一个凭空捏造的对象追加不在授权范围内，
  // 所以引擎给出 appended_allowed（橙色）而非 clean —— 界面必须提示「签署后被追加」。
  // 关键断言：**不能是绿色「签名有效 · 该文档没有修改」**。
  check('D1 不再给出「该文档没有修改」的绿勾',
    !vD.text.includes('该文档没有修改'), 'verdict=' + vD.text.slice(0, 60));
  check('D2 明确提示「签署后被追加了内容」',
    vD.text.includes('文档在签署后被追加了内容') || vD.text.includes('文档已被修改'));
  check('D3 说明尾部有 N 字节未被任何签名覆盖',
    /未被任何签名覆盖|没有覆盖率|之间又被追加/.test(vD.text) && vD.text.includes(String(tailBytes)));
  check('D4 指出该追加未被签名保护（需人工核对）',
    vD.text.includes('未经签名保护') || vD.text.includes('不受保护'));

  /* ── E. 用合法的 P=1 文档再追加 → 一票判死 ── */
  section('E. 合法签出 P=1 的文档后再追加（违反"禁止任何修改"声明）');
  // 关键：必须**真正签出** P=1，不能事后改 /P 的字节。
  // 改字节会破坏第一签的摘要 → 验签在「签名无效」处截获，永远走不到
  // DocMDP 那条判定，等于没测到。这里走产品自己的开关。
  await page.eval(`(window.OFD_Plugin.SetDocMdpPerm(1), window.OFD_Plugin.GetDocMdpPerm())`);
  await loadPdf('test_helvetica.pdf', 'docmdp_p1_base.pdf');
  const rP1 = JSON.parse(await addSealAt(0, 25000, 40000));
  check('E0 以 P=1 落章 + 嵌入成功', rP1.add > 0 && rP1.emb >= 1, `AddSeal=${rP1.add}, Embed=${rP1.emb}`);
  const bP1 = Buffer.from(await getBytesB64(), 'base64');
  writeFileSync(`${TMP}/docmdp_p1.pdf`, bP1);
  check('E1 签名字典确实写了 /P 1',
    /\/TransformParams[\s\S]{0,140}\/P\s+1/.test(bP1.toString('latin1')));

  // 恢复默认，避免影响后续用例
  await page.eval(`(window.OFD_Plugin.SetDocMdpPerm(0), window.OFD_Plugin.GetDocMdpPerm())`);

  // 在同一份合法 P=1 文件上追加伪造增量
  const p1Str = bP1.toString('latin1');
  const prevX2 = (() => {
    const i = p1Str.lastIndexOf('startxref');
    const m = p1Str.slice(i).match(/startxref\s+(\d+)/);
    return m ? Number(m[1]) : 0;
  })();
  const rootRef2 = (() => {
    const i = p1Str.lastIndexOf('/Root');
    const m = p1Str.slice(i).match(/\/Root\s+(\d+)\s+(\d+)\s+R/);
    return m ? `${m[1]} ${m[2]} R` : '';
  })();
  const maxObj2 = (() => {
    let mx = 0;
    for (const m of p1Str.matchAll(/(\d+)\s+0\s+obj/g)) mx = Math.max(mx, Number(m[1]));
    return mx;
  })();
  const nn = maxObj2 + 1;
  const obj2 = `\n${nn} 0 obj\n<< /Producer (forged-p1) >>\nendobj\n`;
  const xs2 = bP1.length + obj2.length;
  const p1app = Buffer.concat([bP1, Buffer.from(
    obj2 + `xref\n${nn} 1\n${String(bP1.length + 1).padStart(10, '0')} 00000 n \n` +
    `trailer\n<< /Size ${nn + 1}${rootRef2 ? ` /Root ${rootRef2}` : ''} /Prev ${prevX2} >>\n` +
    `startxref\n${xs2}\n%%EOF\n`, 'latin1')]);
  writeFileSync(`${TMP}/docmdp_p1_appended.pdf`, p1app);
  await loadPdf('.tmp/docmdp_p1_appended.pdf', 'docmdp_p1_appended.pdf');
  const sealsE = JSON.parse(await listSeals());
  if (sealsE.length === 0) throw new Error('E 段载入 P=1 追加件后无章可验');
  const vE = await verifySeal(sealsE, sealsE.length - 1);
  lines.push('  · P=1 追加后弹窗: ' + vE.text.replace(/\s+/g, ' ').slice(0, 420));
  check('E2 认证签名显示 P=1', vE.text.includes('P=1') && vE.text.includes('不允许任何修改'));
  check('E3 报「文档已被修改」', vE.text.includes('文档已被修改'));
  check('E4 说明违反了"不允许任何修改"声明',
    vE.text.includes('不允许任何修改') && vE.text.includes('又追加了内容'));

} catch (e) {
  lines.push(`\n!!! 异常: ${e && e.stack || e}`);
  fail++;
} finally {
  lines.push('');
  if (errs.length) {
    lines.push('页面异常:');
    for (const e of errs.slice(0, 8)) lines.push('  ' + e);
  }
  lines.push(`\n结果: ${pass} 通过 / ${fail} 失败`);
  console.log(lines.join('\n'));
  try { browser.close(); } catch { /* ignore */ }
  process.exit(fail === 0 ? 0 : 1);
}
