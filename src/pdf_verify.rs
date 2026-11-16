//! PDF 签章验签（PKCS#7：adbe.pkcs7.sha1 / detached）。
//!
//! 校验内容：
//! 1. ByteRange 内容摘要 == eContent（adbe.pkcs7.sha1 时 eContent 即摘要）
//! 2. signedAttrs.messageDigest == 对 eContent（或内容）的摘要
//! 3. RSA PKCS#1 v1.5 验签（signedAttrs 或内容）
//! 4. 签名证书有效期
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

#[derive(Default)]
pub struct VerifyOutcome {
    pub digest_ok: bool,
    pub signature_ok: bool,
    pub cert_present: bool,
    pub cert_valid_now: bool,
    /// 证书到期时间（YYYY/MM/DD HH:MM:SS，UTC）
    pub cert_not_after: Option<String>,
    pub error: Option<String>,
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
struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
}

/// 读取一个 TLV（支持 BER 不定长）
fn read_tlv(buf: &[u8], off: usize) -> Option<(Tlv<'_>, usize)> {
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

fn children(content: &[u8]) -> Vec<Tlv<'_>> {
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
fn to_der(t: &Tlv, tag_override: Option<u8>) -> Vec<u8> {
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

fn oid_of<'a>(t: &Tlv<'a>) -> &'a [u8] {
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

fn verify_rsa(spki: &[u8], msg: &[u8], sig: &[u8], digest_oid: &[u8]) -> bool {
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

/// 对一份 PDF 的某个签名做验签
pub fn verify(pdf: &[u8], byte_range: &[i64], contents: &[u8]) -> VerifyOutcome {
    let mut out = VerifyOutcome::default();

    let content = match extract_content(pdf, byte_range) {
        Some(c) => c,
        None => {
            out.error = Some("ByteRange 无效".to_string());
            return out;
        }
    };

    let ci = match read_tlv(contents, 0) {
        Some((t, _)) => t,
        None => {
            out.error = Some("签名数据解析失败".to_string());
            return out;
        }
    };
    let ci_ch = children(ci.content);
    if ci_ch.is_empty() || oid_of(&ci_ch[0]) != OID_SIGNED_DATA {
        out.error = Some("不是 PKCS#7 SignedData".to_string());
        return out;
    }
    let sd = match ci_ch.iter().find(|t| t.tag == 0xA0).and_then(|t| children(t.content).into_iter().next()) {
        Some(v) => v,
        None => {
            out.error = Some("缺少 SignedData".to_string());
            return out;
        }
    };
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
    let si = match sis.and_then(|s| children(s.content).into_iter().next()) {
        Some(v) => v,
        None => {
            out.error = Some("缺少 SignerInfo".to_string());
            return out;
        }
    };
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
    let range_digest = hash(digest_oid, &content);
    let md_target: Vec<u8> = econtent.clone().unwrap_or_else(|| content.clone());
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

    // 证书 + RSA 验签
    if let (Some(sig), Some((spki, nb, na))) = (sig_value, find_cert(certs, sid_serial)) {
        out.cert_present = true;
        let now = now_stamp();
        out.cert_valid_now = now >= nb && now <= na;
        out.cert_not_after = Some(fmt_stamp(na));

        let msg: Vec<u8> = match signed_attrs {
            Some(sa) => to_der(&sa, Some(0x31)),
            None => md_target.clone(),
        };
        out.signature_ok = verify_rsa(&spki, &msg, sig.content, digest_oid);
    } else {
        out.error = Some("未找到签名证书".to_string());
    }

    out
}
