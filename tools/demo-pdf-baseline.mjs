/* =============================================================================
 * demo-pdf-baseline.mjs —— 一键实操演示：签署流程基线怎么用、能查出什么
 * -----------------------------------------------------------------------------
 * 这个脚本不是回归测试，是**给你手动看结果的演示**。每一步都会打印人可读的
 * 结论，并生成产物 PDF 供你用 Acrobat / 福昕打开核对。
 *
 * 用法：
 *   1) 构建 nodejs 产物（只需一次，或改代码后重建）
 *        export PATH="/d/application/nvm/v22.0.0:$HOME/.cargo/bin:$PATH"
 *        wasm-pack build --target nodejs --out-dir .tmp/pkg-node --out-name dianju_wasm_seal
 *   2) 运行
 *        node tools/demo-pdf-baseline.mjs
 *
 * 会生成：
 *   .tmp/demo-1-two-signed.pdf      两方签完（原样）
 *   .tmp/demo-2-baseline-sealed.pdf 打完基线
 *   .tmp/demo-3-attacked.pdf        模拟第三方加章 + 2 枚基线 → 被查出来
 * ========================================================================== */
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const ROOT = 'D:/workspace/self/rust-wasm-seal';
const TMP = `${ROOT}/.tmp`;
const PKG = `${TMP}/pkg-node/dianju_wasm_seal.js`;

if (!existsSync(PKG)) {
  console.error(`缺少 ${PKG}\n请先构建：wasm-pack build --target nodejs --out-dir .tmp/pkg-node --out-name dianju_wasm_seal`);
  process.exit(2);
}
const wasm = require(PKG);
const J = (s) => JSON.parse(s);

const hr = (t) => console.log(`\n${'─'.repeat(66)}\n${t}\n${'─'.repeat(66)}`);
const dump = (r, keys) => {
  for (const k of keys) console.log(`  ${k.padEnd(22)} ${JSON.stringify(r[k])}`);
};

// 样本：两方签完、覆盖到文件尾、修订数自洽
const TWO = `${TMP}/docmdp_2sign.pdf`;
// 样本：三枚真章（用它代表「两方签完 + 第三方又正规盖了一枚」的最终形态）
const THREE = `${TMP}/selftest.pdf`;
if (!existsSync(TWO) || !existsSync(THREE)) {
  console.error(`缺少样本：\n  ${TWO}\n  ${THREE}`);
  process.exit(2);
}
const two = readFileSync(TWO);
const three = readFileSync(THREE);
writeFileSync(`${TMP}/demo-1-two-signed.pdf`, two);

// ─────────────────────────────────────────────────────────────
hr('① 两方签完：结构完全自洽，但判不出「以后还会不会有人加章」');

const a = J(wasm.pdf_analyze(new Uint8Array(two)));
dump(a, ['verdict', 'total_signatures', 'revisions', 'covers_to_eof', 'baseline_present']);
console.log('\n  说明：');
(a.notes || []).forEach((n) => console.log(`    · ${n}`));

// ─────────────────────────────────────────────────────────────
hr('② 流程结束 → 打基线（SetPdfBaseline 的等价调用）');

const blJson = wasm.pdf_baseline_compute(new Uint8Array(two));
const bl = J(blJson);
console.log('  基线内容：');
dump(bl, ['sig_count', 'revisions', 'last_sig_sm3', 'created']);
console.log(`  field_names            ${JSON.stringify(bl.field_names)}`);
console.log(`  signer_cns             ${JSON.stringify(bl.signer_cns)}`);
console.log(`  signer_fps             ${JSON.stringify((bl.signer_fps || []).map((x) => x.slice(0, 16) + '…'))}`);

const sealed = Buffer.from(wasm.pdf_baseline_write(new Uint8Array(two), blJson));
writeFileSync(`${TMP}/demo-2-baseline-sealed.pdf`, sealed);
console.log(`\n  写入结果：${two.length} → ${sealed.length} 字节（+${sealed.length - two.length}）`);
console.log(`  旧字节仍是前缀：${sealed.subarray(0, two.length).equals(two)}  ← 原有签名一个字节没动`);

const b = J(wasm.pdf_analyze(new Uint8Array(sealed)));
console.log('\n  写完基线再验一次（不应自伤）：');
dump(b, ['verdict', 'total_signatures', 'revisions', 'unsigned_revisions', 'baseline_present']);

// ─────────────────────────────────────────────────────────────
hr('③ 第三方在别的平台正规盖一枚合规章 → 关键对比');

console.log('  【无基线时】看看引擎说啥：');
const c1 = J(wasm.pdf_analyze(new Uint8Array(three)));
dump(c1, ['verdict', 'total_signatures', 'revisions', 'covers_to_eof', 'unsigned_revisions']);
console.log('  ↑ 证书真、验签过、覆盖到尾、修订自洽 → 只能说 clean');
console.log('    这正是基线的意义：文件本身不知道「本该几枚章」');

// 注意：这里刻意用**同一份文件的子集基线**来模拟真实场景。
//
// .tmp/selftest.pdf 有 3 枚真章，我取其中**前 2 枚**算出基线，等价于
// 「当初两方签完时打了基线，之后第三方又盖了第 3 枚」。
// 直接用 docmdp_2sign 的基线去核对是不对的 —— 那是**另一份文件**，
// 锚点天然对不上，会连带报「原有章被改动」，属于错配而非真实场景。
//
// 取前 2 枚的做法：从基线 JSON 里裁掉最后一条。真实业务里基线就是
// 当时那 2 枚算出来的，所以这里改 JSON 与「当时就只签了 2 枚」等价。
const bl3 = J(wasm.pdf_baseline_compute(new Uint8Array(three)));
const bl2of3 = {
  ...bl3,
  sig_count: 2,
  field_names: bl3.field_names.slice(0, 2),
  signer_fps: bl3.signer_fps.slice(0, 2),
  signer_cns: bl3.signer_cns.slice(0, 2),
};
console.log(`\n  假定基线（当初只有前 2 枚章）：`);
console.log(`    sig_count = 2, 签署人 = ${JSON.stringify(bl2of3.signer_cns)}`);

const c2 = J(wasm.pdf_analyze_with_baseline
  ? wasm.pdf_analyze_with_baseline(new Uint8Array(three), JSON.stringify(bl2of3))
  : wasm.pdf_baseline_check(new Uint8Array(three), JSON.stringify(bl2of3)));

// pdf_analyze 读的是**文件内**基线；这份文件里没有基线键，
// 所以这里直接用 pdf_baseline_check 做外部基线核对（服务端审计口径）。
console.log('\n  【有基线时】同一份文件（外部基线，不写进文件）：');
dump(c2, ['ok', 'expected', 'actual', 'anchor_intact']);
console.log(`  added                  ${JSON.stringify(c2.added)}`);
console.log('\n  说明：');
(c2.notes || []).forEach((n) => console.log(`    · ${n}`));

// 再把基线写进文件，走完整的 pdf_analyze 链路（这就是产品里的体验）
const stale = Buffer.from(wasm.pdf_baseline_write(new Uint8Array(three), JSON.stringify(bl2of3)));
writeFileSync(`${TMP}/demo-3-attacked.pdf`, stale);
const c3 = J(wasm.pdf_analyze(new Uint8Array(stale)));
console.log('\n  【写进文件后】走完整判定链路：');
dump(c3, ['verdict', 'baseline_sig_count', 'total_signatures']);
console.log('\n  说明：');
(c3.notes || []).forEach((n) => console.log(`    · ${n}`));

// ─────────────────────────────────────────────────────────────
hr('④ 单独用基线核对（服务端审计场景：不加载引擎，直接喂字节）');

const chk = J(wasm.pdf_baseline_check(new Uint8Array(stale), JSON.stringify(bl2of3)));
dump(chk, ['ok', 'expected', 'actual', 'anchor_intact']);
console.log(`  added                  ${JSON.stringify(chk.added)}`);

// ─────────────────────────────────────────────────────────────
hr('产物');
console.log(`  ${TMP}/demo-1-two-signed.pdf       两方签完`);
console.log(`  ${TMP}/demo-2-baseline-sealed.pdf  打完基线（可用 PDF 工具打开，搜 /DianjuBaseline）`);
console.log(`  ${TMP}/demo-3-attacked.pdf         3 枚章 + 2 枚基线 → 应报 post_baseline_sign`);
console.log(`\n  自查命令（找基线键）：`);
console.log(`    grep -c DianjuBaseline .tmp/demo-2-baseline-sealed.pdf`);
