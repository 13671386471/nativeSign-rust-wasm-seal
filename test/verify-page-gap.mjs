/* =============================================================================
 * verify-page-gap.mjs — 多页文档「页与页之间有可见空隙」
 * -----------------------------------------------------------------------------
 * 背景：旧实现里 #screen::before 把所有页的并集包围盒涂成一张纯白纸，
 * 页间 8px 的 margin-bottom 虽然真实存在，但视觉上被白纸填平 —— 多页文档
 * 看起来是连成一整片，分不清页边界。
 *
 * 关键教训：**只断言几何（offsetTop / margin-bottom）抓不到这个 bug**，
 * 必须断言缝隙处的实际渲染颜色。
 *
 * 覆盖：
 *   1. 多页：相邻页间距 >= 14px（PAGE_GAP=16）
 *   2. 多页：白纸伪元素已退场（--paper-w / --paper-h 均为 0）
 *   3. 多页：#screen 挂上 pages-multi 类
 *   4. 多页：每页 canvas 都有独立 box-shadow
 *   5. **多页：缝隙处像素颜色 = viewer 灰底，不是白**
 *   6. 单页：白纸伪元素仍在（保留原有整体观感），无 pages-multi
 *   7. 单页：canvas 不叠加逐页阴影
 *   8. 缩放后仍保持间隙（50% / 100% / 150%）
 *   9. 换文档（多页 → 单页）状态正确切换
 *  10. 全程无页面错误
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync, copyFileSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

// 复制样本到可 http 访问的位置
copyFileSync('D:/工作文档/自测试文档.pdf', OUT + '/selftest.pdf');

let pass = 0, fail = 0;
const results = [];
function check(name, ok, detail) {
  if (ok) { pass++; results.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; results.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
}
const section = (s) => results.push(`\n【${s}】`);

const browser = await launch({ width: 1440, height: 1000, profileDir: freshProfile('gap'), port: 9562 });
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
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
  { timeout: 60000, label: 'engine ready' });

const shot = async (n) => {
  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${n}.png`, Buffer.from(r.data, 'base64'));
};

const load = (path, name, waitMs) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], ${JSON.stringify(name)}));
  await new Promise(r => setTimeout(r, ${waitMs || 2500}));
})()`);

// 间隙状态快照
const gapSnap = () => page.eval(`(() => {
  const screen = document.getElementById('screen');
  const cs = getComputedStyle(screen);
  const canvases = [...screen.querySelectorAll('canvas[data-page]')];
  const gaps = [];
  for (let i = 0; i < Math.min(canvases.length - 1, 5); i++) {
    const a = canvases[i], b = canvases[i + 1];
    gaps.push(b.offsetTop - (a.offsetTop + a.offsetHeight));
  }
  const firstShadow = canvases[0] ? getComputedStyle(canvases[0]).boxShadow : '';
  return JSON.stringify({
    count: canvases.length,
    gaps,
    minGap: gaps.length ? Math.min(...gaps) : null,
    paperW: cs.getPropertyValue('--paper-w').trim(),
    paperH: cs.getPropertyValue('--paper-h').trim(),
    multi: screen.classList.contains('pages-multi'),
    firstShadow: firstShadow,
    hasShadow: firstShadow && firstShadow !== 'none',
    viewerBg: getComputedStyle(document.getElementById('viewer')).backgroundColor
  });
})()`);

/* 关键断言：取缝隙中点那一行像素，判断是否为白（旧 bug）还是灰底（正确）。
   做法：滚动使缝隙进入视口 → 截图 → 用 canvas 读该像素。
   因为无法直接读屏幕像素，改为在页面内用 elementFromPoint + 逐层背景合成太绕，
   这里直接用 CDP 截图后由 Node 侧解码 PNG 读像素。 */
const pixelAt = async (x, y) => {
  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  const buf = Buffer.from(r.data, 'base64');
  // 用极简 PNG 解码：交给页面自己的 canvas 更简单 —— 把截图 base64 传回页面解码
  const res = await page.eval(`(async () => {
    const b64 = ${JSON.stringify(buf.toString('base64'))};
    const img = new Image();
    img.src = 'data:image/png;base64,' + b64;
    await new Promise(r => { img.onload = r; img.onerror = r; });
    const c = document.createElement('canvas');
    c.width = img.width; c.height = img.height;
    const ctx = c.getContext('2d');
    ctx.drawImage(img, 0, 0);
    const d = ctx.getImageData(${x}, ${y}, 1, 1).data;
    return JSON.stringify({ r: d[0], g: d[1], b: d[2], a: d[3], iw: img.width, ih: img.height });
  })()`);
  return JSON.parse(res);
};

// 把第 0/1 页交界滚到视口中间（必须用 getBoundingClientRect，
// 不能用 offsetTop + scrollTop —— 后者在多页长文档里会被布局重排扰动）
const scrollToGap = () => page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const vr = document.getElementById('viewer');
  const r0 = c0.getBoundingClientRect();
  const gapAbs = vr.scrollTop + (r0.bottom - vr.getBoundingClientRect().top);
  vr.scrollTop = Math.max(0, gapAbs - vr.clientHeight / 2);
  return 1;
})()`);

// 返回缝隙的视口坐标（滚动稳定后重新测量）
const gapRect = () => page.eval(`(() => {
  const screen = document.getElementById('screen');
  const c0 = screen.querySelector('canvas[data-page="0"]');
  const c1 = screen.querySelector('canvas[data-page="1"]');
  const r0 = c0.getBoundingClientRect(), r1 = c1.getBoundingClientRect();
  return JSON.stringify({
    midX: Math.round(r0.left + r0.width / 2),
    midY: Math.round((r0.bottom + r1.top) / 2),
    gapVisual: Math.round(r1.top - r0.bottom),
    pageY: Math.round(r0.bottom - 40)
  });
})()`);

// ---------------------------------------------------------------
section('多页文档（68 页自测试文档）');
await load('/.tmp/selftest.pdf', 'selftest.pdf', 3000);
await sleep(1200);
let st = JSON.parse(await gapSnap());

check('识别为 68 页', st.count === 68, 'count=' + st.count);
check('相邻页间距 >= 14px', st.minGap >= 14, 'minGap=' + st.minGap + 'px');
check('白纸伪元素已退场（--paper-w=0）', st.paperW === '0px', 'paperW=' + st.paperW);
check('白纸伪元素已退场（--paper-h=0）', st.paperH === '0px', 'paperH=' + st.paperH);
check('#screen 挂上 pages-multi', st.multi === true);
check('每页 canvas 有独立阴影', st.hasShadow === true, st.firstShadow.slice(0, 50));

// ---------------------------------------------------------------
section('缝隙处实际像素（这是旧 bug 的真正判据）');
await scrollToGap();
await sleep(700);
const gm = JSON.parse(await gapRect());
const gapPx = await pixelAt(gm.midX, gm.midY);
const pagePx = await pixelAt(gm.midX, gm.pageY);
console.log(`  · 缝隙视高 = ${gm.gapVisual}px`);
console.log(`  · 缝隙像素 (${gm.midX},${gm.midY}): rgba(${gapPx.r},${gapPx.g},${gapPx.b},${gapPx.a})`);
console.log(`  · 页内像素 (${gm.midX},${gm.pageY}): rgba(${pagePx.r},${pagePx.g},${pagePx.b},${pagePx.a})`);

const isWhite = (p) => p.r > 250 && p.g > 250 && p.b > 250;
check('缝隙处不是白色（白纸已被移除）', !isWhite(gapPx),
  `rgb(${gapPx.r},${gapPx.g},${gapPx.b})`);
check('缝隙处是 viewer 灰底（r≈236 g≈239 b≈244）',
  Math.abs(gapPx.r - 236) < 12 && Math.abs(gapPx.g - 239) < 12 && Math.abs(gapPx.b - 244) < 12,
  `rgb(${gapPx.r},${gapPx.g},${gapPx.b})`);
check('页内仍是白色（页面本身没被改脏）', isWhite(pagePx),
  `rgb(${pagePx.r},${pagePx.g},${pagePx.b})`);
await shot('90-gap-multi-fixed');

// ---------------------------------------------------------------
section('缩放后间隙保持');
for (const pct of [50, 100, 150]) {
  await page.eval(`window.__app.applyZoomPct(${pct})`);
  await sleep(1000);
  const z = JSON.parse(await gapSnap());
  check(`缩放 ${pct}% 后仍有间隙`, z.minGap >= 14, 'minGap=' + z.minGap + 'px');
  check(`缩放 ${pct}% 后白纸仍退场`, z.paperW === '0px' || z.paperW === '', 'paperW=' + z.paperW);
}
await page.eval(`window.__app.applyZoomPct(100)`);
await sleep(800);

// ---------------------------------------------------------------
section('单页文档（应保留原有一整张纸观感）');
await load('/test_helvetica.pdf', 'test_helvetica.pdf', 1500);
await sleep(600);
st = JSON.parse(await gapSnap());
check('单页：canvas 只有 1 个', st.count === 1, 'count=' + st.count);
check('单页：未挂 pages-multi', st.multi === false);
check('单页：白纸伪元素恢复（--paper-w>0）',
  st.paperW !== '0px' && st.paperW !== '', 'paperW=' + st.paperW);
check('单页：canvas 无逐页阴影', st.hasShadow === false, 'shadow=' + st.firstShadow);
await shot('91-gap-single');

// ---------------------------------------------------------------
section('多页 → 单页 → 多页 状态切换');
await load('/.tmp/selftest.pdf', 'selftest.pdf', 3000);
await sleep(1000);
st = JSON.parse(await gapSnap());
check('切回多页：pages-multi 恢复', st.multi === true);
check('切回多页：白纸再次退场', st.paperW === '0px', 'paperW=' + st.paperW);
check('切回多页：间隙仍是 16px', st.minGap >= 14, 'minGap=' + st.minGap);

// ---------------------------------------------------------------
section('运行时错误');
const realErrs = errs.filter((e) =>
  !/Failed to load resource|favicon|404/.test(e) &&
  !/已拒绝再次落章/.test(e)
);
check('无未捕获异常', realErrs.length === 0, realErrs.slice(0, 3).join(' | '));

console.log(results.join('\n'));
console.log(`\n${'─'.repeat(58)}`);
console.log(`通过 ${pass} / ${pass + fail}${fail ? `  ✗ 失败 ${fail}` : '  ✓ 全部通过'}`);
if (errs.length) {
  console.log('\n采集到的 console/异常：');
  errs.slice(0, 8).forEach((e) => console.log('  · ' + e));
}

await browser.close();
process.exit(fail ? 1 : 0);
