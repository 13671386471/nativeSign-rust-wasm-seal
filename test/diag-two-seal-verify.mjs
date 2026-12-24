/* =============================================================================
 * diag-two-seal-verify.mjs — 诊断「两枚章点验证分别验到哪个签名」
 * -----------------------------------------------------------------------------
 * 用户报告：
 *   只盖一枚章 → 验证「签名有效」
 *   盖两枚章（下=先盖，上=后盖）→ 点先盖的报「签名无效 / 已修改」，
 *                                点后盖的**也**报「签名无效 / 已修改」
 *
 * 但截图里两次弹窗的「位置」都是 (390, 514)、大小都是 120×120pt ——
 * 完全一样。要么两次点到了同一枚章，要么两枚章的坐标在加载后变成了同一个。
 *
 * 本脚本要拿到的事实：
 *   1. 落章后 state.seals 里每枚章的 id / x / y / w / h
 *   2. 点「下章」和「上章」各自 hit 到哪个 seal（下标），verify 返回的 sign_dir
 *   3. 每个 Sign_N 的 References 里哪些文件摘要不符
 *
 * 运行：node test/diag-two-seal-verify.mjs
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import zlib from 'node:zlib';
import nodeCrypto from 'node:crypto';

const require = createRequire(import.meta.url);
const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });

const b64 = (p) => readFileSync(p).toString('base64');

function unzip(buf) {
  const files = new Map();
  let eocd = -1;
  for (let i = buf.length - 22; i >= 0 && i > buf.length - 65558; i--) {
    if (buf.readUInt32LE(i) === 0x06054b50) { eocd = i; break; }
  }
  if (eocd < 0) throw new Error('找不到 EOCD');
  const count = buf.readUInt16LE(eocd + 10);
  let p = buf.readUInt32LE(eocd + 16);
  for (let n = 0; n < count; n++) {
    const method = buf.readUInt16LE(p + 10);
    const compSize = buf.readUInt32LE(p + 20);
    const nameLen = buf.readUInt16LE(p + 28);
    const extraLen = buf.readUInt16LE(p + 30);
    const commentLen = buf.readUInt16LE(p + 32);
    const localOff = buf.readUInt32LE(p + 42);
    const name = buf.toString('utf8', p + 46, p + 46 + nameLen);
    const lnameLen = buf.readUInt16LE(localOff + 26);
    const lextraLen = buf.readUInt16LE(localOff + 28);
    const dataStart = localOff + 30 + lnameLen + lextraLen;
    const raw = buf.subarray(dataStart, dataStart + compSize);
    let content;
    if (method === 0) content = Buffer.from(raw);
    else if (method === 8) content = zlib.inflateRawSync(raw);
    else throw new Error('未知压缩方法 ' + method);
    files.set(name, content);
    p += 46 + nameLen + extraLen + commentLen;
  }
  return files;
}

let sm3ok = true;
try { nodeCrypto.createHash('sm3'); } catch { sm3ok = false; }
const sm3 = (b) => { const h = nodeCrypto.createHash('sm3'); h.update(b); return h.digest(); };

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('diag2seal'), port: 9581 });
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
    x.fillStyle = '#FFFFFF'; x.font = 'bold 40px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('测', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('诊断章', '${sealB64}', '测试', 'sm2');
    // 用 loan.ofd（用户实际那份「贷款还款通知书」）复现，而不是 sample.ofd
    const DOC = ${JSON.stringify(process.env.DOC || '.tmp/loan.ofd')};
    const buf = await (await fetch(DOC)).arrayBuffer();
    await window.__app.loadDocument(new File([buf], DOC, { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
    window.__app.state.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('x');
    return 1;
  })()`);
  await sleep(500);

  // 两枚章：下（先盖，y 大）/ 上（后盖，y 小）
  const POS = [[0.55, 0.72], [0.55, 0.35]];
  for (let i = 0; i < 2; i++) {
    await page.eval(`(() => {
      const screen = document.getElementById('screen');
      const canvas = document.querySelector('#screen canvas[data-page="0"]');
      const r = canvas.getBoundingClientRect();
      screen.dispatchEvent(new MouseEvent('click', {
        bubbles: true, cancelable: true, button: 0,
        clientX: r.left + r.width * ${POS[i][0]},
        clientY: r.top + r.height * ${POS[i][1]}
      }));
      return 1;
    })()`);
    await sleep(4500);
  }

  // 落章后用 hit_test 反探每枚章的真实几何（前端 state.seals 是另一套结构，不作数）
  const geom = JSON.parse(await page.eval(`(() => {
    const cv = document.querySelector('#screen canvas[data-page="0"]');
    const r = cv.getBoundingClientRect();
    const out = [];
    // 在画布上打网格，凡命中就记录，用来还原章的真实矩形
    for (let gy = 0.05; gy < 0.99; gy += 0.03) {
      for (let gx = 0.05; gx < 0.99; gx += 0.03) {
        let h = null;
        try { h = window.__wasmModule.hit_test_seal(0, r.width, r.height, r.width*gx, r.height*gy); } catch(e) {}
        if (h) { const o = JSON.parse(h); out.push({ gx:+gx.toFixed(2), gy:+gy.toFixed(2), id:o.id, x:+o.x.toFixed(1), y:+o.y.toFixed(1), w:+o.width.toFixed(1), h:+o.height.toFixed(1) }); }
      }
    }
    return JSON.stringify(out);
  })()`));
  console.log('\n=== 网格命中还原（每个 id 的矩形）===');
  const byId = new Map();
  for (const g of geom) {
    if (!byId.has(g.id)) byId.set(g.id, { id: g.id, x: g.x, y: g.y, w: g.w, h: g.h, hits: 0 });
    byId.get(g.id).hits++;
  }
  console.table([...byId.values()]);

  // 走真实 UI 路径：右键 → 「验证」→ 读取弹窗内容
  // ⚠️ contextmenu 必须派发到 canvas 自身：前端有 `screen.contains(e.target)` 判定，
  //    派发到 document 会被直接 return，菜单不弹。
  // ⚠️ 落章模式下第一次右键只会 `cancelPick()` 而不弹菜单 —— 所以先做一次
  //    「哑右键」单纯退出落章模式，再开始逐枚探测。这一步必须走真实的右键
  //    事件（cancelPick 要清理 Rust 侧挂的 click/contextmenu 监听），
  //    直接改 JS 变量会留下残留监听，后面菜单反而弹不出来。
  await page.eval(`(() => {
    const cv = document.querySelector('#screen canvas[data-page="0"]');
    const r = cv.getBoundingClientRect();
    cv.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2,
      clientX: r.left + 8, clientY: r.top + 8
    }));
    return 1;
  })()`);
  await sleep(600);
  const pickingNow = await page.eval(`!!(window.__app && window.__app.state && window.__app.state.selecting)`);
  console.log('\n哑右键后 selecting =', pickingNow);

  const probes = [];
  for (const [i, pos] of POS.entries()) {
    await page.eval(`(() => {
      const cv = document.querySelector('#screen canvas[data-page="0"]');
      const r = cv.getBoundingClientRect();
      const cx = r.left + r.width * ${pos[0]};
      const cy = r.top + r.height * ${pos[1]};
      cv.dispatchEvent(new MouseEvent('contextmenu', {
        bubbles: true, cancelable: true, button: 2, clientX: cx, clientY: cy
      }));
      return 1;
    })()`);
    await sleep(900);

    const menuTxt = await page.eval(`(() => {
      const m = document.getElementById('__seal_menu_root');
      return m ? (m.innerText || '').replace(/\\s+/g,' ') : '(无菜单)';
    })()`);

    // 点菜单里的「验证」
    const clicked = await page.eval(`(() => {
      const m = document.getElementById('__seal_menu_root');
      if (!m) return 'no-menu';
      const els = [...m.querySelectorAll('*')].filter(e => (e.textContent||'').trim() === '验证' && e.children.length === 0);
      if (!els.length) return 'no-item';
      els[0].click();
      return 'ok';
    })()`);
    await sleep(800);

    const dlg = await page.eval(`(() => {
      const d = document.getElementById('__seal_verify_modal');
      return d ? (d.innerText || '').replace(/\\s+/g,' ') : '(无弹窗)';
    })()`);
    probes.push({ which: i === 0 ? '下章(先盖)' : '上章(后盖)', menu: menuTxt, clicked, dlg });

    // 关闭弹窗与菜单，避免干扰下一次
    await page.eval(`(() => {
      for (const id of ['__seal_verify_modal','__seal_menu_root','__seal_prop_modal']) {
        const e = document.getElementById(id);
        if (e && e.parentNode) e.parentNode.removeChild(e);
      }
      return 1;
    })()`);
    await sleep(300);
  }

  console.log('\n=== 两枚章各自「验证」的结果 ===');
  for (const p of probes) {
    console.log(`\n[${p.which}] 右键菜单: ${p.menu}`);
    console.log(`  点验证: ${p.clicked}`);
    console.log(`  弹窗: ${p.dlg}`);
  }

  // 取产物，逐签名核对每个 Reference
  const b64Data = await page.eval(`(async () => {
    const data = await window.OFD_Plugin.GetDocumentData();
    const b = new Uint8Array(data);
    let s = '';
    const CH = 0x8000;
    for (let i = 0; i < b.length; i += CH) s += String.fromCharCode.apply(null, b.subarray(i, i + CH));
    return btoa(s);
  })()`);
  const buf = Buffer.from(b64Data, 'base64');
  writeFileSync(`${OUT}/diag-two-seal.ofd`, buf);
  console.log(`\n产物 ${buf.length} bytes → .tmp/diag-two-seal.ofd`);

  const files = unzip(buf);
  console.log('\n=== 每个签名的 Reference 摘要核对 ===');
  const dirs = [...files.keys()].filter(k => /\/Signs\/Sign_\d+\/Signature\.xml$/.test(k)).sort();
  for (const d of dirs) {
    const xml = files.get(d).toString('utf8');
    const refs = [...xml.matchAll(/<ofd:Reference FileRef="([^"]+)">\s*<ofd:CheckValue>([^<]*)<\/ofd:CheckValue>/g)];
    const bad = [], ok = [];
    for (const m of refs) {
      const key = m[1].replace(/^\//, '');
      const f = files.get(key);
      if (!f) { bad.push(`${m[1]} 不存在`); continue; }
      if (!sm3ok) continue;
      const actual = sm3(f).toString('base64');
      (actual === m[2].trim() ? ok : bad).push(m[1]);
    }
    const sa = /StampAnnot[^>]*Boundary="([^"]+)"/.exec(xml)?.[1];
    console.log(`\n${d.replace('/Doc_0/Signs/', '').replace('/Signature.xml','')}  Boundary=${sa}`);
    console.log(`  匹配 ${ok.length}/${refs.length}`);
    if (bad.length) console.log('  ✗ 不符:', bad.join(', '));
  }

  console.log('\n=== 页面异常 ===', errs.length ? errs : '无');
} finally {
  await browser.closePage(page).catch(() => {});
  browser.close();
}
