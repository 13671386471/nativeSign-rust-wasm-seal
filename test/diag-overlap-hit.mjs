/* =============================================================================
 * diag-overlap-hit.mjs — 两枚章重叠时，命中判定返回哪一枚
 * -----------------------------------------------------------------------------
 * 用户报告：两枚章（下=先盖、上=后盖），点两枚验证结果完全一致，
 * 连弹窗里的「位置」都同为 (390, 514) —— 说明两次点击可能命中**同一枚**章。
 *
 * `compute_seal_hit` 是顺序遍历、第一个包含该点的就返回；而渲染是顺序绘制、
 * 后画的在上面。两者方向相反 → 重叠区里点「看起来在上面」的章，实际命中下面的。
 *
 * 本脚本把两枚章故意放重叠，打印重叠区内外的命中结果与绘制顺序。
 *
 * 运行：node test/diag-overlap-hit.mjs
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
const b64 = (p) => readFileSync(p).toString('base64');

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('overlaphit'), port: 9583 });
const page = await browser.newPage();

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  await page.eval(`(() => {
    window.__wasmModule.set_sign_cert('sm2', '${b64(`${CERT_DIR}/sm2.crt.der`)}', '${b64(`${CERT_DIR}/sm2.key.der`)}');
    return 1;
  })()`);

  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#C8102E';
    x.beginPath(); x.arc(120, 120, 108, 0, Math.PI * 2); x.fill();
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('重叠章', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch('sample.ofd')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'sample.ofd', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
    window.__app.state.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('x');
    return 1;
  })()`);
  await sleep(500);

  // 故意重叠：相距不到一枚章宽（120pt）
  const POS = [[0.55, 0.62], [0.55, 0.50]];
  for (let i = 0; i < 2; i++) {
    await page.eval(`(() => {
      const screen = document.getElementById('screen');
      const cv = document.querySelector('#screen canvas[data-page="0"]');
      const r = cv.getBoundingClientRect();
      screen.dispatchEvent(new MouseEvent('click', {
        bubbles: true, cancelable: true, button: 0,
        clientX: r.left + r.width * ${POS[i][0]},
        clientY: r.top + r.height * ${POS[i][1]}
      }));
      return 1;
    })()`);
    await sleep(4000);
  }

  const res = JSON.parse(await page.eval(`(() => {
    const cv = document.querySelector('#screen canvas[data-page="0"]');
    const r = cv.getBoundingClientRect();
    const out = { rects: [], probes: [] };
    // 网格还原两枚章的矩形
    for (let gy = 0.05; gy < 0.99; gy += 0.02) {
      for (let gx = 0.05; gx < 0.99; gx += 0.02) {
        let h = null;
        try { h = window.__wasmModule.hit_test_seal(0, r.width, r.height, r.width*gx, r.height*gy); } catch(e) {}
        if (h) { const o = JSON.parse(h); out.rects.push({ id:o.id, x:+o.x.toFixed(1), y:+o.y.toFixed(1) }); }
      }
    }
    // 在若干代表性位置探测命中的 id
    const pts = [
      ['重叠区中心', 0.55, 0.56],
      ['只属上章',   0.55, 0.47],
      ['只属下章',   0.55, 0.66],
    ];
    for (const [name, fx, fy] of pts) {
      let h = null;
      try { h = window.__wasmModule.hit_test_seal(0, r.width, r.height, r.width*fx, r.height*fy); } catch(e) {}
      out.probes.push({ name, fx, fy, hit: h ? JSON.parse(h).id : null });
    }
    return JSON.stringify(out);
  })()`));

  const uniq = new Map();
  for (const r of res.rects) if (!uniq.has(r.id)) uniq.set(r.id, r);
  console.log('\n=== 两枚章矩形（网格还原，先命中先返回 → 上章在重叠区被遮住）===');
  console.table([...uniq.values()]);

  console.log('\n=== 命中探测 ===');
  for (const p of res.probes) {
    console.log(`  ${p.name} (${p.fx},${p.fy}) → 命中 id=${p.hit}`);
  }

  const inOverlap = res.probes.find(p => p.name === '重叠区中心');
  console.log('\n结论：',
    inOverlap && inOverlap.hit === 0
      ? '重叠区固定命中 id=0（先盖的那枚）→ 后盖的章在该区域内点不到'
      : `重叠区命中 id=${inOverlap?.hit}`);
} finally {
  await browser.closePage(page).catch(() => {});
  browser.close();
}
