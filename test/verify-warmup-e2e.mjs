/* =============================================================================
 * verify-warmup-e2e.mjs — 预热对「首次落章+嵌入」真实耗时的影响
 * -----------------------------------------------------------------------------
 * 目的：证明 index.html 里的 warmup_crypto 真的把 8 秒成本从用户操作路径挪走了。
 *
 * 关键设计：**必须在同一个浏览器会话里对比两个页面状态**是不现实的（预热是
 * wasm 实例级的，一旦预热就再也回不去）。所以这里只测预热已生效的情况：
 * 若首次「落章+嵌入」耗时在百毫秒量级，就说明 8 秒确实不在用户路径上了。
 *
 * 参照数据（修复前实测）：
 *   AddSeal 70.5ms + EmbedSignatures 9389.1ms
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';

let pass = 0, fail = 0;
const results = [];
function check(name, ok, detail) {
  if (ok) { pass++; results.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; results.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
}

const browser = await launch({ width: 1240, height: 900, profileDir: freshProfile('warmupe2e'), port: 9581 });
const page = await browser.newPage();

const consoleLines = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    const t = (m.params.args || []).map(a => a.value ?? a.description ?? '').join(' ');
    if (t) consoleLines.push(t);
  }
});

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 90000, label: 'engine ready' });

  // 预热日志是否出现（证明 index.html 的预热分支执行了）
  const warmLog = consoleLines.find(l => l.includes('[warmup_crypto]'));
  check('启动日志出现 warmup_crypto 完成记录', !!warmLog, warmLog ? warmLog.slice(0, 120) : '未找到');

  if (warmLog) {
    const m = /耗时\s+([\d.]+)ms/.exec(warmLog);
    if (m) {
      const ms = parseFloat(m[1]);
      results.push(`  · 预热实际耗时 ${ms.toFixed(0)}ms`);
      // 方案 1 单独落地时这里会是 13000ms 左右（成本只是被挪到加载期）；
      // 方案 2 把 SM2 换成 RustCrypto 之后应降到 10ms 量级 —— 成本真正消失了。
      // 这条断言守的就是"成本确实消失"，而不是"被挪走"。
      check('预热耗时 < 500ms（方案 2 已消除预计算成本，而非挪到加载期）',
        ms < 500, `${ms.toFixed(0)}ms`);
    }
  }

  // 加载文档
  await page.eval(`(async () => {
    const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
    const f = new File([buf], 't.pdf', { type: 'application/pdf' });
    await window.__app.loadDocument(f);
    await new Promise(r => setTimeout(r, 900));
  })()`);
  await sleep(600);

  // 测首次「落章 + 嵌入」—— 这就是用户点左键后要等的全部时间
  const timing = await page.eval(`(async () => {
    const size = 200;
    const c = document.createElement('canvas'); c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    ctx.strokeStyle = '#d40000'; ctx.lineWidth = 8;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2 - 12, 0, Math.PI*2); ctx.stroke();
    const png = c.toDataURL('image/png').split(',')[1];

    window.OFD_Plugin.SetCurrentSealInfo('性能章', png, '测试用户', 'sm2');

    const t0 = performance.now();
    await window.OFD_Plugin.AddSeal('0,25000,5,5,25000', '', 'AUTO_ADD_SEAL_FROM_PATH');
    const tAdd = performance.now() - t0;

    const t1 = performance.now();
    await window.OFD_Plugin.EmbedSignatures();
    const tEmbed = performance.now() - t1;

    await window.__app.refreshSeals();
    return JSON.stringify({ add: tAdd, embed: tEmbed, total: tAdd + tEmbed });
  })()`);

  const tm = JSON.parse(timing);
  results.push(`  · AddSeal ${tm.add.toFixed(1)}ms + EmbedSignatures ${tm.embed.toFixed(1)}ms = ${tm.total.toFixed(1)}ms`);
  results.push(`  · 修复前对照：70.5ms + 9389.1ms = 9459.6ms`);

  check('首次嵌入耗时 < 1000ms（修复前 9389ms）',
    tm.embed < 1000, `${tm.embed.toFixed(1)}ms`);
  check('首次「落章+嵌入」总耗时 < 1200ms（修复前 9460ms）',
    tm.total < 1200, `${tm.total.toFixed(1)}ms`);

  const speedup = 9459.6 / tm.total;
  results.push(`  · 提速 ${speedup.toFixed(1)} 倍`);

} catch (e) {
  fail++;
  results.push(`\n【致命】脚本异常: ${e && e.stack ? e.stack : e}`);
} finally {
  console.log(results.join('\n'));
  console.log(`\n===== 结果: ${pass} 通过, ${fail} 失败 =====`);
  await browser.close?.();
  process.exit(fail === 0 ? 0 : 1);
}
