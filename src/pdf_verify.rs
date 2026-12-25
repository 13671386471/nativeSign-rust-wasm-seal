//! PDF 签章验签（PKCS#7：adbe.pkcs7.sha1 / detached）。
//!
//! 校验内容：
//! 1. ByteRange 内容摘要 == eContent（adbe.pkcs7.sha1 时 eContent 即摘要）
//! 2. signedAttrs.messageDigest == 对 eContent（或内容）的摘要
//! 3. RSA PKCS#1 v1.5 / SM2 签名验签（signedAttrs 或内容）
//! 4. 签名证书有效期
//! 5. coversToEof：重新从 PDF 字节收集全部签名的 /ByteRange，判断最后一个
//!    签名的覆盖终点是否等于当前文件长度（文件尾部有没有未签字节）
//!
//! 说明：不做证书链信任校验（无内置信任列表），只校验签名与证书有效期。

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
#[derive(Clone, Copy, Debug, Default)]
pub struct PdfCoverage {
    /// 文档中能找到合法 ByteRange 的签名条数
    pub total_signatures: usize,
    /// 所有签名 ByteRange 覆盖终点的最大值（即最后一个签名的覆盖终点）
    pub max_covered_end: u64,
    /// 最后一个签名是否正好覆盖到文件尾
    pub covers_to_eof: bool,
    /// 文件尾部未被任何签名覆盖的字节数
    pub tail_uncovered_bytes: u64,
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
    })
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
        if let Some(rec) = record_from_dict(&pdf, dict, "") {
            seen.push(*id);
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
pub fn coverage(pdf_len: usize, sigs: &[PdfSigRecord]) -> PdfCoverage {
    let mut max_end = 0u64;
    let mut count = 0usize;
    for s in sigs {
        if let Some(end) = s.covered_end() {
            count += 1;
            if end > max_end {
                max_end = end;
            }
        }
    }
    let len = pdf_len as u64;
    let covers = count > 0 && max_end == len;
    let tail = if count == 0 || max_end >= len { 0 } else { len - max_end };
    PdfCoverage {
        total_signatures: count,
        max_covered_end: max_end,
        covers_to_eof: covers,
        tail_uncovered_bytes: tail,
    }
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

fn extract_content(pdf: &[u8], br: &[i64]) -> Option<Vec<u8>> {
    if br.len() < 4 || br.iter().any(|&v| v < 0) {
        return None;
    }
    let (o1, l1, o2, l2) = (br[0] as usize, br[1] as usize, br[2] as usize, br[3] as usize);
    let (a1, b1) = (o1, o1 + l1);
    let (a2, b2) = (o2, o2 + l2);
    if b1 > pdf.len() || b2 > pdf.len() {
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
/// SM2 曲线（sm2p256v1）与 NIST P-256 长度相同，直接按 SEC1 非压缩点交给
/// `crypto::sm2_verify_with_pubkey`（其内部用 SM2 的 curve/ID 校验）。
fn sm2_point_from_spki(spki_der: &[u8]) -> Option<Vec<u8>> {
    let (seq, _) = read_tlv(spki_der, 0)?;
    if seq.tag != 0x30 {
        return None;
    }
    let ch = children(seq.content);
    if ch.len() < 2 {
        return None;
    }
    // AlgorithmIdentifier: SEQUENCE { OID id-ecPublicKey, 参数(SM2 曲线 OID) }
    let alg = children(ch[0].content);
    if !alg.is_empty() && oid_of(&alg[0]) != OID_EC_PUBLIC_KEY {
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
        // 按摘要算法选择验签方式：
        //  - SHA-1 / SHA-256 → RSA PKCS#1 v1.5
        //  - SM3            → SM2（GM/T 0003-2012），公钥取自证书 SPKI 的 EC 点
        // 其余（如 ECDSA）暂不支持，signature_checked 保持 false（不能据此判无效）
        let rsa_supported = digest_oid == OID_SHA1 || digest_oid == OID_SHA256;
        if rsa_supported {
            out.signature_checked = true;
            out.signature_ok = verify_rsa(&leaf.spki_der, &msg, sig.content, digest_oid);
        } else if digest_oid == OID_SM3 {
            match sm2_point_from_spki(&leaf.spki_der) {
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
                    out.signature_checked = false;
                    out.error = Some("证书公钥不含 SM2 曲线点，无法验签".to_string());
                }
            }
        } else {
            out.signature_checked = false;
            out.error = Some("暂不支持该签名算法（非 RSA / SM2）".to_string());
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
