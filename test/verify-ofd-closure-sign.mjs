/* =============================================================================
 * verify-ofd-closure-sign.mjs — 保存封口签名（Type="Sign"）回归
 * -----------------------------------------------------------------------------
 * ## 背景
 *
 * 落章签名为了「允许后续继续加签」，按 GB/T 33190-2016 18.1 刻意排除了三类
 * 「后续必追加」的文件（Annotations.xml / Pages\/**\/Annotation.xml /
 * DocumentRes.xml）。代价是「把章挪个位置」这类篡改靠摘要查不出来。
 *
 * 封口签名就是补这个缺口：**每次保存**追加一条 `Type="Sign"` 的全包签名，
 * 把这些文件也纳入保护。顺序上必须在落章嵌入之后 —— 否则封口立刻失效。
 *
 * ## 本脚本守的 5 件事
 *
 *   A. 落 N 枚章 → 保存 → 包内多出 1 个 Type="Sign" 的签名目录
 *   B. 该签名**不含** StampAnnot / <ofd:Seal>（否则会被画成幽灵章）
 *   C. 它的 References 覆盖了落章签名**排除**的那三类文件（这是封口的意义）
 *   D. 它的全部 Reference 摘要与包内实际字节一致（自洽）
 *   E. 重开文档后页面上的章数 == 落章数（封口签名不得变成幽灵章）
 *   F. 多枚章的「验证」仍各自有效（封口签名不能打乱 index 对齐）
 *
 * 运行：node test/verify-ofd-closure-sign.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 最新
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
const DOC = process.env.DOC || 'sample.ofd';
mkdirSync(OUT, { recursive: true });

const b64 = (p) => readFileSync(p).toString('base64');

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

/* -----------------------------------------------------------------------------
 * 构造「封口签名被整条剥离」的样本
 * -----------------------------------------------------------------------------
 * 这是本轮攻击模型的**唯一**真实实现：删掉封口签名目录，并从
 * Signatures.xml 里删掉对应那一行，其余字节一律不动。
 *
 * 为什么要自己重打包而不是用 sol
 * 因为 Node 没有内置 zip 写库，而本项目其他测试也一直手写 ZIP 读写
 * （见上方 unzip）。这里复用同一套格式认知：store（method 0）写入，
 * 不写 extra field、不写注释 —— 生成的是结构合法但字节与原件不同的包，
 * 正合需要（我们验的是「签名条目集合」，不是「字节完全相同」）。
 */
function zipStore(entries) {
  // entries: [{name, data}]
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const { name, data } of entries) {
    const nameBuf = Buffer.from(name, 'utf8');
    const crc = crc32(data);
    const lh = Buffer.alloc(30);
    lh.writeUInt32LE(0x04034b50, 0);
    lh.writeUInt16LE(20, 4);       // version needed
    lh.writeUInt16LE(0, 6);        // flags
    lh.writeUInt16LE(0, 8);        // method = store
    lh.writeUInt16LE(0, 10);       // time
    lh.writeUInt16LE(0, 12);       // date
    lh.writeUInt32LE(crc, 14);
    lh.writeUInt32LE(data.length, 18);
    lh.writeUInt32LE(data.length, 22);
    lh.writeUInt16LE(nameBuf.length, 26);
    lh.writeUInt16LE(0, 28);
    locals.push(lh, nameBuf, data);

    const ch = Buffer.alloc(46);
    ch.writeUInt32LE(0x02014b50, 0);
    ch.writeUInt16LE(20, 4);
    ch.writeUInt16LE(20, 6);
    ch.writeUInt16LE(0, 8);
    ch.writeUInt16LE(0, 10);
    ch.writeUInt16LE(0, 12);
    ch.writeUInt16LE(0, 14);
    ch.writeUInt32LE(crc, 16);
    ch.writeUInt32LE(data.length, 20);
    ch.writeUInt32LE(data.length, 24);
    ch.writeUInt16LE(nameBuf.length, 28);
    ch.writeUInt16LE(0, 30);
    ch.writeUInt16LE(0, 32);
    ch.writeUInt16LE(0, 34);
    ch.writeUInt16LE(0, 36);
    ch.writeUInt32LE(0, 38);
    ch.writeUInt32LE(offset, 42);
    centrals.push(ch, nameBuf);

    offset += lh.length + nameBuf.length + data.length;
  }
  const centralBuf = Buffer.concat(centrals);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...locals, centralBuf, eocd]);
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

function stripClosure(buf, files, listEntries) {
  const closures = listEntries.filter(e => e.type === 'Sign');
  if (!closures.length) return null;
  const dropDirs = new Set(
    closures.map(e => e.baseLoc.replace(/^\//, '').replace(/\/Signature\.xml$/, ''))
  );
  // 保留：除封口目录外的全部条目
  const kept = [...files.entries()].filter(([k]) =>
    ![...dropDirs].some(d => k === d || k.startsWith(d + '/')));
  // 重写 Signatures.xml：删掉 Type="Sign" 那几行，MaxSignId 退回到剩余最大值
  const remaining = listEntries.filter(e => e.type !== 'Sign');
  const listKey = 'Doc_0/Signs/Signatures.xml';
  const listIdx = kept.findIndex(([k]) => k === listKey);
  if (listIdx < 0) return null;
  const oldXml = kept[listIdx][1].toString('utf8');
  const maxId = remaining
    .map(e => e.id)
    .filter(id => /^s\d+$/.test(id))
    .sort((a, b) => parseInt(a.slice(1), 10) - parseInt(b.slice(1), 10))
    .pop() || 's0';
  let newXml = oldXml.replace(
    /\s*<ofd:Signature[^>]*Type="Sign"[^>]*\/>/g, '');
  newXml = newXml.replace(
    /<ofd:MaxSignId>[^<]*<\/ofd:MaxSignId>/,
    `<ofd:MaxSignId>${maxId}</ofd:MaxSignId>`);
  kept[listIdx] = [listKey, Buffer.from(newXml, 'utf8')];

  const entries = kept.map(([name, data]) => ({ name, data }));
  return { buf: zipStore(entries), remaining };
}

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('closure'), port: 9583 });
const page = await browser.newPage();
const errs = [];
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    errs.push('EXC: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
});

const N_SEAL = 2;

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
    x.fillText('封', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('封口测试章', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch(${JSON.stringify(DOC)})).arrayBuffer();
    await window.__app.loadDocument(new File([buf], ${JSON.stringify(DOC)}, { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
    window.__app.state.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('x');
    return 1;
  })()`);
  await sleep(500);

  lines.push(`【A. 连落 ${N_SEAL} 枚章】`);
  const POS = [[0.40, 0.35], [0.62, 0.62]];
  for (let i = 0; i < N_SEAL; i++) {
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
    const cnt = await page.eval(`(() => {
      const t = document.body.innerText || '';
      const m = /已签章\\s*(\\d+)\\s*枚/.exec(t);
      return m ? parseInt(m[1], 10) : -1;
    })()`);
    check(`第 ${i + 1} 枚章落章成功`, cnt === i + 1, `已签章=${cnt}`);
  }

  // ---- 保存（会触发封口签名）----
  lines.push('\n【B. 保存时追加封口签名】');
  const beforeSeals = await page.eval(`(() => {
    const t = document.body.innerText || '';
    const m = /已签章\\s*(\\d+)\\s*枚/.exec(t);
    return m ? parseInt(m[1], 10) : -1;
  })()`);

  // 直接调 wasm 导出，绕开浏览器的下载弹窗（doSave 会触发 <a download>）
  await page.eval(`(async () => {
    await window.OFD_Plugin.SaveTo('closure.ofd', 'ofd', 0);
    return 1;
  })()`);
  await sleep(2500);

  const b64Data = await page.eval(`(async () => {
    const data = await window.OFD_Plugin.GetDocumentData();
    const b = new Uint8Array(data);
    let s = '';
    const CH = 0x8000;
    for (let i = 0; i < b.length; i += CH) s += String.fromCharCode.apply(null, b.subarray(i, i + CH));
    return btoa(s);
  })()`);
  const buf = Buffer.from(b64Data, 'base64');
  // 文件名带时间戳：.tmp/ 里上一轮的产物常被浏览器/预览器占用（Windows
  // 会给 EBUSY），换个名字比去排查谁锁着更省事，也保留了历次产物可对比。
  const STAMP = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
  const outPath = `${OUT}/verify-ofd-closure-${STAMP}.ofd`;
  writeFileSync(outPath, buf);
  lines.push(`  · 产物 ${buf.length} bytes → .tmp/verify-ofd-closure-${STAMP}.ofd`);

  const files = unzip(buf);

  // 收集所有签名描述文件及其 Type
  const signXmls = [...files.keys()]
    .filter(k => /^Doc_0\/Signs\/Sign_\d+\/Signature\.xml$/.test(k))
    .sort();
  const listXml = files.get('Doc_0/Signs/Signatures.xml')?.toString('utf8') || '';
  const listEntries = [...listXml.matchAll(/<ofd:Signature\s+ID="([^"]+)"\s+Type="([^"]+)"\s+BaseLoc="([^"]+)"/g)]
    .map(m => ({ id: m[1], type: m[2], baseLoc: m[3] }));

  check('签名列表条目数 == 落章数 + 1', listEntries.length === beforeSeals + 1,
    `${listEntries.length} 条 vs 期望 ${beforeSeals + 1}`);

  const closureEntries = listEntries.filter(e => e.type === 'Sign');
  const sealEntries = listEntries.filter(e => e.type === 'Seal');
  check('封口签名恰好 1 条', closureEntries.length === 1, `${closureEntries.length} 条`);
  check('落章签名均为 Type="Seal"', sealEntries.length === beforeSeals,
    `${sealEntries.length} 条 vs 期望 ${beforeSeals}`);

  if (closureEntries.length === 1) {
    const c = closureEntries[0];
    const dir = c.baseLoc.replace(/^\//, '').replace(/\/Signature\.xml$/, '');
    const cXml = files.get(`${dir}/Signature.xml`)?.toString('utf8') || '';

    lines.push(`\n  · 封口签名: ${c.id} @ ${dir}`);

    lines.push('\n【C. 封口签名不得含视觉外观】');
    check('无 StampAnnot', !cXml.includes('StampAnnot'), cXml.includes('StampAnnot') ? '出现了 StampAnnot' : 'ok');
    check('无 <ofd:Seal> 区块', !cXml.includes('<ofd:Seal>'), cXml.includes('<ofd:Seal>') ? '出现了 Seal' : 'ok');
    check('根节点带 Type="Sign"', cXml.includes(`Type="Sign"`), c.id);
    check('不写 Seal.esl 文件', !files.has(`${dir}/Seal.esl`), files.has(`${dir}/Seal.esl`) ? '意外存在' : 'ok');
    check('写 SignedValue.dat', files.has(`${dir}/SignedValue.dat`), dir);

    lines.push('\n【D. 封口签名的保护范围覆盖落章排除项】');
    const refs = [...cXml.matchAll(/<ofd:Reference FileRef="([^"]+)">/g)].map(m => m[1]);
    // 这三类正是落章签名里被 is_always_appended_by_later_seals 排除的
    const mustHave = refs.filter(r => /Annotations\.xml$/.test(r) || /\/Annotation\.xml$/.test(r) || /DocumentRes\.xml$/.test(r));
    check('覆盖 Annotations.xml / 页 Annotation.xml / DocumentRes.xml',
      mustHave.some(r => /^\/Doc_0\/Annotations\.xml$/.test(r)) &&
      mustHave.some(r => /\/Pages\/.*Annotation\.xml$/.test(r)) &&
      mustHave.some(r => /^\/Doc_0\/DocumentRes\.xml$/.test(r)),
      mustHave.join(', ') || '(一条都没有)');
    check('保护 Document.xml', refs.some(r => /\/Document\.xml$/.test(r)));
    check('不保护签名自身产物', !refs.some(r => r.includes('/Signs/')), refs.filter(r => r.includes('/Signs/')).join(',') || 'ok');
    check('不保护 OFD.xml', !refs.some(r => r === '/OFD.xml'), 'ok');
    lines.push(`  · 保护 ${refs.length} 个文件`);

    lines.push('\n【E. 封口签名的摘要自洽】');
    if (!sm3ok) {
      lines.push('  ! Node 不支持 sm3，跳过摘要核对');
    } else {
      const bad = [];
      const rs = [...cXml.matchAll(/<ofd:Reference FileRef="([^"]+)">\s*<ofd:CheckValue>([^<]*)<\/ofd:CheckValue>/g)];
      for (const m of rs) {
        const key = m[1].replace(/^\//, '');
        const f = files.get(key);
        if (!f) { bad.push(`${m[1]} 不存在`); continue; }
        const actual = sm3(f).toString('base64');
        if (actual !== m[2].trim()) bad.push(`${m[1]} 摘要不符`);
      }
      check(`全部 ${rs.length} 条摘要一致`, bad.length === 0, bad.slice(0, 5).join('; ') || 'ok');
    }
  }

  // ---- 重开文档，确认没有幽灵章 ----
  lines.push('\n【F. 重开后章数不增加（防幽灵章）】');
  await page.eval(`(async () => {
    const b64 = ${JSON.stringify(buf.toString('base64'))};
    const bin = atob(b64);
    const arr = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
    await window.__app.loadDocument(new File([arr], 'reopen.ofd', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 2000));
    return 1;
  })()`);
  await sleep(1500);

  const reopenCount = await page.eval(`(() => {
    const t = document.body.innerText || '';
    const m = /已签章\\s*(\\d+)\\s*枚/.exec(t);
    return m ? parseInt(m[1], 10) : -1;
  })()`);
  check('重开后的签章数 == 落章数（封口未变成章）', reopenCount === beforeSeals,
    `重开=${reopenCount}, 期望=${beforeSeals}`);

  // 逐枚章验证仍有效 —— 索引对齐没被封口签名打乱
  lines.push('\n【G. 逐枚章「验证」仍各自有效（索引对齐）】');
  // 先退出落章态（重开后本来就不在落章，但保险起见做一次哑右键）
  await page.eval(`(() => {
    const cv = document.querySelector('#screen canvas[data-page="0"]');
    if (!cv) return 0;
    const r = cv.getBoundingClientRect();
    cv.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2,
      clientX: r.left + 8, clientY: r.top + 8
    }));
    return 1;
  })()`);
  await sleep(500);

  for (const [i, pos] of POS.entries()) {
    await page.eval(`(() => {
      const cv = document.querySelector('#screen canvas[data-page="0"]');
      const r = cv.getBoundingClientRect();
      cv.dispatchEvent(new MouseEvent('contextmenu', {
        bubbles: true, cancelable: true, button: 2,
        clientX: r.left + r.width * ${pos[0]}, clientY: r.top + r.height * ${pos[1]}
      }));
      return 1;
    })()`);
    await sleep(900);

    const clicked = await page.eval(`(() => {
      const m = document.getElementById('__seal_menu_root');
      if (!m) return 'no-menu';
      const els = [...m.querySelectorAll('*')].filter(e => (e.textContent||'').trim() === '验证' && e.children.length === 0);
      if (!els.length) return 'no-item';
      els[0].click();
      return 'ok';
    })()`);
    await sleep(900);

    const dlg = await page.eval(`(() => {
      const d = document.getElementById('__seal_verify_modal');
      return d ? (d.innerText || '').replace(/\\s+/g,' ') : '(无弹窗)';
    })()`);
    const good = /签名有效/.test(dlg) && !/无效|不符|失败|已修改/.test(dlg);
    check(`第 ${i + 1} 枚章验证通过`, good, dlg.slice(0, 120) || clicked);

    await page.eval(`(() => {
      for (const id of ['__seal_verify_modal','__seal_menu_root','__seal_prop_modal']) {
        const e = document.getElementById(id);
        if (e && e.parentNode) e.parentNode.removeChild(e);
      }
      return 1;
    })()`);
    await sleep(300);
  }

  // ────────────────────────────────────────────────────────────
  // I. 对外锚定（本轮新增）
  //
  // 保存后锚点必须立刻可读，且能描述「刚保存出去的那份字节」。
  // 这是唯一能发现「封口签名被整条剥离」的手段 —— 签名无法自证存在。
  // ────────────────────────────────────────────────────────────
  lines.push('\n【I. 保存后导出锚点】');
  const anchorJson = await page.eval(`(() => window.OFD_Plugin.GetSaveAnchor())()`);
  let anchor = null;
  try { anchor = JSON.parse(anchorJson); } catch { /* 下面会报 */ }
  check('锚点可解析且无 error', anchor && !anchor.error,
    anchor ? (anchor.error || 'ok') : anchorJson.slice(0, 120));
  if (anchor && !anchor.error) {
    check('sign_set_sm3 非空（64 hex）', /^[0-9a-f]{64}$/.test(anchor.sign_set_sm3 || ''),
      anchor.sign_set_sm3);
    check('package_sm3 非空（64 hex）', /^[0-9a-f]{64}$/.test(anchor.package_sm3 || ''),
      anchor.package_sm3);
    check('package_sm3 == 实际产物字节的 SM3',
      sm3ok && anchor.package_sm3 === sm3(buf).toString('hex'),
      sm3ok ? `${anchor.package_sm3?.slice(0, 16)}…` : '(node 无 sm3)');
    check('sign_count == 签名条目数', anchor.sign_count === listEntries.length,
      `${anchor.sign_count} vs ${listEntries.length}`);
    check('closure_count >= 1', (anchor.closure_count || 0) >= 1, String(anchor.closure_count));
    check('max_sign_id 与包内一致',
      anchor.max_sign_id === (/<[^>]*MaxSignId>([^<]+)</.exec(listXml) || [])[1],
      anchor.max_sign_id);

    lines.push('\n【J. 锚点自比对（未改动应全过）】');
    const selfCmp = await page.eval(
      `(() => window.OFD_Plugin.VerifyAgainstAnchor(${JSON.stringify(anchorJson)}))()`);
    check('未改动文件与锚点完全一致', selfCmp.ok === true,
      `ok=${selfCmp.ok} mismatches=${(selfCmp.mismatches || []).join(',')}`);
    check('无任何 mismatch', (selfCmp.mismatches || []).length === 0,
      (selfCmp.mismatches || []).join(',') || 'none');

    // ── 剥离封口后必须被锚点抓出来 ──
    lines.push('\n【K. 剥离封口签名 → 锚点必须报警】');
    // 手工删掉封口签名目录 + Signatures.xml 对应条目，重打包
    const stripped = stripClosure(buf, files, listEntries);
    if (!stripped) {
      lines.push('  ! 无法构造剥离样本，跳过');
    } else {
      writeFileSync(`${OUT}/tamper-strip-closure.ofd`, stripped.buf);
      lines.push(`  · 剥离样本 ${stripped.buf.length} bytes → .tmp/tamper-strip-closure.ofd`);
      check('剥离后封口条目确实没了', !stripped.remaining.some(e => e.type === 'Sign'),
        `剩余 ${stripped.remaining.length} 条，Type 均为 ${[...new Set(stripped.remaining.map(e => e.type))].join('/')}`);

      // 载入剥离样本，用同一个锚点校验
      const cmp = await page.eval(`(async () => {
        const b64 = ${JSON.stringify(stripped.buf.toString('base64'))};
        const bin = atob(b64);
        const arr = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
        await window.__app.loadDocument(new File([arr], 'stripped.ofd', { type: 'application/ofd' }));
        await new Promise(r => setTimeout(r, 2000));
        return window.OFD_Plugin.VerifyAgainstAnchor(${JSON.stringify(anchorJson)});
      })()`);
      await sleep(500);
      check('锚点比对失败（ok=false）', cmp.ok === false, `ok=${cmp.ok}`);
      check('报出 sign_set_sm3 不符', (cmp.mismatches || []).includes('sign_set_sm3'),
        (cmp.mismatches || []).join(','));
      check('报出 closure_count 减少', (cmp.mismatches || []).includes('closure_count'),
        (cmp.mismatches || []).join(','));

      // ── 封口状态轻量查询也要认出「没封口」 ──
      lines.push('\n【L. 轻量封口状态（GetClosureStatus）】');
      const st = await page.eval(`(() => window.OFD_Plugin.GetClosureStatus())()`);
      check('applicable=true（是 OFD）', st.applicable === true, JSON.stringify(st).slice(0, 100));
      check('present=false（封口被剥离）', st.present === false, `present=${st.present}`);
      check('note 提示缺少封口签名', /缺少封口签名|未封口|封口签名已被移除/.test(st.note || ''),
        st.note);
    }

    // 恢复：重新载入正常产物，供后面 G 段（逐枚验收）使用
    await page.eval(`(async () => {
      const b64 = ${JSON.stringify(buf.toString('base64'))};
      const bin = atob(b64);
      const arr = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
      await window.__app.loadDocument(new File([arr], 'restored.ofd', { type: 'application/ofd' }));
      await new Promise(r => setTimeout(r, 2000));
      return 1;
    })()`);
    await sleep(1200);

    // 正常产物上的封口状态（供 G 段前的正向确认）
    lines.push('\n【M. 正常产物的封口状态】');
    const st2 = await page.eval(`(() => window.OFD_Plugin.GetClosureStatus())()`);
    check('present=true', st2.present === true, `present=${st2.present}, note=${st2.note}`);
    check('closure_sign_count>=1', (st2.closure_sign_count || 0) >= 1, String(st2.closure_sign_count));
  }

  lines.push('\n【H. 页面异常】');
  check('全程无未捕获异常', errs.length === 0, errs.join(' | ') || 'none');

} finally {
  await browser.closePage(page).catch(() => {});
  browser.close();
}

console.log(lines.join('\n'));
console.log('\n' + '='.repeat(64));
console.log(`  ${pass} 通过 / ${fail} 失败`);
console.log('='.repeat(64));
process.exit(fail === 0 ? 0 : 1);
