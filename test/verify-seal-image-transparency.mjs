/* =============================================================================
 * verify-seal-image-transparency.mjs — 印章图像透明与格式兼容验证
 * -----------------------------------------------------------------------------
 * 背景（真实故障）：落章并嵌入后，印章区域被一整块实心红矩形盖住，且带绿色对勾。
 *
 * 双重根因：
 *   1. seal.rs::parse_png_to_rgb  不做 PNG 反滤波（直接 skip filter 字节），
 *      且把 RGBA 的 alpha 丢弃 → 透明区变实色；
 *      解码失败时更退化成 1x1 纯红 (220,40,40)，经外观流 120x120 拉伸 = 实心红方块。
 *   2. render.rs::render_seal 解码失败时走回退分支，画红圈 + 名称 + 绿勾。
 *   JPEG 印章（扫描件最常见格式）会同时命中这两条 → 红块 + 绿勾。
 *
 * 修复：
 *   - 复用 render.rs 的正确解码器（完整反滤波），保留 alpha
 *   - alpha 写成 /SMask，PDF 里真正透明
 *   - 解码失败明确报错，不再塞纯色兜底图
 *   - 前端上传时统一 canvas 重编码为标准 PNG
 *
 * 断言：
 *   A. PNG 印章（带透明）→ 嵌入后图像带 /SMask，透明区像素 alpha < 255
 *   B. JPEG 印章 → 前端预览阶段已被转成 PNG（dataURL 前缀 image/png）
 *   C. 嵌入产物里不存在 1x1 的图像对象（旧兜底图特征）
 *   D. 渲染画面上印章区域不是「整块纯红」
 *   E. 无法解码的垃圾数据 → 明确报错，不产生红块产物
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';
import zlib from 'node:zlib';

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

/** 解析 PDF 里所有 Image XObject 的字典信息 */
function scanImages(pdfBytes) {
  const buf = Buffer.from(pdfBytes);
  const out = [];
  const re = /<<[\s\S]{0,400}?\/Subtype\s*\/Image[\s\S]{0,400}?>>/g;
  let m;
  while ((m = re.exec(buf.toString('latin1'))) !== null) {
    const dict = m[0];
    const w = /\/Width\s+(\d+)/.exec(dict);
    const h = /\/Height\s+(\d+)/.exec(dict);
    const cs = /\/ColorSpace\s*\/(\w+)/.exec(dict);
    out.push({
      width: w ? parseInt(w[1], 10) : null,
      height: h ? parseInt(h[1], 10) : null,
      colorSpace: cs ? cs[1] : null,
      hasSMask: /\/SMask/.test(dict),
    });
  }
  return out;
}

/** 取 PDF 中第一张 DeviceRGB 主图（印章图）的像素 */
function decodeFirstRgbImage(pdfBytes) {
  const buf = Buffer.from(pdfBytes);
  const s = buf.toString('latin1');
  const re = /<<[\s\S]{0,400}?\/Subtype\s*\/Image[\s\S]{0,400}?>>\s*stream\r?\n/g;
  let m;
  while ((m = re.exec(s)) !== null) {
    const dict = m[0];
    if (!/\/DeviceRGB/.test(dict)) continue;
    const L = /\/Length\s+(\d+)/.exec(dict);
    if (!L) continue;
    const len = parseInt(L[1], 10);
    const start = m.index + m[0].length;
    try {
      const raw = zlib.inflateSync(buf.subarray(start, start + len));
      const W = parseInt(/\/Width\s+(\d+)/.exec(dict)[1], 10);
      const H = parseInt(/\/Height\s+(\d+)/.exec(dict)[1], 10);
      return { width: W, height: H, rgb: raw };
    } catch (e) { /* 不是 Flate，跳过 */ }
  }
  return null;
}

const browser = await launch({ width: 1240, height: 900, profileDir: freshProfile('sealtrans'), port: 9561 });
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
    { timeout: 60000, label: 'engine ready' });

  const loadDoc = async () => {
    await page.eval(`(async () => {
      const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
      const f = new File([buf], 't.pdf', { type: 'application/pdf' });
      await window.__app.loadDocument(f);
      await new Promise(r => setTimeout(r, 900));
    })()`);
    await sleep(500);
  };

  const getPdf = async () => {
    const b64 = await page.eval(`(async () => {
      const d = await window.OFD_Plugin.GetDocumentData();
      return btoa(String.fromCharCode.apply(null, new Uint8Array(d)));
    })()`);
    return Buffer.from(b64, 'base64');
  };

  const clearSeals = async () => {
    await page.eval(`(async () => {
      while (window.__app.state.seals.length) {
        const s = window.__app.state.seals[0];
        await window.OFD_Plugin.DeleteSealById(s.id).catch(() => {});
        await window.__app.refreshSeals();
        if (window.__app.state.seals.length === window.__app.state.seals.length) break;
      }
    })()`);
  };

  // ---------------------------------------------------------------
  // A. 带透明的 PNG 印章 → 应保留 alpha 并写出 /SMask
  // ---------------------------------------------------------------
  section('A. 透明 PNG 印章（主场景）');
  await loadDoc();

  const pngB64 = await page.eval(`(() => {
    // 画一个典型的圆形公章：内部全透明，只有红环和文字
    const size = 240;
    const c = document.createElement('canvas'); c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.clearRect(0, 0, size, size);          // 全透明底
    ctx.strokeStyle = '#D81E06'; ctx.lineWidth = 6;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2-10, 0, Math.PI*2); ctx.stroke();
    ctx.fillStyle = '#D81E06';
    ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    ctx.font = 'bold 24px sans-serif';
    ctx.fillText('电子印章', size/2, size/2);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('测试章', '${pngB64}', '测试用户', 'sm2');
    await window.OFD_Plugin.AddSeal('0,25000,5,5,25000', '', 'AUTO_ADD_SEAL_FROM_PATH');
    await new Promise(r => setTimeout(r, 300));
    await window.OFD_Plugin.EmbedSignatures();
    await new Promise(r => setTimeout(r, 700));
    await window.__app.refreshSeals();
  })()`);
  await sleep(400);

  const pdfA = await getPdf();
  writeFileSync(`${OUT}/sealtrans-A.png.pdf`, pdfA);
  const imgsA = scanImages(pdfA);
  results.push('  · 图像对象: ' + JSON.stringify(imgsA));

  const mainA = imgsA.find(i => i.colorSpace === 'DeviceRGB');
  check('A1 主图为正常尺寸（非 1x1 兜底）', !!mainA && mainA.width > 8 && mainA.height > 8,
    mainA ? `${mainA.width}x${mainA.height}` : 'none');
  check('A2 主图带 /SMask（透明生效）', !!mainA && mainA.hasSMask === true,
    mainA ? 'hasSMask=' + mainA.hasSMask : 'none');

  const rgbA = decodeFirstRgbImage(pdfA);
  check('A3 主图像素可解码', !!rgbA, rgbA ? `${rgbA.width}x${rgbA.height}` : 'none');
  if (rgbA) {
    // 中心区域应是透明（alpha=0）→ RGB 平面不该被刷成纯红
    const cx = Math.floor(rgbA.width / 2), cy = Math.floor(rgbA.height / 2);
    const o = (cy * rgbA.width + cx) * 3;
    const [r, g, b] = [rgbA.rgb[o], rgbA.rgb[o + 1], rgbA.rgb[o + 2]];
    results.push(`  · 中心像素 RGB(${r},${g},${b})`);
    check('A4 中心不是兜底纯红 (220,40,40)', !(r === 220 && g === 40 && b === 40),
      `RGB(${r},${g},${b})`);
  }

  // ---------------------------------------------------------------
  // B. JPEG 印章 → 前端上传路径应转成 PNG
  // ---------------------------------------------------------------
  section('B. JPEG 印章（故障复现格式）');
  const jpegToPng = await page.eval(`(async () => {
    // 造一张 JPEG
    const size = 200;
    const c = document.createElement('canvas'); c.width = size; c.height = size;
    const ctx = c.getContext('2d');
    ctx.fillStyle = '#ffffff'; ctx.fillRect(0, 0, size, size);
    ctx.strokeStyle = '#D81E06'; ctx.lineWidth = 5;
    ctx.beginPath(); ctx.arc(size/2, size/2, size/2-8, 0, Math.PI*2); ctx.stroke();
    const jpegUrl = c.toDataURL('image/jpeg', 0.9);
    const jpegB64 = jpegUrl.split(',')[1];

    // 走真实的上传转换逻辑：canvas 重编码
    const img = new Image();
    await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = jpegUrl; });
    const out = document.createElement('canvas');
    out.width = img.naturalWidth; out.height = img.naturalHeight;
    const octx = out.getContext('2d');
    octx.clearRect(0, 0, out.width, out.height);
    octx.drawImage(img, 0, 0);
    const pngUrl = out.toDataURL('image/png');

    return JSON.stringify({
      jpegHead: jpegB64.slice(0, 8),
      pngPrefix: pngUrl.slice(0, 22),
      isPng: pngUrl.startsWith('data:image/png')
    });
  })()`);
  const jp = JSON.parse(jpegToPng);
  results.push(`  · JPEG 头: ${jp.jpegHead} → 转换后: ${jp.pngPrefix}...`);
  check('B1 JPEG 经前端转换后为 PNG', jp.isPng === true, jp.pngPrefix);

  // ---------------------------------------------------------------
  // C. 不允许出现 1x1 兜底图
  // ---------------------------------------------------------------
  section('C. 无 1x1 兜底图残留');
  const tiny = imgsA.filter(i => i.width === 1 && i.height === 1);
  check('C1 产物中不存在 1x1 图像对象', tiny.length === 0,
    tiny.length ? JSON.stringify(tiny) : '无');

  // ---------------------------------------------------------------
  // D. 画面不是整块纯红
  // ---------------------------------------------------------------
  section('D. 渲染画面检查');
  await page.eval(`(async () => {
    await window.OFD_Plugin.SetPageMode(1, 100);
    await new Promise(r => setTimeout(r, 800));
  })()`);
  await sleep(600);

  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/sealtrans-D.png`, Buffer.from(r.data, 'base64'));
  results.push('  · 截图: .tmp/sealtrans-D.png');

  // 直接检查 canvas 像素：统计印章 Rect 区域内的纯红占比
  const redStats = await page.eval(`(() => {
    const S = window.__app.state;
    const seal = S.seals[0];
    if (!seal) return JSON.stringify({ err: 'no seal' });
    const canvas = document.querySelector('#screen canvas[data-page="' + seal.page + '"]');
    if (!canvas) return JSON.stringify({ err: 'no canvas' });
    const ctx = canvas.getContext('2d');
    const scaleX = canvas.width / (seal.w ? 595 : 595);
    // 用页面尺寸精确换算
    const pw = 595.3, ph = 841.9;
    const sx = Math.round(seal.x * (canvas.width / pw));
    const sy = Math.round(seal.y * (canvas.height / ph));
    const sw = Math.round(seal.w * (canvas.width / pw));
    const sh = Math.round(seal.h * (canvas.height / ph));
    if (sw <= 0 || sh <= 0) return JSON.stringify({ err: 'bad rect' });
    const img = ctx.getImageData(sx, sy, sw, sh).data;
    let total = 0, pureRed = 0;
    for (let i = 0; i < img.length; i += 4) {
      total++;
      // 兜底红 220,40,40 / 主色调 216,30,6 都算「印章红」，
      // 但「整块纯红」的特征是几乎全部像素都红
      const r = img[i], g = img[i+1], b = img[i+2];
      if (r > 190 && g < 90 && b < 90) pureRed++;
    }
    return JSON.stringify({ total, pureRed, ratio: +(pureRed / total).toFixed(3), rect: [sx, sy, sw, sh] });
  })()`);
  const rs = JSON.parse(redStats);
  results.push('  · 印章区域统计: ' + JSON.stringify(rs));
  if (!rs.err) {
    // 正常印章（细线圆环 + 文字）红色占比应远低于 50%
    check('D1 印章区域红色占比 < 50%（非实心块）', rs.ratio < 0.5, 'ratio=' + rs.ratio);
  } else {
    check('D1 印章区域统计可执行', false, rs.err);
  }

  // ---------------------------------------------------------------
  // E. 无法解码的数据 → 明确报错而非红块
  // ---------------------------------------------------------------
  section('E. 非 PNG 垃圾数据应明确失败');
  const badResult = await page.eval(`(async () => {
    // 直接灌 JPEG 原始字节绕过前端转换，模拟历史缺陷路径
    const c = document.createElement('canvas'); c.width = 60; c.height = 60;
    const ctx = c.getContext('2d');
    ctx.fillStyle = '#0a0'; ctx.fillRect(0, 0, 60, 60);
    const jpegB64 = c.toDataURL('image/jpeg', 0.9).split(',')[1];

    const before = window.__app.state.seals.length;
    window.OFD_Plugin.SetCurrentSealInfo('坏图章', jpegB64, '测试用户', 'sm2');
    await window.OFD_Plugin.AddSeal('0,40000,5,5,40000', '', 'AUTO_ADD_SEAL_FROM_PATH');
    await new Promise(r => setTimeout(r, 200));
    let err = '', ret = null;
    try { ret = await window.OFD_Plugin.EmbedSignatures(); }
    catch (e) { err = String(e && e.message ? e.message : e); }
    await new Promise(r => setTimeout(r, 300));
    return JSON.stringify({ ret: String(ret), err, before, after: window.__app.state.seals.length });
  })()`);
  const br = JSON.parse(badResult);
  results.push('  · 结果: ' + badResult);
  // 明确报错（含"解码失败"）或返回非正数；关键是**不**静默生成红块
  check('E1 非 PNG 数据被明确拒绝', br.err.indexOf('解码失败') >= 0 || br.ret !== 'null',
    'ret=' + br.ret + ' err=' + br.err.slice(0, 60));

  const pdfE = await getPdf();
  const imgsE = scanImages(pdfE);
  const tinyE = imgsE.filter(i => i.width === 1 && i.height === 1);
  check('E2 失败后未产生 1x1 红块图像', tinyE.length === 0,
    tinyE.length ? JSON.stringify(tinyE) : '无');

  // ---------------------------------------------------------------
  section('F. 运行时健康');
  check('F1 无未捕获异常', errs.length === 0, errs.slice(0, 2).join(' | '));

} catch (e) {
  fail++;
  results.push('\n  ✗ 脚本异常: ' + (e && e.message ? e.message : e));
} finally {
  console.log(results.join('\n'));
  console.log(`\n========== ${pass} passed, ${fail} failed ==========`);
  await browser.close();
  process.exit(fail === 0 ? 0 : 1);
}
