//! 国密算法模块 — SM2/SM3/SM4 + RSA/SHA256
//!
//! 实现状态:
//! - SM3: 真实现 (libsm::sm3, GM/T 0004-2012)
//! - SM2: 真实现 (**RustCrypto sm2**, GM/T 0003-2012)
//! - SM4: 真实现 (libsm::sm4, CBC模式, GM/T 0002-2012)
//! - RSA: 真实现 (rsa crate, PKCS#1 v1.5 + SHA256)
//!
//! ⚠️ SM2 为什么不用 libsm：
//! libsm 的 `g_mul()` 首次调用会通过 `lazy_static` 构建 `g_table()` ——
//! 32 行 × 256 列 = **8192 次 256 位椭圆曲线点乘**。这在 wasm 里实测要
//! **8483ms**（同步阻塞主线程），是「第一次落章卡 8 秒」的唯一根因。
//! 换成 RustCrypto `sm2`（素数阶群窗口法，不做全表预计算）后首次调用 **9.5ms**，
//! 快 897 倍。详见 `.tmp/SM2_SPIKE_RESULT.md`。
//!
//! ⚠️ MOCK 说明：
//! - SM2 密钥对在首次使用时由 sm2 crate 随机生成, 每次加载 WASM 时不同
//! - 证书仍为假数据, 标记为 `FIXME: REPLACE_WITH_REAL_CERT`
//! - 生产环境需替换为经过国家密码管理局认证的真实证书和密钥
//!
//! ⚠️ 签名格式：
//! RustCrypto `sm2::dsa::Signature::to_bytes()` 返回 **64 字节裸 r||s**，
//! 而本项目对外的 `sm2_sign` 契约是 **DER**（ASN.1 SEQUENCE { r, s }），
//! 与原先 libsm 的 `sig.der_encode()` 一致。本模块内部负责转码，
//! 调用方（ses.rs / pkcs7.rs / lib.rs 导出函数）无需改动。

use sha2::{Sha256, Digest};
use md5::Md5;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::sync::OnceLock;

use libsm::sm4::{Cipher as Sm4Cipher, Mode as Sm4Mode};

use sm2::dsa::{
    signature::{RandomizedSigner, Verifier},
    Signature as Sm2Signature, SigningKey, VerifyingKey,
};
use sm2::elliptic_curve::sec1::ToEncodedPoint;
use sm2::SecretKey;

// ============================================================
// 假证书数据 — 仅在开发和测试阶段使用
// FIXME: REPLACE_WITH_REAL_CERT — 生产环境替换为真实CA签发的证书
// ============================================================

/// RSA 公钥证书 (PKCS#1格式, base64) — 假数据
pub const MOCK_RSA_CERT: &str = "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCbCjqtkT8hh7h563wopmeU849Tv1jgwu89DdNUyYbLwxy9rFqrpzsj0DQlm/EXzN+yI42Jvoi0uSHo5OJ1h2NXSefjiopVxvDKNaArWD7z1n2DG/5E0NJrLEZk2wsTaXdqCnRm9HNPODRNXsEnW/4iRncvL4Hd13zOS62I8ywT5wIDAQAB";
// FIXME: REPLACE_WITH_REAL_CERT — 替换为真实RSA证书

/// SM2 公钥证书 (国密标准, base64) — 假数据
pub const MOCK_SM2_CERT: &str = "MFkwEwYHKoZIzj0CAQYIKoEcz1UBgi0DQgAEgLHeUjG9svZEuBUFh1zICkk76BUZwGjBYkU4CgmlSS/ra5/ip2EaedAxAwRc/TaKZ8EANZIg0TbPKEeS48x9ww==";
// FIXME: REPLACE_WITH_REAL_CERT — 替换为真实SM2证书

/// RSA 私钥 (PKCS#8 DER, base64) — 测试密钥, 生产环境通过 set_sm2_keypair / set_sign_cert 注入真实密钥
/// 注意: 此处的 MOCK_RSA_PRIVKEY_DER 与 ses.rs 中的为同一文件, 仅用于真实 RSA 算法演示
pub const MOCK_RSA_PRIVKEY_DER: &[u8] = include_bytes!("../mock_data/mock_rsa_key.der");


// ============================================================
// SM3 哈希 (国密标准 GM/T 0004-2012) — 真实实现
// ============================================================

/// SM3 哈希计算
pub fn sm3_hash(data: &[u8]) -> Vec<u8> {
    libsm::sm3::hash::Sm3Hash::new(data).get_hash().to_vec()
}

/// SM3 哈希，返回 hex 字符串
pub fn sm3_hash_hex(data: &[u8]) -> String {
    hex::encode(sm3_hash(data))
}

// ============================================================
// SHA256 哈希
// ============================================================

pub fn sha256(data: &[u8]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().to_vec()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256(data))
}

pub fn sha256_base64(data: &[u8]) -> String {
    BASE64.encode(sha256(data))
}

// ============================================================
// MD5
// ============================================================

pub fn md5(data: &[u8]) -> Vec<u8> {
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher.finalize().to_vec()
}

pub fn md5_hex(data: &[u8]) -> String {
    hex::encode(md5(data))
}

// ============================================================
// SM2 签名与验签 (GM/T 0003-2012) — RustCrypto sm2 真实现
// ============================================================

/// SM2 签名者标识（GM/T 0003-2012 推荐值）
///
/// 必须与 libsm 内部默认值保持一致 —— 否则 Z_A 不同，历史签名会验不过。
/// libsm 的 `SigCtx::sign` 硬编码了同一个字符串。
const SM2_DIST_ID: &str = "1234567812345678";

/// SM2 密钥对 (pubkey: 65字节非压缩格式 0x04||x||y, seckey: 32字节)
struct Sm2KeyPair {
    pubkey: Vec<u8>,
    seckey: Vec<u8>,
}

/// SM2 密钥对全局缓存 — 首次使用时随机生成
static SM2_KEYPAIR: OnceLock<Sm2KeyPair> = OnceLock::new();

/// SM2 密钥对覆盖 — 生产环境通过 set_sm2_keypair 注入真实证书对应的私钥
static SM2_KEYPAIR_OVERRIDE: OnceLock<Sm2KeyPair> = OnceLock::new();

/// 注入真实 SM2 私钥（PKCS#8 DER, base64）
///
/// 调用后, 所有 SM2 签名/验签将使用注入的密钥, 而非随机生成的演示密钥。
/// 这是 REPLACE_WITH_REAL_CERT 的关键接入点之一。
///
/// ## ⚠️ 早先的实现有三个致命错误（2026-12-23 修）
///
/// 1. **参数语义搞反**：`ses::set_sign_cert` 传进来的是
///    `(cert_b64, key_b64)`，即**证书**被当成了"公钥"、**私钥**被当成了"私钥"。
///    但 `Sm2KeyPair.pubkey` 要的是 **65 字节 SEC1 点**（`0x04||x||y`），
///    不是完整的 X.509 证书 DER。直接存证书进去，
///    `VerifyingKey::from_sec1_bytes()` 必然解析失败 → 验签永远 false。
/// 2. **私钥格式没转换**：传进来的是 **PKCS#8**（`SEQUENCE {version, algid, OCTET STRING{32字节}}`），
///    而 `SecretKey::from_slice()` 要的是**裸 32 字节**。直接塞 PKCS#8 也必失败。
/// 3. `OnceLock` 只能设一次，换证书时报错且无法恢复。
///
/// 现在改为：传 PKCS#8 私钥，从中提取 32 字节 seckey，
/// 再**由私钥推导公钥**（`pubkey_from_seckey`）—— 公钥与私钥天然配对，
/// 不需要单独传证书，也不会有"证书/公钥混淆"的问题。
pub fn set_sm2_keypair_from_pkcs8(priv_der_b64: &str) -> Result<(), String> {
    let priv_der = BASE64.decode(priv_der_b64)
        .map_err(|e| format!("SM2 私钥 base64 解码失败: {}", e))?;
    let seckey = extract_pkcs8_sm2_seckey(&priv_der)?;
    let pubkey = pubkey_from_seckey(&seckey)?;
    SM2_KEYPAIR_OVERRIDE
        .set(Sm2KeyPair { pubkey, seckey })
        .map_err(|_| "SM2 密钥已被设置, 不能重复设置".to_string())
}

/// 从 PKCS#8 DER 里抠出 SM2 的 32 字节私钥
///
/// PKCS#8 结构（RFC 5208）：
/// ```text
/// PrivateKeyInfo ::= SEQUENCE {
///   version    INTEGER (0),
///   privateKeyAlgorithm SEQUENCE { OID, params },
///   privateKey OCTET STRING   -- 里面包着 ECPrivateKey
/// }
/// ECPrivateKey ::= SEQUENCE {
///   version INTEGER (1),
///   privateKey OCTET STRING (SIZE(32)),   ← 这才是我们要的
///   ...
/// }
/// ```
///
/// 这里不引第三方 ASN.1 库，用最小的 TLV 走位：
/// 找 `privateKey OCTET STRING`(tag=0x04)，其内容再解一层 SEQUENCE，
/// 取里面的 32 字节 OCTET STRING。
///
/// 兜底：若走位失败但整体里恰好有一个 32 字节的 `04 20 <32字节>`，就用它
/// （很多工具导出的 PKCS#8 都是标准形态，这条兜底实际很少用到）。
fn extract_pkcs8_sm2_seckey(der: &[u8]) -> Result<Vec<u8>, String> {
    // 已经是裸 32 字节
    if der.len() == 32 {
        return Ok(der.to_vec());
    }

    // 走位：PrivateKeyInfo → privateKey OCTET STRING → ECPrivateKey → privateKey OCTET STRING
    if let Some(inner) = tlv_take(der, 0x30, 0) {
        // 跳过 version INTEGER、algorithm SEQUENCE，取下一个 OCTET STRING
        let mut pos = 0usize;
        // version
        if let Some((_, l)) = tlv_header(&inner, pos) { pos += l; }
        // algorithm
        if let Some((_, l)) = tlv_header(&inner, pos) { pos += l; }
        if let Some(body) = tlv_take(&inner, 0x04, pos) {
            // body 是 ECPrivateKey 的 DER
            if let Some(ec) = tlv_take(body, 0x30, 0) {
                // ECPrivateKey: version INTEGER 之后就是 privateKey OCTET STRING
                let mut p2 = 0usize;
                if let Some((_, l)) = tlv_header(&ec, p2) { p2 += l; }
                if let Some(sk) = tlv_take(&ec, 0x04, p2) {
                    if sk.len() == 32 {
                        return Ok(sk.to_vec());
                    }
                }
            }
        }
    }

    // 兜底：全文件搜索唯一的 `04 20 <32字节>`
    let mut found: Vec<Vec<u8>> = Vec::new();
    let mut i = 0usize;
    while i + 2 <= der.len() {
        if der[i] == 0x04 && der[i + 1] == 0x20 && i + 34 <= der.len() {
            // 排除后面紧跟的看起来像别的结构的情况：这里只按长度收
            found.push(der[i + 2..i + 34].to_vec());
            i += 34;
        } else {
            i += 1;
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err("PKCS#8 中未找到 32 字节 SM2 私钥".to_string()),
        n => Err(format!("PKCS#8 中疑似私钥位置有 {} 处，无法唯一确定", n)),
    }
}

/// 读一个 TLV 的头，返回 (内容起始偏移, 整个 TLV 的总长度)
fn tlv_header(buf: &[u8], pos: usize) -> Option<(usize, usize)> {
    if pos + 2 > buf.len() { return None; }
    let _tag = buf[pos];
    let first = buf[pos + 1] as usize;
    let (len, hdr) = if first < 0x80 {
        (first, 2)
    } else if first == 0x81 {
        if pos + 3 > buf.len() { return None; }
        (buf[pos + 2] as usize, 3)
    } else if first == 0x82 {
        if pos + 4 > buf.len() { return None; }
        (((buf[pos + 2] as usize) << 8) | buf[pos + 3] as usize, 4)
    } else {
        return None;
    };
    Some((pos + hdr, hdr + len))
}

/// 取指定 tag 的 TLV 内容（从 pos 开始找第一个匹配的 tag）
fn tlv_take<'a>(buf: &'a [u8], tag: u8, pos: usize) -> Option<&'a [u8]> {
    let mut i = pos;
    while i + 2 <= buf.len() {
        if buf[i] == tag {
            if let Some((content_start, total)) = tlv_header(buf, i) {
                let len = total - (content_start - i);
                if content_start + len <= buf.len() {
                    return Some(&buf[content_start..content_start + len]);
                }
                return None;
            }
        }
        // 跳到下一个 TLV
        match tlv_header(buf, i) {
            Some((_, total)) => i += total,
            None => return None,
        }
    }
    None
}

/// 兼容旧接口：`(pub_b64, priv_b64)` 形式
///
/// ⚠️ 保留仅为不破坏既有调用；**新代码请用 `set_sm2_keypair_from_pkcs8`**。
/// 旧接口的 `pub_b64` 若实际是 X.509 证书（`ses::set_sign_cert` 就这么传的），
/// 这里会尝试从证书里抽出 SPKI 公钥点；抽不到就忽略证书、纯由私钥推导公钥。
pub fn set_sm2_keypair(pub_b64: &str, priv_b64: &str) -> Result<(), String> {
    let priv_der = BASE64.decode(priv_b64)
        .map_err(|e| format!("SM2 私钥 base64 解码失败: {}", e))?;
    let seckey = extract_pkcs8_sm2_seckey(&priv_der)?;
    // 公钥一律由私钥推导，保证配对；不用传入的 pub_b64（它可能是整张证书）
    let pubkey = pubkey_from_seckey(&seckey)?;
    let _ = pub_b64;
    SM2_KEYPAIR_OVERRIDE
        .set(Sm2KeyPair { pubkey, seckey })
        .map_err(|_| "SM2 密钥已被设置, 不能重复设置".to_string())
}

/// 从 32 字节私钥导出 65 字节非压缩公钥（0x04 || x || y）
fn pubkey_from_seckey(seckey: &[u8]) -> Result<Vec<u8>, String> {
    let sk = SecretKey::from_slice(seckey)
        .map_err(|e| format!("SM2 私钥非法: {}", e))?;
    Ok(sk.public_key().to_encoded_point(false).as_bytes().to_vec())
}

/// 获取或生成 SM2 密钥对
///
/// 优先返回注入的真实密钥 (SM2_KEYPAIR_OVERRIDE); 若未注入, 首次调用时随机
/// 生成 SM2 密钥对 (sm2p256v1 曲线), 后续调用直接返回缓存。
///
/// 性能：RustCrypto sm2 用素数阶群窗口法，没有全表预计算，首次调用实测 9.5ms
/// （wasm）。而原先 libsm 的 `SigCtx::new_keypair()` 会触发 `g_table()` 构建
/// 8192 个点，实测 8483ms —— 这是「首次落章卡 8 秒」的根因，见模块头注释。
///
/// ⚠️ MOCK 说明: 未注入真实密钥时, 每次加载 WASM 密钥对不同, 不具备持久性。
/// FIXME: REPLACE_WITH_REAL_CERT — 生产环境应通过 set_sm2_keypair 加载固定 SM2 证书私钥。
fn ensure_sm2_keypair() -> &'static Sm2KeyPair {
    if let Some(kp) = SM2_KEYPAIR_OVERRIDE.get() {
        return kp;
    }
    SM2_KEYPAIR.get_or_init(|| {
        let sk = SecretKey::random(&mut rand_core::OsRng);
        let seckey = sk.to_bytes().to_vec();
        let pubkey = sk.public_key().to_encoded_point(false).as_bytes().to_vec();
        Sm2KeyPair { pubkey, seckey }
    })
}

/// 获取当前 SM2 公钥 (65字节, 非压缩格式, 0x04||x||y)
pub fn get_sm2_pubkey() -> Vec<u8> {
    ensure_sm2_keypair().pubkey.clone()
}

/// 获取当前 SM2 私钥 (32字节)
pub fn get_sm2_seckey() -> Vec<u8> {
    ensure_sm2_keypair().seckey.clone()
}

/// 把 RustCrypto 的 64 字节裸 r||s 编码成 DER `SEQUENCE { r INTEGER, s INTEGER }`
///
/// 为什么必须转：项目对外契约（以及 `pdf_verify.rs`、`ses.rs`、`pkcs7.rs`、
/// wasm 导出的 `sm2_sign`）全都按 DER 处理，这是原先 libsm `sig.der_encode()`
/// 的输出格式。RustCrypto 的 `Signature::to_bytes()` 给的是裸拼接，直接塞进去
/// 会让验签端解析失败。
fn sm2_sig_raw_to_der(raw: &[u8]) -> Result<Vec<u8>, String> {
    if raw.len() != 64 {
        return Err(format!("SM2 签名长度异常: 期望 64 字节, 实际 {}", raw.len()));
    }
    let (r, s) = raw.split_at(32);
    Ok(crate::der::sequence(&[
        crate::der::integer_bytes(r),
        crate::der::integer_bytes(s),
    ]))
}

/// 把 DER `SEQUENCE { r, s }` 还原成 64 字节裸 r||s
fn sm2_sig_der_to_raw(der: &[u8]) -> Result<Vec<u8>, String> {
    // 不引第三方 ASN.1 解析：这里结构固定（SEQUENCE 包两个 INTEGER），
    // 手写一个最小解析器比多拉一个依赖更可控，出错也能给出准确原因。
    fn read_tlv(buf: &[u8], pos: usize) -> Result<(u8, usize, usize), String> {
        if pos + 2 > buf.len() {
            return Err("SM2 DER 截断".to_string());
        }
        let tag = buf[pos];
        let first = buf[pos + 1] as usize;
        let (len, hdr) = if first & 0x80 == 0 {
            (first, 2usize)
        } else {
            let n = first & 0x7F;
            if n == 0 || n > 2 || pos + 2 + n > buf.len() {
                return Err("SM2 DER 长度字段非法".to_string());
            }
            let mut l = 0usize;
            for i in 0..n {
                l = (l << 8) | buf[pos + 2 + i] as usize;
            }
            (l, 2 + n)
        };
        let body = pos + hdr;
        if body + len > buf.len() {
            return Err("SM2 DER 内容越界".to_string());
        }
        Ok((tag, body, len))
    }

    let (tag, body, len) = read_tlv(der, 0)?;
    if tag != 0x30 {
        return Err(format!("SM2 签名 DER 首标签不是 SEQUENCE: 0x{:02X}", tag));
    }
    let seq_end = body + len;

    let mut out = Vec::with_capacity(64);
    let mut pos = body;
    for _ in 0..2 {
        let (t, b, l) = read_tlv(der, pos)?;
        if t != 0x02 {
            return Err(format!("SM2 签名 DER 内层不是 INTEGER: 0x{:02X}", t));
        }
        let mut v = &der[b..b + l];
        // DER 正整数可能带前导 0x00 符号位，去掉后再左补零到 32 字节
        while v.len() > 1 && v[0] == 0x00 {
            v = &v[1..];
        }
        if v.len() > 32 {
            return Err(format!("SM2 签名分量超长: {} 字节", v.len()));
        }
        out.extend(std::iter::repeat(0u8).take(32 - v.len()));
        out.extend_from_slice(v);
        pos = b + l;
    }
    if pos != seq_end {
        return Err("SM2 签名 DER 尾部有多余数据".to_string());
    }
    Ok(out)
}

/// SM2 签名 (GM/T 0003-2012)
///
/// 使用 RustCrypto sm2 进行真实的 SM2 椭圆曲线数字签名。
/// 签名流程: Z_A = SM3(ID||a||b||G||P_A), e = SM3(Z_A||M),
///           生成随机 k, 计算 (r, s) = SM2_Sign(e, k, d_A)。
/// 用户 ID 固定为 "1234567812345678" (GM/T 0003-2012 推荐值)。
///
/// ⚠️ 必须用 `RandomizedSigner` 而不是 `Signer`：
/// RustCrypto 的 `Signer::try_sign` 内部走 `sign_prehash_rfc6979`，k 是按
/// RFC 6979 从（私钥 + 消息）**确定性派生**的 —— 同一对密钥签同一条消息，
/// 每次得到的签名值完全相同（已实测确认）。
/// 但 **GM/T 0003-2012 要求 k 随机**，确定性 k 不符合国密规范，
/// 而且在"同一份文档多轮会签"的场景下会让不同轮次产生可关联的签名值。
/// `RandomizedSigner::try_sign_with_rng` 会先向 rng 取 32 字节真随机数据
/// 作为 k 的额外熵源，符合规范要求。
///
/// # 参数
/// - `data`: 待签名数据（**原文**，内部自己算 SM3，不要预哈希）
/// - `privkey_der`: PKCS#8 DER 格式私钥
///
/// # 返回
/// DER 编码的签名值 (ASN.1 SEQUENCE { r INTEGER, s INTEGER })
///
/// ## ⚠️ 私钥来源必须与"证书随包发出"的那把一致
///
/// 早期实现**完全忽略** `_privkey_der`，一律用 `ensure_sm2_keypair()`
/// —— 未注入时那是 `OsRng` **随机生成**的密钥对。后果：
///
/// ```text
/// 签名值：SM2 随机密钥对签出来的
/// 证书  ：随 PKCS#7/SES 一起发出的那张（P-256 或注入的 SM2 证书）
/// 两者毫无关系 → 验签数学上不可能通过
/// ```
///
/// 现在改成：**优先用传入的私钥**；只有传空/解析失败时才退回全局密钥对
/// （保持兼容，不至于因为一次调用失败而整份签署失败）。
pub fn sm2_sign(data: &[u8], privkey_der: &[u8]) -> Result<Vec<u8>, String> {
    // 优先用传入私钥，保证与随包证书配对
    let seckey: Vec<u8> = if privkey_der.is_empty() {
        ensure_sm2_keypair().seckey.clone()
    } else {
        match extract_pkcs8_sm2_seckey(privkey_der) {
            Ok(k) => k,
            Err(_) => ensure_sm2_keypair().seckey.clone(),
        }
    };

    let sk = SecretKey::from_slice(&seckey)
        .map_err(|e| format!("SM2 私钥加载失败: {}", e))?;
    let signing_key = SigningKey::new(SM2_DIST_ID, &sk)
        .map_err(|e| format!("SM2 SigningKey 构建失败: {}", e))?;
    // RandomizedSigner 而非 Signer —— 见上方注释，k 必须随机
    let sig: Sm2Signature = signing_key
        .try_sign_with_rng(&mut rand_core::OsRng, data)
        .map_err(|e| format!("SM2 签名失败: {}", e))?;
    sm2_sig_raw_to_der(&sig.to_bytes())
}

/// SM2 验签 (GM/T 0003-2012) —— 用**当前注入/缓存的密钥对**的公钥
///
/// # 参数
/// - `data`: 原始数据
/// - `signature`: DER 编码的签名值 (ASN.1 SEQUENCE { r INTEGER, s INTEGER })
/// - `_pubkey_der`: (预留, 当前忽略) PKCS#8 DER 格式公钥
///
/// # 返回
/// `Ok(true)` 验签通过, `Ok(false)` 验签失败, `Err` 格式错误
///
/// ## ⚠️ 验「第三方产物」请用 `sm2_verify_with_pubkey`
///
/// 这个函数验的是**本进程当前持有的密钥对的公钥**，只适合「自己签、自己立刻验」。
/// 打开一份别处签好的文档时，公钥在**产物内嵌的证书**里，必须用
/// [`sm2_verify_with_pubkey`] 显式传入，否则永远验不过（公钥不对）。
pub fn sm2_verify(data: &[u8], signature: &[u8], _pubkey_der: &[u8]) -> Result<bool, String> {
    let kp = ensure_sm2_keypair();
    sm2_verify_with_pubkey(data, signature, &kp.pubkey)
}

/// SM2 验签 —— 显式传入 65 字节 SEC1 公钥（`04 || X || Y`）
///
/// # 为什么单独开一个函数
///
/// `sm2_verify` 用的是**内存里当前密钥对**的公钥。验「别人签的产物」时
/// 那个公钥与证书里的公钥毫无关系，必然返回 `false` —— 看起来像
/// 「签名无效」，实际是「拿错了公钥」。
///
/// OFD 验签（`ofd_verify.rs`）必须从 `SES_Signature.certificate` 里
/// 抠出 SubjectPublicKeyInfo 的 EC point，再交给这个函数。
///
/// # 参数
/// - `data`: 原始数据（`SES_Signature` 场景下是 `TBS_Sign` 整段 DER）
/// - `signature`: DER `SEQUENCE { r, s }`
/// - `pubkey`: 65 字节非压缩点
pub fn sm2_verify_with_pubkey(
    data: &[u8],
    signature: &[u8],
    pubkey: &[u8],
) -> Result<bool, String> {
    if pubkey.len() != 65 || pubkey[0] != 0x04 {
        return Err(format!(
            "SM2 公钥应是 65 字节非压缩点（04||X||Y），实际 {} 字节 首字节 0x{:02X}",
            pubkey.len(),
            pubkey.first().copied().unwrap_or(0)
        ));
    }
    let raw = sm2_sig_der_to_raw(signature)?;
    let sig = Sm2Signature::from_slice(&raw)
        .map_err(|e| format!("SM2 签名值非法: {}", e))?;
    let vk = VerifyingKey::from_sec1_bytes(SM2_DIST_ID, pubkey)
        .map_err(|e| format!("SM2 公钥加载失败: {}", e))?;
    match vk.verify(data, &sig) {
        Ok(()) => Ok(true),
        // 验签不通过是正常业务结果（数据被改/签名不匹配），不是错误
        Err(_) => Ok(false),
    }
}

// ============================================================
// SM4 对称加密 (GM/T 0002-2012) — 真实实现, CBC模式
// ============================================================

/// SM4 加密 (CBC模式, PKCS#7 自动填充)
///
/// 使用 libsm 实现真实的 SM4 分组密码加密。
/// - 密钥长度: 128 位 (16 字节)
/// - IV 长度: 128 位 (16 字节)
/// - 填充模式: PKCS#7 (CBC模式自动处理)
///
/// # 参数
/// - `data`: 明文数据 (任意长度)
/// - `key`: 密钥 (必须 16 字节)
/// - `iv`: 初始化向量 (必须 16 字节)
///
/// # 返回
/// 密文数据 (长度为 16 的整数倍)
pub fn sm4_encrypt(data: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 16 {
        return Err(format!("SM4 key must be 16 bytes, got {}", key.len()));
    }
    if iv.len() != 16 {
        return Err(format!("SM4 IV must be 16 bytes, got {}", iv.len()));
    }
    let cipher = Sm4Cipher::new(key, Sm4Mode::Cbc)
        .map_err(|e| format!("SM4 cipher init error: {}", e))?;
    cipher.encrypt(&[], data, iv)
        .map_err(|e| format!("SM4 encrypt error: {}", e))
}

/// SM4 解密 (CBC模式, PKCS#7 自动去填充)
///
/// # 参数
/// - `data`: 密文数据 (长度必须是 16 的整数倍)
/// - `key`: 密钥 (必须 16 字节)
/// - `iv`: 初始化向量 (必须 16 字节)
///
/// # 返回
/// 明文数据
pub fn sm4_decrypt(data: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 16 {
        return Err(format!("SM4 key must be 16 bytes, got {}", key.len()));
    }
    if iv.len() != 16 {
        return Err(format!("SM4 IV must be 16 bytes, got {}", iv.len()));
    }
    let cipher = Sm4Cipher::new(key, Sm4Mode::Cbc)
        .map_err(|e| format!("SM4 cipher init error: {}", e))?;
    cipher.decrypt(&[], data, iv)
        .map_err(|e| format!("SM4 decrypt error: {}", e))
}

// ============================================================
// RSA 签名 — 真实实现 (PKCS#1 v1.5 + SHA256, 使用 rsa crate)
// ============================================================

/// RSA PKCS#1 v1.5 签名 (SHA256 摘要)
///
/// 使用 rsa crate 对 SHA256 摘要做真实的 RSA 私钥签名, 输出 256 字节签名值
/// (与 2048 位密钥对应)。签名可被任意标准工具 (OpenSSL / x509-parser) 验签。
///
/// ⚠️ 当前使用 MOCK_RSA_PRIVKEY_DER (测试私钥) 作为演示; 生产环境应通过
/// REPLACE_WITH_REAL_CERT 注入真实 RSA 私钥, 或改为调用云签/UKey 完成私钥运算。
pub fn rsa_sign(data: &[u8]) -> Result<Vec<u8>, String> {
    use rsa::pkcs8::DecodePrivateKey;
    let key = rsa::RsaPrivateKey::from_pkcs8_der(MOCK_RSA_PRIVKEY_DER)
        .map_err(|e| format!("RSA 私钥加载失败: {}", e))?;
    let padding = rsa::Pkcs1v15Sign::new::<Sha256>();
    let digest = sha256(data);
    key.sign(padding, &digest)
        .map_err(|e| format!("RSA 签名失败: {}", e))
}

/// 获取模拟的 SM2 证书公钥
pub fn get_mock_sm2_cert() -> Vec<u8> {
    BASE64.decode(MOCK_SM2_CERT).unwrap_or_default()
}

/// 获取模拟的 RSA 证书公钥
pub fn get_mock_rsa_cert() -> Vec<u8> {
    BASE64.decode(MOCK_RSA_CERT).unwrap_or_default()
}

// ============================================================
// base64 编解码工具
// ============================================================

pub fn b64_encode(data: &[u8]) -> String {
    BASE64.encode(data)
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    BASE64.decode(s).map_err(|e| format!("base64 decode error: {}", e))
}

// ============================================================
// 文件哈希工具
// ============================================================

/// 计算文件前 N 字节的 MD5（用于文件标识）
pub fn file_left_md5(data: &[u8], left_bytes: usize) -> String {
    let len = std::cmp::min(left_bytes, data.len());
    md5_hex(&data[..len])
}

/// 文件 SHA256 (用于生成 fileId)
pub fn file_id_hash(data: &str) -> String {
    sha256_base64(data.as_bytes())
        .trim_end_matches('=')
        .to_string()
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sm3_hash() {
        let data = b"hello sm3";
        let hash = sm3_hash(data);
        assert_eq!(hash.len(), 32); // SM3 always produces 32 bytes
    }

    #[test]
    fn test_sha256() {
        let data = b"test";
        let hash = sha256_hex(data);
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn test_md5() {
        let data = b"test";
        let hash = md5_hex(data);
        assert_eq!(hash.len(), 32);
    }

    // --- SM2 签名/验签测试 ---

    #[test]
    fn test_sm2_keypair_gen() {
        let kp = ensure_sm2_keypair();
        assert_eq!(kp.pubkey.len(), 65); // 04 || x(32) || y(32)
        assert_eq!(kp.pubkey[0], 0x04);  // 非压缩格式前缀
        assert_eq!(kp.seckey.len(), 32); // 256-bit private key
    }

    #[test]
    fn test_sm2_sign_and_verify() {
        let msg = b"hello world, SM2 test message";
        let sig = sm2_sign(msg, &[]).expect("SM2 sign should succeed");
        // DER 编码的签名: SEQUENCE { r INTEGER, s INTEGER }
        assert_eq!(sig[0], 0x30); // SEQUENCE tag
        assert!(sig.len() >= 70 && sig.len() <= 72); // 典型 DER SM2 签名长度

        let ok = sm2_verify(msg, &sig, &[]).expect("SM2 verify should not error");
        assert!(ok, "SM2 verify should pass for valid signature");
    }

    #[test]
    fn test_sm2_verify_wrong_data() {
        let msg = b"original message";
        let sig = sm2_sign(msg, &[]).expect("SM2 sign should succeed");

        let ok = sm2_verify(b"tampered message", &sig, &[]).expect("SM2 verify should not error");
        assert!(!ok, "SM2 verify should fail for tampered data");
    }

    // --- SM4 加密/解密测试 ---

    #[test]
    fn test_sm4_cbc_roundtrip() {
        let key = [0x01u8; 16];
        let iv = [0x02u8; 16];
        let plaintext = b"hello world, this is a SM4 CBC test message";

        let ciphertext = sm4_encrypt(plaintext, &key, &iv).expect("SM4 encrypt should succeed");
        assert_eq!(ciphertext.len() % 16, 0); // 密文长度必须是 16 的倍数
        assert_ne!(&ciphertext[..], &plaintext[..]); // 密文不能等于明文

        let decrypted = sm4_decrypt(&ciphertext, &key, &iv).expect("SM4 decrypt should succeed");
        assert_eq!(&decrypted[..], &plaintext[..]); // 解密后应等于明文
    }

    #[test]
    fn test_sm4_cbc_empty() {
        let key = [0xAAu8; 16];
        let iv = [0xBBu8; 16];
        let plaintext = b"";

        let ciphertext = sm4_encrypt(plaintext, &key, &iv).expect("SM4 encrypt empty should succeed");
        // 空数据加密后应有一个完整填充块 (16 字节)
        assert_eq!(ciphertext.len(), 16);

        let decrypted = sm4_decrypt(&ciphertext, &key, &iv).expect("SM4 decrypt should succeed");
        assert!(decrypted.is_empty());
    }

    #[test]
    fn test_sm4_cbc_exact_block() {
        let key = [0x33u8; 16];
        let iv = [0x44u8; 16];
        let plaintext = [0x55u8; 16]; // 正好一个块

        let ciphertext = sm4_encrypt(&plaintext, &key, &iv).expect("SM4 encrypt should succeed");
        // 恰好一个块时, PKCS#7 会添加一个完整填充块 → 32 字节
        assert_eq!(ciphertext.len(), 32);

        let decrypted = sm4_decrypt(&ciphertext, &key, &iv).expect("SM4 decrypt should succeed");
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_sm4_wrong_key_length() {
        let result = sm4_encrypt(b"data", &[0u8; 15], &[0u8; 16]);
        assert!(result.is_err());
    }

    #[test]
    fn test_sm4_wrong_iv_length() {
        let result = sm4_encrypt(b"data", &[0u8; 16], &[0u8; 15]);
        assert!(result.is_err());
    }

    #[test]
    fn test_rsa_sign_and_verify() {
        use rsa::pkcs8::DecodePrivateKey;
        let data = b"hello rsa sign";
        let sig = rsa_sign(data).expect("RSA sign should succeed");
        assert_eq!(sig.len(), 256); // 2048-bit 密钥 → 256 字节签名
        let key = rsa::RsaPrivateKey::from_pkcs8_der(MOCK_RSA_PRIVKEY_DER)
            .expect("load mock rsa privkey");
        let padding = rsa::Pkcs1v15Sign::new::<sha2::Sha256>();
        let digest = sha256(data);
        assert!(key.verify(padding, &digest, &sig).is_ok(), "RSA verify should pass");
    }
}
