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
  const outPath = `${OUT}/verify-ofd-closure-sign.ofd`;
  writeFileSync(outPath, buf);
  lines.push(`  · 产物 ${buf.length} bytes → .tmp/verify-ofd-closure-sign.ofd`);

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
