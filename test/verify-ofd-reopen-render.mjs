/* =============================================================================
 * verify-ofd-reopen-render.mjs — 重开已签 OFD 时印章必须显示在画布上
 * -----------------------------------------------------------------------------
 * ## 为什么需要这个测试
 *
 * 已签 OFD 的印章数据和「画到画布上」是两件独立的事：
 *   · `parse_builtin_seals()` 负责从 `Signs/Sign_N/Sign_N.xml` 读出位置与印章图
 *   · `render_ofd_canvas()` 负责把这些章真正画出来
 *
 * 曾经出现过「数据全对、导出正常，就是画布上看不到章」的情况 ——
 * 只断言 `state.seals.length > 0` 完全抓不到，**必须采样 canvas 实际像素**。
 *
 * ## 两种 OFD 布局都要测
 *
 *   · 扁平式：`Pages/Page_1.xml`（sample.ofd）
 *   · 目录式：`Pages/Page_1/Content.xml`（.tmp/loan.ofd）
 *
 * 只测一种会漏 —— 两边的页路径解析完全不同（见 ofd_seals.rs / ofd_sign.rs
 * 里「必须读 Document.xml 的 BaseLoc」的注释）。
 *
 * ## 判定方法
 *
 * 造一枚颜色极其特殊的印章（避免与文档本身的红头文字混淆），
 * 落章 → 保存 → 用这份字节重新加载 → 统计画布像素：
 *   印章主色像素 > 500   → 画上了
 *   回退外观的纯红像素 = 0 → 走的是 draw_seal_image 而不是红圈回退
 *
 * 运行：node test/verify-ofd-reopen-render.mjs
 * 前置：127.0.0.1:8123 服务在跑，pkg/ 是最新产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, existsSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (name, ok, detail) => {
  if (ok) { pass++; lines.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; lines.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
};
const section = (s) => lines.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('ofdreopen'), port: 9571 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});
const shot = async (name) => {
  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.data, 'base64'));
};

/**
 * 造一枚指定配色的印章 PNG base64。
 * 配色刻意避开文档常见红色，便于像素判定。
 */
async function makeSeal(shape) {
  return page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    ${shape}
    return c.toDataURL('image/png').split(',')[1];
  })()`);
}

/** 走一遍「打开 → 落章 → 取已签字节」 */
async function sealAndCapture({ url, fileName, sealB64, fx, fy }) {
  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('回归测试章', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch('${url}')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], '${fileName}', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
  })()`);
  await sleep(700);

  const before = JSON.parse(await page.eval(`JSON.stringify({
    seals: window.__app.state.seals.length,
    builtin: window.__app.state.builtinSeals,
    pages: document.querySelectorAll('#screen canvas[data-page]').length
  })`));

  await page.eval(`(async () => {
    const S = window.__app.state;
    S.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('x');
    return 1;
  })()`);
  await sleep(400);

  await page.eval(`(() => {
    const screen = document.getElementById('screen');
    const canvas = document.querySelector('#screen canvas[data-page="0"]');
    const r = canvas.getBoundingClientRect();
    screen.dispatchEvent(new MouseEvent('click', {
      bubbles: true, cancelable: true, button: 0,
      clientX: r.left + r.width * ${fx}, clientY: r.top + r.height * ${fy}
    }));
    return 1;
  })()`);
  await sleep(2000);

  const afterSeal = JSON.parse(await page.eval(`JSON.stringify({
    seals: window.__app.state.seals.length,
    signed: window.__app.state.seals.filter(s => s.signed).length
  })`));

  const b64 = await page.eval(`(async () => {
    const d = await window.OFD_Plugin.GetDocumentData();
    const u8 = new Uint8Array(d);
    let s = ''; const CH = 0x8000;
    for (let i = 0; i < u8.length; i += CH) s += String.fromCharCode.apply(null, u8.subarray(i, i + CH));
    return btoa(s);
  })()`);

  return { before, afterSeal, b64, buf: Buffer.from(b64, 'base64') };
}

/** 用已签字节重新加载并采样画布像素 */
async function reopenAndSample({ b64, fileName }) {
  await page.eval(`(async () => {
    const bin = atob('${b64}');
    const u8 = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
    await window.__app.loadDocument(new File([u8], '${fileName}', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1800));
  })()`);
  await sleep(900);

  return JSON.parse(await page.eval(`(async () => {
    const S = window.__app.state;
    const canvas = document.querySelector('#screen canvas[data-page="0"]');
    if (!canvas) return JSON.stringify({ err: 'no canvas' });
    const ctx = canvas.getContext('2d');
    const W = canvas.width, H = canvas.height;
    const img = ctx.getImageData(0, 0, W, H).data;
    let nonWhite = 0, red = 0, c1 = 0, c2 = 0;
    for (let i = 0; i < img.length; i += 4) {
      const r = img[i], g = img[i+1], b = img[i+2], a = img[i+3];
      if (a === 0) continue;
      if (r > 245 && g > 245 && b > 245) continue;
      nonWhite++;
      // 回退外观的红圈 #D81E06
      if (r > 150 && r > g + 80 && r > b + 80 && g < 90) red++;
      // 绿底 #18A058
      if (g > 110 && g > r + 40 && g > b + 20) c1++;
      // 橙底 #E8A33D
      if (r > 170 && g > 110 && g < 200 && b < 110) c2++;
    }
    return JSON.stringify({
      W, H, nonWhite, red, green: c1, orange: c2,
      seals: S.seals.length,
      sealImgLen: S.seals.map(s => (s.image || '').length),
      sealXY: S.seals.map(s => [s.page, Math.round(s.x), Math.round(s.y), Math.round(s.w), Math.round(s.h)])
    });
  })()`));
}

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  // ============================================================
  // 布局 1：扁平式 Pages/Page_1.xml（sample.ofd）
  // ============================================================
  section('扁平式布局 sample.ofd');
  const seal1 = await makeSeal(`
    x.fillStyle = '#18A058';
    x.beginPath(); x.arc(120, 120, 110, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#1855A0';
    x.beginPath(); x.moveTo(120, 55); x.lineTo(180, 175); x.lineTo(60, 175); x.closePath(); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 40px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('扁平', 120, 130);
  `);

  const flat = await sealAndCapture({
    url: 'sample.ofd', fileName: 'sample.ofd', sealB64: seal1, fx: 0.55, fy: 0.55,
  });
  check('打开后无既有章', flat.before.seals === 0, 'seals=' + flat.before.seals);
  check('落章成功', flat.afterSeal.seals === 1, 'seals=' + flat.afterSeal.seals);
  check('落章已嵌入', flat.afterSeal.signed === 1, 'signed=' + flat.afterSeal.signed);
  writeFileSync(`${OUT}/verify-ofd-flat-signed.ofd`, flat.buf);
  lines.push(`  · 已签产物 ${flat.buf.length} bytes（原件 7410）`);
  await shot('v1-flat-sealed');

  const r1 = await reopenAndSample({ b64: flat.b64, fileName: 'verify-ofd-flat-signed.ofd' });
  lines.push('  · 重开采样: ' + JSON.stringify(r1));
  check('重开后读回 1 枚章', r1.seals === 1, 'seals=' + r1.seals);
  check('印章图 base64 已还原', (r1.sealImgLen || [])[0] > 1000, 'len=' + (r1.sealImgLen || [])[0]);
  check('章不在 (0,0)', (r1.sealXY || [[]])[0][1] > 0 || (r1.sealXY || [[]])[0][2] > 0,
    JSON.stringify((r1.sealXY || [[]])[0]));
  check('画布上出现印章绿底像素', r1.green > 500, 'green=' + r1.green);
  check('未走红圈回退外观', r1.red === 0, 'red=' + r1.red);
  await shot('v2-flat-reopened');

  // ============================================================
  // 布局 2：目录式 Pages/Page_1/Content.xml（.tmp/loan.ofd）
  // ============================================================
  section('目录式布局 .tmp/loan.ofd');
  if (!existsSync(`${OUT}/loan.ofd`)) {
    lines.push('  · 跳过：缺 .tmp/loan.ofd 样本');
  } else {
    const seal2 = await makeSeal(`
      x.fillStyle = '#E8A33D';
      x.beginPath(); x.arc(120, 120, 110, 0, Math.PI * 2); x.fill();
      x.fillStyle = '#7A2BB0';
      x.fillRect(75, 75, 90, 90);
      x.fillStyle = '#FFFFFF'; x.font = 'bold 38px sans-serif';
      x.textAlign = 'center'; x.textBaseline = 'middle';
      x.fillText('目录', 120, 122);
    `);

    const loan = await sealAndCapture({
      url: '.tmp/loan.ofd', fileName: 'loan.ofd', sealB64: seal2, fx: 0.5, fy: 0.45,
    });
    check('打开后无既有章', loan.before.seals === 0, 'seals=' + loan.before.seals);
    check('落章成功', loan.afterSeal.seals === 1, 'seals=' + loan.afterSeal.seals);
    check('落章已嵌入', loan.afterSeal.signed === 1, 'signed=' + loan.afterSeal.signed);
    writeFileSync(`${OUT}/verify-ofd-loan-signed.ofd`, loan.buf);
    lines.push(`  · 已签产物 ${loan.buf.length} bytes（原件 165100）`);
    await shot('v3-loan-sealed');

    const r2 = await reopenAndSample({ b64: loan.b64, fileName: 'verify-ofd-loan-signed.ofd' });
    lines.push('  · 重开采样: ' + JSON.stringify(r2));
    check('重开后读回 1 枚章', r2.seals === 1, 'seals=' + r2.seals);
    check('印章图 base64 已还原', (r2.sealImgLen || [])[0] > 1000, 'len=' + (r2.sealImgLen || [])[0]);
    check('章不在 (0,0)', (r2.sealXY || [[]])[0][1] > 0 || (r2.sealXY || [[]])[0][2] > 0,
      JSON.stringify((r2.sealXY || [[]])[0]));
    check('画布上出现印章橙底像素', r2.orange > 500, 'orange=' + r2.orange);
    // 目录式文档正文里有红色下划线文字，不能用 red===0 判定；用少量容忍
    check('未走红圈回退外观（红像素极少）', r2.red < 500, 'red=' + r2.red);
    await shot('v4-loan-reopened');
  }

  section('全程无页面异常');
  check('无未捕获异常', errs.length === 0, errs.slice(0, 3).join(' | '));

} catch (e) {
  fail++;
  lines.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  console.log(lines.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
  process.exit(fail === 0 ? 0 : 1);
}
