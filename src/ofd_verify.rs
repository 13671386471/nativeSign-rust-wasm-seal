//! OFD 专用验签 —— 与 PDF 的「ByteRange 切片 + PKCS#7」模型**完全不同**
//!
//! # 为什么不能复用 `pdf_verify::verify`
//!
//! | 维度 | PDF | OFD |
//! |---|---|---|
//! | 被签范围 | `/ByteRange` 给出的**字节区间** | `References/Reference@FileRef` 列出的**文件** |
//! | 摘要比对对象 | 区间原始字节 | 每个文件各自算 SM3，与 `CheckValue` 比 |
//! | 签名值容器 | PKCS#7 `ContentInfo` | `SES_Signature`（`GM/T 0031` V4） |
//! | 签名对象 | `signedAttrs`（或内容摘要） | `TBS_Sign` 整段 DER |
//!
//! 拿 PDF 那套去验 OFD，`ByteRange` 为空、`pkcs7` 为空，
//! 直接落到「无法获取该签章的签名数据」——这正是问题 1 的表象。
//!
//! # 验签流程（`GB/T 33190-2016` 18.2）
//!
//! ```text
//! 1. 从 OFD 包内读出 Sign_N/Signature.xml（描述文件）
//! 2. 读出 Sign_N/SignedValue.dat（SES_Signature）
//! 3. 对 <References> 下每个 <Reference FileRef="..."> ：
//!      计算包内该文件的 SM3，与 <CheckValue> 比对   → digest_ok
//! 4. 解析 SES_Signature：
//!      a. 取 tbsSign 整段 DER
//!      b. 取 certificate（OCTET STRING 里的 X.509 DER）
//!      c. 取 signData（BIT STRING 去掉 unused-bits 字节）
//! 5. 用 certificate 的公钥对 tbsSign 验 SM2（distid = 1234567812345678） → signature_ok
//! 6. 顺带核对 TBS_Sign.dataHash 与 SM3(Signature.xml) 是否一致   → signedinfo_ok
//! ```
//!
//! # 实现约束（wasm 环境）
//!
//! 不引第三方 ASN.1 / X.509 库：手写最小 DER 走位，只做本结构需要的事。
//! 证书公钥从 `SubjectPublicKeyInfo` 里取 65 字节 SEC1 点，
//! 交给 `crypto::sm2_verify_with_pubkey`。

use crate::crypto;

/// SM3 摘要算法 OID（`References@CheckMethod` 用）
const OID_SM3: &str = "1.2.156.10197.1.401";

// ============================================================
// 最小 DER 走位工具
// ============================================================

/// 一个 TLV 的位置信息
#[derive(Debug, Clone, Copy)]
struct Tlv {
    tag: u8,
    /// content 起点的绝对偏移
    content_start: usize,
    /// content 长度
    len: usize,
    /// 整个 TLV 的总长（含头部）
    total: usize,
    /// TLV 起点的绝对偏移
    offset: usize,
}

/// 解析 `buf[pos..]` 处的一个 TLV
fn tlv_at(buf: &[u8], pos: usize) -> Option<Tlv> {
    if pos + 2 > buf.len() {
        return None;
    }
    let tag = buf[pos];
    let first = buf[pos + 1];
    let (len, hdr) = if first < 0x80 {
        (first as usize, 2usize)
    } else {
        let n = (first & 0x7F) as usize;
        // 本项目结构里不会有 >4 字节的长度，超过就当解析失败
        if n == 0 || n > 4 || pos + 2 + n > buf.len() {
            return None;
        }
        let mut l = 0usize;
        for i in 0..n {
            l = (l << 8) | buf[pos + 2 + i] as usize;
        }
        (l, 2 + n)
    };
    let content_start = pos + hdr;
    if content_start + len > buf.len() {
        return None;
    }
    Some(Tlv {
        tag,
        content_start,
        len,
        total: hdr + len,
        offset: pos,
    })
}

/// 顺序遍历同级 TLV
fn walk(buf: &[u8], start: usize, end: usize) -> Vec<Tlv> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos < end {
        match tlv_at(buf, pos) {
            Some(t) if t.total > 0 => {
                out.push(t);
                pos += t.total;
            }
            _ => break,
        }
    }
    out
}

/// 取 TLV 的 content 切片
fn content<'a>(buf: &'a [u8], t: &Tlv) -> &'a [u8] {
    &buf[t.content_start..t.content_start + t.len]
}

/// 取整个 TLV（含头部）的切片
fn whole<'a>(buf: &'a [u8], t: &Tlv) -> &'a [u8] {
    &buf[t.offset..t.offset + t.total]
}

/// DER OID content → 点分字符串
fn decode_oid(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut parts = vec![
        (raw[0] / 40).to_string(),
        (raw[0] % 40).to_string(),
    ];
    let mut val: u64 = 0;
    for &b in &raw[1..] {
        val = (val << 7) | (b & 0x7F) as u64;
        if b & 0x80 == 0 {
            parts.push(val.to_string());
            val = 0;
        }
    }
    parts.join(".")
}

/// 从一个 X.509 证书 DER 里取出 65 字节 SEC1 公钥（`04 || X || Y`）
///
/// `Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }`
/// `TBSCertificate ::= SEQUENCE { [0] version, serialNumber, signature,
///                               issuer, validity, subject, subjectPublicKeyInfo, ... }`
/// `SubjectPublicKeyInfo ::= SEQUENCE { algorithm, subjectPublicKey BIT STRING }`
///
/// 走位策略：先按「跳过可选 `[0]` 版本 → 数到第 6 项」定位 SPKI，
/// 失败则退回全量搜索 `BIT STRING` 里第一个长度 65 且首字节 0x04 的。
fn pubkey_from_cert(cert: &[u8]) -> Option<Vec<u8>> {
    fn try_spki(cert: &[u8]) -> Option<Vec<u8>> {
        let root = tlv_at(cert, 0)?;
        if root.tag != 0x30 {
            return None;
        }
        let cert_kids = walk(cert, root.content_start, root.content_start + root.len);
        let tbs = cert_kids.first()?;
        let tbs_kids = walk(cert, tbs.content_start, tbs.content_start + tbs.len);

        // 跳过可选的 [0] version
        let mut i = 0usize;
        if !tbs_kids.is_empty() && tbs_kids[0].tag == 0xA0 {
            i = 1;
        }
        // serialNumber(1) signature(2) issuer(3) validity(4) subject(5) → SPKI(6)
        let spki = tbs_kids.get(i + 5)?;
        if spki.tag != 0x30 {
            return None;
        }
        let spki_kids = walk(cert, spki.content_start, spki.content_start + spki.len);
        let bit = spki_kids.get(1)?;
        if bit.tag != 0x03 {
            return None;
        }
        let raw = content(cert, bit);
        // BIT STRING content 首字节是 unused-bits，公钥从第 2 字节开始
        if raw.len() < 2 {
            return None;
        }
        let point = &raw[1..];
        if point.len() == 65 && point[0] == 0x04 {
            Some(point.to_vec())
        } else {
            None
        }
    }

    if let Some(k) = try_spki(cert) {
        return Some(k);
    }

    // 兜底：全量扫描 BIT STRING，找 65 字节以 0x04 开头的点
    let mut pos = 0usize;
    while pos < cert.len() {
        if let Some(t) = tlv_at(cert, pos) {
            if t.tag == 0x03 {
                let raw = content(cert, &t);
                if raw.len() == 66 && raw[0] == 0 && raw[1] == 0x04 {
                    return Some(raw[1..].to_vec());
                }
            }
            pos = t.offset + t.total;
        } else {
            pos += 1;
        }
    }
    None
}

// ============================================================
// SES_Signature 解析
// ============================================================

/// 从 `SES_Signature` 里抽出的验签要素
pub struct SesParts {
    /// `TBS_Sign` 整段 DER（被签原文）
    pub tbs_der: Vec<u8>,
    /// 签名者证书 DER
    pub cert_der: Vec<u8>,
    /// 签名算法 OID（点分）
    pub sig_algorithm: String,
    /// 签名值（DER `SEQUENCE { r, s }`）
    pub signature: Vec<u8>,
    /// `TBS_Sign@propertyInfo`
    pub property_info: String,
    /// `TBS_Sign@dataHash`（去掉 BIT STRING 的 unused-bits 字节）
    pub data_hash: Vec<u8>,
    /// `TBS_Sign@version`
    pub version: i64,
    /// `SES_Header@id`
    pub header_id: String,
    /// `SES_Header@version`
    pub header_version: i64,
}

/// 解析 `SES_Signature`（`GM/T 0031` V4）
///
/// 结构：
/// ```text
/// SES_Signature ::= SEQUENCE {
///     tbsSign             TBS_Sign,
///     certificate         OCTET STRING,
///     signatureAlgorithm  OBJECT IDENTIFIER,
///     signData            BIT STRING
/// }
/// TBS_Sign ::= SEQUENCE {
///     version       INTEGER(4),
///     eseal         SESeal,
///     timeInfo      GeneralizedTime,
///     dataHash      BIT STRING,
///     propertyInfo  IA5String
/// }
/// ```
pub fn parse_ses_signature(der: &[u8]) -> Result<SesParts, String> {
    let root = tlv_at(der, 0).ok_or("SignedValue.dat 无法解析 DER 顶层")?;
    if root.tag != 0x30 {
        return Err(format!(
            "SignedValue.dat 顶层不是 SEQUENCE（tag=0x{:02X}）",
            root.tag
        ));
    }
    let kids = walk(der, root.content_start, root.content_start + root.len);
    if kids.len() != 4 {
        return Err(format!(
            "SES_Signature 应为 4 项 {{tbsSign, certificate, algorithm, signData}}，实际 {} 项",
            kids.len()
        ));
    }
    // 第二项若为 [0]，说明这是 PKCS#7 ContentInfo —— 结构根本不是 SES
    if kids[1].tag == 0xA0 {
        return Err(
            "SignedValue.dat 是 PKCS#7 ContentInfo，不是 SES_Signature（GM/T 0099 7.2.2 要求 SES）"
                .to_string(),
        );
    }

    let (tbs_t, cert_t, alg_t, sig_t) = (kids[0], kids[1], kids[2], kids[3]);

    if cert_t.tag != 0x04 {
        return Err(format!("certificate 应为 OCTET STRING，实际 tag=0x{:02X}", cert_t.tag));
    }
    if sig_t.tag != 0x03 {
        return Err(format!("signData 应为 BIT STRING，实际 tag=0x{:02X}", sig_t.tag));
    }
    let sig_content = content(der, &sig_t);
    if sig_content.is_empty() {
        return Err("signData 为空".to_string());
    }
    if sig_content[0] != 0 {
        return Err(format!("signData 的 unused-bits 应为 0，实际 {}", sig_content[0]));
    }

    // ---- TBS_Sign ----
    if tbs_t.tag != 0x30 {
        return Err("tbsSign 应为 SEQUENCE".to_string());
    }
    let tbs_kids = walk(der, tbs_t.content_start, tbs_t.content_start + tbs_t.len);
    if tbs_kids.len() != 5 {
        return Err(format!(
            "TBS_Sign 应为 5 项 {{version, eseal, timeInfo, dataHash, propertyInfo}}，实际 {} 项",
            tbs_kids.len()
        ));
    }
    let version = decode_int(content(der, &tbs_kids[0]));
    let hash_raw = content(der, &tbs_kids[3]);
    if hash_raw.is_empty() {
        return Err("TBS_Sign.dataHash 为空".to_string());
    }
    let property_info = String::from_utf8_lossy(content(der, &tbs_kids[4])).to_string();

    // ---- SESeal → SES_Seal_Info → SES_Header ----
    let eseal_t = tbs_kids[1];
    let mut header_id = String::new();
    let mut header_version = 0i64;
    if eseal_t.tag == 0x30 {
        let seal_kids = walk(der, eseal_t.content_start, eseal_t.content_start + eseal_t.len);
        if let Some(info_t) = seal_kids.first() {
            let info_kids = walk(der, info_t.content_start, info_t.content_start + info_t.len);
            if let Some(hdr_t) = info_kids.first() {
                let hdr_kids = walk(der, hdr_t.content_start, hdr_t.content_start + hdr_t.len);
                if hdr_kids.len() >= 3 {
                    header_id = String::from_utf8_lossy(content(der, &hdr_kids[0])).to_string();
                    header_version = decode_int(content(der, &hdr_kids[1]));
                }
            }
        }
    }

    Ok(SesParts {
        tbs_der: whole(der, &tbs_t).to_vec(),
        cert_der: content(der, &cert_t).to_vec(),
        sig_algorithm: decode_oid(content(der, &alg_t)),
        signature: sig_content[1..].to_vec(),
        property_info,
        data_hash: hash_raw[1..].to_vec(),
        version,
        header_id,
        header_version,
    })
}

/// DER INTEGER content → i64（本项目只用到小整数）
fn decode_int(raw: &[u8]) -> i64 {
    let mut v: i64 = 0;
    for &b in raw {
        v = (v << 8) | b as i64;
    }
    v
}

// ============================================================
// Signature.xml 的 References 解析
// ============================================================

/// `<ofd:Reference FileRef="..." ><ofd:CheckValue>base64</ofd:CheckValue></ofd:Reference>`
#[derive(Debug, Clone)]
pub struct Reference {
    /// 包内绝对路径（如 `/Doc_0/Document.xml`）
    pub file_ref: String,
    /// 声明的摘要（base64 解码后）
    pub check_value: Vec<u8>,
}

/// 从 `Signature.xml` 文本里抽出所有 `<Reference>`
///
/// 刻意用字符串扫描而不是引 XML 库：
/// 1. wasm 体积敏感（quick-xml 已引入，但这里结构极简，扫描足够）
/// 2. 需要容忍第三方产物里的前缀差异（`ofd:` / 默认命名空间 / 别的前缀）
///
/// 关键点：**只按本地名匹配**，所以 `ofd:Reference`、`Reference`、
/// `abc:Reference` 都能认出来。
pub fn parse_references(xml: &str) -> Vec<Reference> {
    let mut out = Vec::new();
    let bytes = xml.as_bytes();
    let mut pos = 0usize;

    while let Some(rel) = xml[pos..].find("Reference") {
        let tag_start = pos + rel;
        // 往前回退到 '<'
        let lt = match xml[..tag_start].rfind('<') {
            Some(p) => p,
            None => {
                pos = tag_start + 9;
                continue;
            }
        };
        // 排除 `</Reference>` 与 `<References>`（本地名必须正好是 Reference）
        let name_start = lt + 1;
        let is_close = bytes.get(name_start) == Some(&b'/');
        if is_close {
            pos = tag_start + 9;
            continue;
        }
        let name_end = xml[name_start..]
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .map(|p| name_start + p)
            .unwrap_or(name_start);
        let local = xml[name_start..name_end]
            .rsplit(':')
            .next()
            .unwrap_or("")
            .to_string();
        if local != "Reference" {
            pos = tag_start + 9;
            continue;
        }

        // 找到本标签的结束位置（自闭合 or '>'）
        let tag_end = match xml[name_end..].find('>').map(|p| name_end + p) {
            Some(p) => p,
            None => break,
        };
        let open_tag = &xml[lt..=tag_end];
        let self_closing = open_tag.trim_end().ends_with("/>");

        // 取 FileRef 属性
        let file_ref = extract_attr(open_tag, "FileRef");

        let (check_value, next_pos) = if self_closing {
            (Vec::new(), tag_end + 1)
        } else {
            // 找闭合 `</xxx:Reference>`
            let close = xml[tag_end..]
                .find("</")
                .map(|p| tag_end + p)
                .unwrap_or(xml.len());
            let body = &xml[tag_end + 1..close.min(xml.len())];
            let cv = extract_check_value(body);
            // 跳过整个闭合标签
            let after = xml[close..].find('>').map(|p| close + p + 1).unwrap_or(xml.len());
            (cv, after)
        };

        if let Some(fr) = file_ref {
            out.push(Reference {
                file_ref: fr,
                check_value,
            });
        }
        pos = next_pos;
    }

    out
}

/// 从一段属性文本里取 `key="value"` 的值（不区分单双引号）
fn extract_attr(tag: &str, key: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let k = key.to_lowercase();
    let mut from = 0usize;
    while let Some(p) = lower[from..].find(&k) {
        let at = from + p;
        // 前一个字符必须是空白（避免把 `XFileRef` 这种当成 `FileRef`）
        let prev_ok = at == 0
            || tag.as_bytes()[at - 1].is_ascii_whitespace();
        if !prev_ok {
            from = at + k.len();
            continue;
        }
        let rest = &tag[at + k.len()..];
        let rest_t = rest.trim_start();
        if !rest_t.starts_with('=') {
            from = at + k.len();
            continue;
        }
        let after_eq = rest_t[1..].trim_start();
        let mut chars = after_eq.chars();
        let quote = match chars.next() {
            Some(q @ ('"' | '\'')) => q,
            _ => {
                // 无引号：取到空白为止
                let v: String = after_eq
                    .chars()
                    .take_while(|c| !c.is_whitespace() && *c != '>' && *c != '/')
                    .collect();
                return if v.is_empty() { None } else { Some(v) };
            }
        };
        if let Some(end) = after_eq[1..].find(quote) {
            return Some(after_eq[1..1 + end].to_string());
        }
        from = at + k.len();
    }
    None
}

/// 从 `<Reference>` 的 body 里取 `<CheckValue>` 的 base64 并解码
fn extract_check_value(body: &str) -> Vec<u8> {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

    let inner = match body.find("CheckValue") {
        Some(p) => p,
        None => return Vec::new(),
    };
    let after_name = inner + "CheckValue".len();
    let gt = match body[after_name..].find('>') {
        Some(p) => after_name + p,
        None => return Vec::new(),
    };
    let start = gt + 1;
    let end = match body[start..].find('<') {
        Some(p) => start + p,
        None => body.len(),
    };
    let b64: String = body[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    BASE64.decode(b64.as_bytes()).unwrap_or_default()
}

// ============================================================
// 验签结果
// ============================================================

/// OFD 验签结果（字段与 `pdf_verify::VerifyOutcome` 对齐，便于上层统一渲染）
#[derive(Debug, Clone, Default)]
pub struct OfdVerifyOutcome {
    /// 所有 `Reference` 的摘要是否都与实际文件一致
    pub digest_ok: bool,
    /// `SES_Signature.signData` 对 `TBS_Sign` 的 SM2 验签是否通过
    pub signature_ok: bool,
    /// `TBS_Sign.dataHash` 是否等于 `SM3(Signature.xml)`
    pub signedinfo_ok: bool,
    /// 是否真的解析出了证书
    pub cert_present: bool,
    /// 证书当前是否在有效期内
    pub cert_valid_now: bool,
    /// 证书到期时间（`YYYY-MM-DD HH:MM:SS`，取不到则空）
    pub cert_not_after: String,
    /// 信任状态文案
    pub trust_status: String,
    /// 信任链说明
    pub trust_path: String,
    /// 是否真做了摘要比对（避免"没算却报 ok"）
    pub digest_checked: bool,
    /// 是否真做了签名验证
    pub signature_checked: bool,
    /// 格式标记
    pub format: String,
    /// 首个错误说明（`digest_ok == false` 时给出哪个文件不符）
    pub error: String,
    /// 摘要明细，便于前端列「哪些文件被改过」
    pub refs_total: usize,
    pub refs_matched: usize,
}

/// 对一个 OFD 包做完整性验签
///
/// # 参数
/// - `files`: 包内全部文件（路径 → 字节）
/// - `sign_dir`: 签名目录（如 `Doc_0/Signs/Sign_0`），用于定位
///   `Signature.xml` 与 `SignedValue.dat`
///
/// # 返回
/// 验签结果。`digest_ok` 与 `signature_ok` 分开报，
/// 因为「内容被改」和「签名值伪造」是两类不同的问题。
pub fn verify_ofd_signature(
    files: &std::collections::HashMap<String, Vec<u8>>,
    sign_dir: &str,
) -> OfdVerifyOutcome {
    let mut out = OfdVerifyOutcome {
        format: "SES-SM2".to_string(),
        trust_status: "unknown".to_string(),
        ..Default::default()
    };

    // ---- 1. 定位文件（标准名 Signature.xml，兼容旧名 Sign_N.xml）----
    let sig_xml_path = {
        let std_path = format!("{}/Signature.xml", sign_dir);
        if files.contains_key(&std_path) {
            std_path
        } else {
            // 回退：找该目录下任意 *ign*.xml
            let prefix = format!("{}/", sign_dir);
            files
                .keys()
                .find(|k| {
                    k.starts_with(&prefix)
                        && k.to_lowercase().ends_with(".xml")
                        && !k.contains("SignedValue")
                })
                .cloned()
                .unwrap_or(std_path)
        }
    };
    let sig_xml_bytes = match files.get(&sig_xml_path) {
        Some(b) => b.clone(),
        None => {
            out.error = format!("包内未找到签名描述文件 {}", sig_xml_path);
            return out;
        }
    };
    let sig_xml = String::from_utf8_lossy(&sig_xml_bytes).to_string();

    let sv_path = format!("{}/SignedValue.dat", sign_dir);
    let sv_bytes = match files.get(&sv_path) {
        Some(b) => b.clone(),
        None => {
            out.error = format!("包内未找到签名值文件 {}", sv_path);
            return out;
        }
    };

    // ---- 2. 解析 SES_Signature ----
    let ses = match parse_ses_signature(&sv_bytes) {
        Ok(s) => s,
        Err(e) => {
            out.error = format!("SES_Signature 解析失败: {}", e);
            return out;
        }
    };

    // ---- 3. 逐个文件比对摘要 ----
    let refs = parse_references(&sig_xml);
    out.refs_total = refs.len();
    out.digest_checked = !refs.is_empty();
    let mut matched = 0usize;
    let mut first_bad = String::new();
    for r in &refs {
        let key = r.file_ref.trim_start_matches('/').to_string();
        let actual = match files.get(&key) {
            Some(b) => crypto::sm3_hash(b),
            None => {
                if first_bad.is_empty() {
                    first_bad = format!("{} 在包内不存在", r.file_ref);
                }
                continue;
            }
        };
        if r.check_value.is_empty() {
            if first_bad.is_empty() {
                first_bad = format!("{} 的 CheckValue 为空或非 base64", r.file_ref);
            }
            continue;
        }
        if actual == r.check_value {
            matched += 1;
        } else if first_bad.is_empty() {
            first_bad = format!("{} 摘要不符", r.file_ref);
        }
    }
    out.refs_matched = matched;
    out.digest_ok = out.digest_checked && matched == refs.len();
    if !first_bad.is_empty() && out.error.is_empty() {
        out.error = first_bad;
    }

    // ---- 4. `TBS_Sign.dataHash` 应等于 `SM3(Signature.xml)` ----
    let want = crypto::sm3_hash(&sig_xml_bytes);
    out.signedinfo_ok = ses.data_hash == want;
    if !out.signedinfo_ok && out.error.is_empty() {
        out.error = format!(
            "TBS_Sign.dataHash 与 SM3({}) 不一致",
            sig_xml_path.rsplit('/').next().unwrap_or("Signature.xml")
        );
    }

    // ---- 5. 用证书公钥验 SM2 ----
    out.cert_present = !ses.cert_der.is_empty();
    if out.cert_present {
        let (not_after, in_range) = cert_validity(&ses.cert_der);
        out.cert_not_after = not_after;
        out.cert_valid_now = in_range;

        match pubkey_from_cert(&ses.cert_der) {
            Some(pubkey) => {
                out.signature_checked = true;
                out.signature_ok =
                    crypto::sm2_verify_with_pubkey(&ses.tbs_der, &ses.signature, &pubkey)
                        .unwrap_or(false);
                if !out.signature_ok && out.error.is_empty() {
                    out.error = "SM2 验签不通过（签名值或证书不匹配）".to_string();
                }
            }
            None => {
                if out.error.is_empty() {
                    out.error = "无法从证书中提取 SM2 公钥".to_string();
                }
            }
        }
    } else if out.error.is_empty() {
        out.error = "SES_Signature 里没有证书".to_string();
    }

    // ---- 6. 信任状态（自签证书一律 untrusted，但要让用户看懂）----
    out.trust_status = if out.cert_present && out.cert_valid_now {
        "self-signed".to_string()
    } else if out.cert_present {
        "expired".to_string()
    } else {
        "notrusted".to_string()
    };
    out.trust_path = if out.trust_status == "self-signed" {
        "自签证书，未接入 CA 信任链".to_string()
    } else {
        String::new()
    };

    // ---- 7. 补充诊断信息 ----
    if ses.version != 4 {
        out.error = format!(
            "{}TBS_Sign.version={}（标准要求 4）",
            if out.error.is_empty() { "" } else { "; " },
            ses.version
        );
    }
    if !ses.header_id.is_empty() && ses.header_id != "ES" {
        out.error = format!(
            "{}SES_Header.id={:?}（标准要求 \"ES\"）",
            if out.error.is_empty() { "" } else { "; " },
            ses.header_id
        );
    }
    if !ses.sig_algorithm.is_empty() && ses.sig_algorithm != "1.2.156.10197.1.501" {
        out.error = format!(
            "{}签名算法 {} 不是 SM2-with-SM3",
            if out.error.is_empty() { "" } else { "; " },
            ses.sig_algorithm
        );
    }
    let _ = OID_SM3;

    out
}

/// 从证书 DER 里取有效期（`notAfter`），并判断当前是否在有效期内
///
/// 只做「字符串层面」的解析：`Validity ::= SEQUENCE { notBefore Time, notAfter Time }`，
/// `Time` 是 `UTCTime`(0x17, YYMMDDHHMMSSZ) 或 `GeneralizedTime`(0x18, YYYYMMDDHHMMSSZ)。
///
/// 走位：`tbsCertificate` 子项里第 5 个（跳过可选 [0] 版本后索引 4）就是 `validity`。
fn cert_validity(cert: &[u8]) -> (String, bool) {
    fn parse_time(tag: u8, raw: &[u8]) -> Option<(i32, u32, u32, u32, u32, u32)> {
        let s = std::str::from_utf8(raw).ok()?.trim_end_matches('Z');
        let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        if tag == 0x17 {
            // UTCTime: YYMMDDHHMMSS
            if digits.len() < 12 {
                return None;
            }
            let yy: i32 = digits[0..2].parse().ok()?;
            // RFC 5280：YY >= 50 → 19YY，否则 20YY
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

    let root = match tlv_at(cert, 0) {
        Some(t) => t,
        None => return (String::new(), false),
    };
    let cert_kids = walk(cert, root.content_start, root.content_start + root.len);
    let tbs = match cert_kids.first() {
        Some(t) => *t,
        None => return (String::new(), false),
    };
    let tbs_kids = walk(cert, tbs.content_start, tbs.content_start + tbs.len);
    let mut i = 0usize;
    if !tbs_kids.is_empty() && tbs_kids[0].tag == 0xA0 {
        i = 1;
    }
    // serialNumber(i) signature(i+1) issuer(i+2) validity(i+3)
    let validity = match tbs_kids.get(i + 3) {
        Some(t) => *t,
        None => return (String::new(), false),
    };
    let vkids = walk(cert, validity.content_start, validity.content_start + validity.len);
    if vkids.len() < 2 {
        return (String::new(), false);
    }

    let not_after = match parse_time(vkids[1].tag, content(cert, &vkids[1])) {
        Some((y, mo, d, h, mi, s)) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            y, mo, d, h, mi, s
        ),
        None => String::new(),
    };

    // 当前时间（wasm 用 js_sys::Date，非 wasm 用固定值保守处理）
    #[cfg(target_arch = "wasm32")]
    let now = {
        let date = js_sys::Date::new_0();
        (
            date.get_utc_full_year() as i32,
            (date.get_utc_month() as u32) + 1,
            date.get_utc_date() as u32,
            date.get_utc_hours() as u32,
            date.get_utc_minutes() as u32,
            date.get_utc_seconds() as u32,
        )
    };
    #[cfg(not(target_arch = "wasm32"))]
    let now = (2026i32, 7u32, 10u32, 16u32, 30u32, 0u32);

    let in_range = match (
        parse_time(vkids[0].tag, content(cert, &vkids[0])),
        parse_time(vkids[1].tag, content(cert, &vkids[1])),
    ) {
        (Some(not_before), Some(not_after_t)) => {
            let key = |(y, mo, d, h, mi, s): (i32, u32, u32, u32, u32, u32)| {
                ((((y as i64) * 13 + mo as i64) * 32 + d as i64) * 24
                    + h as i64)
                    * 60
                    + mi as i64
                    + s as i64
            };
            key(now) >= key(not_before) && key(now) <= key(not_after_t)
        }
        _ => false,
    };

    (not_after, in_range)
}

// ============================================================
// 通用入口：从 OFD 包字节里找签名并验
// ============================================================

/// 从 OFD 的 ZIP 字节里枚举所有签名目录
///
/// 返回 `(sign_id, sign_dir)` 列表，`sign_id` 从
/// `Signs/Signatures.xml` 里读 `<Signature ID="..." BaseLoc="...">`，
/// 读不到就按目录名 `Sign_N` 兜底。
pub fn list_sign_dirs(
    files: &std::collections::HashMap<String, Vec<u8>>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();

    // 优先从 Signatures.xml 读
    if let Some((_path, bytes)) = files
        .iter()
        .find(|(k, _)| k.ends_with("Signatures.xml"))
    {
        let xml = String::from_utf8_lossy(bytes).to_string();
        let mut pos = 0usize;
        while let Some(p) = xml[pos..].find("<") {
            let lt = pos + p;
            let gt = match xml[lt..].find('>') {
                Some(q) => lt + q,
                None => break,
            };
            let tag = &xml[lt..=gt];
            // 只认本地名为 Signature 且带 BaseLoc 的开始标签
            if !tag.starts_with("</") && tag.contains("BaseLoc") {
                let name_end = tag[1..]
                    .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                    .map(|q| lt + 1 + q)
                    .unwrap_or(lt + 1);
                let local = xml[lt + 1..name_end].rsplit(':').next().unwrap_or("");
                if local == "Signature" {
                    let id = extract_attr(tag, "ID").unwrap_or_default();
                    if let Some(base) = extract_attr(tag, "BaseLoc") {
                        // BaseLoc 指向 `.../Sign_N/Signature.xml`，取目录部分
                        let dir = base
                            .trim_start_matches('/')
                            .rsplit_once('/')
                            .map(|(d, _)| d.to_string())
                            .unwrap_or(base.trim_start_matches('/').to_string());
                        out.push((id, dir));
                    }
                }
            }
            pos = gt + 1;
        }
    }

    if !out.is_empty() {
        return out;
    }

    // 兜底：扫文件清单里形如 `xxx/Signs/Sign_N/SignedValue.dat` 的目录
    let mut dirs: Vec<String> = files
        .keys()
        .filter(|k| k.ends_with("SignedValue.dat"))
        .filter_map(|k| k.rsplit_once('/').map(|(d, _)| d.to_string()))
        .collect();
    dirs.sort();
    dirs.dedup();
    for (i, d) in dirs.into_iter().enumerate() {
        out.push((format!("s{}", i), d));
    }
    out
}

/// 枚举**带视觉外观**的签名目录（即页面上真实可见的一枚章）
///
/// # 为什么需要过滤
///
/// `list_sign_dirs` 返回包里**全部**签名，包括保存时追加的封口签名
/// （`Type="Sign"`，无 `StampAnnot`）。而引擎内的 `seals` 只含可见的章
/// （`ofd_seals::parse_builtin_seals` 已把无外观的签名滤掉）。
///
/// 两边若都用「第 i 个」对齐就会错位：落 2 枚章 + 1 个封口，包里有 3 个
/// 签名目录，引擎里只有 2 枚章 —— 第 2 枚章会去验封口那一条，
/// 用户看到「后盖的章验证失败 / 摘要不符」。
///
/// 所以「第 i 枚章 ↔ 第 i 个**带 StampAnnot 的**签名」才是正确的对应关系，
/// 与 `parse_builtin_seals` 的过滤口径必须完全一致。
pub fn list_visual_sign_dirs(
    files: &std::collections::HashMap<String, Vec<u8>>,
) -> Vec<(String, String)> {
    list_sign_dirs(files)
        .into_iter()
        .filter(|(_id, dir)| {
            // 标准名 `Signature.xml`；找不到就退到该目录下任意 xml
            let std_path = format!("{}/Signature.xml", dir);
            let key = if files.contains_key(&std_path) {
                Some(std_path)
            } else {
                let prefix = format!("{}/", dir);
                files
                    .keys()
                    .find(|k| {
                        k.starts_with(&prefix)
                            && k.to_lowercase().ends_with(".xml")
                            && !k.contains("SignedValue")
                    })
                    .cloned()
            };
            key.and_then(|p| files.get(&p).cloned())
                .map(|b| {
                    let xml = String::from_utf8_lossy(&b);
                    // 与 `ofd_seals::parse_one_sign` 同一判据：没有 Boundary
                    // 就没有位置，页面上画不出任何东西
                    xml.contains("StampAnnot") && xml.contains("Boundary=")
                })
                .unwrap_or(false)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_attr_basic() {
        let tag = r#"<ofd:Reference FileRef="/Doc_0/Document.xml">"#;
        assert_eq!(
            extract_attr(tag, "FileRef").as_deref(),
            Some("/Doc_0/Document.xml")
        );
    }

    #[test]
    fn test_extract_attr_single_quote() {
        let tag = "<Reference FileRef='/a/b.xml' ID=\"1\">";
        assert_eq!(extract_attr(tag, "FileRef").as_deref(), Some("/a/b.xml"));
    }

    #[test]
    fn test_extract_attr_no_substring_match() {
        // XFileRef 不能被当成 FileRef
        let tag = r#"<Ref XFileRef="bad" FileRef="good">"#;
        assert_eq!(extract_attr(tag, "FileRef").as_deref(), Some("good"));
    }

    #[test]
    fn test_parse_references_two() {
        let xml = r#"<?xml version="1.0"?>
<ofd:Signature xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:SignedInfo>
    <ofd:References CheckMethod="1.2.156.10197.1.401">
      <ofd:Reference FileRef="/Doc_0/Document.xml">
        <ofd:CheckValue>AAAA</ofd:CheckValue>
      </ofd:Reference>
      <ofd:Reference FileRef="/Doc_0/Pages/Page_1.xml">
        <ofd:CheckValue>BBBB</ofd:CheckValue>
      </ofd:Reference>
    </ofd:References>
  </ofd:SignedInfo>
</ofd:Signature>"#;
        let refs = parse_references(xml);
        assert_eq!(refs.len(), 2, "应解析出 2 个 Reference，实际 {}", refs.len());
        assert_eq!(refs[0].file_ref, "/Doc_0/Document.xml");
        assert_eq!(refs[1].file_ref, "/Doc_0/Pages/Page_1.xml");
    }

    #[test]
    fn test_parse_references_default_ns() {
        // 默认命名空间（无前缀）也必须能认
        let xml = r#"<Signature xmlns="http://ns.ofd.cn/ofd">
  <References CheckMethod="1.2.156.10197.1.401">
    <Reference FileRef="/Doc_0/Document.xml">
      <CheckValue>AAAA</CheckValue>
    </Reference>
  </References>
</Signature>"#;
        let refs = parse_references(xml);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].file_ref, "/Doc_0/Document.xml");
    }

    #[test]
    fn test_reject_pkcs7_as_ses() {
        // PKCS#7 ContentInfo 的第二项是 [0]，必须被识别出来并报错
        // 最小构造：SEQUENCE { OID, [0] { ... } }
        let der = [
            0x30, 0x0F,
            0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02,
            0xA0, 0x02, 0x30, 0x00,
        ];
        let e = parse_ses_signature(&der).unwrap_err();
        assert!(
            e.contains("PKCS#7"),
            "应提示是 PKCS#7 而非 SES，实际: {e}"
        );
    }

    #[test]
    fn test_decode_oid_sm2_with_sm3() {
        // 1.2.156.10197.1.501
        let raw = [0x2A, 0x81, 0x1C, 0xCF, 0x55, 0x01, 0x83, 0x75];
        assert_eq!(decode_oid(&raw), "1.2.156.10197.1.501");
    }

    #[test]
    fn test_decode_oid_sm3() {
        // 1.2.156.10197.1.401
        let raw = [0x2A, 0x81, 0x1C, 0xCF, 0x55, 0x01, 0x83, 0x71];
        assert_eq!(decode_oid(&raw), OID_SM3);
    }
}
