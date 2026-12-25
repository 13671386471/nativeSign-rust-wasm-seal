//! SES 电子签章数据结构 (GM/T 0031-2014 / GB/T 38540-2020 V4)
//!
//! ## ⚠️ 2026-12-23 17:00 重写：对齐 GM/T 0031 **V4** 结构
//!
//! 旧实现（v1）与标准差得太远，导致福昕等第三方阅读器把整个签名判为无效：
//!
//! | 项 | 旧（错） | 标准 V4 |
//! |---|---|---|
//! | `SES_Header` 字段顺序 | `version, esID, type` | **`id, version, vid`** |
//! | `SES_Header@id` | 填制作单位 `DianJu-Mock-CA` | **固定 `"ES"`**（字面量） |
//! | `SES_Header@version` | `1` | **`4`** |
//! | `TBS_Sign@version` | `1` | **`4`** |
//! | `TBS_Sign` 字段 | `version, esn, algo, UTCTime, hash, cert` | **`version, eseal, timeInfo, dataHash, propertyInfo`** |
//! | 时间类型 | `UTCTime` | **`GeneralizedTime`** |
//! | `SES_Signature` | `tbsSign, algo, signature`（缺证书） | **`tbsSign, certificate, signatureAlgorithm, signData`** |
//!
//! 标准结构（与 `ofdrw` / `zc310/ofd` 的真实样例一致）：
//!
//! ```text
//! SES_Signature ::= SEQUENCE {
//!     tbsSign             TBS_Sign,            -- 待签名数据
//!     certificate         OCTET STRING,        -- 签名者证书 DER
//!     signatureAlgorithm  OBJECT IDENTIFIER,   -- 1.2.156.10197.1.501 (SM2-with-SM3)
//!     signData            BIT STRING           -- 对 TBS_Sign 的签名值
//! }
//!
//! TBS_Sign ::= SEQUENCE {
//!     version         INTEGER,                 -- 4
//!     eseal           SESeal,                  -- 印章结构（内嵌证书与图片）
//!     timeInfo        GeneralizedTime,         -- 签名时间
//!     dataHash        BIT STRING,              -- 被签内容的 SM3 摘要
//!     propertyInfo    IA5String                -- 签名描述文件的包内路径
//! }
//!
//! SESeal ::= SEQUENCE {
//!     esealInfo          SES_Seal_Info,
//!     cert               OCTET STRING,         -- 印章证书 DER
//!     signatureAlgorithm OBJECT IDENTIFIER,
//!     signData           BIT STRING
//! }
//!
//! SES_Seal_Info ::= SEQUENCE {
//!     header    SES_Header,
//!     esID      IA5String,                     -- 印章制作单位标识
//!     property  SES_ESPropertyInfo,
//!     picture   SES_ESPictrueInfo
//! }
//!
//! SES_Header ::= SEQUENCE {
//!     id        IA5String,                     -- **固定值 "ES"**
//!     version   INTEGER,                       -- 4
//!     vid       IA5String                      -- 厂商标识
//! }
//!
//! SES_ESPropertyInfo ::= SEQUENCE {
//!     type        INTEGER,                     -- 印章类型（1=单位公章）
//!     name        UTF8String,                  -- 印章名称
//!     certList    SEQUENCE OF Cert,            -- 印章关联证书列表
//!     createDate  GeneralizedTime,             -- 制作日期
//!     validStart  GeneralizedTime,             -- 有效期起始
//!     validEnd    GeneralizedTime              -- 有效期截止
//! }
//!
//! SES_ESPictrueInfo ::= SEQUENCE {
//!     type   IA5String,                        -- "PNG" / "JPEG" / "OFD"
//!     data   OCTET STRING,                     -- 图像数据
//!     width  INTEGER OPTIONAL,
//!     height INTEGER OPTIONAL
//! }
//! ```
//!
//! ## 为什么这一版必须是 V4
//!
//! `GM/T 0099-2020` 7.2.2：签名类型为**电子签章**时，签名值数据应遵循
//! GB/T 38540-2020。我们的 `Signatures.xml` 写的是 `Type="Seal"`，
//! 那 `SignedValue.dat` 就必须是 `SES_Signature`。
//!
//! 旧实现把它包成了 **PKCS#7 ContentInfo**（`1.2.840.113549.1.7.2`），
//! 福昕按 SES 解析 → 结构不匹配 → 判「签名数据无效」→ 整个签名被丢弃，
//! 左侧连「管理数字签名」入口都不出现。这是用户报的「福昕识别不到 OFD 签名」首要原因。
//!
//! ⚠️ MOCK 说明: 证书/密钥可由 `set_sign_cert` 注入真实值；未注入时用内置
//! `certs/sm2-test/` 的自签 SM2 证书（ASN1 OID = SM2，非 P-256）。


use crate::der;
use crate::crypto;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use js_sys;
use wasm_bindgen::prelude::JsValue;
use std::cell::RefCell;
use std::collections::HashMap;

// ============================================================
// 证书与印章图片
// ============================================================

/// RSA X.509 证书 (DER)
/// CN=test-signer@dianju.com, O=DianJu Test CA, C=CN
/// 有效期: 2025-01-01 ~ 2030-12-31
pub const MOCK_RSA_CERT_DER: &[u8] = include_bytes!("../mock_data/mock_rsa_cert.der");

/// RSA 私钥 (DER, PKCS#8)
pub const MOCK_RSA_PRIVKEY_DER: &[u8] = include_bytes!("../mock_data/mock_rsa_key.der");

/// SM2 X.509 证书 (DER) —— **真 SM2 证书**，不是 P-256 替代品
///
/// ## 为什么换掉旧的 `mock_data/mock_ec_cert.der`
///
/// 旧文件实测 `ASN1 OID: prime256v1` + `Signature Algorithm: ecdsa-with-SHA256`，
/// 而签名侧声明的是 `SM2-with-SM3`（`1.2.156.10197.1.501`）。
/// **曲线不同 → 验签数学上不可能成立**，福昕必然判签名无效。
///
/// 这里改用 `certs/sm2-test/sm2.crt.der`（自签，`ASN1 OID: SM2`），
/// 与 `SM2_KEYPAIR` 的曲线一致，已用 OpenSSL 验证 `Verified OK`。
pub const MOCK_EC_CERT_DER: &[u8] = include_bytes!("../certs/sm2-test/sm2.crt.der");

/// SM2 私钥 (DER, PKCS#8) —— 与上面证书配对
pub const MOCK_EC_PRIVKEY_DER: &[u8] = include_bytes!("../certs/sm2-test/sm2.key.der");

// MOCK 印章图片 (120x120 PNG, 红色圆环)
include!("mock_seal_png.rs");

/// MOCK 印章编号
pub const MOCK_SEAL_ESN: &[u8] = b"MOCK-ESN-2026-0001";

/// 印章制作单位标识（`SES_Seal_Info@esID`）。与厂商标识一致，不带 `Mock` 字样。
pub const MOCK_ES_ID: &str = "DianJu";

/// 印章厂商标识（`SES_Header@vid`）
pub const ES_VID: &str = "DianJu";

/// `SES_Header@id` 的**固定值**
///
/// ⚠️ 标准规定这个字段是字面量 `"ES"`，不是签名 ID、不是制作单位。
/// 早期实现把 `DianJu-Mock-CA` 填进去，其他工具会报 `invalid ses header`。
pub const ES_HEADER_ID: &str = "ES";

/// SES 结构版本号（`SES_Header@version` 与 `TBS_Sign@version` 都用它）
pub const SES_VERSION: i64 = 4;

// ============================================================
// 注入式真实证书 / 私钥 (REPLACE_WITH_REAL_CERT 接入点)
// ============================================================

thread_local! {
    /// 注入的真实证书 DER (base64 解码后), 按算法覆盖默认 MOCK
    static CERT_OVERRIDE: RefCell<HashMap<SealAlgorithm, Vec<u8>>> = RefCell::new(HashMap::new());
    /// 注入的真实私钥 DER (PKCS#8), 按算法覆盖默认 MOCK
    static KEY_OVERRIDE: RefCell<HashMap<SealAlgorithm, Vec<u8>>> = RefCell::new(HashMap::new());
    /// JS 注入的当前签名时间 (epoch 毫秒); None 时使用固定时间
    static INJECTED_TIME_MS: RefCell<Option<f64>> = RefCell::new(None);
}

/// 注入真实证书与私钥 (base64)
///
/// `alg`: "sm2" 或 "rsa"; `cert_b64`: X.509 证书 DER 的 base64; `key_b64`: 私钥 DER(PKCS#8) 的 base64。
/// 注入后, 所有 SES/PKCS#7 结构构造将使用真实证书; SM2 签名将使用真实私钥 (经 crypto::set_sm2_keypair)。
pub fn set_sign_cert(alg: &str, cert_b64: &str, key_b64: &str) -> Result<(), String> {
    let algorithm = match alg.to_lowercase().as_str() {
        "sm2" => SealAlgorithm::Sm2,
        "rsa" => SealAlgorithm::Rsa,
        _ => return Err(format!("未知算法: {}", alg)),
    };
    let cert = BASE64.decode(cert_b64)
        .map_err(|e| format!("证书 base64 解码失败: {}", e))?;
    let key = BASE64.decode(key_b64)
        .map_err(|e| format!("私钥 base64 解码失败: {}", e))?;
    CERT_OVERRIDE.with(|c| { c.borrow_mut().insert(algorithm, cert); });
    KEY_OVERRIDE.with(|c| { c.borrow_mut().insert(algorithm, key); });
    if algorithm == SealAlgorithm::Sm2 {
        // ⚠️ 这里必须传**私钥**给 set_sm2_keypair，公钥由私钥推导。
        // 早先传的是 (cert_b64, key_b64) —— 把整张 X.509 证书当成 65 字节 SEC1 公钥，
        // VerifyingKey::from_sec1_bytes() 必然失败 → 验签永远 false。
        crate::crypto::set_sm2_keypair_from_pkcs8(key_b64)?;
    }
    Ok(())
}

/// 取证书 DER (优先注入值, 否则 MOCK)
pub fn cert_der_resolved(algorithm: SealAlgorithm) -> Vec<u8> {
    if let Some(c) = CERT_OVERRIDE.with(|c| c.borrow().get(&algorithm).cloned()) {
        return c;
    }
    algorithm.cert_der().to_vec()
}

/// 取私钥 DER (优先注入值, 否则 MOCK)
pub fn privkey_der_resolved(algorithm: SealAlgorithm) -> Vec<u8> {
    if let Some(k) = KEY_OVERRIDE.with(|c| c.borrow().get(&algorithm).cloned()) {
        return k;
    }
    algorithm.privkey_der().to_vec()
}

/// 注入当前签名时间 (epoch 毫秒), 由 JS 端实时传入
pub fn set_injected_time_ms(ms: f64) {
    INJECTED_TIME_MS.with(|c| { *c.borrow_mut() = Some(ms); });
}

// ============================================================
// SES 结构体定义
// ============================================================

/// 签章算法类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SealAlgorithm {
    /// SM2 + SM3 (国密)
    Sm2,
    /// RSA + SHA256
    Rsa,
}

impl SealAlgorithm {
    /// 获取签名算法 OID
    pub fn signature_oid(&self) -> &'static str {
        match self {
            SealAlgorithm::Sm2 => der::oids::SM2_WITH_SM3,
            SealAlgorithm::Rsa => der::oids::RSA_WITH_SHA256,
        }
    }

    /// 获取摘要算法 OID
    pub fn digest_oid(&self) -> &'static str {
        match self {
            SealAlgorithm::Sm2 => der::oids::SM3,
            SealAlgorithm::Rsa => der::oids::SHA256,
        }
    }

    /// 获取证书 DER
    pub fn cert_der(&self) -> &'static [u8] {
        match self {
            SealAlgorithm::Sm2 => MOCK_EC_CERT_DER,
            SealAlgorithm::Rsa => MOCK_RSA_CERT_DER,
        }
    }

    /// 获取私钥 DER (仅 MOCK)
    pub fn privkey_der(&self) -> &'static [u8] {
        match self {
            SealAlgorithm::Sm2 => MOCK_EC_PRIVKEY_DER,
            SealAlgorithm::Rsa => MOCK_RSA_PRIVKEY_DER,
        }
    }
}

/// SES 签章参数 — 构造 SES 结构所需的所有信息
#[derive(Debug, Clone)]
pub struct SesParams {
    /// 签章算法
    pub algorithm: SealAlgorithm,
    /// 印章编号 (ESN)
    pub seal_esn: Vec<u8>,
    /// 印章名称
    pub seal_name: String,
    /// 印章图片数据 (PNG/JPEG)
    pub seal_image: Vec<u8>,
    /// 图片格式 ("PNG" / "JPEG" / "OFD")
    pub image_format: String,
    /// 签名者证书 DER
    pub cert_der: Vec<u8>,
    /// 签名时间 (year, month, day, hour, min, sec)
    pub sign_time: (u32, u32, u32, u32, u32, u32),
    /// 证书有效期起始
    pub cert_valid_start: (u32, u32, u32, u32, u32, u32),
    /// 证书有效期截止
    pub cert_valid_end: (u32, u32, u32, u32, u32, u32),
    /// 印章有效期起始
    pub seal_valid_start: (u32, u32, u32, u32, u32, u32),
    /// 印章有效期截止
    pub seal_valid_end: (u32, u32, u32, u32, u32, u32),
    /// `TBS_Sign@propertyInfo` —— **签名描述文件的包内路径**
    ///
    /// 标准要求这里是 `Signature.xml` 的包内路径（如
    /// `/Doc_0/Signs/Sign_0/Signature.xml`），用来把「签名值」和
    /// 「签名描述文件」绑在一起：验签方读完签名值后按这个路径找描述文件，
    /// 再按里面的 `References` 复核各文件摘要。
    ///
    /// 空字符串时退回默认值（旧调用点没传这个参数也能跑）。
    pub property_info: String,

    /// **已算好的 `SESeal` DER**（可选缓存）
    ///
    /// ## 为什么需要这个字段
    ///
    /// `SESeal` 里含一段 SM2 签名（`signData`），而 SM2 的随机数 `k`
    /// 每次签名都不同 —— 同一份 `esealInfo` 签两次，得到的 `signData`
    /// 字节完全不同（DER 长度可能 70 或 71 或 72）。
    ///
    /// 所以「写入包内的 `Seal.esl`」与「`TBS_Sign` 里内嵌的 `eseal`」
    /// **必须是同一份字节**，否则验签方拿包内的 `Seal.esl` 去比对
    /// `TBS_Sign` 里的 `eseal`，会判定结构被篡改。
    ///
    /// 实测过这个 bug：`Seal.esl` 11073 字节，`TBS_Sign.eseal` 11072 字节，
    /// 两者 `signData` 的 r/s 完全不同 —— 因为 `build_mock_ses_seal()`
    /// 被调了两次。
    ///
    /// 非空时 `build_tbs_sign()` 直接复用，不再重算；空时按旧行为现场构建。
    pub eseal_der_cache: Option<Vec<u8>>,
}

impl Default for SesParams {
    fn default() -> Self {
        Self {
            algorithm: SealAlgorithm::Sm2,
            seal_esn: MOCK_SEAL_ESN.to_vec(),
            seal_name: "测试电子印章".to_string(),
            seal_image: MOCK_SEAL_PNG.to_vec(),
            image_format: "PNG".to_string(),
            cert_der: MOCK_EC_CERT_DER.to_vec(),
            sign_time: (2026, 7, 10, 16, 30, 0),
            cert_valid_start: (2025, 1, 1, 0, 0, 0),
            cert_valid_end: (2030, 12, 31, 23, 59, 59),
            seal_valid_start: (2025, 1, 1, 0, 0, 0),
            seal_valid_end: (2030, 12, 31, 23, 59, 59),
            property_info: String::new(),
            eseal_der_cache: None,
        }
    }
}

// ============================================================
// DER 编码: SES_Header
// ============================================================

/// `SES_Header ::= SEQUENCE { id IA5String("ES"), version INTEGER(4), vid IA5String }`
///
/// ## 三个字段都不能随意改
///
/// - `id` 必须是**字面量 `"ES"`**。旧实现把制作单位标识填在这里，
///   任何按标准校验 `id == "ES"` 的解析器都会直接拒绝整个印章结构。
/// - `version` 必须是 `4`（V4 结构）。写 `1` 会让解析器按 v1 去解 TBS_Sign，
///   字段错位 → 取到的证书/摘要全是垃圾。
/// - `vid` 是厂商标识，可以自定义。
///
/// 字段顺序也是标准的一部分：旧实现写成 `version, esID, type`，
/// 完全不是 `id, version, vid` 的顺序。
fn encode_ses_header() -> Vec<u8> {
    der::sequence(&[
        der::ia5_string(ES_HEADER_ID),   // id   = "ES"
        der::integer(SES_VERSION),       // version = 4
        der::ia5_string(ES_VID),         // vid  = 厂商标识
    ])
}

// ============================================================
// DER 编码: SES_ESPropertyInfo（印章属性，V4）
// ============================================================

/// `SES_ESPropertyInfo ::= SEQUENCE { type, name, certList, createDate, validStart, validEnd }`
///
/// 与旧实现的差别：
/// - 旧：`type PrintableString, name UTF8String, validStart UTCTime, validEnd UTCTime`（4 项）
/// - 新：**6 项**，多了 `certList`（印章关联证书列表）与 `createDate`，
///   且时间一律 `GeneralizedTime`（`YYYYMMDDHHMMSSZ`），不是 `UTCTime`（`YYMMDDHHMMSSZ`）。
///
/// `type` 也从 `PrintableString` 改成 `INTEGER`（1 = 单位公章），
/// 标准里它是枚举值不是字符串。
fn encode_ses_seal_property(
    params: &SesParams,
) -> Vec<u8> {
    // certList: SEQUENCE OF Certificate —— 印章关联的证书列表，通常就是签名者证书
    let cert_list = der::sequence(&[params.cert_der.clone()]);

    der::sequence(&[
        der::integer(1),                              // type = 1（单位公章）
        der::utf8_string(&params.seal_name),          // name
        cert_list,                                    // certList
        der::generalized_time(                        // createDate
            params.cert_valid_start.0, params.cert_valid_start.1, params.cert_valid_start.2,
            params.cert_valid_start.3, params.cert_valid_start.4, params.cert_valid_start.5,
        ),
        der::generalized_time(                        // validStart
            params.seal_valid_start.0, params.seal_valid_start.1, params.seal_valid_start.2,
            params.seal_valid_start.3, params.seal_valid_start.4, params.seal_valid_start.5,
        ),
        der::generalized_time(                        // validEnd
            params.seal_valid_end.0, params.seal_valid_end.1, params.seal_valid_end.2,
            params.seal_valid_end.3, params.seal_valid_end.4, params.seal_valid_end.5,
        ),
    ])
}

// ============================================================
// DER 编码: SES_ESPictrueInfo（印章图片，V4）
// ============================================================

/// `SES_ESPictrueInfo ::= SEQUENCE { type IA5String, data OCTET STRING, width INT OPT, height INT OPT }`
///
/// ⚠️ 标准里这个类型名是 `SES_ESPictrueInfo`（`Pictrue` 是标准原文的拼写错误，
/// 但 ASN.1 模块名就是如此，改动反而会被严格解析器拒绝）。
///
/// 与旧实现的差别：
/// - 旧：`type PrintableString, data BIT STRING`
/// - 新：**`type IA5String, data OCTET STRING`**
///
/// 图片数据用 `OCTET STRING` 而不是 `BIT STRING` —— 这是最常见的一处偏差，
/// BIT STRING 会多一个「未用位数」字节，解析器把整段当位串处理，图片直接解不出。
fn encode_ses_seal_picture(format: &str, data: &[u8]) -> Vec<u8> {
    der::sequence(&[
        der::ia5_string(format),
        der::octet_string(data),
    ])
}

// ============================================================
// DER 编码: SES_Seal_Info（印章信息，V4）
// ============================================================

/// `SES_Seal_Info ::= SEQUENCE { header, esID, property, picture }`
///
/// ## 与旧实现的差别
///
/// - 旧：`header, esn OCTET STRING, property, picture, cert`
/// - 新：**`header, esID IA5String, property, picture`**
///
/// 两处关键变化：
/// 1. 第二项从 `esn OCTET STRING`（印章编号）改为 **`esID IA5String`**（制作单位标识）。
///    编号本身在标准 V4 里没有独立字段，它体现在 `SES_Header@vid` 与证书序列号里。
/// 2. **证书从 `Seal_Info` 末尾移出** —— V4 把证书提到 `SESeal` 层
///    （`SESeal ::= { esealInfo, cert, signatureAlgorithm, signData }`）。
///    旧实现把证书塞在 `Seal_Info` 里，会导致后续 `signatureAlgorithm`
///    被解析器当成证书的一部分，整段错位。
fn encode_ses_seal_info(params: &SesParams) -> Vec<u8> {
    der::sequence(&[
        encode_ses_header(),                                         // header
        der::ia5_string(MOCK_ES_ID),                                 // esID（制作单位）
        encode_ses_seal_property(params),                            // property
        encode_ses_seal_picture(&params.image_format, &params.seal_image), // picture
    ])
}

// ============================================================
// DER 编码: SESeal（电子印章数据，V4）
// ============================================================

/// `SESeal ::= SEQUENCE { esealInfo, cert, signatureAlgorithm, signData }`
///
/// 与旧的 `SES_Seal` 差别：
/// - 旧：`eSealInfo, signatureAlgo, signature`（**缺 cert**）
/// - 新：**`esealInfo, cert OCTET STRING, signatureAlgorithm, signData BIT STRING`**
///
/// 证书是 `OCTET STRING` 包着证书 DER，不是裸 SEQUENCE ——
/// 这点很关键：写裸 SEQUENCE 的话，解析器会把证书内部字段当 `SESeal` 的兄弟节点读。
pub fn build_ses_seal(params: &SesParams, seal_signature: &[u8]) -> Vec<u8> {
    let e_seal_info = encode_ses_seal_info(params);

    der::sequence(&[
        e_seal_info,                                     // esealInfo
        der::octet_string(&params.cert_der),             // cert
        der::oid(params.algorithm.signature_oid()),      // signatureAlgorithm
        der::bit_string(seal_signature, 0),              // signData
    ])
}

/// 构建完整的 SESeal（自动对 `esealInfo` 签名）
///
/// 签名对象是 `SES_Seal_Info` 的 DER 字节（不含 cert / algorithm / signData 本身）。
pub fn build_mock_ses_seal(params: &SesParams) -> Vec<u8> {
    let e_seal_info = encode_ses_seal_info(params);

    // 对 esealInfo 签名（真实算法，输入是原始字节 —— 注意不要预哈希，
    // crypto::sm2_sign / rsa_sign 内部自己会哈希，预哈希会变双层）
    let seal_sig = match params.algorithm {
        SealAlgorithm::Sm2 => crypto::sm2_sign(&e_seal_info, &privkey_der_resolved(params.algorithm))
            .unwrap_or_default(),
        SealAlgorithm::Rsa => crypto::rsa_sign(&e_seal_info)
            .unwrap_or_default(),
    };

    build_ses_seal(params, &seal_sig)
}

// ============================================================
// DER 编码: TBS_Sign (待签名数据)
// ============================================================

/// 构建 TBS_Sign (待签名数据)
///
/// TBS_Sign ::= SEQUENCE {
///     version         INTEGER,              -- 版本号 (1)
///     esn             OCTET STRING,         -- 电子印章编号
///     signatureAlgo   OBJECT IDENTIFIER,    -- 签名算法
/// `TBS_Sign ::= SEQUENCE { version, eseal, timeInfo, dataHash, propertyInfo }`
///
/// ## 与旧实现的差别（这是福昕认不出签名的第二个原因）
///
/// | 字段 | 旧 | 新 |
/// |---|---|---|
/// | `version` | INTEGER 1 | **INTEGER 4** |
/// | 第 2 项 | `esn` OCTET STRING（印章编号） | **`eseal` SESeal**（完整印章结构） |
/// | 第 3 项 | `signatureAlgo` OID | **`timeInfo` GeneralizedTime** |
/// | 第 4 项 | `signatureTime` UTCTime | **`dataHash` BIT STRING** |
/// | 第 5 项 | `signatureValue` BIT STRING（摘要） | **`propertyInfo` IA5String** |
/// | 第 6 项 | `cert` Certificate | **无**（证书已提到 SESeal / SES_Signature 层） |
///
/// 旧结构根本无法与标准字段对齐 —— 解析器按 V4 读第 2 项时，
/// 期望一个 SEQUENCE（SESeal），实际拿到 OCTET STRING，直接判结构非法。
///
/// # 参数
/// - `params`: SES 参数
/// - `doc_hash`: 被签内容摘要（SM3 或 SHA256）
pub fn build_tbs_sign(params: &SesParams, doc_hash: &[u8]) -> Vec<u8> {
    // propertyInfo：签名描述文件的包内路径。标准是 IA5String。
    // 空值时给个占位，避免编码出空串导致解析器拒绝。
    let property_info = if params.property_info.is_empty() {
        "Signature.xml"
    } else {
        params.property_info.as_str()
    };

    der::sequence(&[
        der::integer(SES_VERSION),                       // version = 4
        // eseal：**优先复用缓存**
        //
        // `SESeal` 内含一段 SM2 签名，而 SM2 每次签名用的随机数 k 都不同。
        // 若这里重新调 `build_mock_ses_seal()`，会得到与包内 `Seal.esl`
        // **字节不同**的 eseal（长度都可能差 1 字节）。
        // 调用方（ofd_sign.rs）算完 Seal.esl 后会把那段 DER 塞进缓存，
        // 两边就完全一致了。
        match &params.eseal_der_cache {
            Some(cached) if !cached.is_empty() => cached.clone(),
            _ => build_mock_ses_seal(params),
        },
        der::generalized_time(                           // timeInfo
            params.sign_time.0, params.sign_time.1, params.sign_time.2,
            params.sign_time.3, params.sign_time.4, params.sign_time.5,
        ),
        der::bit_string(doc_hash, 0),                    // dataHash
        der::ia5_string(property_info),                  // propertyInfo
    ])
}

// ============================================================
// DER 编码: SES_Signature (电子签名数据)
// ============================================================

/// `SES_Signature ::= SEQUENCE { tbsSign, certificate, signatureAlgorithm, signData }`
///
/// ## 与旧实现的差别
///
/// - 旧：`toSign, signatureAlgo, signature`（**没有 certificate**）
/// - 新：**`tbsSign, certificate OCTET STRING, signatureAlgorithm, signData BIT STRING`**
///
/// 证书字段是必须的：验签方要从 `SignedValue.dat` 里直接拿到签名者证书。
/// 旧结构把证书藏在 `TBS_Sign` 里，虽然"也能找到"，但字段顺序不符合标准，
/// 严格解析器读完 `tbsSign` 就期望证书，实际拿到 OID → 判定损坏。
///
/// # 参数
/// - `params`: SES 参数
/// - `doc_hash`: 被签内容摘要
/// - `signature`: 对 `TBS_Sign` 的签名值
pub fn build_ses_signature(params: &SesParams, doc_hash: &[u8], signature: &[u8]) -> Vec<u8> {
    let tbs_sign = build_tbs_sign(params, doc_hash);

    der::sequence(&[
        tbs_sign,                                        // tbsSign
        der::octet_string(&params.cert_der),             // certificate
        der::oid(params.algorithm.signature_oid()),      // signatureAlgorithm
        der::bit_string(signature, 0),                   // signData
    ])
}

/// 构建完整的 SES_Signature（自动算摘要 + 真实算法签名）
///
/// # 参数
/// - `params`: SES 参数
/// - `doc_data`: 被签内容**原始字节**（内部自己算摘要，不要预先哈希）
///
/// # 返回
/// `SES_Signature` 的 DER 编码 —— 直接写入 `SignedValue.dat`
pub fn build_mock_ses_signature(params: &SesParams, doc_data: &[u8]) -> Vec<u8> {
    // 1. 计算被签内容摘要
    let doc_hash = match params.algorithm {
        SealAlgorithm::Sm2 => crypto::sm3_hash(doc_data),
        SealAlgorithm::Rsa => crypto::sha256(doc_data),
    };

    // 2. 构建 TBS_Sign
    let tbs_sign = build_tbs_sign(params, &doc_hash);

    // 3. 对 TBS_Sign 签名（传原文，内部自己哈希 —— 预哈希会变双层）
    let signature = match params.algorithm {
        SealAlgorithm::Sm2 => crypto::sm2_sign(&tbs_sign, &privkey_der_resolved(params.algorithm))
            .unwrap_or_default(),
        SealAlgorithm::Rsa => crypto::rsa_sign(&tbs_sign)
            .unwrap_or_default(),
    };

    // 4. 组装 SES_Signature
    der::sequence(&[
        tbs_sign,
        der::octet_string(&params.cert_der),
        der::oid(params.algorithm.signature_oid()),
        der::bit_string(&signature, 0),
    ])
}

// ============================================================
// 辅助函数
// ============================================================

/// 获取 MOCK 证书的 base64 编码
pub fn get_mock_cert_base64(algorithm: SealAlgorithm) -> String {
    BASE64.encode(algorithm.cert_der())
}

/// 获取 MOCK 证书的序列号 (从 DER 中提取, 简化版)
pub fn get_mock_cert_sn(algorithm: SealAlgorithm) -> String {
    // 简化: 直接返回固定序列号
    match algorithm {
        SealAlgorithm::Sm2 => "MOCK-SM2-SN-2026".to_string(),
        SealAlgorithm::Rsa => "MOCK-RSA-SN-2026".to_string(),
    }
}

/// 获取 MOCK 证书的主题信息
pub fn get_mock_cert_subject(algorithm: SealAlgorithm) -> String {
    match algorithm {
        SealAlgorithm::Sm2 => "CN=sm2-signer@dianju.com,OU=Mock SM2 Certificate,O=DianJu Test SM2 CA,C=CN".to_string(),
        SealAlgorithm::Rsa => "CN=test-signer@dianju.com,OU=Mock Certificate,O=DianJu Test CA,C=CN".to_string(),
    }
}

/// 获取 MOCK 证书的颁发者信息
pub fn get_mock_cert_issuer(algorithm: SealAlgorithm) -> String {
    // 自签名证书, 颁发者 = 主题
    get_mock_cert_subject(algorithm)
}

// ============================================================
// X.509 有效期解析（写 SES 用）
// ============================================================

/// 从 X.509 证书 DER 里解析出 `Validity` 的 `notBefore` / `notAfter`
///
/// 返回 `(notBefore, notAfter)`，各自是 `(年, 月, 日, 时, 分, 秒)`。
/// 解析失败返回 `None`，调用方回退到保守默认值。
///
/// ## 为什么要从证书里读，而不是写死
///
/// 早先 `ses_params_from_seal_info` 把有效期硬编码成
/// `2025-01-01 ~ 2030-12-31`。而实际使用的证书有效期是
/// `2026-12-23 ~ 2036-12-20`。于是 `SES_ESPropertyInfo` 里声明的
/// 印章有效期（`validStart`/`validEnd`）与同一份 SES 内嵌的证书
/// 自相矛盾 —— 验签器一比对就发现「声明的有效期超出了证书的有效期」，
/// 严格实现会直接判定该签章无效。
///
/// 正确做法只有一个：**从要嵌进去的那张证书里读**。
///
/// 走位（RFC 5280）：
/// ```text
/// Certificate  ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
/// TBSCertificate ::= SEQUENCE {
///     [0] version OPTIONAL, serialNumber, signature, issuer,
///     validity, subject, subjectPublicKeyInfo, ... }
/// Validity ::= SEQUENCE { notBefore Time, notAfter Time }
/// ```
/// 注意 `version` 是 `[0]` EXPLICIT（tag `0xA0`），可选 —— 必须先探测再决定偏移。
/// 读取证书 DER 里的有效期区间（`notBefore`, `notAfter`）
///
/// 对外暴露给 `ofd_sign::seal_ofd_on_save` 之类的文档级签名使用 ——
/// 封口签名不挂在任何具体印章上，只能从算法对应的证书直接读有效期。
pub fn cert_validity_of(
    cert: &[u8],
) -> Option<((u32, u32, u32, u32, u32, u32), (u32, u32, u32, u32, u32, u32))> {
    parse_cert_validity(cert)
}

fn parse_cert_validity(cert: &[u8]) -> Option<((u32, u32, u32, u32, u32, u32), (u32, u32, u32, u32, u32, u32))> {
    /// 读一个 TLV：返回 (tag, content_start, content_len)
    fn read_tlv(buf: &[u8], pos: usize) -> Option<(u8, usize, usize)> {
        if pos >= buf.len() {
            return None;
        }
        let tag = buf[pos];
        let first = *buf.get(pos + 1)?;
        let (len, hdr) = if first < 0x80 {
            (first as usize, 2usize)
        } else {
            let n = (first & 0x7F) as usize;
            if n == 0 || n > 4 {
                return None;
            }
            let mut v = 0usize;
            for i in 0..n {
                v = (v << 8) | (*buf.get(pos + 2 + i)? as usize);
            }
            (v, 2 + n)
        };
        let content_start = pos + hdr;
        if content_start + len > buf.len() {
            return None;
        }
        Some((tag, content_start, len))
    }

    /// 遍历同一层的所有 TLV，返回 (tag, content_start, content_len) 列表
    fn read_children(buf: &[u8], start: usize, end: usize) -> Vec<(u8, usize, usize)> {
        let mut out = Vec::new();
        let mut pos = start;
        while pos < end {
            match read_tlv(buf, pos) {
                Some((tag, cs, len)) => {
                    out.push((tag, cs, len));
                    pos = cs + len;
                }
                None => break,
            }
        }
        out
    }

    /// `Time ::= UTCTime(0x17) | GeneralizedTime(0x18)`
    fn parse_time(tag: u8, raw: &[u8]) -> Option<(u32, u32, u32, u32, u32, u32)> {
        let s = std::str::from_utf8(raw).ok()?.trim().trim_end_matches('Z');
        let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        if tag == 0x17 {
            // UTCTime: YYMMDDHHMMSS —— RFC 5280：YY >= 50 → 19YY，否则 20YY
            if digits.len() < 12 {
                return None;
            }
            let yy: u32 = digits[0..2].parse().ok()?;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            Some((
                year,
                digits[2..4].parse().ok()?,
                digits[4..6].parse().ok()?,
                digits[6..8].parse().ok()?,
                digits[8..10].parse().ok()?,
                digits[10..12].parse().ok()?,
            ))
        } else if tag == 0x18 {
            // GeneralizedTime: YYYYMMDDHHMMSS
            if digits.len() < 14 {
                return None;
            }
            Some((
                digits[0..4].parse().ok()?,
                digits[4..6].parse().ok()?,
                digits[6..8].parse().ok()?,
                digits[8..10].parse().ok()?,
                digits[10..12].parse().ok()?,
                digits[12..14].parse().ok()?,
            ))
        } else {
            None
        }
    }

    // Certificate → tbsCertificate（第 1 个 child）
    let (tag, cs, len) = read_tlv(cert, 0)?;
    if tag != 0x30 {
        return None;
    }
    let cert_children = read_children(cert, cs, cs + len);
    let (_, tbs_cs, tbs_len) = *cert_children.first()?;

    let tbs_children = read_children(cert, tbs_cs, tbs_cs + tbs_len);
    // version 是 [0] EXPLICIT，有则整体后移一位
    let mut i = 0usize;
    if !tbs_children.is_empty() && tbs_children[0].0 == 0xA0 {
        i = 1;
    }
    // serialNumber(i) signature(i+1) issuer(i+2) validity(i+3)
    let (vtag, vcs, vlen) = *tbs_children.get(i + 3)?;
    if vtag != 0x30 {
        return None;
    }

    let vkids = read_children(cert, vcs, vcs + vlen);
    if vkids.len() < 2 {
        return None;
    }
    let (ntag, ncs, nlen) = vkids[0];
    let (atag, acs, alen) = vkids[1];
    let not_before = parse_time(ntag, &cert[ncs..ncs + nlen])?;
    let not_after = parse_time(atag, &cert[acs..acs + alen])?;
    Some((not_before, not_after))
}

/// 从 SealInfo 构建 SesParams
pub fn ses_params_from_seal_info(
    seal_info: &crate::types::SealInfo,
    algorithm: SealAlgorithm,
) -> SesParams {
    let seal_image = if !seal_info.seal_image.is_empty() {
        BASE64.decode(&seal_info.seal_image).unwrap_or_else(|_| MOCK_SEAL_PNG.to_vec())
    } else {
        MOCK_SEAL_PNG.to_vec()
    };

    let seal_esn = if let Some(ref sn) = seal_info.sign_cert_sn {
        if !sn.is_empty() {
            sn.as_bytes().to_vec()
        } else {
            MOCK_SEAL_ESN.to_vec()
        }
    } else {
        MOCK_SEAL_ESN.to_vec()
    };

    let seal_name = seal_info.seal_name.clone();

    // 使用当前时间作为签名时间
    let now = current_time_tuple();

    let cert_der = cert_der_resolved(algorithm);

    // ── 有效期必须从**这张证书本身**读，不能写死 ──
    //
    // 早先硬编码 `2025-01-01 ~ 2030-12-31`，而实际证书是
    // `2026-12-23 ~ 2036-12-20`。于是 SES 里 `SES_ESPropertyInfo`
    // 声明的印章有效期与同一份 SES 内嵌的证书互相矛盾：
    // 「声明的有效期超出证书有效期」—— 严格验签器据此判签章无效。
    //
    // 解析失败（畸形证书等）才回退到保守默认，且不要写成与证书冲突的区间。
    let (cert_valid_start, cert_valid_end) = match parse_cert_validity(&cert_der) {
        Some((nb, na)) => (nb, na),
        None => ((2025, 1, 1, 0, 0, 0), (2030, 12, 31, 23, 59, 59)),
    };

    SesParams {
        algorithm,
        seal_esn,
        seal_name,
        seal_image,
        image_format: "PNG".to_string(),
        cert_der,
        sign_time: now,
        cert_valid_start,
        cert_valid_end,
        // 印章有效期跟随证书有效期 —— 印章不会比它的签名证书活得更久
        seal_valid_start: cert_valid_start,
        seal_valid_end: cert_valid_end,
        // 调用方（ofd_sign.rs）会用真实路径覆盖；空则退回默认
        property_info: String::new(),
        // 由调用方在算好 Seal.esl 后回填，保证两处 eseal 字节一致
        eseal_der_cache: None,
    }
}

/// 获取当前时间元组 (年, 月, 日, 时, 分, 秒)
///
/// ## 三级回退策略
///
/// 1. **JS 显式注入** (`set_injected_time_ms`) —— 前端调 `set_current_time()`
/// 2. **wasm 环境直接取系统时钟** (`js_sys::Date::now()`) —— 兜底，保证即使
///    前端漏调也不会写出错误时间
/// 3. 非 wasm（单元测试/离线）才用固定值
///
/// ## 为什么必须改（历史 Bug）
///
/// 早先只有第 1 级和第 3 级，而 `set_current_time` 这个 wasm 导出
/// **前端从未调用过**（`index.html` / `js/ofd_plugin.js` 里都搜不到）。
/// 于是所有产物的签名时间都被写成固定值 `2026-07-10 16:30:00`：
/// `SignatureDateTime` 是 `20260710163000`，SES 的 `timeInfo` 是
/// `20260710163000Z`。签署时间早于当前时间好几个月，任何验签器做
/// 「签名时间是否合理 / 是否落在证书有效期内」的检查都会异常，
/// 福昕一类阅读器甚至会因此直接不认这条签名。
///
/// 现在加了第 2 级兜底：wasm 环境下永远拿真实时钟，不再依赖前端是否记得调。
pub fn current_time_tuple() -> (u32, u32, u32, u32, u32, u32) {
    // 第 1 级：JS 显式注入
    if let Some(ms) = INJECTED_TIME_MS.with(|c| *c.borrow()) {
        return epoch_ms_to_utc_tuple(ms);
    }

    // 第 2 级：wasm 环境直接读系统时钟
    #[cfg(target_arch = "wasm32")]
    {
        let ms = js_sys::Date::now();
        // now() 返回 f64 毫秒；正常值必然是个大正数。防御性判断：
        // 若因环境异常拿到 0/负数/NaN，宁可往下走到固定值，也不写出 1970 年。
        if ms.is_finite() && ms > 0.0 {
            return epoch_ms_to_utc_tuple(ms);
        }
    }

    // 第 3 级：非 wasm（单测/离线）固定值
    (2026, 7, 10, 16, 30, 0)
}

/// 把 epoch 毫秒拆成 UTC 时间元组
#[cfg(target_arch = "wasm32")]
fn epoch_ms_to_utc_tuple(ms: f64) -> (u32, u32, u32, u32, u32, u32) {
    let date = js_sys::Date::new(&JsValue::from_f64(ms));
    (
        date.get_utc_full_year() as u32,
        (date.get_utc_month() as u32) + 1,
        date.get_utc_date() as u32,
        date.get_utc_hours() as u32,
        date.get_utc_minutes() as u32,
        date.get_utc_seconds() as u32,
    )
}

/// 非 wasm 环境下的同名函数（纯数学换算，避免依赖 js_sys）
#[cfg(not(target_arch = "wasm32"))]
fn epoch_ms_to_utc_tuple(ms: f64) -> (u32, u32, u32, u32, u32, u32) {
    let total_secs = (ms / 1000.0).floor() as i64;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (
        y as u32,
        m as u32,
        d as u32,
        (secs_of_day / 3600) as u32,
        ((secs_of_day % 3600) / 60) as u32,
        (secs_of_day % 60) as u32,
    )
}

/// 天数（自 1970-01-01）转公历年月日（Howard Hinnant 的 civil_from_days 算法）
#[cfg(not(target_arch = "wasm32"))]
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_mock_ses_seal() {
        let params = SesParams::default();
        let seal_der = build_mock_ses_seal(&params);
        assert!(!seal_der.is_empty());
        assert_eq!(seal_der[0], 0x30); // SEQUENCE tag
        println!("SES_Seal DER size: {} bytes", seal_der.len());
    }

    #[test]
    fn test_build_mock_ses_signature() {
        let params = SesParams::default();
        let doc_data = b"test document data for signing";
        let sig_der = build_mock_ses_signature(&params, doc_data);
        assert!(!sig_der.is_empty());
        assert_eq!(sig_der[0], 0x30); // SEQUENCE tag
        println!("SES_Signature DER size: {} bytes", sig_der.len());
    }

    #[test]
    fn test_build_tbs_sign() {
        let params = SesParams::default();
        let doc_hash = crypto::sm3_hash(b"test");
        let tbs = build_tbs_sign(&params, &doc_hash);
        assert!(!tbs.is_empty());
        assert_eq!(tbs[0], 0x30); // SEQUENCE tag
        println!("TBS_Sign DER size: {} bytes", tbs.len());
    }

    #[test]
    fn test_mock_certs_loaded() {
        assert!(!MOCK_RSA_CERT_DER.is_empty());
        assert!(!MOCK_EC_CERT_DER.is_empty());
        assert!(MOCK_RSA_CERT_DER.len() > 100);
        assert!(MOCK_EC_CERT_DER.len() > 100);
        assert_eq!(MOCK_RSA_CERT_DER[0], 0x30); // SEQUENCE
        assert_eq!(MOCK_EC_CERT_DER[0], 0x30); // SEQUENCE
    }
}
