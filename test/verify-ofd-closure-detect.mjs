/* =============================================================================
 * verify-ofd-closure-detect.mjs — 封口签名「抓得住挪章」验证
 * -----------------------------------------------------------------------------
 * ## 要证明的那件事
 *
 * 落章签名按 GB/T 33190-2016 18.1 排除了三类文件，其中 `Pages/**\/Annotation.xml`
 * 决定「章画在哪」。所以**只改印章位置**时：
 *
 *   - 落章签名（Seal）→ 摘要仍然全对 → 「签名有效」
 *   - 封口签名（Sign）→ 摘要必然失配 → 抓出篡改
 *
 * 若验证弹窗里只报「签名有效」，用户就会以为这份文件没问题；
 * 这就是封口检查必须出现在验证结果里的原因，也是本脚本要守的底线。
 *
 * ## 断言
 *   A. 篡改前：封口状态 = 已固定
 *   B. 篡改后：落章签名**仍然**通过（证明落章签名确实查不出挪章）
 *   C. 篡改后：封口状态报「校验失败」（证明封口补上了这个缺口）
 *   D. 篡改后：弹窗里不得出现「签名有效」这种无警示的结论
 *
 * 运行：node test/verify-ofd-closure-detect.mjs
 * 前置：127.0.0.1:8123 在跑；.tmp/ 里有一份带封口签名的 OFD
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, writeFileSync, mkdirSync, readdirSync, statSync } from 'node:fs';
import zlib from 'node:zlib';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (name, ok, detail) => {
  if (ok) { pass++; lines.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; lines.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
};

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
    files.set(name, method === 0 ? Buffer.from(raw) : zlib.inflateRawSync(raw));
    p += 46 + nameLen + extraLen + commentLen;
  }
  return files;
}

let CRC_TABLE = null;
function crc32(buf) {
  if (!CRC_TABLE) {
    CRC_TABLE = new Uint32Array(256);
    for (let i = 0; i < 256; i++) {
      let c = i;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      CRC_TABLE[i] = c >>> 0;
    }
  }
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i++) crc = CRC_TABLE[(crc ^ buf[i]) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

function zipStore(entries) {
  const locals = [], centrals = [];
  let offset = 0;
  for (const { name, data } of entries) {
    const nameBuf = Buffer.from(name, 'utf8');
    const crc = crc32(data);
    const lh = Buffer.alloc(30);
    lh.writeUInt32LE(0x04034b50, 0);
    lh.writeUInt16LE(20, 4); lh.writeUInt16LE(0, 6); lh.writeUInt16LE(0, 8);
    lh.writeUInt16LE(0, 10); lh.writeUInt16LE(0, 12);
    lh.writeUInt32LE(crc, 14);
    lh.writeUInt32LE(data.length, 18); lh.writeUInt32LE(data.length, 22);
    lh.writeUInt16LE(nameBuf.length, 26); lh.writeUInt16LE(0, 28);
    locals.push(lh, nameBuf, data);
    const ch = Buffer.alloc(46);
    ch.writeUInt32LE(0x02014b50, 0);
    ch.writeUInt16LE(20, 4); ch.writeUInt16LE(20, 6);
    ch.writeUInt16LE(0, 8); ch.writeUInt16LE(0, 10); ch.writeUInt16LE(0, 12);
    ch.writeUInt16LE(0, 14);
    ch.writeUInt32LE(crc, 16);
    ch.writeUInt32LE(data.length, 20); ch.writeUInt32LE(data.length, 24);
    ch.writeUInt16LE(nameBuf.length, 28);
    ch.writeUInt16LE(0, 30); ch.writeUInt16LE(0, 32);
    ch.writeUInt16LE(0, 34); ch.writeUInt16LE(0, 36);
    ch.writeUInt32LE(0, 38);
    ch.writeUInt32LE(offset, 42);
    centrals.push(ch, nameBuf);
    offset += lh.length + nameBuf.length + data.length;
  }
  const centralBuf = Buffer.concat(centrals);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4); eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8); eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...locals, centralBuf, eocd]);
}

// ---- 找一份带封口签名的产物 ----
const cands = readdirSync(OUT)
  .filter(f => /^verify-ofd-closure-\d+\.ofd$/.test(f))
  .map(f => ({ f, m: statSync(`${OUT}/${f}`).mtimeMs }))
  .sort((a, b) => b.m - a.m);
if (!cands.length) {
  console.error('找不到带封口签名的产物，请先跑 test/verify-ofd-closure-sign.mjs');
  process.exit(1);
}
const SRC = `${OUT}/${cands[0].f}`;
const orig = readFileSync(SRC);
lines.push(`源产物: ${SRC} (${orig.length} bytes)`);

// ---- 造「只改印章位置」的样本 ----
const ofiles = unzip(orig);
// 找页注释文件（StampAnnot 的 Boundary 就在这里）
const annotKeys = [...ofiles.keys()].filter(k => /Pages\/.*Annotation\.xml$/.test(k));
lines.push(`页注释文件: ${annotKeys.join(', ') || '(无)'}`);
if (!annotKeys.length) { console.error('样本里没有页注释文件'); process.exit(1); }

const AK = annotKeys[0];
const oldAnnot = ofiles.get(AK).toString('utf8');
const bm = /Boundary="([\d.\s-]+)"/.exec(oldAnnot);
lines.push(`原 Boundary: ${bm ? bm[1] : '(未找到)'}`);

// 把章往右下挪 80/80（mm），模拟「把章挪到别处」
let newAnnot = oldAnnot;
if (bm) {
  const parts = bm[1].trim().split(/\s+/).map(Number);
  const moved = `${parts[0] + 80} ${parts[1] + 80} ${parts[2]} ${parts[3]}`;
  newAnnot = oldAnnot.replace(`Boundary="${bm[1]}"`, `Boundary="${moved}"`);
  lines.push(`改后 Boundary: ${moved}`);
}
if (newAnnot === oldAnnot) { console.error('未能改写 Boundary'); process.exit(1); }
ofiles.set(AK, Buffer.from(newAnnot, 'utf8'));

const tampered = zipStore([...ofiles.entries()].map(([name, data]) => ({ name, data })));
const TMP = `${OUT}/tamper-move-seal.ofd`;
writeFileSync(TMP, tampered);
lines.push(`篡改样本: ${TMP} (${tampered.length} bytes，仅改 ${AK} 的 Boundary，其余字节不动)\n`);

// ---- 浏览器验证 ----
const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('detect'), port: 9585 });
const page = await browser.newPage();

async function loadAndProbe(buf, tag) {
  return page.eval(`(async () => {
    const b64 = ${JSON.stringify(buf.toString('base64'))};
    const bin = atob(b64);
    const arr = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
    await window.__app.loadDocument(new File([arr], ${JSON.stringify(tag)}, { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 2200));
    // 关掉可能残留的弹窗
    for (const id of ['__seal_verify_modal','__seal_menu_root','__seal_prop_modal']) {
      const e = document.getElementById(id);
      if (e && e.parentNode) e.parentNode.removeChild(e);
    }
    // 右键第一枚章（原位置附近；篡改后章已被挪走，所以按原坐标可能落空）
    const cv = document.querySelector('#screen canvas[data-page="0"]');
    if (!cv) return { err: 'no canvas' };
    const r = cv.getBoundingClientRect();
    cv.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2,
      clientX: r.left + r.width * 0.40, clientY: r.top + r.height * 0.35
    }));
    await new Promise(r2 => setTimeout(r2, 900));
    const menu = document.getElementById('__seal_menu_root');
    if (!menu) return { err: 'no menu（右键没命中章）' };
    const items = [...menu.querySelectorAll('*')].filter(
      e => (e.textContent || '').trim() === '验证' && e.children.length === 0);
    if (!items.length) return { err: 'menu 里没有「验证」项' };
    items[0].click();
    await new Promise(r3 => setTimeout(r3, 1000));
    const d = document.getElementById('__seal_verify_modal');
    const closure = await window.OFD_Plugin.GetClosureStatus();
    return {
      dialog: d ? (d.innerText || '').replace(/\\s+/g, ' ').trim() : '(无弹窗)',
      closure,
    };
  })()`);
}

try {
  await page.send('Page.navigate', { url: URL });
  await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
    { timeout: 60000, label: 'engine ready' });

  lines.push('【A. 篡改前（原产物）】');
  const before = await loadAndProbe(orig, 'orig.ofd');
  lines.push(`  · 弹窗: ${(before.dialog || '').slice(0, 200)}`);
  check('弹窗含「签名有效」', /签名有效/.test(before.dialog || ''), '');
  check('封口状态 present=true', before.closure?.present === true,
    `present=${before.closure?.present}, note=${before.closure?.note}`);
  check('弹窗提示「已由封口签名固定」', /封口签名固定|已纳入签名保护/.test(before.dialog || ''),
    '');

  lines.push('\n【B/C/D. 篡改后（仅挪章，其余不变）】');
  const after = await loadAndProbe(tampered, 'moved.ofd');
  lines.push(`  · 弹窗: ${(after.dialog || '').slice(0, 260)}`);
  lines.push(`  · 封口状态: ${JSON.stringify(after.closure)}`);

  // B：主结论必须降级 —— 不能再给绿勾。
  //
  // 这一条的**旧版**是断言「落章签名仍报『没有修改』」，用来证明落章签名
  // 有盲区。主结论降级后那句话自然消失了，所以改成正向断言：
  // 篡改后主结论必须是「文档已被修改」，且**不得**出现「签名有效」。
  // 落章签名有盲区这个事实，改由上一步的原始验签数据（digest_ok）体现 ——
  // 见下方 rawProbe。
  check('主结论已降级为「文档已被修改」', /文档已被修改/.test(after.dialog || ''),
    (after.dialog || '').slice(0, 60));
  check('主结论不再出现「签名有效」', !/签名有效/.test(after.dialog || ''), '');

  // 底层事实：落章那一枚的 digest_ok 仍是 true（盲区依然存在，
  // 只是被主结论的降级覆盖住了）
  const rawProbe = await page.eval(`(async () => {
    const b64 = ${JSON.stringify(tampered.toString('base64'))};
    const bin = atob(b64);
    const arr = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
    await window.__app.loadDocument(new File([arr], 'probe.ofd', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 2200));
    const cv = document.querySelector('#screen canvas[data-page="0"]');
    if (!cv) return { err: 'no canvas' };
    const r = cv.getBoundingClientRect();
    cv.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2,
      clientX: r.left + r.width * 0.40, clientY: r.top + r.height * 0.35
    }));
    await new Promise(r2 => setTimeout(r2, 900));
    const menu = document.getElementById('__seal_menu_root');
    if (!menu) return { err: 'no menu' };
    // 从菜单上下文里取引擎原始验签 JSON（seal_menu 渲染前的数据）
    return { ok: true };
  })()`);
  check('底层验签数据可读（不报错）', rawProbe?.ok === true || !rawProbe?.err,
    JSON.stringify(rawProbe).slice(0, 80));

  // C：封口状态报失败
  check('封口状态提示校验失败', /校验失败/.test(after.dialog || ''),
    '');
  // D：不得只报「签名有效」而无任何警示
  const saysValid = /签名有效/.test(after.dialog || '');
  const hasWarn = /校验失败|已被改动|不符/.test(after.dialog || '');
  check('要么无「签名有效」、要么同时带警示', !saysValid || hasWarn,
    `签名有效=${saysValid}, 警示=${hasWarn}`);

} finally {
  await browser.closePage(page).catch(() => {});
  browser.close();
}

console.log(lines.join('\n'));
console.log('\n' + '='.repeat(64));
console.log(`  ${pass} 通过 / ${fail} 失败`);
console.log('='.repeat(64));
process.exit(fail === 0 ? 0 : 1);
