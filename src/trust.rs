//! 信任库与证书链校验。
//!
//! 支持两类信任锚：
//!  1. CA 根证书（链校验到根）
//!  2. 指定叶子证书（证书级信任，供"首次信任/固定信任"使用，与 WPS Trustworthy 类似）
//!
//! 信任库来源：
//!  - 编译期：`certs/trust/*.cer|*.crt|*.der|*.pem`（build.rs 生成 include_bytes!）
//!  - 运行期：`add_anchor_base64()`（前端/设置页导入）

use std::cell::RefCell;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::pdf_verify::{children, oid_of, read_tlv, to_der, verify_rsa, Tlv};

const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const OID_SHA1_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05];
const OID_SHA256_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];

#[derive(Clone)]
pub struct CertInfo {
    pub der: Vec<u8>,
    pub tbs_der: Vec<u8>,
    pub sig_value: Vec<u8>,
    pub sig_oid: Vec<u8>,
    pub subject_der: Vec<u8>,
    pub issuer_der: Vec<u8>,
    pub spki_der: Vec<u8>,
    pub serial: Vec<u8>,
    pub not_before: i64,
    pub not_after: i64,
    pub is_ca: bool,
    pub cn: String,
    pub issuer_cn: String,
    pub sha256: String,
}

thread_local! {
    static ANCHORS: RefCell<Vec<CertInfo>> = RefCell::new(Vec::new());
    static INITED: RefCell<bool> = RefCell::new(false);
}

include!(concat!(env!("OUT_DIR"), "/trust_anchors.rs"));

fn der_from_bytes(b: &[u8]) -> Option<Vec<u8>> {
    if b.first() == Some(&0x30) {
        return Some(b.to_vec());
    }
    let txt = std::str::from_utf8(b).ok()?;
    if txt.contains("BEGIN CERTIFICATE") {
        let body: String = txt
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect();
        return base64::engine::general_purpose::STANDARD.decode(body.trim()).ok();
    }
    None
}

fn stamp(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    y * 10_000_000_000 + mo * 100_000_000 + d * 1_000_000 + h * 10_000 + mi * 100 + s
}

fn parse_time(t: &Tlv) -> Option<i64> {
    let s = std::str::from_utf8(t.content).ok()?;
    let s = s.trim_end_matches('Z');
    if t.tag == 0x17 && s.len() >= 12 {
        let yy: i64 = s[0..2].parse().ok()?;
        let y = if yy < 50 { 2000 + yy } else { 1900 + yy };
        Some(stamp(y, s[2..4].parse().ok()?, s[4..6].parse().ok()?, s[6..8].parse().ok()?, s[8..10].parse().ok()?, s[10..12].parse().ok()?))
    } else if t.tag == 0x18 && s.len() >= 14 {
        Some(stamp(s[0..4].parse().ok()?, s[4..6].parse().ok()?, s[6..8].parse().ok()?, s[8..10].parse().ok()?, s[10..12].parse().ok()?, s[12..14].parse().ok()?))
    } else {
        None
    }
}

fn name_cn(name: &Tlv) -> String {
    for rdn in children(name.content) {
        for atv in children(rdn.content) {
            let ac = children(atv.content);
            if ac.len() >= 2 && oid_of(&ac[0]) == OID_CN {
                return String::from_utf8_lossy(ac[1].content).to_string();
            }
        }
    }
    String::new()
}

fn is_ca_cert(tbs_children: &[Tlv]) -> bool {
    // 扩展在最后的 [3] EXPLICIT 中
    for t in tbs_children {
        if t.tag != 0xA3 {
            continue;
        }
        for exts in children(t.content) {
            for ext in children(exts.content) {
                let ec = children(ext.content);
                if ec.len() >= 2 && oid_of(&ec[0]) == OID_BASIC_CONSTRAINTS {
                    let inner = ec.last().unwrap();
                    if let Some(seq) = children(inner.content).into_iter().next() {
                        if let Some(b) = children(seq.content).into_iter().find(|x| x.tag == 0x01) {
                            return b.content.first().copied().unwrap_or(0) != 0;
                        }
                    }
                }
            }
        }
    }
    false
}

pub fn parse_cert(der: &[u8]) -> Option<CertInfo> {
    let (cert, _) = read_tlv(der, 0)?;
    if cert.tag != 0x30 {
        return None;
    }
    let parts = children(cert.content);
    if parts.len() < 3 {
        return None;
    }
    let tbs = parts[0];
    let sig_alg = parts[1];
    let sig_val = parts[2];
    if sig_val.tag != 0x03 {
        return None;
    }
    let sig_oid = children(sig_alg.content).first().map(|o| oid_of(o).to_vec()).unwrap_or_default();
    let tc = children(tbs.content);
    let mut idx = 0usize;
    if !tc.is_empty() && tc[0].tag == 0xA0 {
        idx = 1;
    }
    let serial = *tc.get(idx)?;
    let issuer = *tc.get(idx + 2)?;
    let validity = *tc.get(idx + 3)?;
    let subject = *tc.get(idx + 4)?;
    let spki = *tc.get(idx + 5)?;
    let vc = children(validity.content);
    if vc.len() < 2 {
        return None;
    }
    let nb = parse_time(&vc[0])?;
    let na = parse_time(&vc[1])?;
    let sig = if sig_val.content.is_empty() { &[][..] } else { &sig_val.content[1..] };
    let mut h = Sha256::new();
    h.update(der);
    Some(CertInfo {
        der: der.to_vec(),
        tbs_der: to_der(&tbs, None),
        sig_value: sig.to_vec(),
        sig_oid,
        subject_der: to_der(&subject, None),
        issuer_der: to_der(&issuer, None),
        spki_der: to_der(&spki, None),
        serial: serial.content.to_vec(),
        not_before: nb,
        not_after: na,
        is_ca: is_ca_cert(&tc),
        cn: name_cn(&subject),
        issuer_cn: name_cn(&issuer),
        sha256: hex::encode(h.finalize()),
    })
}

const STORE_KEY: &str = "dianju_trust_anchors";

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn save_store() {
    let list: Vec<String> = ANCHORS.with(|a| {
        a.borrow()
            .iter()
            .map(|c| base64::engine::general_purpose::STANDARD.encode(&c.der))
            .collect()
    });
    if let Some(s) = storage() {
        let _ = s.set_item(STORE_KEY, &serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()));
    }
}

fn ensure_init() {
    INITED.with(|i| {
        if *i.borrow() {
            return;
        }
        *i.borrow_mut() = true;
        let mut list = Vec::new();
        for (_name, bytes) in EMBEDDED_ANCHORS.iter() {
            if let Some(der) = der_from_bytes(bytes) {
                if let Some(c) = parse_cert(&der) {
                    if !list.iter().any(|x: &CertInfo| x.sha256 == c.sha256) {
                        list.push(c);
                    }
                }
            }
        }
        // 载入运行期持久化的信任锚
        if let Some(s) = storage() {
            if let Ok(Some(txt)) = s.get_item(STORE_KEY) {
                if let Ok(arr) = serde_json::from_str::<Vec<String>>(&txt) {
                    for b in arr {
                        if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(b.trim()) {
                            if let Some(c) = parse_cert(&der) {
                                if !list.iter().any(|x: &CertInfo| x.sha256 == c.sha256) {
                                    list.push(c);
                                }
                            }
                        }
                    }
                }
            }
        }
        ANCHORS.with(|a| *a.borrow_mut() = list);
    });
}

pub fn add_der(der: &[u8]) -> bool {
    ensure_init();
    let added = match parse_cert(der) {
        Some(c) => ANCHORS.with(|a| {
            let mut v = a.borrow_mut();
            if v.iter().any(|x| x.sha256 == c.sha256) {
                false
            } else {
                v.push(c);
                true
            }
        }),
        None => false,
    };
    if added {
        save_store();
    }
    added
}

pub fn add_base64(s: &str) -> bool {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.contains("BEGIN") {
        if let Some(der) = der_from_bytes(cleaned.as_bytes()) {
            return add_der(&der);
        }
    }
    match base64::engine::general_purpose::STANDARD.decode(cleaned) {
        Ok(der) => add_der(&der),
        Err(_) => false,
    }
}

pub fn clear() {
    ensure_init();
    ANCHORS.with(|a| a.borrow_mut().clear());
    if let Some(s) = storage() {
        let _ = s.remove_item(STORE_KEY);
    }
}

pub fn count() -> usize {
    ensure_init();
    ANCHORS.with(|a| a.borrow().len())
}

pub fn list_json() -> String {
    ensure_init();
    ANCHORS.with(|a| {
        let arr: Vec<serde_json::Value> = a
            .borrow()
            .iter()
            .map(|c| {
                serde_json::json!({
                    "cn": c.cn,
                    "issuer": c.issuer_cn,
                    "is_ca": c.is_ca,
                    "not_before": c.not_before,
                    "not_after": c.not_after,
                    "sha256": c.sha256,
                })
            })
            .collect();
        serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string())
    })
}

fn digest_oid_for_sig(sig_oid: &[u8]) -> Option<Vec<u8>> {
    if sig_oid == OID_SHA1_RSA {
        Some(OID_SHA1.to_vec())
    } else if sig_oid == OID_SHA256_RSA {
        Some(OID_SHA256.to_vec())
    } else {
        None
    }
}

fn verify_cert_sig(cert: &CertInfo, issuer: &CertInfo) -> bool {
    match digest_oid_for_sig(&cert.sig_oid) {
        Some(d) => verify_rsa(&issuer.spki_der, &cert.tbs_der, &cert.sig_value, &d),
        None => false,
    }
}

/// 评估信任状态：返回 (状态, 链路径)
/// 状态：trusted_chain / trusted_pinned / untrusted / incomplete
pub fn evaluate(leaf: &CertInfo, bag: &[CertInfo]) -> (String, Vec<String>) {
    ensure_init();
    let anchors: Vec<CertInfo> = ANCHORS.with(|a| a.borrow().clone());

    // 1) 指定证书信任（固定信任）
    if anchors.iter().any(|a| a.sha256 == leaf.sha256) {
        return ("trusted_pinned".to_string(), vec![leaf.cn.clone()]);
    }

    // 2) 链校验
    let mut cur = leaf.clone();
    let mut path = vec![cur.cn.clone()];
    for _ in 0..8 {
        if cur.subject_der == cur.issuer_der {
            return (
                if anchors.iter().any(|a| a.sha256 == cur.sha256) {
                    "trusted_chain".to_string()
                } else {
                    "incomplete".to_string()
                },
                path,
            );
        }
        let issuer = bag
            .iter()
            .chain(anchors.iter())
            .find(|c| c.subject_der == cur.issuer_der)
            .cloned();
        let issuer = match issuer {
            Some(i) => i,
            None => return ("incomplete".to_string(), path),
        };
        if !verify_cert_sig(&cur, &issuer) {
            return ("untrusted".to_string(), path);
        }
        if cur.subject_der != cur.issuer_der && !issuer.is_ca {
            // 签发者不是 CA（除非自签根）
            return ("untrusted".to_string(), path);
        }
        path.push(issuer.cn.clone());
        if anchors.iter().any(|a| a.sha256 == issuer.sha256) {
            return ("trusted_chain".to_string(), path);
        }
        cur = issuer;
    }
    ("incomplete".to_string(), path)
}
