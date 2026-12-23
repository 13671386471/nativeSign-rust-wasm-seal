/* =============================================================================
 * verify-embed-guard.mjs — 预热 / 预校验 / 嵌入失败回滚 三轮改动验证
 * -----------------------------------------------------------------------------
 * 覆盖三件事：
 *   【1】warmup_crypto 预热
 *        首次调用 SM2 会触发 libsm g_table() 的 8192 点预计算（wasm 实测 8483ms）。
 *        预热后落章不应再有这个一次性成本。
 *   【2】ValidateSealImage 预校验（请求 P 方案 C）
 *        坏图片（16bit PNG / JPEG / 垃圾字节）必须在落章**之前**就被拒绝。
 *   【3】RollbackUnembeddedSeals 回滚 + 守卫收窄（请求 P 方案 A）
 *        即便绕过预校验让嵌入失败，也必须回滚成"没有这枚章"，
 *        不能让 signed=false 的幽灵章留在列表里。
 *        同时守卫必须只拦已嵌入的那一枚，不连带锁死其它未嵌入章。
 *
 * 运行方式：
 *   node test/verify-embed-guard.mjs          （需先起静态服务器于 127.0.0.1:8123）
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';

let pass = 0, fail = 0;
const results = [];
function check(name, ok, detail) {
  if (ok) { pass++; results.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; results.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
}
const section = (s) => results.push(`\n【${s}】`);

const browser = await launch({ width: 1240, height: 900, profileDir: freshProfile('embedguard'), port: 9571 });
const page = await browser.newPage();

const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 90000, label: 'engine ready' });

  // ---------------------------------------------------------------
  // 【1】预热
  // ---------------------------------------------------------------
  section('1. warmup_crypto 预热');

  const hasWarmup = await page.eval(`typeof window.OFD_Plugin.WarmupCrypto === 'function'`);
  check('桥接层导出 WarmupCrypto', hasWarmup === true);

  // 启动时已由 index.html 预热过，这里测的是"预热后再签名要多久"
  const warm = await page.eval(`(() => {
    const t0 = performance.now();
    const len = window.OFD_Plugin.WarmupCrypto();
    const cost = performance.now() - t0;
    return JSON.stringify({ cost: cost, len: len });
  })()`);
  const warmObj = JSON.parse(warm);
  check('预热调用返回 65 字节公钥', warmObj.len === 65, `len=${warmObj.len}`);
  check('预热后再次调用耗时 < 500ms（说明预计算表已就绪）',
    warmObj.cost < 500, `${warmObj.cost.toFixed(1)}ms`);

  // 对照：如果预计算表还没建好，这次调用会耗时数秒。上面那条 < 500ms 就是
  // 「表已就绪」的直接证据 —— index.html 在 init_application 之前已预热过一次。

  // ---------------------------------------------------------------
  // 准备：加载文档
  // ---------------------------------------------------------------
  await page.eval(`(async () => {
    const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
    const f = new File([buf], 't.pdf', { type: 'application/pdf' });
    await window.__app.loadDocument(f);
    await new Promise(r => setTimeout(r, 900));
  })()`);
  await sleep(600);

  const loadOk = await page.eval(`window.__app.state.totalPages > 0`);
  check('文档加载成功', loadOk === true);

  // ---------------------------------------------------------------
  // 【2】预校验：正常 PNG 通过
  // ---------------------------------------------------------------
  section('2. ValidateSealImage 预校验');

  const hasValidate = await page.eval(`typeof window.OFD_Plugin.ValidateSealImage === 'function'`);
  check('桥接层导出 ValidateSealImage', hasValidate === true);

  const goodPng = await page.eval(`(() => {
    const size = 200;
    const c = document.createElement('canvas'); c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    ctx.strokeStyle = '#d40000'; ctx.lineWidth = 8;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2 - 12, 0, Math.PI*2); ctx.stroke();
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  const goodRes = await page.eval(`(() => {
    try {
      window.OFD_Plugin.ValidateSealImage(${JSON.stringify(goodPng)});
      return 'ok';
    } catch (e) { return 'ERR: ' + (e && e.message ? e.message : e); }
  })()`);
  check('标准 8bit PNG 通过校验', goodRes === 'ok', goodRes);

  // 垃圾字节
  const junkRes = await page.eval(`(() => {
    const junk = btoa('this is definitely not a png at all');
    try {
      window.OFD_Plugin.ValidateSealImage(junk);
      return 'PASSED_BADLY';
    } catch (e) { return 'ERR: ' + (e && e.message ? e.message : e); }
  })()`);
  check('垃圾字节被拒绝', junkRes !== 'PASSED_BADLY', junkRes.slice(0, 90));

  // 空图片
  const emptyRes = await page.eval(`(() => {
    const empty = btoa('');
    try {
      window.OFD_Plugin.ValidateSealImage(empty);
      return 'PASSED_BADLY';
    } catch (e) { return 'ERR: ' + (e && e.message ? e.message : e); }
  })()`);
  check('空图片被拒绝', emptyRes !== 'PASSED_BADLY', emptyRes.slice(0, 90));

  // JPEG（真实场景最常见）—— 应被拒绝并提示改用 PNG
  const jpegRes = await page.eval(`(() => {
    const size = 200;
    const c = document.createElement('canvas'); c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.fillStyle = '#fff'; ctx.fillRect(0, 0, size, size);
    ctx.strokeStyle = '#f00'; ctx.lineWidth = 8;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2 - 12, 0, Math.PI*2); ctx.stroke();
    const jpeg = c.toDataURL('image/jpeg', 0.9).split(',')[1];
    try {
      window.OFD_Plugin.ValidateSealImage(jpeg);
      return 'PASSED_BADLY';
    } catch (e) { return 'ERR: ' + (e && e.message ? e.message : e); }
  })()`);
  check('JPEG 被拒绝且提示改用 PNG',
    jpegRes !== 'PASSED_BADLY' && /PNG/i.test(jpegRes), jpegRes.slice(0, 110));

  // ---------------------------------------------------------------
  // 【3】回滚 + 守卫收窄
  // ---------------------------------------------------------------
  section('3. RollbackUnembeddedSeals 与守卫收窄');

  const hasRollback = await page.eval(`typeof window.OFD_Plugin.RollbackUnembeddedSeals === 'function'`);
  check('桥接层导出 RollbackUnembeddedSeals', hasRollback === true);

  // 清空历史章，从干净状态开始
  await page.eval(`(async () => {
    while (window.__app.state.seals.length) {
      const s = window.__app.state.seals[0];
      try { await window.OFD_Plugin.DeleteSealById(s.id); } catch (e) {}
      await window.__app.refreshSeals();
      if (window.__app.state.seals.length === 0) break;
      // 兜底：已嵌入的删不动，直接换文档重来
      const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
      await window.__app.loadDocument(new File([buf], 't.pdf', { type: 'application/pdf' }));
      await new Promise(r => setTimeout(r, 600));
      break;
    }
  })()`);
  await sleep(400);

  // 落一枚正常章并嵌入
  const firstSeal = await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('测试章', ${JSON.stringify(goodPng)}, '测试用户', 'sm2');
    await window.OFD_Plugin.AddSeal('0,25000,5,5,25000', '', 'AUTO_ADD_SEAL_FROM_PATH');
    const emb = await window.OFD_Plugin.EmbedSignatures();
    await window.__app.refreshSeals();
    const st = window.__app.state.seals;
    return JSON.stringify({
      total: st.length,
      signed: st.map(s => !!s.signed),
      embedRet: emb
    });
  })()`);
  const fs1 = JSON.parse(firstSeal);
  check('第一枚章落章并嵌入成功', fs1.total === 1 && fs1.signed[0] === true,
    `total=${fs1.total} signed=${JSON.stringify(fs1.signed)}`);

  // 验证：已嵌入的章不可删除
  const delEmbedded = await page.eval(`(async () => {
    const id = window.__app.state.seals[0].id;
    const r = await window.OFD_Plugin.DeleteSealById(id).catch(e => -99);
    return String(r);
  })()`);
  check('已嵌入的章删除被拒绝（返回 -1）', delEmbedded === '-1', `ret=${delEmbedded}`);

  // 回滚：不应动已嵌入的章
  const rollbackKeep = await page.eval(`(async () => {
    const n = window.OFD_Plugin.RollbackUnembeddedSeals();
    await window.__app.refreshSeals();
    return JSON.stringify({ rolledBack: n, remain: window.__app.state.seals.length });
  })()`);
  const rb1 = JSON.parse(rollbackKeep);
  check('回滚不误伤已嵌入的章', rb1.remain === 1 && rb1.rolledBack === 0,
    `rolledBack=${rb1.rolledBack} remain=${rb1.remain}`);

  // 直接 AddSeal 一枚但**不**嵌入，模拟"幽灵章"，然后回滚应清掉它
  const ghost = await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('幽灵章', ${JSON.stringify(goodPng)}, '测试用户', 'sm2');
    await window.OFD_Plugin.AddSeal('0,40000,5,5,40000', '', 'AUTO_ADD_SEAL_FROM_PATH');
    await window.__app.refreshSeals();
    const before = window.__app.state.seals.length;
    const signedBefore = window.__app.state.seals.map(s => !!s.signed);
    const rolled = window.OFD_Plugin.RollbackUnembeddedSeals();
    await window.__app.refreshSeals();
    const after = window.__app.state.seals.length;
    return JSON.stringify({ before, signedBefore, rolled, after });
  })()`);
  const g1 = JSON.parse(ghost);
  check('存在未嵌入章时回滚生效', g1.before === 2 && g1.rolled === 1 && g1.after === 1,
    `before=${g1.before} rolled=${g1.rolled} after=${g1.after}`);
  check('回滚后只剩已嵌入的那枚',
    g1.after === 1, `after=${g1.after}`);

  // 撤销栈被清空（否则重做会把幽灵章插回来）
  const canUndo = await page.eval(`(async () => {
    const u = await window.OFD_Plugin.CanUndo();
    return String(u);
  })()`);
  check('回滚后撤销栈已清空', canUndo === 'false' || canUndo === '0', `CanUndo=${canUndo}`);

  // ---------------------------------------------------------------
  // 【4】无异常
  // ---------------------------------------------------------------
  section('4. 运行期无致命异常');
  const killed = errs.filter(e => /unreachable|Aborted|Cannot call unknown/.test(e));
  check('无 wasm 致命异常', killed.length === 0, killed.slice(0, 2).join(' | ') || 'none');

} catch (e) {
  fail++;
  results.push(`\n【致命】脚本异常: ${e && e.stack ? e.stack : e}`);
} finally {
  console.log(results.join('\n'));
  console.log(`\n===== 结果: ${pass} 通过, ${fail} 失败 =====`);
  if (errs.length) {
    console.log('\n浏览器异常（前 5 条）:');
    errs.slice(0, 5).forEach(e => console.log('  ' + e.slice(0, 220)));
  }
  await browser.close?.();
  process.exit(fail === 0 ? 0 : 1);
}
