//! PDF 签章验签（PKCS#7：adbe.pkcs7.sha1 / detached）。
//!
//! 校验内容：
//! 1. ByteRange 内容摘要 == eContent（adbe.pkcs7.sha1 时 eContent 即摘要）
//! 2. signedAttrs.messageDigest == 对 eContent（或内容）的摘要
//! 3. RSA PKCS#1 v1.5 / SM2 签名验签（signedAttrs 或内容）
//! 4. 签名证书有效期
//! 5. coversToEof：重新从 PDF 字节收集全部签名的 /ByteRange，判断最后一个
//!    签名的覆盖终点是否等于当前文件长度（文件尾部有没有未签字节）
//! 6. DocMDP（认证签名 / 修改检测权限）：ISO 32000-1 §12.8.2.2、ISO 32000-2 §12.8.2.2
//!
//! 说明：不做证书链信任校验（无内置信任列表），只校验签名与证书有效期。
//!
//! # 为什么必须做「尾部追加检测」与「DocMDP」
//!
//! 签名摘要只能回答「**我签过的那段字节**有没有变」。PDF 的增量更新允许在
//! 文件尾部再追加一个完整的新版本（新 xref + trailer `/Prev` 指回旧 xref），
//! 旧签名的 `ByteRange` 一个字节都没被动过，摘要照样通过 —— 但阅读器显示的是
//! 新版本的内容。所以必须另外回答两个问题：
//!
//! | 问题 | 靠什么 | 本节实现 |
//! |---|---|---|
//! | 有没有**没被任何签名罩住**的字节 | `coversToEof` / `tail_uncovered_bytes` | `coverage()` |
//! | 追加的那部分**是不是被授权**的 | DocMDP `/P` 值 | `analyze()` |
//!
//! 两个问题缺一不可：只有前者时，「合法的第二方会签」与「伪造的追加」看不出区别；
//! 只有后者时，攻击者只要不写 DocMDP 就绕过了。所以两边都判，结论取最严。

use rsa::pkcs1v15::{Signature as RsaSignature, VerifyingKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::signature::Verifier;
use sha1::{Digest, Sha1};
use sha2::Sha256;

const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
const OID_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
const OID_SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SM3: &[u8] = &[0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x83, 0x11];
/// id-ecPublicKey（SubjectPublicKeyInfo 算法标识）
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// SM2 推荐曲线 sm2p256v1：1.2.156.10197.1.301
const OID_SM2_CURVE: &[u8] = &[0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x82, 0x2d];

/// 从 `SignerInfo` 的 `signatureAlgorithm` 读出的**签名算法族**
///
/// # 为什么要按签名算法分派，而不是按摘要算法
///
/// 原实现是 `if digest_oid == SHA1/SHA256 { verify_rsa() } else if digest_oid ==
/// SM3 { verify_sm2() }` —— 用**摘要**决定**签名**怎么验，这是错的：
///
/// | 证书公钥 | 摘要 | 原实现走到 | 结果 |
/// |---|---|---|---|
/// | RSA      | SHA256 | verify_rsa | ✅ 正确 |
/// | EC(SM2)  | SM3    | verify_sm2 | ✅ 正确 |
/// | **EC(P-256)** | **SHA256** | **verify_rsa** | ❌ **报「签名无效」** |
/// | **EC(P-256)** | **SHA1**   | **verify_rsa** | ❌ **报「签名无效」** |
///
/// 后两行是真实存在的组合（ECDSA-with-SHA256 是国际通用写法，本仓库
/// `mock_data/mock_ec_cert.der` 就是 P-256 + ecdsa-with-SHA256）。
/// 拿 RSA 公钥解析器去解析 EC 公钥必然失败 → `signature_ok=false` →
/// 界面显示红色「签名无效 · 签名数据可能已被篡改」。
///
/// 这是**方向性错误**：把「我们不支持这个算法」说成了「这份文件被篡改了」。
/// 用户会去怀疑文件，而真正的问题是缺一个算法实现。
///
/// 所以改成：先读 `signatureAlgorithm`，不认识的一律 `signature_checked=false`
/// （结论降为「未知」而非「无效」），认识的再进对应验签器。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SigAlg {
    /// RSA PKCS#1 v1.5
    Rsa,
    /// SM2（GM/T 0003-2012），国密
    Sm2,
    /// ECDSA（P-256 等）—— 当前无实现，只能报「不支持」
    Ecdsa,
    /// 完全不认识
    Unknown,
}

/// id-sm2-with-sm3 / 1.2.156.10197.1.501
const OID_SM2_WITH_SM3: &[u8] = &[0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x83, 0x75];
/// ecdsa-with-SHA256 / 1.2.840.10045.4.3.2
const OID_ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
/// ecdsa-with-SHA1 / 1.2.840.10045.4.1
const OID_ECDSA_WITH_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x01];

/// 把 `signatureAlgorithm` 的 OID 归类
fn classify_sig_alg(sig_alg_oid: &[u8], digest_oid: &[u8]) -> SigAlg {
    if sig_alg_oid.is_empty() {
        // 老结构可能没写 signatureAlgorithm，退回按摘要猜（保持兼容）
        return if digest_oid == OID_SM3 {
            SigAlg::Sm2
        } else if digest_oid == OID_SHA1 || digest_oid == OID_SHA256 {
            SigAlg::Rsa
        } else {
            SigAlg::Unknown
        };
    }
    if sig_alg_oid == OID_SM2_WITH_SM3 {
        SigAlg::Sm2
    } else if sig_alg_oid == OID_ECDSA_WITH_SHA256 || sig_alg_oid == OID_ECDSA_WITH_SHA1 {
        SigAlg::Ecdsa
    } else if sig_alg_oid.starts_with(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01]) {
        // rsaEncryption / sha256WithRSAEncryption 等整个 1.2.840.113549.1.1.* 家族
        SigAlg::Rsa
    } else {
        SigAlg::Unknown
    }
}

#[derive(Default)]
pub struct VerifyOutcome {
    pub digest_ok: bool,
    pub signature_ok: bool,
    pub cert_present: bool,
    pub cert_valid_now: bool,
    /// 证书到期时间（YYYY/MM/DD HH:MM:SS，UTC）
    pub cert_not_after: Option<String>,
    /// 信任状态：trusted_chain / trusted_pinned / untrusted / incomplete / ""
    pub trust_status: String,
    /// 证书链路径（CN 列表）
    pub trust_path: Vec<String>,
    /// 是否实际完成了摘要校验（算法不支持时为 false，不能据此判"已修改"）
    pub digest_checked: bool,
    /// 是否实际完成了签名校验
    pub signature_checked: bool,
    /// 签名容器格式：cms / gm
    pub format: String,
    pub error: Option<String>,
}

/// 从 PDF 字节里读到的单条签名（/ByteRange + /Contents）
///
/// 验签时必须用**当前文件字节**重新收集这些信息，而不是信内存里章对象
/// 缓存的 `byte_range` / `pkcs7` —— 缓存可能是保存那一刻的旧值。
#[derive(Clone, Debug)]
pub struct PdfSigRecord {
    /// 签名字段名（Widget 的 /T，或签名字典自身的 /T）
    pub field_name: String,
    /// /ByteRange 四元组 [off1, len1, off2, len2]
    pub byte_range: Vec<i64>,
    /// /Contents 原始字节（PKCS#7 / 国密容器）
    pub contents: Vec<u8>,
    /// DocMDP 权限（`/Reference` 里 `/TransformMethod /DocMDP` 的 `/TransformParams /P`）
    ///
    /// `None` = 该签名**不是**认证签名（普通批准签名）。
    /// `Some(1|2|3)` = 认证签名，且该签名声明了「签完之后还允许改什么」。
    pub doc_mdp_perm: Option<i32>,
    /// 签名字典的对象号（用于和 Catalog `/Perms /DocMDP` 交叉核对）
    pub sig_obj: Option<u32>,
}

impl PdfSigRecord {
    /// 该签名的 ByteRange 覆盖到的文件位置（off2 + len2）
    pub fn covered_end(&self) -> Option<u64> {
        if self.byte_range.len() != 4 || self.byte_range.iter().any(|&v| v < 0) {
            return None;
        }
        Some((self.byte_range[2] as u64).saturating_add(self.byte_range[3] as u64))
    }
}

/// 全文件签名对文件尾的覆盖情况（coversToEof）
#[derive(Clone, Debug, Default)]
pub struct PdfCoverage {
    /// 文档中能找到合法 ByteRange 的签名条数
    pub total_signatures: usize,
    /// 所有签名 ByteRange 覆盖终点的最大值（即最后一个签名的覆盖终点）
    pub max_covered_end: u64,
    /// 最后一个签名是否正好覆盖到文件尾
    pub covers_to_eof: bool,
    /// 文件尾部未被任何签名覆盖的字节数
    pub tail_uncovered_bytes: u64,
    /// 被任一签名覆盖的字节总数（区间**并集**，不是简单求和）
    ///
    /// 与 `max_covered_end` 的区别：这是"真正被罩住的字节有多少"，
    /// 能发现「中间被挖洞」的情况（比如把某段内容挪到 `ByteRange` 之外）。
    pub covered_bytes: u64,
    /// 未被覆盖的字节数（= 文件长度 − `covered_bytes`），含尾部与中间空洞
    pub uncovered_bytes: u64,
    /// 覆盖区间是否存在空洞（中间的字节没人签）
    pub has_gap: bool,
    /// 每个签名覆盖终点的升序列表 —— 即"修订版本边界"的近似
    pub revision_ends: Vec<u64>,
}

fn resolve_pdf_obj<'a>(pdf: &'a lopdf::Document, obj: &'a lopdf::Object) -> Option<&'a lopdf::Object> {
    match obj {
        lopdf::Object::Reference(id) => pdf.get_object(*id).ok(),
        other => Some(other),
    }
}

/// 从一个签名字典读取 /ByteRange + /Contents（解析失败返回 None）
fn record_from_dict(
    pdf: &lopdf::Document,
    dict: &lopdf::Dictionary,
    fallback_name: &str,
) -> Option<PdfSigRecord> {
    let br_obj = resolve_pdf_obj(pdf, dict.get(b"ByteRange").ok()?)?;
    let arr = br_obj.as_array().ok()?;
    if arr.len() != 4 {
        return None;
    }
    let mut byte_range = Vec::with_capacity(4);
    for o in arr {
        let v = match o {
            lopdf::Object::Integer(i) => *i,
            lopdf::Object::Real(f) => *f as i64,
            _ => return None,
        };
        byte_range.push(v);
    }
    let c_obj = resolve_pdf_obj(pdf, dict.get(b"Contents").ok()?)?;
    let contents = match c_obj {
        lopdf::Object::String(b, _) => b.clone(),
        _ => return None,
    };
    let field_name = dict
        .get(b"T")
        .ok()
        .and_then(|o| resolve_pdf_obj(pdf, o))
        .and_then(|o| o.as_string().ok())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    Some(PdfSigRecord {
        field_name,
        byte_range,
        contents,
        doc_mdp_perm: read_doc_mdp_perm(pdf, dict),
        sig_obj: None,
    })
}

/// 从签名字典的 `/Reference` 里读出 DocMDP 权限值 `P`
///
/// # 标准依据
///
/// ISO 32000-1 §12.8.2.2 / ISO 32000-2 §12.8.2.2（DocMDP）+ 表 253
/// （签名引用字典 / signature reference dictionary）。认证签名必须在签名字典里
/// 带一个引用字典，形状是：
///
/// ```text
/// /Reference [ <<
///     /Type /SigRef
///     /TransformMethod /DocMDP
///     /TransformParams << /Type /TransformParams  /P 1|2|3  /V /1.2 >>
///     /DigestMethod /SHA256     ← 可选
///     /Data <被签对象的引用>    ← 认证签名时指向 Catalog
/// >> ]
/// ```
///
/// `P` 的语义（ISO 32000-2 表 254）：
///
/// | P | 含义 | 允许的追加 |
/// |---|---|---|
/// | 1 | No changes permitted | **只有** DSS/文档时间戳这类规范豁免的增量；再签一枚批准签名即判失效 |
/// | 2 | Form filling + signing | 填表单、加批准签名 |
/// | 3 | + annotations | 上面全部 + 批注 |
///
/// ⚠️ 这里**只做结构读取，不做合法性判定**（「是否第一个签名」「是否唯一」
/// 由 `analyze()` 判）。把两件事混在一起，会让「读不出 P」与「P 不合规」
/// 无法区分，而这两者的处置完全不同：前者是「没声明」，后者是「声明了但违反」。
fn read_doc_mdp_perm(pdf: &lopdf::Document, dict: &lopdf::Dictionary) -> Option<i32> {
    let refs_obj = resolve_pdf_obj(pdf, dict.get(b"Reference").ok()?)?;
    let refs = refs_obj.as_array().ok()?;

    for item in refs {
        let rd = match resolve_pdf_obj(pdf, item).and_then(|o| o.as_dict().ok()) {
            Some(d) => d,
            None => continue,
        };
        // /TransformMethod 必须是 /DocMDP（名字对象的字节形如 `DocMDP`）
        let method = rd
            .get(b"TransformMethod")
            .ok()
            .and_then(|o| resolve_pdf_obj(pdf, o))
            .and_then(|o| match o {
                lopdf::Object::Name(n) => Some(n.clone()),
                _ => None,
            });
        if method.as_deref() != Some(b"DocMDP") {
            continue;
        }
        // /TransformParams 里的 /P（缺省按 ISO 32000-1 表 254 视作 2）
        let perm = rd
            .get(b"TransformParams")
            .ok()
            .and_then(|o| resolve_pdf_obj(pdf, o))
            .and_then(|o| o.as_dict().ok())
            .and_then(|tp| tp.get(b"P").ok())
            .and_then(|o| match o {
                lopdf::Object::Integer(i) => Some(*i as i32),
                lopdf::Object::Real(f) => Some(*f as i32),
                _ => None,
            })
            .unwrap_or(2);
        return Some(perm.clamp(1, 3));
    }
    None
}


/// 从当前 PDF 字节重新收集全部签名记录
///
/// 顺序规则：
/// 1. 先按页 /Annots 顺序遍历（与 `engine::parse_signatures_from_doc` 一致），
///    读 Widget `/V` 指向的签名字典；
/// 2. 再扫描全文件里未挂在注释上的孤儿签名对象（含 /ByteRange 与 /Contents），
///    防止有人把签名对象从 /Annots 摘掉后仍留在文件里。
pub fn collect_pdf_signatures(pdf_bytes: &[u8]) -> Vec<PdfSigRecord> {
    let pdf = match lopdf::Document::load_mem(pdf_bytes) {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    let mut out: Vec<PdfSigRecord> = Vec::new();
    let mut seen: Vec<lopdf::ObjectId> = Vec::new();

    let page_ids: Vec<lopdf::ObjectId> = pdf.get_pages().into_values().collect();
    for page_id in page_ids {
        let page_obj = match pdf.get_object(page_id) {
            Ok(o) => o,
            Err(_) => continue,
        };
        let page_dict = match page_obj.as_dict() {
            Ok(d) => d,
            Err(_) => continue,
        };
        let annots_obj = match page_dict
            .get(b"Annots")
            .ok()
            .and_then(|o| resolve_pdf_obj(&pdf, o))
        {
            Some(o) => o,
            None => continue,
        };
        let annots = match annots_obj.as_array() {
            Ok(a) => a,
            Err(_) => continue,
        };
        for item in annots {
            let (annot_opt, _annot_id) = match item {
                lopdf::Object::Reference(id) => (pdf.get_object(*id).ok(), Some(*id)),
                other => (Some(other), None),
            };
            let annot_dict = match annot_opt.and_then(|o| o.as_dict().ok()) {
                Some(d) => d,
                None => continue,
            };
            let annot_name = annot_dict
                .get(b"T")
                .ok()
                .and_then(|o| resolve_pdf_obj(&pdf, o))
                .and_then(|o| o.as_string().ok())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let v_obj = match annot_dict.get(b"V").ok() {
                Some(v) => v,
                None => continue,
            };
            let (v_opt, v_id) = match v_obj {
                lopdf::Object::Reference(id) => (pdf.get_object(*id).ok(), Some(*id)),
                other => (Some(other), None),
            };
            let v_dict = match v_opt.and_then(|o| o.as_dict().ok()) {
                Some(d) => d,
                None => continue,
            };
            if let Some(id) = v_id {
                if seen.contains(&id) {
                    continue;
                }
            }
            if let Some(rec) = record_from_dict(&pdf, v_dict, &annot_name) {
                if let Some(id) = v_id {
                    seen.push(id);
                }
                let mut rec = rec;
                rec.sig_obj = v_id.map(|(n, _)| n);
                out.push(rec);
            }
        }
    }

    for (id, obj) in pdf.objects.iter() {
        if seen.contains(id) {
            continue;
        }
        let dict = match obj.as_dict() {
            Ok(d) => d,
            Err(_) => continue,
        };
        if dict.get(b"ByteRange").is_err() || dict.get(b"Contents").is_err() {
            continue;
        }
        if let Some(mut rec) = record_from_dict(&pdf, dict, "") {
            seen.push(*id);
            rec.sig_obj = Some(id.0);
            out.push(rec);
        }
    }

    out
}

/// 根据文件长度与全部签名记录，计算 coversToEof 与尾部未覆盖字节数
///
/// 口径：按覆盖终点（`ByteRange[2] + ByteRange[3]`）取最大值（即最后一个签名），
/// 它 == 文件长度才算「覆盖到文件尾」。非最后签名的终点小于文件长度是正常的
/// （后面还有续签的增量），不能据此判篡改。
///
/// # 为什么还要算「合并后的覆盖字节数」（`covered_bytes` / `has_gap`）
///
/// 只判 `max_end == len` 有一个盲区：**攻击者可以在中间挖洞**。
/// 假设原文件 1000 字节，第一个签名 `ByteRange` 是 `[0,400,600,400]`
/// （跳过 `/Contents` 那 200 字节）。攻击者再追加一个增量版本，但把新版本的
/// 对象写在**旧文件 400~600 之间原本被跳过的那段**……实际做不到（那段是文件名
/// 覆盖的 `/Contents`）。真正可行的挖洞方式是把对象写在被某签名**跳过**的区间里，
/// 而这种跳过的区间只有 `/Contents` 一处，形状固定，所以实际风险很低。
///
/// 那为什么还要算？因为「区间**并集**」是 `coversToEof` 的正确底座：
/// 判断"有没有字节没人保护"必须是集合覆盖率，而不是最大终点。
/// 两者在正常情况下等价，一旦不等价（出现空洞），就说明文件结构异常，值得报出来。
pub fn coverage(pdf_len: usize, sigs: &[PdfSigRecord]) -> PdfCoverage {
    let len = pdf_len as u64;
    let mut max_end = 0u64;
    let mut count = 0usize;
    let mut ends: Vec<u64> = Vec::new();
    // (start, end) 半开区间，用于求并集
    let mut ranges: Vec<(u64, u64)> = Vec::new();

    for s in sigs {
        if s.byte_range.len() != 4 || s.byte_range.iter().any(|&v| v < 0) {
            continue;
        }
        let (o1, l1, o2, l2) = (
            s.byte_range[0] as u64,
            s.byte_range[1] as u64,
            s.byte_range[2] as u64,
            s.byte_range[3] as u64,
        );
        // 越界的 ByteRange 不参与统计（`extract_content` 也会判它无效）
        //
        // 注意：这里**不**过滤 `o1 != 0`。`coverage()` 求的是区间并集，
        // 没从 0 开始自然就形成空洞，会被 `has_gap` / `uncovered_bytes` 抓到。
        // 在统计阶段直接丢弃，反而会少算"有人没签文件头"这件事。
        if o1.saturating_add(l1) > len || o2.saturating_add(l2) > len {
            continue;
        }
        count += 1;
        let end = o2.saturating_add(l2);
        ends.push(end);
        if end > max_end {
            max_end = end;
        }
        if l1 > 0 {
            ranges.push((o1, o1 + l1));
        }
        if l2 > 0 {
            ranges.push((o2, o2 + l2));
        }
    }

    // 求区间并集总长
    ranges.sort_unstable();
    let mut covered = 0u64;
    let mut cur: Option<(u64, u64)> = None;
    for (a, b) in ranges {
        match cur {
            None => cur = Some((a, b)),
            Some((ca, cb)) => {
                if a <= cb {
                    cur = Some((ca, cb.max(b)));
                } else {
                    covered += cb - ca;
                    cur = Some((a, b));
                }
            }
        }
    }
    if let Some((ca, cb)) = cur {
        covered += cb - ca;
    }

    let covers = count > 0 && max_end == len;
    let tail = if count == 0 || max_end >= len { 0 } else { len - max_end };
    let uncovered = len.saturating_sub(covered);
    // 正常情况下 uncovered 恰好等于「所有签名的 /Contents 区间 + 尾部」，
    // 那部分本来就该是空的。判"有空洞"只针对**中间**：
    // 只要存在某个签名覆盖范围之外的中间字节，就算 gap。这里用近似判据：
    // 并集没有从 0 连续覆盖到 max_end。
    let has_gap = count > 0 && covered < max_end;

    ends.sort_unstable();
    ends.dedup();

    PdfCoverage {
        total_signatures: count,
        max_covered_end: max_end,
        covers_to_eof: covers,
        tail_uncovered_bytes: tail,
        covered_bytes: covered,
        uncovered_bytes: uncovered,
        has_gap,
        revision_ends: ends,
    }
}

/// 数文件里有多少个 `%%EOF`（= 有多少个修订版本）
///
/// # 为什么这个指标有价值
///
/// PDF 的每一次增量更新都必须以 `%%EOF` 收尾，且新旧版本的字节都要保留。
/// 所以：
///
/// ```text
/// 修订版本数 = %%EOF 出现次数
/// 未签名的修订数 = %%EOF 次数 − 签名条数 − 1（原始文档本身那一版）
/// ```
///
/// 这个数字与 `covers_to_eof` 互补：
///
/// | 情形 | covers_to_eof | 未签名修订数 |
/// |---|---|---|
/// | 我方落 3 枚章 | true | 0 |
/// | 别人追加一个伪造增量 | false | ≥ 1 |
/// | 别人追加 + 我方未察觉（若该增量恰好被某签覆盖） | true | ≥ 1 |
///
/// 最后一行是关键：**理论上一枚签名可以既覆盖到文件尾、又不覆盖中间的某些字节**
/// （因为 `ByteRange` 由攻击者重写）。此时只看 `covers_to_eof` 会漏判，
/// 而修订数对不上会露馅。
pub fn count_revisions(pdf_bytes: &[u8]) -> usize {
    const MARK: &[u8] = b"%%EOF";
    let mut n = 0usize;
    let mut i = 0usize;
    while i + MARK.len() <= pdf_bytes.len() {
        if &pdf_bytes[i..i + MARK.len()] == MARK {
            n += 1;
            i += MARK.len();
        } else {
            i += 1;
        }
    }
    n
}

/// PDF 文档级签署状态 —— 把 coverage 与 DocMDP 合成一句可执行的结论
///
/// # `verdict` 的取值与处置
///
/// | verdict | 含义 | 该怎么做 |
/// |---|---|---|
/// | `clean` | 最后一签覆盖到文件尾，修订数与签名数自洽 | 正常 |
/// | `appended` | 尾部有未被任何签名覆盖的字节 | **判为已被修改** |
/// | `appended_denied` | 有追加，且认证签名声明 `P=1`（禁止任何改动） | **判为篡改**，比 `appended` 更重 |
/// | `appended_allowed` | 有追加，但认证签名允许 `P≥2`（填表/加签/批注） | 提示「存在授权的后续变更」，不判失效 |
/// | `revision_mismatch` | 修订数 > 签名数 + 1，存在没被签名的修订 | **判为已被修改** |
/// | `post_baseline_sign` | 流程完成（已写基线）之后又出现了新签名 | **判为已被追加签章** |
/// | `undetermined` | 文件无签名 / 解析失败 | 无法判断 |
#[derive(Clone, Debug, Default)]
pub struct PdfDocStatus {
    pub coverage: PdfCoverage,
    pub mdp: PdfMdpReport,
    /// 修订版本数（`%%EOF` 出现次数）
    pub revisions: usize,
    /// 未签名的修订版本数（`revisions − signatures − 1`，不小于 0）
    ///
    /// 已扣除「写入基线」那一次增量（见 `analyze()` 里的 `baseline_incr`）。
    pub unsigned_revisions: usize,
    /// 见上表
    pub verdict: String,
    /// 给用户看的说明（每条一句）
    pub notes: Vec<String>,
    /// 文档里是否带签署流程基线（`/Info /DianjuBaseline`）
    pub baseline_present: bool,
    /// 基线记录的签名条数（无基线时为 0）
    pub baseline_sig_count: usize,
    /// 基线比对结果（无基线时为 `None`）
    pub baseline_check: Option<crate::pdf_baseline::BaselineCheck>,
}

/// 综合判定一份 PDF 的签署完整性
///
/// 这是「PDF 侧封口」的验签端对应物：`pdf_verify::verify` 只回答单枚签名的
/// 密码学有效性，本函数回答**文档层面**「签完之后还有没有人动过」。
///
/// # 为什么还需要基线（`/Info /DianjuBaseline`）
///
/// 下面所有判据都建立在「结构不自洽」上：尾部有未覆盖字节、修订数与签名数
/// 对不上、P=1 却有追加。它们有一个共同的盲区 —— **一次合法的新签名会同时
/// 增加一个 `%%EOF` 和一个签名**，两个数同步 +1，全部自洽：
///
/// ```text
/// 两方签完：2 签 / 3 修订 / 覆盖到尾  → clean
/// 第三方在别的平台正常加章：3 签 / 4 修订 / 覆盖到尾 → 仍然 clean ✗
/// ```
///
/// 这种「事后私自加章」在密码学上毫无问题（证书真、签名有效、CA 可信），
/// 唯一的异常是**它不该出现**。而这个「该不该」只存在于业务约定里，文件
/// 本身不知道。所以必须把流程落幕时的事实固化成基线，再拿当前文件去比。
pub fn analyze(pdf_bytes: &[u8]) -> PdfDocStatus {
    let mut st = PdfDocStatus::default();
    let sigs = collect_pdf_signatures(pdf_bytes);
    let cov = coverage(pdf_bytes.len(), &sigs);
    let revs = count_revisions(pdf_bytes);

    // 读基线。**必须在算 unsigned 之前** —— 写入基线本身会追加一个修订
    // 版本（`/Info` 新版本 + `%%EOF`），如果不把这 1 个修订扣掉，
    // 每个写了基线的正常文件都会被误判 `revision_mismatch`。
    let baseline = crate::pdf_baseline::read_from_pdf(pdf_bytes);
    let baseline_incr = if baseline.is_some() { 1 } else { 0 };
    let unsigned = revs
        .saturating_sub(cov.total_signatures)
        .saturating_sub(1)
        .saturating_sub(baseline_incr);

    let mdp = analyze_mdp(pdf_bytes);

    st.coverage = cov.clone();
    st.mdp = mdp.clone();
    st.revisions = revs;
    st.unsigned_revisions = unsigned;

    if let Some(b) = &baseline {
        let chk = crate::pdf_baseline::check(b, pdf_bytes);
        st.baseline_present = true;
        st.baseline_sig_count = b.sig_count;
        st.baseline_check = Some(chk);
    }

    if cov.total_signatures == 0 {
        st.verdict = "undetermined".to_string();
        st.notes
            .push("文档中没有可解析的签名，无法判断是否被修改。".to_string());
        return st;
    }

    // ── 基线比对：签字数多出来了 → 事后追加签章（最强、最直接） ──
    //
    // 这一档必须排在最前，因为它的**语义比其它所有档都精确**：
    // 别档只能证明「结构异常」，这一档能直接指出「流程结束后多了几枚章、
    // 谁签的」。而且合法追加的签名会让下面所有结构性判据全部自洽，
    // 只有基线能拦住。
    if let Some(chk) = &st.baseline_check {
        if !chk.added.is_empty() {
            st.verdict = "post_baseline_sign".to_string();
            for n in &chk.notes {
                st.notes.push(n.clone());
            }
            st.notes.push(format!(
                "签署流程完成时记录为 {} 枚签章，当前文件有 {} 枚 —— 多出的部分是在流程结束后追加的。",
                chk.expected, chk.actual
            ));
            // 补一句「原来的章还在不在」，避免用户以为原有签名也一并失效
            if chk.missing.is_empty() && chk.anchor_intact {
                st.notes.push(
                    "原有的签章本身未被改动（摘要与签名值仍然有效），问题在于多出了不该有的签章。"
                        .to_string(),
                );
            }
            return st;
        }
        if !chk.missing.is_empty() || !chk.anchor_intact {
            // 基线里的章被动过 —— 比"多一枚章"更严重，但性质是"原有内容被改"
            st.verdict = "revision_mismatch".to_string();
            for n in &chk.notes {
                st.notes.push(n.clone());
            }
            return st;
        }
    }

    // ── 基线自身写入造成的那段尾部未覆盖 —— 必须豁免 ──
    //
    // 写入基线（`/Info` 新版本）本身是**一次增量更新**，它必然在最后一枚
    // 签名之后留下几十~几百字节未被签名覆盖。如果不豁免，每份打完基线的
    // 正常文件都会立刻被判成 `appended_allowed`（实测 +403 字节）。
    //
    // # 为什么这个豁免是安全的
    //
    // 豁免条件是三者同时成立：
    //   1. 基线存在，且比对完全通过（没有新增签名、没有丢失、锚点还在）
    //   2. `unsigned == 0` —— 即除了基线那一次增量之外，没有别的
    //      「没被任何签名固定的修订版本」
    //
    // 攻击者想利用这个豁免，只有两条路，都被堵死：
    //   · 追加内容**并**加一枚签名 → `added` 非空 → 上面已判 post_baseline_sign
    //   · 追加内容**不**加签名   → 多一个没签名的修订 → `unsigned > 0`
    //                              → 走下面的 revision_mismatch
    //
    // 所以「基线通过 + unsigned == 0」时，尾部那点字节只可能是基线自己。
    let tail_is_baseline = st.baseline_present
        && st.baseline_check.as_ref().map(|c| c.ok).unwrap_or(false)
        && unsigned == 0
        && !cov.covers_to_eof;

    // ── P=1：任何新增签名都违规，与是否覆盖到文件尾无关 ──
    //
    // 早期判据是 `!covers_to_eof && P==1`，那会漏掉「合法追加」：
    // 第三方正常加章后 `covers_to_eof == true`，条件不成立。
    // P=1 的语义是「此后不许有任何改动」，所以判据应该是
    // 「签名数 > 1 或者修订数 > 签名数 + 1」—— 即"在认证签名之后确实
    // 发生了新的增量"。
    if mdp.present && mdp.perm == Some(1) && !tail_is_baseline {
        if !cov.covers_to_eof || revs > cov.total_signatures + 1 + baseline_incr {
            st.verdict = "appended_denied".to_string();
            st.notes.push(format!(
                "认证签名声明了「不允许任何修改」(DocMDP /P 1)，但文件中存在签署之后的增量（{} 个修订 / {} 条签名{}）。",
                revs,
                cov.total_signatures,
                if cov.covers_to_eof {
                    "，虽然覆盖到了文件尾".to_string()
                } else {
                    format!("，尾部有 {} 字节未被覆盖", cov.tail_uncovered_bytes)
                }
            ));
            return st;
        }
    }

    if !cov.covers_to_eof && !tail_is_baseline {
        // 有追加但无法确定是否被授权
        st.verdict = if mdp.present && mdp.perm.map(|p| p >= 2).unwrap_or(false) {
            "appended_allowed".to_string()
        } else {
            "appended".to_string()
        };
        st.notes.push(format!(
            "最后一枚签名的 ByteRange 终点为 {}，文件长度为 {}，尾部 {} 字节未被任何签名覆盖。",
            cov.max_covered_end,
            pdf_bytes.len(),
            cov.tail_uncovered_bytes
        ));
        if mdp.present && mdp.perm.map(|p| p >= 2).unwrap_or(false) {
            st.notes.push(format!(
                "文档存在认证签名且允许后续变更 (DocMDP /P {})，追加部分可能是授权的填写/加签/批注。",
                mdp.perm.unwrap_or(2)
            ));
        } else if mdp.present {
            st.notes.push("认证签名的权限级别不明，无法确认追加内容是否被授权。".to_string());
        } else {
            st.notes
                .push("文档没有 DocMDP 认证签名，无法证明追加内容被授权。".to_string());
        }
        return st;
    }

    if tail_is_baseline {
        st.notes.push(format!(
            "尾部 {} 字节未被签名覆盖，这是写入签署流程基线时产生的增量（基线已比对一致，不含其他内容）。",
            cov.tail_uncovered_bytes
        ));
    }

    // 覆盖到文件尾 —— 再核对修订数
    if unsigned > 0 {
        st.verdict = "revision_mismatch".to_string();
        st.notes.push(format!(
            "文件包含 {} 个修订版本(%%EOF)，但只有 {} 条签名；有 {} 个修订版本没有被任何签名固定。",
            revs, cov.total_signatures, unsigned
        ));
        return st;
    }

    st.verdict = "clean".to_string();
    st.notes.push(format!(
        "最后一枚签名覆盖到文件尾，{} 个修订版本与 {} 条签名自洽。",
        revs, cov.total_signatures
    ));
    // 到这一档说明结构完全自洽。此时必须把「有没有基线」讲清楚，
    // 否则用户会以为「clean」等于「不可能被追加」—— 事实上没有基线时，
    // 一次合法追加同样会算出 clean（这正是基线要解决的盲区）。
    if st.baseline_present {
        st.notes.push(format!(
            "已核对签署流程基线：{} 枚签章，与当前文件一致，流程结束后没有新增签章。",
            st.baseline_sig_count
        ));
    } else {
        st.notes.push(
            "文档未记录签署流程基线，无法判断「流程结束后是否被追加了签章」；\
             结构上自洽，但一次合法的新签名同样会得到这个结论。"
                .to_string(),
        );
    }
    if cov.has_gap {
        st.notes.push(format!(
            "注意：签名覆盖区间内部存在 {} 字节空洞（通常是被跳过的 /Contents），请结合签名值确认。",
            cov.uncovered_bytes
        ));
    }
    if mdp.present {
        let p = mdp.perm.unwrap_or(0);
        let desc = match p {
            1 => "不允许任何修改",
            2 => "允许填写表单与继续签名",
            3 => "允许填写表单、继续签名与批注",
            _ => "未知级别",
        };
        st.notes.push(format!(
            "文档含认证签名「{}」(DocMDP /P {})：{}。",
            if mdp.field_name.is_empty() { "-" } else { &mdp.field_name },
            p,
            desc
        ));
        if !mdp.perms_linked {
            st.notes.push(
                "该认证签名未登记在 Catalog 的 /Perms /DocMDP 上，严格实现不会按认证签名处理。"
                    .to_string(),
            );
        }
    } else {
        st.notes.push(
            "文档没有 DocMDP 认证签名：签名覆盖到文件尾，但签署人没有预先声明后续允许的修改范围。"
                .to_string(),
        );
    }
    st
}

/// DocMDP 分析结果 —— 回答「文件尾那部分追加，是被授权的吗」
///
/// # 两个必须分开的事实
///
/// | 事实 | 字段 |
/// |---|---|
/// | 文档里有没有认证签名（有没有人声明过「之后允许改什么」） | `present` |
/// | 声明的是什么级别 | `perm` |
/// | `/Perms /DocMDP` 是否真的指向那条认证签名 | `perms_linked` |
/// | 认证签名是不是**第一个**签名（ISO 要求） | `is_first` |
/// | 认证签名是否**唯一**（ISO 要求最多一个） | `unique` |
///
/// 任何一个不满足，都不能把「尾部有追加」解释成「合法会签」。
#[derive(Clone, Debug, Default)]
pub struct PdfMdpReport {
    /// 文档里是否存在 DocMDP 认证签名
    pub present: bool,
    /// 认证签名的 `/P`（1/2/3）
    pub perm: Option<i32>,
    /// `Catalog /Perms << /DocMDP <sigd ref> >>` 是否指向那条认证签名
    ///
    /// 这是「文档级声明」。只有 `Signature` 上的 `/Reference` 而不写 `/Perms`，
    /// 严格实现（Acrobat）**不会**把它当认证签名。两者都要有。
    pub perms_linked: bool,
    /// 认证签名是否为第一条签名（按覆盖终点排序取最早）
    pub is_first: bool,
    /// 认证签名是否唯一
    pub unique: bool,
    /// 认证签名字段名（便于报错定位）
    pub field_name: String,
    /// `/Perms` 里写的 DocMDP 对象号（若存在）
    pub perms_sig_obj: Option<u32>,
    /// 人类可读的问题描述（空 = 没发现问题）
    pub issues: Vec<String>,
}

/// 从 Catalog 读 `/Perms << /DocMDP <ref> >>` 指向的签名字典对象号
fn read_perms_docmdp(pdf: &lopdf::Document) -> Option<lopdf::ObjectId> {
    let catalog = pdf.catalog().ok()?;
    let perms = catalog.get(b"Perms").ok()?;
    let perms = resolve_pdf_obj(pdf, perms)?;
    let perms_dict = perms.as_dict().ok()?;
    let mdp = perms_dict.get(b"DocMDP").ok()?;
    let mdp = resolve_pdf_obj(pdf, mdp)?;
    let _ = mdp.as_dict().ok()?;
    // 需要原始引用（object id），resolved 之后就拿不到了，重新取
    match perms_dict.get(b"DocMDP").ok()? {
        lopdf::Object::Reference(id) => Some(*id),
        _ => None,
    }
}

/// 分析文档的 DocMDP 状态与「尾部追加是否被授权」
///
/// # 返回的 `PdfMdpReport` 该怎么用（**不要**直接判"文档已被修改"）
///
/// 认证签名缺失**本身不等于**篡改：绝大多数业务文件（包括本引擎的产物，
/// 上线 DocMDP 之前的历史件）压根没有认证签名。所以：
///
/// - `present == false` → 只能说「没有声明修改权限」，结合 `coversToEof`
///   一起判断。若同时 `covers_to_eof == false`，那"尾部有追加且无人授权"
///   就是**实质性告警**。
/// - `present == true` 且 `perm == Some(1)` 且 `covers_to_eof == false`
///   → 追加的字节明确违反签署人声明 → **必然**是篡改或误操作。
/// - `present == true` 且 `perm >= 2` → 允许填表单/加签/批注，
///   尾部追加**可能是**合法的后续签署，不能仅凭此判失效。
///
/// 也就是说：`perm == 1 && !covers_to_eof` 是唯一能"一票判死"的组合。
pub fn analyze_mdp(pdf_bytes: &[u8]) -> PdfMdpReport {
    let mut rep = PdfMdpReport::default();
    let pdf = match lopdf::Document::load_mem(pdf_bytes) {
        Ok(p) => p,
        Err(_) => {
            rep.issues.push("PDF 解析失败，无法判定 DocMDP".to_string());
            return rep;
        }
    };

    let sigs = collect_pdf_signatures(pdf_bytes);
    let mdp_sigs: Vec<&PdfSigRecord> = sigs.iter().filter(|s| s.doc_mdp_perm.is_some()).collect();

    if mdp_sigs.is_empty() {
        // 没有认证签名 —— 不是错误，只记录「未声明」
        return rep;
    }

    rep.present = true;
    rep.unique = mdp_sigs.len() == 1;
    rep.perm = mdp_sigs[0].doc_mdp_perm;
    rep.field_name = mdp_sigs[0].field_name.clone();

    if !rep.unique {
        rep.issues.push(format!(
            "存在 {} 条带 DocMDP 的签名；ISO 32000 规定一份文档最多一个认证签名",
            mdp_sigs.len()
        ));
    }

    // 是否第一个签名：按覆盖终点最小者视为最早的一签
    let first_end = sigs
        .iter()
        .filter_map(|s| s.covered_end())
        .min()
        .unwrap_or(0);
    let mdp_end = mdp_sigs[0].covered_end().unwrap_or(0);
    rep.is_first = mdp_end == first_end;
    if !rep.is_first {
        rep.issues.push(
            "认证签名不是文档中的第一个签名（ISO 32000-2 §12.8.2.2.1：DocMDP 签名必须是第一签）"
                .to_string(),
        );
    }

    // 与 Catalog /Perms /DocMDP 交叉核对
    let perms_id = read_perms_docmdp(&pdf);
    rep.perms_sig_obj = perms_id.map(|(n, _)| n);
    rep.perms_linked = match (perms_id, mdp_sigs[0].sig_obj) {
        (Some((pn, _)), Some(mn)) => pn == mn,
        _ => false,
    };
    if !rep.perms_linked {
        rep.issues.push(
            "Catalog 的 /Perms /DocMDP 未指向该认证签名（严格实现不会把它当认证签名处理）"
                .to_string(),
        );
    }

    rep
}


fn fmt_stamp(v: i64) -> String {
    let y = v / 10_000_000_000;
    let mo = (v / 100_000_000) % 100;
    let d = (v / 1_000_000) % 100;
    let h = (v / 10_000) % 100;
    let mi = (v / 100) % 100;
    let s = v % 100;
    format!("{:04}/{:02}/{:02} {:02}:{:02}:{:02}", y, mo, d, h, mi, s)
}

#[derive(Clone, Copy)]
pub(crate) struct Tlv<'a> {
    pub tag: u8,
    pub content: &'a [u8],
}

/// 读取一个 TLV（支持 BER 不定长）
pub(crate) fn read_tlv(buf: &[u8], off: usize) -> Option<(Tlv<'_>, usize)> {
    if off + 2 > buf.len() {
        return None;
    }
    let tag = buf[off];
    let mut p = off + 1;
    if tag & 0x1f == 0x1f {
        while p < buf.len() && buf[p] & 0x80 != 0 {
            p += 1;
        }
        p += 1;
    }
    if p >= buf.len() {
        return None;
    }
    let lb = buf[p];
    p += 1;
    if lb == 0x80 {
        // 不定长：扫描到 EOC
        let start = p;
        loop {
            if p + 1 >= buf.len() {
                return None;
            }
            if buf[p] == 0 && buf[p + 1] == 0 {
                return Some((Tlv { tag, content: &buf[start..p] }, p + 2));
            }
            p = read_tlv(buf, p)?.1;
        }
    } else if lb & 0x80 != 0 {
        let n = (lb & 0x7f) as usize;
        if p + n > buf.len() {
            return None;
        }
        let len = buf[p..p + n].iter().fold(0usize, |a, &b| (a << 8) | b as usize);
        p += n;
        if p + len > buf.len() {
            return None;
        }
        Some((Tlv { tag, content: &buf[p..p + len] }, p + len))
    } else {
        let len = lb as usize;
        if p + len > buf.len() {
            return None;
        }
        Some((Tlv { tag, content: &buf[p..p + len] }, p + len))
    }
}

pub(crate) fn children(content: &[u8]) -> Vec<Tlv<'_>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off < content.len() {
        match read_tlv(content, off) {
            Some((t, n)) => {
                out.push(t);
                off = n;
            }
            None => break,
        }
    }
    out
}

/// 重新编码为 DER（长度用确定长，标签可覆盖）
pub(crate) fn to_der(t: &Tlv, tag_override: Option<u8>) -> Vec<u8> {
    let mut out = vec![tag_override.unwrap_or(t.tag)];
    let len = t.content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let mut bytes = Vec::new();
        let mut l = len;
        while l > 0 {
            bytes.push((l & 0xff) as u8);
            l >>= 8;
        }
        bytes.reverse();
        out.push(0x80 | bytes.len() as u8);
        out.extend_from_slice(&bytes);
    }
    out.extend_from_slice(t.content);
    out
}

pub(crate) fn oid_of<'a>(t: &Tlv<'a>) -> &'a [u8] {
    if t.tag == 0x06 { t.content } else { &[] }
}

fn hash(oid: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if oid == OID_SHA1 {
        let mut h = Sha1::new();
        h.update(data);
        Some(h.finalize().to_vec())
    } else if oid == OID_SHA256 {
        let mut h = Sha256::new();
        h.update(data);
        Some(h.finalize().to_vec())
    } else if oid == OID_SM3 {
        Some(crate::crypto::sm3_hash(data))
    } else {
        None
    }
}

/// 按 `/ByteRange` 从 PDF 字节里拼出被签内容
///
/// # 为什么这里**不**要求 `o2 + l2 == 文件长度`
///
/// 直觉上「最后一个签名必须覆盖到文件尾」，但本函数是**单签名**视角，
/// 它也会被用来验前面的签名 —— 此时 `o2 + l2 < len` 是**正常的多签结构**
/// （后面还有别的增量）。在这里卡等于文件长度，会把所有非末签全判成无效。
///
/// 「尾部有没有未覆盖字节」是**文档级**问题，由 `coverage()` 用全部签名的
/// 并集来回答，再由 `analyze()` 结合 DocMDP 定性。两件事分开做才正确。
///
/// 这里只做**结构合法性**检查（ISO 32000-1 §7.5.6 / 表 253 对 ByteRange 的约束）：
///   · 四元组、非负
///   · **第一段必须从 0 开始**（`o1 == 0`）—— 否则「开头那段」根本没人签，
///     攻击者可以随意改写文件头，而摘要照样通过
///   · 两段都要在文件内
///   · `o2 >= o1 + l1`（第二段必须排在第一段之后，不能反向重叠）
fn extract_content(pdf: &[u8], br: &[i64]) -> Option<Vec<u8>> {
    if br.len() < 4 || br.iter().any(|&v| v < 0) {
        return None;
    }
    let (o1, l1, o2, l2) = (br[0] as usize, br[1] as usize, br[2] as usize, br[3] as usize);
    // 第一段必须从文件开头算起，跳过的头部就是"没人签"的字节
    if o1 != 0 {
        return None;
    }
    let (a1, b1) = (o1, o1.checked_add(l1)?);
    let (a2, b2) = (o2, o2.checked_add(l2)?);
    if b1 > pdf.len() || b2 > pdf.len() {
        return None;
    }
    // 两段必须顺序不重叠：b1 <= a2
    if b1 > a2 {
        return None;
    }
    let mut out = Vec::with_capacity(l1 + l2);
    out.extend_from_slice(&pdf[a1..b1]);
    out.extend_from_slice(&pdf[a2..b2]);
    Some(out)
}

fn find_message_digest(sa: &Tlv) -> Option<Vec<u8>> {
    for attr in children(sa.content) {
        let ac = children(attr.content);
        if ac.len() >= 2 && oid_of(&ac[0]) == OID_MESSAGE_DIGEST {
            if let Some(os) = children(ac[1].content).into_iter().next() {
                if os.tag == 0x04 {
                    return Some(os.content.to_vec());
                }
            }
        }
    }
    None
}

fn norm_int(b: &[u8]) -> &[u8] {
    let mut i = 0;
    while i + 1 < b.len() && b[i] == 0 {
        i += 1;
    }
    &b[i..]
}

fn stamp(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    y * 10_000_000_000 + mo * 100_000_000 + d * 1_000_000 + h * 10_000 + mi * 100 + s
}

fn parse_time(t: &Tlv) -> Option<i64> {
    let s = std::str::from_utf8(t.content).ok()?;
    let s = s.trim_end_matches('Z');
    if t.tag == 0x17 {
        if s.len() < 12 {
            return None;
        }
        let yy: i64 = s[0..2].parse().ok()?;
        let year = if yy < 50 { 2000 + yy } else { 1900 + yy };
        Some(stamp(
            year,
            s[2..4].parse().ok()?,
            s[4..6].parse().ok()?,
            s[6..8].parse().ok()?,
            s[8..10].parse().ok()?,
            s[10..12].parse().ok()?,
        ))
    } else if t.tag == 0x18 {
        if s.len() < 14 {
            return None;
        }
        Some(stamp(
            s[0..4].parse().ok()?,
            s[4..6].parse().ok()?,
            s[6..8].parse().ok()?,
            s[8..10].parse().ok()?,
            s[10..12].parse().ok()?,
            s[12..14].parse().ok()?,
        ))
    } else {
        None
    }
}

fn now_stamp() -> i64 {
    let d = js_sys::Date::new_0();
    stamp(
        d.get_utc_full_year() as i64,
        d.get_utc_month() as i64 + 1,
        d.get_utc_date() as i64,
        d.get_utc_hours() as i64,
        d.get_utc_minutes() as i64,
        d.get_utc_seconds() as i64,
    )
}

/// 当前 UTC 时间的人可读形式（`YYYY/MM/DD HH:MM:SS`）
///
/// 基线记录时间用它。与 `fmt_stamp` 同一套打包格式，避免两处各写一份
/// 时间格式化后又对不上（历史上 OFD 侧就因为硬编码时间出过问题）。
pub(crate) fn now_utc_string() -> String {
    fmt_stamp(now_stamp())
}

/// 从一条签名 `/Contents` 原文里提取全部 DER 证书
///
/// 给基线算「签署人证书指纹」用。
///
/// # ⚠️ 必须按 ASN.1 树递归找，不能扫 `0x30 0x82` 前缀
///
/// 早先的实现是「扫到 `0x30 0x82` 就按长度跳过整块」——**根证书永远扫不到**。
/// 因为最外层就是 `30 82 <len>`（ContentInfo），它一次就跳过了整个
/// SignedData，里面的 `certificates [0]` 全被吃掉。实测后果：
/// `signer_cns` / `signer_fps` 全是空串，基线失去「谁签的」这个信息。
///
/// 正确做法是递归下降：
/// `ContentInfo → [0] → SignedData → [0] certificates → 每个 30 (Certificate)`
/// 凡是 `0x30` 开头、能 `parse_cert` 成功、且是完整的 X.509 的，收下。
///
/// 同时保留「兜底裸扫」：国密自定义容器（DJ.GMPkiLite）不是标准 CMS，
/// 证书是裸拼在字节流里的，递归走不通，此时用扁平扫描补齐。两条路并集、
/// 去重，才能同时覆盖标准 PKCS#7 与私有容器。
pub(crate) fn certs_of_contents(contents: &[u8]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();

    // ── 路线 A：按 TLV 树递归（标准 PKCS#7 / CMS）──
    //
    // 逐层枚举「完整覆盖本段的 TLV」：能 parse 成证书就收下且不再下钻；
    // 不能就进它的 content 继续找。这样 `ContentInfo → [0] → SignedData
    // → [0] certificates → Certificate` 每一层都能穿过。
    fn collect_tlv(buf: &[u8], out: &mut Vec<Vec<u8>>, depth: usize) {
        if depth > 14 || buf.len() < 4 {
            return;
        }
        let mut off = 0usize;
        while off + 2 <= buf.len() {
            match read_tlv(buf, off) {
                Some((t, next)) => {
                    let hdr = next - t.content.len() - off;
                    let der = &buf[off..next];
                    // 完整覆盖本 TLV、且能解析成证书 → 收下（不再下钻）
                    if t.tag == 0x30
                        && hdr <= 6
                        && crate::trust::parse_cert(der).is_some()
                    {
                        if !out.iter().any(|e| e.as_slice() == der) {
                            out.push(der.to_vec());
                        }
                    } else {
                        // 不是证书 → 往 content 里继续找
                        collect_tlv(t.content, out, depth + 1);
                    }
                    off = next;
                }
                None => break,
            }
        }
    }

    collect_tlv(contents, &mut out, 0);

    // ── 路线 B：兜底扁平扫（私有容器里证书是裸拼的）──
    //
    // 只在路线 A 一无所获时启用：标准 CMS 走 A 已经拿全了，再扫一遍只会
    // 重复。但国密私有容器必须走这条，否则永远拿不到签署人。
    if out.is_empty() {
        let mut i = 0usize;
        while i + 4 <= contents.len() {
            if contents[i] == 0x30 && contents[i + 1] == 0x82 {
                let ln = ((contents[i + 2] as usize) << 8) | contents[i + 3] as usize;
                if ln > 200 && ln < 8000 && i + 4 + ln <= contents.len() {
                    let der = &contents[i..i + 4 + ln];
                    if crate::trust::parse_cert(der).is_some()
                        && !out.iter().any(|e| e.as_slice() == der)
                    {
                        out.push(der.to_vec());
                    }
                    i += 4 + ln;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// 在证书集合中按序列号找到签名证书，返回 (SPKI DER, notBefore, notAfter)
fn find_cert(certs: Option<Tlv>, serial: &[u8]) -> Option<(Vec<u8>, i64, i64)> {
    let certs = certs?;
    let want = norm_int(serial);
    for cert in children(certs.content) {
        if cert.tag != 0x30 {
            continue;
        }
        let parts = children(cert.content);
        if parts.is_empty() {
            continue;
        }
        let tbs = parts[0];
        if tbs.tag != 0x30 {
            continue;
        }
        let tc = children(tbs.content);
        let mut idx = 0usize;
        if !tc.is_empty() && tc[0].tag == 0xA0 {
            idx = 1;
        }
        let serial_tlv = match tc.get(idx) {
            Some(v) => *v,
            None => continue,
        };
        if serial_tlv.tag != 0x02 || norm_int(serial_tlv.content) != want {
            continue;
        }
        let validity = match tc.get(idx + 3) {
            Some(v) => *v,
            None => continue,
        };
        let spki = match tc.get(idx + 5) {
            Some(v) => *v,
            None => continue,
        };
        let vc = children(validity.content);
        if vc.len() < 2 {
            continue;
        }
        let nb = match parse_time(&vc[0]) {
            Some(v) => v,
            None => continue,
        };
        let na = match parse_time(&vc[1]) {
            Some(v) => v,
            None => continue,
        };
        return Some((to_der(&spki, None), nb, na));
    }
    None
}

pub(crate) fn verify_rsa(spki: &[u8], msg: &[u8], sig: &[u8], digest_oid: &[u8]) -> bool {
    let key = match rsa::RsaPublicKey::from_public_key_der(spki) {
        Ok(k) => k,
        Err(_) => return false,
    };
    let signature = match RsaSignature::try_from(sig) {
        Ok(s) => s,
        Err(_) => return false,
    };
    if digest_oid == OID_SHA1 {
        VerifyingKey::<Sha1>::new(key).verify(msg, &signature).is_ok()
    } else if digest_oid == OID_SHA256 {
        VerifyingKey::<Sha256>::new(key).verify(msg, &signature).is_ok()
    } else {
        false
    }
}

/// 从证书 SubjectPublicKeyInfo 里取出 65 字节非压缩 EC 点（0x04||X||Y）
///
/// # ⚠️ 必须校验曲线 OID，不能只看长度
///
/// SM2 曲线（sm2p256v1）与 NIST P-256 的**点长度完全一样**（都是 65 字节
/// 非压缩点）。原实现只检查 `id-ecPublicKey` 和长度 65，注释里写「其内部用
/// SM2 的 curve/ID 校验」—— 但 `VerifyingKey::from_sec1_bytes` 只是把
/// 这 65 字节当 SM2 曲线上的点做**坐标范围**检查。P-256 的合法点绝大多数
/// 也落在 sm2p256v1 的素数域内，于是照样解析成功。
///
/// 后果：**拿 P-256 的公钥去验 SM2 签名**。数学上必然不成立，但不会报错，
/// 只会静默返回 `false` → 界面显示「签名无效」。
///
/// 所以这里显式要求曲线 OID == `1.2.156.10197.1.301`（sm2p256v1）。
/// 不符合就返回 None，让调用方把 `signature_checked` 置 false（「不支持」
/// 而不是「无效」）。
fn sm2_point_from_spki(spki_der: &[u8]) -> Option<Vec<u8>> {
    let (seq, _) = read_tlv(spki_der, 0)?;
    if seq.tag != 0x30 {
        return None;
    }
    let ch = children(seq.content);
    if ch.len() < 2 {
        return None;
    }
    // AlgorithmIdentifier: SEQUENCE { OID id-ecPublicKey, 曲线参数 }
    let alg = children(ch[0].content);
    if alg.is_empty() || oid_of(&alg[0]) != OID_EC_PUBLIC_KEY {
        return None;
    }
    // 曲线必须是 sm2p256v1；缺失或为其它曲线（含 P-256）一律拒绝
    let curve_ok = alg.get(1).map(|t| oid_of(t) == OID_SM2_CURVE).unwrap_or(false);
    if !curve_ok {
        return None;
    }
    let bs = ch[1];
    if bs.tag != 0x03 || bs.content.len() < 66 || bs.content[0] != 0 {
        return None;
    }
    let pt = &bs.content[1..];
    if pt.len() == 65 && pt[0] == 0x04 {
        Some(pt.to_vec())
    } else {
        None
    }
}

/// 对一份 PDF 的某个签名做验签
pub fn verify(pdf: &[u8], byte_range: &[i64], contents: &[u8]) -> VerifyOutcome {
    let content = match extract_content(pdf, byte_range) {
        Some(c) => c,
        None => {
            let mut out = VerifyOutcome::default();
            out.error = Some("ByteRange 无效".to_string());
            return out;
        }
    };
    // 先按标准 CMS 解析；失败则回退到国密自定义容器
    if let Some(out) = verify_standard(&content, contents) {
        return out;
    }
    verify_gm(&content, contents)
}

fn verify_standard(content: &[u8], contents: &[u8]) -> Option<VerifyOutcome> {
    let mut out = VerifyOutcome::default();

    let ci = read_tlv(contents, 0)?.0;
    let ci_ch = children(ci.content);
    if ci_ch.is_empty() || oid_of(&ci_ch[0]) != OID_SIGNED_DATA {
        return None;
    }
    let sd = ci_ch.iter().find(|t| t.tag == 0xA0).and_then(|t| children(t.content).into_iter().next())?;
    let sds = children(sd.content);

    // 封装内容
    let encap = sds
        .iter()
        .find(|t| t.tag == 0x30 && children(t.content).first().map(|o| oid_of(o) == OID_DATA).unwrap_or(false))
        .copied();
    let mut econtent: Option<Vec<u8>> = None;
    if let Some(e) = encap {
        for t in children(e.content) {
            if t.tag == 0xA0 {
                if let Some(os) = children(t.content).into_iter().next() {
                    if os.tag == 0x04 {
                        econtent = Some(os.content.to_vec());
                    }
                }
            }
        }
    }

    // 证书集合与 signerInfos
    let certs = sds.iter().find(|t| t.tag == 0xA0).copied();
    let sis = sds.last().copied();
    let si = sis.and_then(|s| children(s.content).into_iter().next())?;
    let sc = children(si.content);

    let mut sid_serial: &[u8] = &[];
    if let Some(sid) = sc.get(1).copied() {
        if sid.tag == 0x30 {
            if let Some(serial) = children(sid.content).last().copied() {
                if serial.tag == 0x02 {
                    sid_serial = serial.content;
                }
            }
        }
    }

    let mut digest_oid: &[u8] = &[];
    if let Some(da) = sc.get(2).copied() {
        if let Some(o) = children(da.content).first().copied() {
            digest_oid = oid_of(&o);
        }
    }

    let mut idx = 3usize;
    let mut signed_attrs: Option<Tlv> = None;
    if let Some(t) = sc.get(idx).copied() {
        if t.tag == 0xA0 {
            signed_attrs = Some(t);
            idx += 1;
        }
    }
    // signatureAlgorithm 就在签名值前面那个位置（signedAttrs 之后）
    let mut sig_alg_oid: &[u8] = &[];
    if let Some(sa) = sc.get(idx).copied() {
        if let Some(o) = children(sa.content).first().copied() {
            sig_alg_oid = oid_of(&o);
        }
    }
    let sig_value = sc.get(idx + 1).copied();

    // 摘要校验
    let range_digest = hash(digest_oid, content);
    let md_target: Vec<u8> = econtent.clone().unwrap_or_else(|| content.to_vec());
    let md_computed = hash(digest_oid, &md_target);
    let md_attr = signed_attrs.and_then(|sa| find_message_digest(&sa));

    let md_ok = match (&md_attr, &md_computed) {
        (Some(a), Some(c)) => a == c,
        _ => false,
    };
    let ec_ok = match (&econtent, &range_digest) {
        (Some(ec), Some(rd)) => rd == ec,
        (None, _) => true,
        _ => false,
    };
    out.digest_ok = md_ok && ec_ok;
    out.digest_checked = hash(digest_oid, b"").is_some();
    out.format = "cms".to_string();

    // 证书袋（叶子 + 中间证书）
    let bag: Vec<crate::trust::CertInfo> = certs
        .map(|c| {
            children(c.content)
                .into_iter()
                .filter_map(|t| crate::trust::parse_cert(&to_der(&t, None)))
                .collect()
        })
        .unwrap_or_default();
    let leaf = bag
        .iter()
        .find(|c| norm_int(&c.serial) == norm_int(sid_serial))
        .cloned();

    // 证书 + RSA 验签 + 信任链
    if let (Some(sig), Some(leaf)) = (sig_value, leaf) {
        out.cert_present = true;
        let now = now_stamp();
        out.cert_valid_now = now >= leaf.not_before && now <= leaf.not_after;
        out.cert_not_after = Some(fmt_stamp(leaf.not_after));

        let msg: Vec<u8> = match signed_attrs {
            Some(sa) => to_der(&sa, Some(0x31)),
            None => md_target.clone(),
        };
        // 按**签名算法**分派，不按摘要算法（见 `SigAlg` 的注释：按摘要分派会把
        // 「ECDSA 不支持」误报成「签名无效」，是方向性错误）。
        //
        // 三档处置的区别：
        //   Rsa / Sm2      → 有实现，真验，signature_checked = true
        //   Ecdsa / Unknown→ 无实现，signature_checked = false
        //                    UI 据此显示「未知」而不是「无效」
        let alg = classify_sig_alg(sig_alg_oid, digest_oid);
        match alg {
            SigAlg::Rsa => {
                out.signature_checked = true;
                out.signature_ok = verify_rsa(&leaf.spki_der, &msg, sig.content, digest_oid);
            }
            SigAlg::Sm2 => match sm2_point_from_spki(&leaf.spki_der) {
                Some(pubkey) => {
                    out.signature_checked = true;
                    match crate::crypto::sm2_verify_with_pubkey(&msg, sig.content, &pubkey) {
                        Ok(ok) => out.signature_ok = ok,
                        Err(e) => {
                            // 签名值本身不是合法 DER：按「签名无效」处理，但已完成校验
                            out.signature_ok = false;
                            out.error = Some(format!("SM2 签名值解析失败: {}", e));
                        }
                    }
                }
                None => {
                    // 走到了 SM2 分支但公钥不是 sm2p256v1 —— 说明签名算法与证书
                    // 曲线不匹配（比如签名写 id-sm2-with-sm3 但证书是 P-256）。
                    // 这是**结构不一致**，不是签名值错误，置 false 但保留 error。
                    out.signature_checked = false;
                    out.error =
                        Some("签名算法为 SM2，但证书公钥不是 sm2p256v1 曲线点，无法验签".to_string());
                }
            },
            SigAlg::Ecdsa => {
                out.signature_checked = false;
                out.error = Some(
                    "该签名使用 ECDSA（如 P-256），本引擎当前只支持 RSA 与 SM2，暂未实现 ECDSA 验签"
                        .to_string(),
                );
            }
            SigAlg::Unknown => {
                out.signature_checked = false;
                out.error = Some("暂不支持该签名算法（非 RSA / SM2 / ECDSA）".to_string());
            }
        }

        let (st, path) = crate::trust::evaluate(&leaf, &bag);
        out.trust_status = st;
        out.trust_path = path;
    } else {
        out.error = Some("未找到签名证书".to_string());
    }

    Some(out)
}

/// 国密自定义签名容器（DJ.GMPkiLite / GM.sm2seal）：
/// 结构不是标准 CMS，暂只做 SM3 摘要一致性校验 + 证书/信任状态提取，
/// 不据此断言"签名无效"或"文档已被修改"。
fn verify_gm(content: &[u8], contents: &[u8]) -> VerifyOutcome {
    let mut out = VerifyOutcome::default();
    out.format = "gm".to_string();
    out.digest_checked = true;
    let dg = crate::crypto::sm3_hash(content);
    out.digest_ok = contents.windows(dg.len()).any(|w| w == dg.as_slice());
    out.signature_checked = false;

    let bag = scan_certs(contents);
    if let Some(leaf) = bag.iter().find(|c| !c.is_ca).cloned() {
        out.cert_present = true;
        let now = now_stamp();
        out.cert_valid_now = now >= leaf.not_before && now <= leaf.not_after;
        out.cert_not_after = Some(fmt_stamp(leaf.not_after));
        let (st, path) = crate::trust::evaluate(&leaf, &bag);
        out.trust_status = st;
        out.trust_path = path;
    }

    out.error = Some(if out.digest_ok {
        "国密签名格式暂不支持完整验签".to_string()
    } else {
        "国密签名摘要不匹配".to_string()
    });
    out
}

/// 在自定义容器里扫描 DER 证书（0x30 0x82 长度前缀）
fn scan_certs(data: &[u8]) -> Vec<crate::trust::CertInfo> {
    let mut out: Vec<crate::trust::CertInfo> = Vec::new();
    let mut i = 0usize;
    while i + 4 <= data.len() {
        if data[i] == 0x30 && data[i + 1] == 0x82 {
            let ln = ((data[i + 2] as usize) << 8) | data[i + 3] as usize;
            if ln > 200 && ln < 8000 && i + 4 + ln <= data.len() {
                if let Some(c) = crate::trust::parse_cert(&data[i..i + 4 + ln]) {
                    if !out.iter().any(|x| x.sha256 == c.sha256) {
                        out.push(c);
                    }
                }
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    out
}
