//! PKCS#7/CMS SignedData 结构 (RFC 2315 / RFC 5652)
//!
//! 用于将 SES_Signature 包装为 PDF 签名所需的 PKCS#7 格式
//!
//! ```text
//! ContentInfo ::= SEQUENCE {
//!     contentType  OBJECT IDENTIFIER,   -- 1.2.840.113549.1.7.2 (signedData)
//!     content      [0] EXPLICIT ANY     -- SignedData
//! }
//!
//! SignedData ::= SEQUENCE {
//!     version            INTEGER,                   -- 1
//!     digestAlgorithms   SET OF AlgorithmIdentifier,
//!     encapContentInfo   EncapsulatedContentInfo,
//!     certificates       [0] IMPLICIT SET OF Certificate OPTIONAL,
//!     signerInfos        SET OF SignerInfo
//! }
//!
//! EncapsulatedContentInfo ::= SEQUENCE {
//!     eContentType  OBJECT IDENTIFIER,
//!     eContent      [0] EXPLICIT OCTET STRING OPTIONAL   -- SES_Signature DER
//! }
//!
//! SignerInfo ::= SEQUENCE {
//!     version                  INTEGER,                  -- 1
//!     sid                      SignerIdentifier,         -- IssuerAndSerialNumber
//!     digestAlgorithm          AlgorithmIdentifier,
//!     authenticatedAttributes  [0] IMPLICIT SET OF Attribute OPTIONAL,
//!     digestEncryptionAlgorithm AlgorithmIdentifier,
//!     encryptedDigest          OCTET STRING,             -- 签名值
//!     unauthenticatedAttributes [1] IMPLICIT SET OF Attribute OPTIONAL
//! }
//!
//! IssuerAndSerialNumber ::= SEQUENCE {
//!     issuer       Name,
//!     serialNumber CertificateSerialNumber
//! }
//!
//! Attribute ::= SEQUENCE {
//!     attrType  OBJECT IDENTIFIER,
//!     attrValues SET OF ANY
//! }
//! ```

use crate::der;
use crate::ses::SealAlgorithm;

// ============================================================
// AlgorithmIdentifier 编码
// ============================================================

/// 编码 AlgorithmIdentifier (OID + NULL 参数)
fn algo_id(oid_str: &str) -> Vec<u8> {
    der::algorithm_identifier(oid_str)
}

// ============================================================
// IssuerAndSerialNumber 编码 (简化版)
// ============================================================

/// 从证书 DER 中提取 IssuerAndSerialNumber
///
/// 简化实现: 扫描 DER 找到 Issuer 和 SerialNumber
/// 生产环境应使用完整的 X.509 解析器
fn extract_issuer_and_serial(cert_der: &[u8]) -> (Vec<u8>, Vec<u8>) {
    // X.509 Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
    // TBSCertificate ::= SEQUENCE { version [0], serialNumber INTEGER, signature, issuer Name, ... }
    //
    // 我们需要:
    // 1. serialNumber: 在 TBSCertificate 中的第二个字段 (跳过 version [0])
    // 2. issuer: 在 TBSCertificate 中的第四个字段

    // 简化: 直接从 DER 中定位 serialNumber 和 issuer
    // 跳过外层 SEQUENCE
    let (_, inner) = match der_decode_tlv(cert_der) {
        Some(v) => v,
        None => return (vec![], vec![]),
    };

    // 跳过 TBSCertificate SEQUENCE
    let (_, tbs) = match der_decode_tlv(&inner) {
        Some(v) => v,
        None => return (vec![], vec![]),
    };

    let mut pos = 0;

    // 跳过 version [0] EXPLICIT (如果存在)
    if pos < tbs.len() && tbs[pos] == 0xA0 {
        let (_, version_val) = der_decode_tlv(&tbs[pos..]).unwrap();
        pos += tlv_len(0xA0, &version_val);
    }

    // 读取 serialNumber (INTEGER)
    if pos < tbs.len() && tbs[pos] == 0x02 {
        let (sn_len, sn_val) = der_decode_tlv(&tbs[pos..]).unwrap();
        let serial_der = tbs[pos..pos + sn_len].to_vec();
        pos += sn_len;

        // 跳过 signature (AlgorithmIdentifier SEQUENCE)
        if pos < tbs.len() && tbs[pos] == 0x30 {
            let (sig_len, _) = der_decode_tlv(&tbs[pos..]).unwrap();
            pos += sig_len;
        }

        // 读取 issuer (Name = SEQUENCE)
        if pos < tbs.len() && tbs[pos] == 0x30 {
            let issuer_len = der_decode_tlv(&tbs[pos..]).unwrap().0;
            let issuer_der = tbs[pos..pos + issuer_len].to_vec();
            return (issuer_der, serial_der);
        }
    }

    (vec![], vec![])
}

/// 简单 DER TLV 解码: 返回 (总长度, 值)
fn der_decode_tlv(data: &[u8]) -> Option<(usize, Vec<u8>)> {
    if data.len() < 2 {
        return None;
    }
    let _tag = data[0];
    let len_byte = data[1];
    let (header_len, content_len) = if len_byte < 0x80 {
        (2, len_byte as usize)
    } else {
        let num_bytes = (len_byte & 0x7F) as usize;
        if data.len() < 2 + num_bytes {
            return None;
        }
        let mut len = 0usize;
        for i in 0..num_bytes {
            len = (len << 8) | data[2 + i] as usize;
        }
        (2 + num_bytes, len)
    };
    let total = header_len + content_len;
    if data.len() < total {
        return None;
    }
    Some((total, data[header_len..total].to_vec()))
}

/// 计算 TLV 长度 (给定 tag 和 value)
fn tlv_len(_tag: u8, value: &[u8]) -> usize {
    let header = if value.len() < 0x80 {
        2
    } else {
        let mut n = value.len();
        let mut count = 0;
        while n > 0 {
            count += 1;
            n >>= 8;
        }
        2 + count
    };
    header + value.len()
}

// ============================================================
// SignerInfo 编码
// ============================================================

/// 构建 SignerInfo
///
/// # 参数
/// - `algorithm`: 签章算法
/// - `cert_der`: 证书 DER (用于提取 IssuerAndSerialNumber)
/// - `doc_hash`: 文档摘要值
/// - `ses_signature_der`: SES_Signature 的 DER (作为 encapsulated content)
/// - `encrypted_digest`: 签名值 (对 authenticatedAttributes 的签名)
fn build_signer_info(
    algorithm: SealAlgorithm,
    cert_der: &[u8],
    doc_hash: &[u8],
    sign_time: (u32, u32, u32, u32, u32, u32),
    encrypted_digest: &[u8],
    content_type_oid: &str,
) -> Vec<u8> {
    let (issuer_der, serial_der) = extract_issuer_and_serial(cert_der);

    // IssuerAndSerialNumber
    let sid = der::sequence(&[issuer_der, serial_der]);

    // authenticatedAttributes [0] IMPLICIT SET
    // 包含: contentType, messageDigest, signingTime
    //
    // ## contentType 必须与 encapContentInfo.eContentType 一致（RFC 5652 §5.3）
    //
    // 原先这里写死 `SES_DATA_TYPE`（1.2.156.10197.6.1.4.1），而 PDF 的
    // `/SubFilter adbe.pkcs7.detached` 要求 eContentType = `id-data`
    // （1.2.840.113549.1.7.1）。两者不一致时 Acrobat / Foxit 会直接
    // 判定签名结构非法，连摘要都不算。
    let content_type_attr = der::sequence(&[
        der::oid(der::oids::CONTENT_TYPE),
        der::set(&[der::oid(content_type_oid)]),
    ]);

    let message_digest_attr = der::sequence(&[
        der::oid(der::oids::MESSAGE_DIGEST),
        der::set(&[der::octet_string(doc_hash)]),
    ]);

    let signing_time_attr = der::sequence(&[
        der::oid(der::oids::SIGNING_TIME),
        der::set(&[der::utc_time(
            sign_time.0, sign_time.1, sign_time.2,
            sign_time.3, sign_time.4, sign_time.5,
        )]),
    ]);

    let auth_attrs = der::context_implicit_constructed(0, &[
        content_type_attr,
        message_digest_attr,
        signing_time_attr,
    ]);

    der::sequence(&[
        // version
        der::integer(1),
        // sid: IssuerAndSerialNumber
        sid,
        // digestAlgorithm
        algo_id(algorithm.digest_oid()),
        // authenticatedAttributes [0] IMPLICIT
        auth_attrs,
        // digestEncryptionAlgorithm (签名算法)
        algo_id(algorithm.signature_oid()),
        // encryptedDigest
        der::octet_string(encrypted_digest),
    ])
}

// ============================================================
// SignedData 编码
// ============================================================

/// 构建 PKCS#7 SignedData 并包装在 ContentInfo 中
///
/// 这是写入 PDF /Contents 的完整签名值
///
/// # 参数
/// - `algorithm`: 签章算法
/// - `cert_der`: 签名证书 DER
/// - `ses_signature_der`: SES_Signature 的 DER 编码
///   - `detached = false` 时作为 encapsulated content 写入 eContent
///   - `detached = true`  **忽略**（分离式签名不携带内容）
/// - `doc_hash`: 文档摘要值
/// - `sign_time`: 签名时间
/// - `encrypted_digest`: 对 authenticatedAttributes 的签名值
/// - `detached`: 是否分离式（PDF `adbe.pkcs7.detached` 必须为 true）
///
/// # 返回
/// ContentInfo(包含 SignedData) 的 DER 编码
pub fn build_pkcs7_signed_data(
    algorithm: SealAlgorithm,
    cert_der: &[u8],
    ses_signature_der: &[u8],
    doc_hash: &[u8],
    sign_time: (u32, u32, u32, u32, u32, u32),
    encrypted_digest: &[u8],
    detached: bool,
) -> Vec<u8> {
    // ## 分离式签名不能带 eContent
    //
    // `adbe.pkcs7.detached` 的语义是「签名值与被签内容分离存放」：
    // 内容在 PDF 的 ByteRange 里，`/Contents` 只放 SignedData 骨架。
    // 验签器（Acrobat / Foxit / pdfsig）看到 eContent 会**优先拿它当被签内容**
    // 去算摘要，得到 SM3(SES_Signature) 而不是 SM3(ByteRange)，
    // 与 signedAttrs.messageDigest 不符 → 直接报「文档已被修改」。
    //
    // 原先 `build_mock_pkcs7` 无条件塞 eContent，就是这个 bug。
    let econtent_type = if detached {
        der::oids::PKCS7_DATA
    } else {
        der::oids::SES_DATA_TYPE
    };

    // digestAlgorithms SET
    let digest_algos = der::set(&[algo_id(algorithm.digest_oid())]);

    // EncapsulatedContentInfo
    let encap_content = if detached {
        // 只有 eContentType，没有 eContent（RFC 5652 §5.2）
        der::sequence(&[der::oid(econtent_type)])
    } else {
        der::sequence(&[
            // eContentType: SES 数据类型
            der::oid(econtent_type),
            // eContent [0] EXPLICIT OCTET STRING (包含 SES_Signature DER)
            der::context_explicit(0, &der::octet_string(ses_signature_der)),
        ])
    };

    // certificates [0] IMPLICIT SET OF Certificate
    let certs = der::context_implicit_constructed(0, &[cert_der.to_vec()]);

    // SignerInfo
    let signer_info = build_signer_info(
        algorithm,
        cert_der,
        doc_hash,
        sign_time,
        encrypted_digest,
        econtent_type,
    );

    let signer_infos = der::set(&[signer_info]);

    // SignedData SEQUENCE
    let signed_data = der::sequence(&[
        // version
        der::integer(1),
        // digestAlgorithms
        digest_algos,
        // encapContentInfo
        encap_content,
        // certificates [0]
        certs,
        // signerInfos
        signer_infos,
    ]);

    // ContentInfo
    der::sequence(&[
        // contentType: signedData
        der::oid(der::oids::PKCS7_SIGNED_DATA),
        // content [0] EXPLICIT
        der::context_explicit(0, &signed_data),
    ])
}

/// 构建 MOCK PKCS#7 SignedData
///
/// 使用 MOCK 签名值, 自动构建完整的 PKCS#7 结构
///
/// # 参数
/// - `algorithm`: 签章算法
/// - `ses_signature_der`: SES_Signature 的 DER 编码
/// - `doc_hash`: 文档摘要值
/// - `sign_time`: 签名时间
///
/// # 返回
/// ContentInfo(包含 SignedData) 的 DER 编码
///
/// 保留「非分离式 + SES 内容类型」的旧行为，供 OFD 使用
/// （OFD 的 `<ofd:SignedValue>` 允许承载 SES 签章数据）。
/// **PDF 请改用 [`build_detached_pkcs7`]**。
pub fn build_mock_pkcs7(
    algorithm: SealAlgorithm,
    ses_signature_der: &[u8],
    doc_hash: &[u8],
    sign_time: (u32, u32, u32, u32, u32, u32),
) -> Vec<u8> {
    build_pkcs7_with_mode(
        algorithm,
        ses_signature_der,
        doc_hash,
        sign_time,
        false,
    )
}

/// 构建 **分离式**（detached）PKCS#7 —— PDF `/SubFilter adbe.pkcs7.detached` 专用
///
/// 与 [`build_mock_pkcs7`] 的两点差别，都是 PDF 验签能否通过的前提：
/// 1. **不带 eContent**：被签内容在 PDF 的 ByteRange 里，不在签名容器内
/// 2. **eContentType = id-data**（1.2.840.113549.1.7.1），与 `SubFilter` 声明一致
///
/// 若沿用非分离式结构，Acrobat / Foxit / pdfsig 会拿 eContent 当被签内容算摘要，
/// 与 `signedAttrs.messageDigest`（基于 ByteRange）必然不符 → 报「文档已被修改」。
pub fn build_detached_pkcs7(
    algorithm: SealAlgorithm,
    doc_hash: &[u8],
    sign_time: (u32, u32, u32, u32, u32, u32),
) -> Vec<u8> {
    // detached 模式下 ses_signature_der 用不到，传空切片
    build_pkcs7_with_mode(algorithm, &[], doc_hash, sign_time, true)
}

fn build_pkcs7_with_mode(
    algorithm: SealAlgorithm,
    ses_signature_der: &[u8],
    doc_hash: &[u8],
    sign_time: (u32, u32, u32, u32, u32, u32),
    detached: bool,
) -> Vec<u8> {
    let cert_der = crate::ses::cert_der_resolved(algorithm);

    // 构建 authenticatedAttributes 并计算其摘要
    let content_type_oid = if detached {
        der::oids::PKCS7_DATA
    } else {
        der::oids::SES_DATA_TYPE
    };

    let content_type_attr = der::sequence(&[
        der::oid(der::oids::CONTENT_TYPE),
        der::set(&[der::oid(content_type_oid)]),
    ]);
    let message_digest_attr = der::sequence(&[
        der::oid(der::oids::MESSAGE_DIGEST),
        der::set(&[der::octet_string(doc_hash)]),
    ]);
    let signing_time_attr = der::sequence(&[
        der::oid(der::oids::SIGNING_TIME),
        der::set(&[der::utc_time(
            sign_time.0, sign_time.1, sign_time.2,
            sign_time.3, sign_time.4, sign_time.5,
        )]),
    ]);

    // authenticatedAttributes 需要作为 SET 编码后再签名
    // 注意: 在 IMPLICIT [0] 标签下, SET 的 tag 被替换为 0xA0
    // 但签名/验签时, 必须使用原始 SET tag (0x31) —— RFC 5652 §5.4 明确规定。
    let auth_attrs_set = der::set(&[
        content_type_attr.clone(),
        message_digest_attr.clone(),
        signing_time_attr.clone(),
    ]);

    // ## ⚠️ 两条铁律（2026-12-23 修）
    //
    // ### 铁律 1：SM2 —— 传**原始数据**，不能传摘要
    //
    // `crypto::sm2_sign` 内部（RustCrypto `SigningKey::try_sign_with_rng`）
    // 会调用 `hash_msg()` = **SM3(Z_A || 传入数据)**，这是 GM/T 0003 规定的
    // SM2 签名预处理。若外部先算 `sm3_hash(attrs)` 再传进去，实际算的是
    // SM3(Z_A || SM3(attrs)) —— **双层哈希**，与标准验签端对不上。
    //
    // ### 铁律 2：RSA —— 同样传**原始数据**（本条 2026-12-23 16:00 补修）
    //
    // 早先这里写的是 `rsa_sign(&sha256(&auth_attrs_set))`，理由是
    // "PKCS#1 v1.5 的 DigestInfo 要求传摘要"。**这个判断是错的**：
    // `crypto::rsa_sign` 内部自己做 `sha256(data)` 再包 DigestInfo
    // （见 crypto.rs `RsaPrivateKey::sign(Pkcs1v15Sign::new::<Sha256>(), &digest)`），
    // 语义是「传原文」。外部再哈希一次就成了 sha256(sha256(attrs))。
    //
    // 而验签端 `VerifyingKey::<Sha256>::verify(msg, sig)` 算的是 sha256(msg)，
    // 两边必然不符 → PDF 签完立刻报「签名验证失败，可能已被篡改」。
    //
    // 上轮只修了 SM2 分支、把 RSA 判为"保持原样"，是个误判，本次一并修正。
    let encrypted_digest = match algorithm {
        SealAlgorithm::Sm2 => crate::crypto::sm2_sign(
            &auth_attrs_set,
            &crate::ses::privkey_der_resolved(algorithm),
        )
        .unwrap_or_default(),
        SealAlgorithm::Rsa => crate::crypto::rsa_sign(&auth_attrs_set).unwrap_or_default(),
    };

    build_pkcs7_signed_data(
        algorithm,
        &cert_der,
        ses_signature_der,
        doc_hash,
        sign_time,
        &encrypted_digest,
        detached,
    )
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ses::{SesParams, build_mock_ses_signature};
    use crate::crypto;

    #[test]
    fn test_build_pkcs7() {
        let params = SesParams::default();
        let doc_data = b"test document data";
        let doc_hash = crypto::sm3_hash(doc_data);

        let ses_sig = build_mock_ses_signature(&params, doc_data);
        let pkcs7 = build_mock_pkcs7(
            params.algorithm,
            &ses_sig,
            &doc_hash,
            params.sign_time,
        );

        assert!(!pkcs7.is_empty());
        assert_eq!(pkcs7[0], 0x30); // SEQUENCE
        println!("PKCS#7 DER size: {} bytes", pkcs7.len());
    }

    #[test]
    fn test_extract_issuer_serial() {
        let cert = SealAlgorithm::Sm2.cert_der();
        let (issuer, serial) = extract_issuer_and_serial(cert);
        assert!(!issuer.is_empty(), "issuer should not be empty");
        assert!(!serial.is_empty(), "serial should not be empty");
        assert_eq!(issuer[0], 0x30); // SEQUENCE (Name)
        assert_eq!(serial[0], 0x02); // INTEGER
    }
}
