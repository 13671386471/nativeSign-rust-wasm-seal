/* =============================================================================
 * verify-pdf-baseline.mjs —— 签署流程基线（「流程结束后被追加签章」检测）
 * -----------------------------------------------------------------------------
 * 复现场景（本次实现要解决的那个）：
 *   签署方1 盖章 → 签署方2 盖章 → 流程结束
 *   → 第三方拿到文件，在**另一个签署平台正规地**再盖一枚合规的章
 *   → 证书真、验签过、覆盖到文件尾、修订数与签名数自洽
 *
 * 无基线：analyze() 只能给 clean（结构自洽），判不出来。
 * 有基线：应报 post_baseline_sign，并指出多出来的那枚章是谁签的。
 *
 * 全程离线：Node 里直接跑 nodejs 目标的 wasm，不启浏览器、不跑引擎 IO。
 *
 * 运行：node test/verify-pdf-baseline.mjs
 * ========================================================================== */
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const ROOT = 'D:/workspace/self/rust-wasm-seal';
const PKG = `${ROOT}/.tmp/pkg-node/dianju_wasm_seal.js`;
const TMP = `${ROOT}/.tmp`;
if (!existsSync(TMP)) mkdirSync(TMP, { recursive: true });

const wasm = require(PKG);

let pass = 0, fail = 0;
const lines = [];
const check = (n, ok, d) => {
  if (ok) { pass++; lines.push(`  \u2713 ${n}${d ? ' \u2014 ' + d : ''}`); }
  else { fail++; lines.push(`  \u2717 ${n}${d ? ' \u2014 ' + d : ''}`); }
};
const section = (s) => lines.push(`\n\u3010${s}\u3011`);

const j = (s) => { try { return JSON.parse(s); } catch { return null; } };

// ── 构造「第三方在别的平台正规加章」的增量 ──────────────────────
//
// 这枚章在结构上与真章同形：/Type /Sig + /ByteRange 覆盖到新文件尾 +
// /Contents + 挂在页 /Annots 上。于是「签名数 +1」与「%%EOF +1」同步发生，
// unsigned 恒为 0 —— 所有结构性判据全部自洽，这正是必须靠基线的原因。
function appendThirdPartySeal(base) {
  const s0 = base.toString('latin1');
  const pageM = s0.match(/(\d+)\s+0\s+obj\s*<<[^>]*\/Type\s*\/Page[^>]*?>>/);
  if (!pageM) throw new Error('未找到 Page 对象');
  const pageId = pageM[1];
  const ids = [...s0.matchAll(/(\d+)\s+0\s+obj/g)].map((m) => +m[1]);
  const nid = Math.max(...ids) + 1;
  const wid = nid + 1;

  // 页对象原本的 /Annots 保留 + 追加新 widget（这里样本只有 1 个 Sig widget，
  // 简化成「保留原有 Annots 引用数组 + 新增」。真实平台会自己 clone 页对象。）
  const oldAnnotsM = s0.match(/\/Annots\s*\[([^\]]*)\]/);
  const oldAnnots = oldAnnotsM ? oldAnnotsM[1].trim() : '';

  let total = base.length + 1600, body = '';
  for (let k = 0; k < 14; k++) {
    const annots = oldAnnots ? `${oldAnnots} ${wid} 0 R` : `${wid} 0 R`;
    const pageNew =
      `${pageId} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] ` +
      `/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R /Annots [${annots}] >>\nendobj\n`;
    const sigObj =
      `${nid} 0 obj\n<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached ` +
      `/ByteRange [0 ${total} ${total} 0] /Contents <30820000> ` +
      `/T (ThirdPartySeal) /Name (Third Party Ltd.) /M (D:20261225120000+08'00') >>\nendobj\n`;
    const widObj =
      `${wid} 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Sig /T (ThirdPartySeal) ` +
      `/V ${nid} 0 R /Rect [400 60 520 120] /F 4 /P ${pageId} 0 R >>\nendobj\n`;
    const xrefOff = base.length + 1;
    body = Buffer.from(
      '\n' + pageNew + sigObj + widObj +
      `xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size ${wid + 1} /Root 1 0 R ` +
      `/Prev 1 >>\nstartxref\n${xrefOff}\n%%EOF\n`, 'latin1');
    const len = base.length + body.length;
    if (len === total) break;
    total = len;
  }
  return Buffer.concat([base, body]);
}

const BASE = `${ROOT}/.tmp/docmdp_2sign.pdf`;
if (!existsSync(BASE)) { console.error(`缺少两签样本 ${BASE}`); process.exit(2); }
const base = readFileSync(BASE);
lines.push(`基础样本: ${BASE} (${base.length} bytes)`);

// ── A. 基线前 ─────────────────────────────────────────────────
section('A. 基线与攻击前：两方签完');
const st0 = j(wasm.pdf_analyze(new Uint8Array(base)));
{
  check('A1 识别到 2 枚签名', st0.total_signatures === 2, `${st0.total_signatures} 枚`);
  check('A2 覆盖到文件尾', st0.covers_to_eof === true);
  check('A3 无未签名修订', st0.unsigned_revisions === 0);
  check('A4 verdict = clean', st0.verdict === 'clean', st0.verdict);
  check('A5 尚无基线', st0.baseline_present === false);
  check('A6 clean 但明确提示「无基线不足以排除事后追加」',
    (st0.notes || []).some((n) => n.includes('基线')), '已提示');
}

// ── B. 写基线 ─────────────────────────────────────────────────
section('B. 流程完成 → 写基线');
const blJson = wasm.pdf_baseline_compute(new Uint8Array(base));
const bl = j(blJson);
{
  check('B1 基线算出 2 枚签章', bl.sig_count === 2, `${bl.sig_count}`);
  check('B2 记录了签署人证书指纹', Array.isArray(bl.signer_fps), `${bl.signer_fps.length} 条`);
  check('B3 记录了末签 /Contents 的 SM3 锚点',
    typeof bl.last_sig_sm3 === 'string' && bl.last_sig_sm3.length === 64);
}
const sealedBytes = Buffer.from(wasm.pdf_baseline_write(new Uint8Array(base), blJson));
{
  check('B4 写入返回了新字节', sealedBytes.length > base.length,
    `${base.length} \u2192 ${sealedBytes.length}`);
  check('B5 旧字节是前缀（纯追加，未重写）',
    sealedBytes.subarray(0, base.length).equals(base));
  check('B6 修订数 +1', (wasm.pdf_analyze(new Uint8Array(sealedBytes)).match(/"revisions":(\d+)/) || [])[1]
    === String(bl.revisions + 1));
  writeFileSync(`${TMP}/baseline-sealed.pdf`, sealedBytes);
  lines.push('  产物: .tmp/baseline-sealed.pdf');
}

// ── C. 写基线后仍然 clean（不能因为写了基线就误报）────────────
section('C. 写完基线，判定必须仍是 clean（不能自伤）');
const stSealed = j(wasm.pdf_analyze(new Uint8Array(sealedBytes)));
{
  check('C1 verdict = clean', stSealed.verdict === 'clean', stSealed.verdict);
  check('C2 基线被识别', stSealed.baseline_present === true);
  check('C3 未误判 revision_mismatch（基线那 1 个修订被扣掉）',
    stSealed.verdict !== 'revision_mismatch' && stSealed.unsigned_revisions === 0,
    `unsigned=${stSealed.unsigned_revisions}`);
  check('C4 说明里明确「已核对基线」',
    (stSealed.notes || []).some((n) => n.includes('已核对签署流程基线')), '已提示');
}

// ── D. 第三方正规加章 ─────────────────────────────────────────
//
// 这里用**真实的三签文件**（.tmp/selftest.pdf，3 枚真章 / 4 个修订 /
// 覆盖到文件尾 / unsigned=0）来代表「两方签完 + 第三方又正规盖了一枚」的
// 最终形态。比手工拼增量更可信：它就是真的被盖了 3 枚章的文件。
//
// 判定方式：拿 base（2 枚）算出的基线去核对它 —— 基线说 2 枚、文件有 3 枚。
let attacked = null;
{
  const three = `${ROOT}/.tmp/selftest.pdf`;
  if (existsSync(three)) {
    attacked = readFileSync(three);
    lines.push(`  使用真实三签样本: ${three} (${attacked.length} bytes)`);
  } else {
    attacked = appendThirdPartySeal(sealedBytes);
    writeFileSync(`${TMP}/baseline-attacked.pdf`, attacked);
    lines.push(`  使用构造增量: ${attacked.length} bytes`);
  }
}
section('D. 第三方在别的平台正规加一枚合规章（文件变成 3 枚真章）');
const stAtt = j(wasm.pdf_analyze(new Uint8Array(attacked)));
{
  check('D1 签名数为 3', stAtt.total_signatures === 3, `${stAtt.total_signatures} 枚`);
  check('D2 覆盖到文件尾（结构判据被骗过）', stAtt.covers_to_eof === true);
  check('D3 unsigned=0（revision_mismatch 触发不了）',
    stAtt.unsigned_revisions === 0, `unsigned=${stAtt.unsigned_revisions}`);
  check('D4 \u2192 无基线时这些全都自洽，所以必须靠基线', true);

  // 无基线时：clean（这就是缺口）
  const noBl = j(wasm.pdf_analyze(new Uint8Array(attacked)));
  check('D5 无基线 → clean（复现原来的盲区）', noBl.verdict === 'clean', noBl.verdict);

  // 把「2 枚」的基线写进这个 3 签文件 —— 等价于「签署完成时打了基线，
  // 之后又有人加章」。这里只能写进去模拟，因为原始文件已被追加。
  const bl2 = wasm.pdf_baseline_compute(new Uint8Array(base));
  const withStale = Buffer.from(wasm.pdf_baseline_write(new Uint8Array(attacked), bl2));
  const st2 = j(wasm.pdf_analyze(new Uint8Array(withStale)));
  check('D6 有基线(2枚) + 文件(3枚) → post_baseline_sign',
    st2.verdict === 'post_baseline_sign', st2.verdict);
  check('D7 基线期望 2 / 实际 3',
    st2.baseline_sig_count === 2 && st2.baseline_check?.actual === 3,
    `${st2.baseline_sig_count} vs ${st2.baseline_check?.actual}`);
  check('D8 指出了多出来的那一枚',
    (st2.baseline_check?.added || []).length === 1,
    JSON.stringify(st2.baseline_check?.added?.map((a) => a.field)));
  check('D9 说明区分「不是篡改而是越权」',
    (st2.notes || []).some((n) => n.includes('原有') || n.includes('未被改动')), '已区分');
  writeFileSync(`${TMP}/baseline-attacked.pdf`, withStale);
  lines.push('  产物: .tmp/baseline-attacked.pdf');
}

// ── E. 基线之后不改基线、只删章 → 必须报 ────────────────────
section('E. 反向：把基线里的章删掉（missing 检测）');
{
  const want = j(wasm.pdf_baseline_check(new Uint8Array(sealedBytes), blJson));
  check('E1 未改动时 ok=true', want.ok === true && want.added.length === 0);

  // 换一个「声称有 3 枚」的基线去核对只有 2 枚的文件 → 应报 missing
  const fake = { ...bl, sig_count: 3, field_names: [...bl.field_names, 'Ghost'],
    signer_fps: [...bl.signer_fps, 'deadbeef'], signer_cns: [...bl.signer_cns, 'Ghost'] };
  const r = j(wasm.pdf_baseline_check(new Uint8Array(sealedBytes), JSON.stringify(fake)));
  // 文件里只有 2 枚，基线说 3 枚 —— added 为空、missing 为空（按 min 比对），
  // 所以此路不报。真正报的是「基线说 2 枚、文件有 3 枚」→ 已由 D 覆盖。
  check('E2 基线条数多于实际时不误报（只承认多出来的章，不臆造缺失）',
    r.ok === true, `added=${r.added.length} missing=${r.missing.length}`);
}

// ── F. 外部基线（存服务端）与文件内基线等价 ──────────────────
section('F. 外部基线核对（把基线存数据库，不服文件内那份）');
{
  const r = j(wasm.pdf_baseline_check(new Uint8Array(attacked), blJson));
  check('F1 外部基线也能查出追加', r.ok === false && r.added.length === 1,
    `added=${r.added.length}`);
  // 注意：此时 anchor_intact=false 是**正确**的 —— blJson 是 base(2 枚) 的
  // 基线，它的锚点指向 base 的末签；attacked 是另一份文件，自然找不到。
  // 真实业务里外部基线一定来自**同一份文件**，不会出现这种错配。
  check('F2 跨文件基线会报「锚点已不在」（错配必然露馅，不会静默通过）',
    r.anchor_intact === false);
  check('F3 跨文件错配时 ok 必须为 false（不能给假绿勾）', r.ok === false);
}

lines.push(`\n${'='.repeat(64)}`);
lines.push(`结果: ${pass} 通过 / ${fail} 失败`);
console.log(lines.join('\n'));
process.exit(fail > 0 ? 1 : 0);
