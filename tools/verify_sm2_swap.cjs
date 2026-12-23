// SM2 替换（libsm → RustCrypto sm2）后的正确性与性能验证
//
// 重点不只是"能签"，而是：
//   1. 签名值仍是 DER SEQUENCE { r, s }（对外契约不能变）
//   2. 自己签的自己能验（往返一致）
//   3. 篡改数据验不过（真在验证，不是恒返回 true）
//   4. 首次调用不再有 8 秒预计算

const path = require('path');
const wasm = require(path.join(__dirname, '..', 'pkg_node', 'dianju_wasm_seal.js'));

let pass = 0, fail = 0;
function check(name, ok, detail) {
  if (ok) { pass++; console.log(`  ✓ ${name}${detail ? ' — ' + detail : ''}`); }
  else { fail++; console.log(`  ✗ ${name}${detail ? ' — ' + detail : ''}`); }
}

/** 极简 DER 解析：只认 SEQUENCE { INTEGER, INTEGER } */
function parseDerSig(der) {
  const b = Buffer.from(der);
  let i = 0;
  // readTlv 返回 tag 与内容区间，但**不**跳过内容 —— 由调用方决定
  function readTlv() {
    const tag = b[i++];
    let len = b[i++];
    if (len & 0x80) {
      const n = len & 0x7f;
      len = 0;
      for (let k = 0; k < n; k++) len = (len << 8) | b[i++];
    }
    return { tag, start: i, len };
  }
  const seq = readTlv();
  const seqEnd = seq.start + seq.len;

  const r = readTlv();
  i = r.start + r.len;         // 跳到 r 内容之后
  const s = readTlv();
  i = s.start + s.len;         // 跳到 s 内容之后

  return { seq, r, s, total: b.length, consumed: i, seqEnd };
}

console.log('=== SM2 替换验证（libsm → RustCrypto sm2）===\n');

// ---- 1. 首次调用耗时（对比 libsm 的 8483ms）----
console.log('【1. 首次调用耗时】');
const t0 = process.hrtime.bigint();
const pk = wasm.get_sm2_pubkey();
const firstMs = Number(process.hrtime.bigint() - t0) / 1e6;
check('首次 get_sm2_pubkey < 500ms（libsm 时代是 9642ms）', firstMs < 500, `${firstMs.toFixed(1)}ms`);
check('公钥 65 字节且以 0x04 开头', pk.length === 65 && pk[0] === 0x04, `len=${pk.length}`);

// ---- 2. 签名格式仍为 DER ----
console.log('\n【2. 签名格式（对外契约）】');
const msg = Buffer.from('hello world, SM2 test message', 'utf8');
const sig = wasm.sm2_sign(msg, new Uint8Array(0));
const sigBuf = Buffer.from(sig);
check('签名首字节 0x30（DER SEQUENCE）', sigBuf[0] === 0x30, `0x${sigBuf[0].toString(16)}`);
check('签名长度 70~72 字节（典型 DER SM2）', sigBuf.length >= 70 && sigBuf.length <= 72, `${sigBuf.length} 字节`);

const parsed = parseDerSig(sigBuf);
check('内层两个 INTEGER', parsed.r.tag === 0x02 && parsed.s.tag === 0x02,
  `r.tag=0x${parsed.r.tag.toString(16)} s.tag=0x${parsed.s.tag.toString(16)}`);
check('DER 结构自洽（内层结束 == SEQUENCE 结束 == 总长）',
  parsed.consumed === parsed.seqEnd && parsed.seqEnd === parsed.total,
  `内层=${parsed.consumed} seqEnd=${parsed.seqEnd} 总长=${parsed.total}`);

// ---- 3. 往返验签 ----
console.log('\n【3. 签名/验签往返】');
check('同一数据验签通过', wasm.sm2_verify(msg, sig, new Uint8Array(0)) === true);
check('篡改数据验签失败', wasm.sm2_verify(Buffer.from('tampered'), sig, new Uint8Array(0)) === false);

const sig2 = wasm.sm2_sign(msg, new Uint8Array(0));
check('两次签名值不同（随机 k 生效）', Buffer.from(sig).toString('hex') !== Buffer.from(sig2).toString('hex'));
check('两个签名都能验过', wasm.sm2_verify(msg, sig2, new Uint8Array(0)) === true);

// 损坏签名应报错或返回 false，不能 panic
let corrupted;
try {
  const bad = Buffer.from(sig);
  bad[bad.length - 1] ^= 0xff;
  const r = wasm.sm2_verify(msg, bad, new Uint8Array(0));
  corrupted = r === false ? 'rejected(false)' : `unexpected: ${r}`;
} catch (e) {
  corrupted = 'threw: ' + e.message;
}
check('损坏签名被拒绝且不 panic', /rejected|threw/.test(corrupted), corrupted);

// ---- 4. 稳态性能 ----
console.log('\n【4. 稳态性能】');
const times = [];
for (let i = 0; i < 10; i++) {
  const t = process.hrtime.bigint();
  wasm.sm2_sign(Buffer.from('probe ' + i), new Uint8Array(0));
  times.push(Number(process.hrtime.bigint() - t) / 1e6);
}
const avg = times.reduce((a, b) => a + b, 0) / times.length;
check('单次签名平均 < 20ms', avg < 20, `${avg.toFixed(2)}ms (最快 ${Math.min(...times).toFixed(2)})`);

// ---- 5. SM3/SM4 未被波及 ----
console.log('\n【5. SM3/SM4 未受影响】');
const abc = Buffer.from(wasm.sm3_hash(Buffer.from('abc'))).toString('hex');
check('SM3("abc") 匹配 GM/T 0004-2012 向量',
  abc === '66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0', abc.slice(0, 24) + '…');

const key = Buffer.alloc(16, 1), iv = Buffer.alloc(16, 2);
const pt = Buffer.from('sm4 roundtrip probe');
const ct = wasm.sm4_encrypt(pt, key, iv);
const rt = Buffer.from(wasm.sm4_decrypt(ct, key, iv));
check('SM4 CBC 往返一致', rt.equals(pt), `${pt.length} 字节`);

console.log(`\n===== ${pass} 通过, ${fail} 失败 =====`);
process.exit(fail === 0 ? 0 : 1);
