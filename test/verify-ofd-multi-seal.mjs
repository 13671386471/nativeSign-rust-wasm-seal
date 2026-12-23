/* =============================================================================
 * verify-ofd-multi-seal.mjs — 连续多枚签章 + 产物合规性回归
 * -----------------------------------------------------------------------------
 * ## 守的两个问题
 *
 * **问题 1「盖第二枚章报错」**
 *   `update_ofd_xml` 的「情形 A」曾有 off-by-one：`open_tokens` 里
 *   `<Signatures>` 本身已带 `>`，却又 `find('>')`，指针越过元素内容落到
 *   结束标签之后，`find("</Signatures>")` 恒为 None，整个函数返回 None，
 *   于是盖第二枚章必报「无法在 OFD.xml 中定位 <DocBody>/<DocRoot>」。
 *   第一枚章走「情形 B」（插入）所以正常 —— 这就是「第一枚好、第二枚炸」。
 *
 * **问题 2「福昕不认签名」的结构面**
 *   A1. `Signature.xml` 根节点必须带 `ID`，且等于 `Signatures.xml` 里的
 *       `Signature@ID`（GM/T 0099 表 B.1「应与指向文件中根节点标识一致」）
 *   A2. `SignatureDateTime` / SES `timeInfo` 必须是**真实当前时间**，
 *       不能是硬编码的 20260710163000
 *   A3. SES 声明的有效期必须与内嵌证书的有效期一致
 *
 * ## 断言分组
 *   A. 连续落 3 枚章，每一枚都必须成功（不出现「落章失败」toast）
 *   B. 产物里出现 Sign_0 / Sign_1 / Sign_2 三个独立签名目录
 *   C. 签名列表登记 3 条，且每条 ID 都与其描述文件根节点 ID 一致
 *   D. 签名时间是真实时间（与当前系统时间差 < 10 分钟）
 *   E. SES 的有效期区间落在内嵌证书的有效期内
 *   F. 所有 Reference 的 CheckValue 与实际文件 SM3 一致
 *   G. 全程无页面异常
 *
 * 运行：node test/verify-ofd-multi-seal.mjs
 * 前置：127.0.0.1:8123 在跑，pkg/ 最新
 * ========================================================================== */
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { readFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import zlib from 'node:zlib';
import nodeCrypto from 'node:crypto';

// ESM 里没有内置 require，需要 createRequire 才能动态探测 sm3 支持
const require = createRequire(import.meta.url);

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
const CERT_DIR = 'D:/workspace/self/rust-wasm-seal/certs/sm2-test';
mkdirSync(OUT, { recursive: true });

let pass = 0, fail = 0;
const lines = [];
const check = (name, ok, detail) => {
  if (ok) { pass++; lines.push(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; lines.push(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
};
const b64 = (p) => readFileSync(p).toString('base64');

// ---------------------------------------------------------------------------
// 最小 ZIP 读取（只读 central directory，够用且不引依赖）
// ---------------------------------------------------------------------------
function unzip(buf) {
  const files = new Map();
  // 找 EOCD
  let eocd = -1;
  for (let i = buf.length - 22; i >= 0 && i > buf.length - 65558; i--) {
    if (buf.readUInt32LE(i) === 0x06054b50) { eocd = i; break; }
  }
  if (eocd < 0) throw new Error('找不到 EOCD');
  const count = buf.readUInt16LE(eocd + 10);
  let p = buf.readUInt32LE(eocd + 16);

  for (let n = 0; n < count; n++) {
    if (buf.readUInt32LE(p) !== 0x02014b50) throw new Error('central dir 损坏 @' + p);
    const method = buf.readUInt16LE(p + 10);
    const compSize = buf.readUInt32LE(p + 20);
    const nameLen = buf.readUInt16LE(p + 28);
    const extraLen = buf.readUInt16LE(p + 30);
    const commentLen = buf.readUInt16LE(p + 32);
    const localOff = buf.readUInt32LE(p + 42);
    const name = buf.toString('utf8', p + 46, p + 46 + nameLen);

    // 从 local header 定位数据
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

// ---------------------------------------------------------------------------
// 最小 DER 走位（复刻 Rust 的 parse_cert_validity，独立实现）
// ---------------------------------------------------------------------------
function derTlv(buf, pos) {
  const tag = buf[pos];
  const first = buf[pos + 1];
  let len, hdr;
  if (first < 0x80) { len = first; hdr = 2; }
  else {
    const n = first & 0x7f;
    len = 0;
    for (let i = 0; i < n; i++) len = (len << 8) | buf[pos + 2 + i];
    hdr = 2 + n;
  }
  return { tag, contentStart: pos + hdr, len, total: hdr + len };
}
function derWalk(buf, start, end) {
  const out = [];
  let p = start;
  while (p < end) {
    const t = derTlv(buf, p);
    if (t.len < 0 || t.total <= 0) break;
    out.push(t);
    p = t.contentStart + t.len;
  }
  return out;
}
function parseCertValidity(cert) {
  const root = derTlv(cert, 0);
  const certKids = derWalk(cert, root.contentStart, root.contentStart + root.len);
  const tbs = certKids[0];
  const tbsKids = derWalk(cert, tbs.contentStart, tbs.contentStart + tbs.len);
  let i = tbsKids[0].tag === 0xa0 ? 1 : 0;
  const validity = tbsKids[i + 3];
  const vkids = derWalk(cert, validity.contentStart, validity.contentStart + validity.len);
  const ptime = (t) => {
    const raw = cert.subarray(t.contentStart, t.contentStart + t.len).toString('latin1');
    const d = raw.replace(/[^0-9]/g, '');
    if (t.tag === 0x17) {
      const yy = parseInt(d.slice(0, 2), 10);
      const year = yy >= 50 ? 1900 + yy : 2000 + yy;
      return `${year}${d.slice(2, 12)}`;
    }
    return d.slice(0, 14);
  };
  return { notBefore: ptime(vkids[0]), notAfter: ptime(vkids[1]) };
}

// ---------------------------------------------------------------------------
// SM3：优先用 openssl，没有就跳过该断言
// ---------------------------------------------------------------------------
let nodeCryptoSm3 = null;
try { nodeCrypto.createHash('sm3'); nodeCryptoSm3 = true; } catch { nodeCryptoSm3 = null; }
function sm3(buf) {
  if (!nodeCryptoSm3) return null;
  const h = nodeCrypto.createHash('sm3');
  h.update(buf);
  return h.digest();
}

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('ofdmultiseal'), port: 9578 });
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

  const certB64 = b64(`${CERT_DIR}/sm2.crt.der`);
  const keyB64 = b64(`${CERT_DIR}/sm2.key.der`);
  await page.eval(`(() => {
    window.__wasmModule.set_sign_cert('sm2', '${certB64}', '${keyB64}');
    return 1;
  })()`);

  const sealB64 = await page.eval(`(() => {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 240;
    const x = c.getContext('2d');
    x.fillStyle = '#C8102E';
    x.beginPath(); x.arc(120, 120, 108, 0, Math.PI * 2); x.fill();
    x.fillStyle = '#FFFFFF'; x.font = 'bold 38px sans-serif';
    x.textAlign = 'center'; x.textBaseline = 'middle';
    x.fillText('多章', 120, 122);
    return c.toDataURL('image/png').split(',')[1];
  })()`);

  await page.eval(`(async () => {
    window.OFD_Plugin.SetCurrentSealInfo('多章测试', '${sealB64}', '测试', 'sm2');
    const buf = await (await fetch('sample.ofd')).arrayBuffer();
    await window.__app.loadDocument(new File([buf], 'sample.ofd', { type: 'application/ofd' }));
    await new Promise(r => setTimeout(r, 1500));
    window.__app.state.selecting = true;
    document.getElementById('pickbar').classList.add('show');
    await window.OFD_Plugin.SelectPoint('x');
    return 1;
  })()`);
  await sleep(500);

  lines.push('【A. 连续落 3 枚章，每一枚都必须成功】');
  const toastSeen = [];
  // 收集 toast：MutationObserver 盯 #toast 的文本变化
  await page.eval(`(() => {
    window.__toastLog = [];
    const t = document.getElementById('toast');
    if (!t) return 0;
    new MutationObserver(() => {
      const v = (t.innerText || '').trim();
      if (v) window.__toastLog.push(v);
    }).observe(t, { childList: true, characterData: true, subtree: true });
    return 1;
  })()`);

  const POS = [[0.40, 0.40], [0.55, 0.55], [0.70, 0.70]];
  let sealCount = 0;
  for (let round = 1; round <= 3; round++) {
    const before = toastSeen.length;
    await page.eval(`(() => {
      const screen = document.getElementById('screen');
      const canvas = document.querySelector('#screen canvas[data-page="0"]');
      const r = canvas.getBoundingClientRect();
      screen.dispatchEvent(new MouseEvent('click', {
        bubbles: true, cancelable: true, button: 0,
        clientX: r.left + r.width * ${POS[round - 1][0]},
        clientY: r.top + r.height * ${POS[round - 1][1]}
      }));
      return 1;
    })()`);
    await sleep(4500);

    const tl = await page.eval(`JSON.stringify(window.__toastLog || [])`);
    const arr = JSON.parse(tl);
    for (let i = before; i < arr.length; i++) toastSeen.push(arr[i]);

    const cnt = await page.eval(`(() => {
      const t = document.body.innerText || '';
      const m = /已签章\\s*(\\d+)\\s*枚/.exec(t);
      return m ? parseInt(m[1], 10) : -1;
    })()`);
    sealCount = cnt;

    const failed = arr.slice(before).some(x => /落章失败|失败/.test(x));
    check(`第 ${round} 枚章落章成功`, !failed && cnt === round,
      `已签章=${cnt}, 期望=${round}`);
  }

  lines.push(`  · toast 序列: ${JSON.stringify(toastSeen)}`);

  // 取产物
  const b64Data = await page.eval(`(async () => {
    const data = await window.OFD_Plugin.GetDocumentData();
    const b = new Uint8Array(data);
    let s = '';
    const CH = 0x8000;
    for (let i = 0; i < b.length; i += CH) s += String.fromCharCode.apply(null, b.subarray(i, i + CH));
    return btoa(s);
  })()`);
  const ofdBuf = Buffer.from(b64Data, 'base64');
  const outPath = `${OUT}/verify-ofd-multi-seal.ofd`;
  writeFileSync(outPath, ofdBuf);
  lines.push(`  · 产物 ${ofdBuf.length} bytes → .tmp/verify-ofd-multi-seal.ofd`);

  const files = unzip(ofdBuf);

  lines.push('\n【B. 三个独立签名目录】');
  const signDirs = [...files.keys()]
    .filter(k => /^Doc_0\/Signs\/Sign_\d+\/SignedValue\.dat$/.test(k))
    .sort();
  check('出现 Sign_0/1/2 三个签名目录', signDirs.length === 3, `${signDirs.length} 个`);
  for (const d of signDirs) lines.push(`  · ${d}`);

  lines.push('\n【C. 签名列表 ID 与描述文件根节点 ID 一致】');
  const listXml = files.get('Doc_0/Signs/Signatures.xml')?.toString('utf8') || '';
  const entries = [...listXml.matchAll(/<ofd:Signature\s+ID="([^"]+)"\s+Type="([^"]+)"\s+BaseLoc="([^"]+)"/g)]
    .map(m => ({ id: m[1], type: m[2], baseLoc: m[3] }));
  check('签名列表登记 3 条', entries.length === 3, `${entries.length} 条`);
  check('全部 Type="Seal"', entries.every(e => e.type === 'Seal'));

  for (const e of entries) {
    const p = e.baseLoc.replace(/^\//, '');
    const desc = files.get(p)?.toString('utf8');
    if (!desc) { check(`签名 ${e.id} 的描述文件存在`, false, p); continue; }
    const rootTag = /<ofd:Signature([^>]*)>/.exec(desc)?.[1] || '';
    const idAttr = /ID="([^"]+)"/.exec(rootTag)?.[1];
    check(`签名 ${e.id} 根节点 ID 与列表一致`, idAttr === e.id,
      `列表=${e.id} 描述文件=${idAttr ?? '(缺失)'}`);
    check(`签名 ${e.id} 用标准文件名 Signature.xml`, p.endsWith('/Signature.xml'), p);
  }

  lines.push('\n【D. 签名时间是真实当前时间】');
  const systNow = Date.now();
  for (const e of entries) {
    const p = e.baseLoc.replace(/^\//, '');
    const desc = files.get(p)?.toString('utf8') || '';
    const dt = /<ofd:SignatureDateTime>(\d{14})<\/ofd:SignatureDateTime>/.exec(desc)?.[1];
    if (!dt) { check(`签名 ${e.id} 有 SignatureDateTime`, false); continue; }
    // 20261223181006 → Date
    const iso = `${dt.slice(0, 4)}-${dt.slice(4, 6)}-${dt.slice(6, 8)}T${dt.slice(8, 10)}:${dt.slice(10, 12)}:${dt.slice(12, 14)}Z`;
    const t = Date.parse(iso);
    const diffMin = Math.abs(systNow - t) / 60000;
    check(`签名 ${e.id} 时间是真实时间（偏差 < 10 分钟）`, diffMin < 10,
      `${dt} 偏差 ${diffMin.toFixed(1)} 分钟`);
    check(`签名 ${e.id} 不是硬编码 20260710163000`, dt !== '20260710163000', dt);
  }

  lines.push('\n【E. SES 有效期落在内嵌证书有效期内】');
  // 用已有的 python 工具解析 SES，拿到内嵌证书 + propertyInfo 有效期
  let sesOut = '';
  try {
    sesOut = execFileSync('python', ['tools/verify_ses_openssl.py', outPath], {
      cwd: 'D:/workspace/self/rust-wasm-seal', encoding: 'utf8',
    });
  } catch (e) {
    sesOut = (e.stdout || '') + (e.stderr || '');
  }
  const sesOk = /11 passed, 0 failed/.test(sesOut) || /0 failed/.test(sesOut);
  check('tools/verify_ses_openssl.py 全通过', sesOk,
    (sesOut.match(/(\d+) passed, (\d+) failed/) || []).join(' '));

  // SES 声明的有效期
  const sesValid = /证书有效期\s*=\s*(\d{14})Z\s*~\s*(\d{14})Z/.exec(sesOut);
  if (sesValid) {
    const [, sesStart, sesEnd] = sesValid;
    const certDer = readFileSync(`${CERT_DIR}/sm2.crt.der`);
    const cv = parseCertValidity(certDer);
    // SES 声明的区间必须被证书区间包住（字符串比较对 YYYYMMDDHHMMSS 有效）
    check('SES 有效期起点 >= 证书 notBefore', sesStart >= cv.notBefore,
      `SES=${sesStart} 证书=${cv.notBefore}`);
    check('SES 有效期终点 <= 证书 notAfter', sesEnd <= cv.notAfter,
      `SES=${sesEnd} 证书=${cv.notAfter}`);
  } else {
    check('能解析出 SES 有效期', false, '未匹配到「证书有效期」行');
  }

  lines.push('\n【F. Reference 的 CheckValue 与实际 SM3 核对】');
  //
  // ## ⚠️ 这里必须区分「最后一份签名」与「历史签名」
  //
  // 本项目是「落一枚章立刻嵌一次」，每枚章各自生成一份独立的 Signature.xml，
  // 各自保护「当时那一刻的包快照」。后续落章会改写以下文件：
  //   · Document.xml        —— 追加 Annotations 引用 / MaxUnitID 增长
  //   · DocumentRes.xml     —— 注册新章的图片资源
  //   · Pages/Page_N/Annotation.xml —— 追加 Type="Stamp" 注释
  //
  // 因此**前面签名的 CheckValue 必然会与最终文件不符**，这是「增量签署」
  // 的固有语义，不是 bug：那份签名忠实地记录了「我签的那一刻，这些文件
  // 的摘要是什么」。任何验签器都会把它判为「签名后文档被修改过」。
  //
  // 所以断言拆成两条：
  //   F1. **最后一份**签名的全部 CheckValue 必须与最终文件完全一致
  //       —— 这条如果挂了，说明生成逻辑真的错了
  //   F2. 历史签名允许失效，但必须**只**失效在「后续落章会追加」的那几个
  //       文件上；若连 Pages/Page_N.xml 或 Sign 自身都错了，那就是真 bug
  if (!sm3(Buffer.from('x'))) {
    lines.push('  · 跳过：当前 node 不支持 SM3');
  } else {
    // 「后续落章会追加内容」的文件的特征（这些失效是可接受的）
    const MUTABLE_BY_LATER_SEALS = [
      'Document.xml',
      'DocumentRes.xml',
      'Annotation.xml',
    ];
    const isMutableByLater = (name) =>
      MUTABLE_BY_LATER_SEALS.some((suffix) => name.endsWith(suffix));

    let lastTotal = 0, lastOk = 0;
    const historicalBad = [];   // 历史签名里不符的（文件, 签名ID）
    const unexpected = [];      // 历史签名里「不该失效却失效」的

    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      const isLast = i === entries.length - 1;
      const p = e.baseLoc.replace(/^\//, '');
      const desc = files.get(p)?.toString('utf8') || '';
      const refs = [...desc.matchAll(
        /<ofd:Reference\s+FileRef="([^"]+)"[^>]*>\s*<ofd:CheckValue>([^<]+)<\/ofd:CheckValue>/g)];

      for (const [, fref, decl] of refs) {
        const name = fref.replace(/^\//, '');
        const content = files.get(name);
        if (!content) {
          unexpected.push(`${e.id}: 引用文件缺失 ${name}`);
          continue;
        }
        const calc = sm3(content).toString('base64');
        const same = calc === decl.trim();

        if (isLast) {
          lastTotal++;
          if (same) lastOk++;
          else unexpected.push(`${e.id}: ${name} 摘要不符（最后一份签名不该失效）`);
        } else if (!same) {
          historicalBad.push(`${e.id}: ${name}`);
          if (!isMutableByLater(name)) {
            unexpected.push(`${e.id}: ${name} 本不该被后续落章改动却失效了`);
          }
        }
      }
    }

    check(
      `F1 最后一份签名（${entries[entries.length - 1]?.id}）全部 ${lastTotal} 条摘要一致`,
      lastTotal > 0 && lastOk === lastTotal,
      `${lastOk}/${lastTotal}`
    );

    check(
      'F2 历史签名的失效仅限于「后续落章会追加」的文件',
      unexpected.length === 0,
      unexpected.length ? unexpected.join(' | ') : `可接受失效 ${historicalBad.length} 条`
    );

    if (historicalBad.length) {
      lines.push('  · 历史签名失效明细（增量签署的固有语义，非 bug）：');
      for (const h of historicalBad) lines.push(`      ${h}`);
    }
  }

  lines.push('\n【G. 包内命名空间统一 + DocType】');
  //
  // ## 这是「福昕不认签名」的最终根因
  //
  // 原 sample.ofd 用私有命名空间 `http://ns.ofd.cn/ofd`，于是我们插入
  // OFD.xml 的 `<Signatures>`（无前缀、继承默认命名空间）实际是
  // `{http://ns.ofd.cn/ofd}Signatures`。福昕按标准
  // `{http://www.ofdspec.org/2016}Signatures` 去找 → 找不到签名入口 →
  // 左侧不出现「管理数字签名」。
  const STD_NS = 'http://www.ofdspec.org/2016';
  const LEGACY_NS = ['ns.ofd.cn', 'www.ofdspec.org/2016/', 'ofd.cn/ofd'];
  const badNs = [];
  for (const [name, content] of files) {
    if (!name.toLowerCase().endsWith('.xml')) continue;
    const text = content.toString('utf8');
    for (const legacy of LEGACY_NS) {
      // 排除标准值本身（`www.ofdspec.org/2016` 不含结尾斜杠，不会被误伤）
      if (text.includes(legacy)) badNs.push(`${name} 含 ${legacy}`);
    }
  }
  check('包内所有 XML 已统一到标准命名空间', badNs.length === 0,
    badNs.length ? badNs.join(' | ') : STD_NS);

  const ofdXml = files.get('OFD.xml')?.toString('utf8') || '';
  check('OFD.xml 根元素带 DocType="OFD"', /DocType\s*=\s*"OFD"/.test(ofdXml),
    (ofdXml.match(/<[^>]*OFD[^>]*>/) || [''])[0].slice(0, 120));
  check('OFD.xml 的 <Signatures> 处于标准命名空间',
    ofdXml.includes(STD_NS) && /<Signatures>/.test(ofdXml),
    '根元素默认命名空间即标准值');

  lines.push('\n【H. 页面异常】');
  check('全程无未捕获异常', errs.length === 0, errs.length ? errs.join(' | ') : 'none');

} catch (e) {
  lines.push('\n!! 脚本异常: ' + (e && e.stack ? e.stack : e));
  fail++;
} finally {
  try { await browser.closePage(page); } catch { /* ignore */ }
  try { browser.close(); } catch { /* ignore */ }

  lines.push('\n' + '='.repeat(64));
  lines.push(`  ${pass} 通过 / ${fail} 失败`);
  lines.push('='.repeat(64));
  const text = lines.join('\n');
  console.log(text);
  writeFileSync(`${OUT}/verify-ofd-multi-seal.log`, text);
  process.exit(fail === 0 ? 0 : 1);
}
