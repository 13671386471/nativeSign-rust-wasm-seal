#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
verify_ses_openssl.py — 独立复验 `SignedValue.dat` 的 SES_Signature 结构 + SM2 签名

## 为什么需要这个工具

`tools/verify_ofd_sign_xml.py` 只核对 **XML 结构**是否符合 GB/T 33190，
不碰 `SignedValue.dat`。而 `SignedValue.dat` 才是签名值的载体：
它必须是 `GM/T 0031-2014` 定义的 `SES_Signature`（`GM/T 0099-2020` 7.2.2
要求 `Type="Seal"` 时遵循 GB/T 38540），**不是 PKCS#7 ContentInfo**。

本工具做三件事，全部**不依赖 Rust 侧任何代码**（手写 DER 解析 + OpenSSL）：

  1. 逐层解析 `SES_Signature`，核对 V4 结构的每个字段（类型 + 值）
  2. 用 OpenSSL 对 **TBS_Sign** 验 `SES_Signature.signData` 的 SM2 签名
  3. 用 OpenSSL 对 **esealInfo** 验 `SESeal.signData` 的 SM2 签名

## 结构对照（`GM/T 0031` V4）

```
SES_Signature ::= SEQUENCE {
    tbsSign             TBS_Sign,
    certificate         OCTET STRING,          -- 签名者证书 DER
    signatureAlgorithm  OBJECT IDENTIFIER,     -- SM2-with-SM3 1.2.156.10197.1.501
    signData            BIT STRING             -- 对 tbsSign 的签名
}

TBS_Sign ::= SEQUENCE {
    version       INTEGER(4),
    eseal         SESeal,
    timeInfo      GeneralizedTime,
    dataHash      BIT STRING,                  -- 被签内容摘要
    propertyInfo  IA5String                    -- 签名描述文件包内路径
}

SESeal ::= SEQUENCE {
    esealInfo          SES_Seal_Info,
    cert               OCTET STRING,
    signatureAlgorithm OBJECT IDENTIFIER,
    signData           BIT STRING              -- 对 esealInfo 的签名
}

SES_Seal_Info ::= SEQUENCE {
    header    SES_Header,                      -- { id="ES", version=4, vid }
    esID      IA5String,
    property  SES_ESPropertyInfo,
    picture   SES_ESPictrueInfo
}
```

## SM2 验签必须带 `distid`

SM2 签的是 `SM3(Z ‖ M)` 而非 `SM3(M)`，`Z` 依赖用户标识（默认
`1234567812345678`）。OpenSSL 默认不算 Z，不传 `-sigopt distid:` 必然失败，
这是最容易误判成「签名算法实现错」的坑。

用法：
  python tools/verify_ses_openssl.py <file.ofd | SignedValue.dat>
"""

import hashlib
import os
import subprocess
import sys
import tempfile
import zipfile

# ---------------------------------------------------------------------------
# DER 基础解析（手写，不复用项目内任何实现）
# ---------------------------------------------------------------------------

TAG_NAMES = {
    0x30: "SEQUENCE",
    0x31: "SET",
    0x02: "INTEGER",
    0x03: "BIT STRING",
    0x04: "OCTET STRING",
    0x05: "NULL",
    0x06: "OID",
    0x0C: "UTF8String",
    0x13: "PrintableString",
    0x16: "IA5String",
    0x17: "UTCTime",
    0x18: "GeneralizedTime",
}


def tlv(buf, pos):
    """解析一个 TLV，返回 tag/content_start/length/total/offset。"""
    if pos >= len(buf):
        raise ValueError("TLV 越界 @%d" % pos)
    tag = buf[pos]
    # 高标签号（tag number 31）本项目不会出现，直接拒绝
    if (tag & 0x1F) == 0x1F:
        raise ValueError("不支持多字节 tag @%d" % pos)
    first = buf[pos + 1]
    if first < 0x80:
        length, hdr = first, 2
    elif first == 0x81:
        length, hdr = buf[pos + 2], 3
    elif first == 0x82:
        length, hdr = (buf[pos + 2] << 8) | buf[pos + 3], 4
    elif first == 0x83:
        length, hdr = (buf[pos + 2] << 16) | (buf[pos + 3] << 8) | buf[pos + 4], 5
    elif first == 0x84:
        length, hdr = (
            (buf[pos + 2] << 24) | (buf[pos + 3] << 16) | (buf[pos + 4] << 8) | buf[pos + 5],
            6,
        )
    else:
        raise ValueError("不支持的 DER 长度编码 @%d: 0x%02x" % (pos, first))
    return {
        "tag": tag,
        "content_start": pos + hdr,
        "length": length,
        "total": hdr + length,
        "offset": pos,
        "header_len": hdr,
    }


def walk(buf, start, end):
    """顺序遍历同级 TLV。total<=0 时立即中断，避免死循环。"""
    pos = start
    while pos < end:
        t = tlv(buf, pos)
        if t["total"] <= 0:
            break
        yield t
        pos += t["total"]


def der_bytes(buf, t):
    """取整个 TLV（含头部）的字节。"""
    return buf[t["offset"]: t["offset"] + t["total"]]


def content(buf, t):
    """取 content 字节（不含头部）。"""
    return buf[t["content_start"]: t["content_start"] + t["length"]]


def tag_name(tag):
    base = tag & 0xE0
    if base == 0xA0:
        return "[%d] constructed" % (tag & 0x1F)
    if base == 0x80:
        return "[%d] primitive" % (tag & 0x1F)
    return TAG_NAMES.get(tag, "0x%02x" % tag)


def decode_oid(raw):
    """OID DER 内容 → 点分字符串。"""
    if not raw:
        return ""
    first = raw[0]
    parts = [str(first // 40), str(first % 40)]
    val = 0
    for b in raw[1:]:
        val = (val << 7) | (b & 0x7F)
        if not (b & 0x80):
            parts.append(str(val))
            val = 0
    return ".".join(parts)


def decode_int(raw):
    return int.from_bytes(raw, "big", signed=True) if raw else 0


def find_children(buf, t):
    """取 constructed TLV 的直接子项列表。"""
    return list(walk(buf, t["content_start"], t["content_start"] + t["length"]))


# ---------------------------------------------------------------------------
# SES_Signature 解析
# ---------------------------------------------------------------------------

OID_SM3 = "1.2.156.10197.1.401"
OID_SM2_WITH_SM3 = "1.2.156.10197.1.501"
DIST_ID = "1234567812345678"

# GeneralizedTime 一定是 14/15 位数字（YYYYMMDDHHMMSS[Z]）
# UTCTime 是 YYMMDDHHMMSSZ，只有 13 位 —— 两者 tag 不同，可硬校验


def parse_ses_signature(der):
    """解析 SES_Signature，返回结构化 dict + 供验签的原始字节。"""
    top = tlv(der, 0)
    if top["tag"] != 0x30:
        raise ValueError(
            "SignedValue.dat 顶层不是 SEQUENCE（实际 %s）—— "
            "很可能是 PKCS#7 ContentInfo 而非 SES_Signature" % tag_name(top["tag"])
        )
    # 快速判别：PKCS#7 的第二项是 [0] (0xA0)，SES 的第二项是 OCTET STRING (0x04)
    kids = find_children(der, top)
    if len(kids) < 2:
        raise ValueError("SES_Signature 子项不足（%d 项，至少 4 项）" % len(kids))
    if kids[1]["tag"] == 0xA0:
        raise ValueError(
            "第二项是 [0] —— 这是 PKCS#7 ContentInfo，不是 SES_Signature。"
            "GM/T 0099-2020 7.2.2 要求 Type=\"Seal\" 时必须用 SES_Signature"
        )
    if len(kids) != 4:
        raise ValueError("SES_Signature 应为 4 项，实际 %d 项" % len(kids))

    tbs_t, cert_t, alg_t, sig_t = kids

    out = {
        "tbs_der": der_bytes(der, tbs_t),
        "cert_der": content(der, cert_t),
        "sig_algorithm": decode_oid(content(der, alg_t)),
        "signature_bitstring": content(der, sig_t),
        # BIT STRING 首字节是 unused-bit 数，必须为 0
        "sig_unused_bits": content(der, sig_t)[0] if sig_t["length"] else -1,
    }
    out["signature"] = content(der, sig_t)[1:]
    out["_errors"] = []

    def err(msg):
        out["_errors"].append(msg)

    if cert_t["tag"] != 0x04:
        err("certificate 应为 OCTET STRING（实际 %s）" % tag_name(cert_t["tag"]))
    if alg_t["tag"] != 0x06:
        err("signatureAlgorithm 应为 OID（实际 %s）" % tag_name(alg_t["tag"]))
    if sig_t["tag"] != 0x03:
        err("signData 应为 BIT STRING（实际 %s）" % tag_name(sig_t["tag"]))
    if out["sig_unused_bits"] != 0:
        err("signData 的 unused-bits 应为 0（实际 %d）" % out["sig_unused_bits"])
    if out["sig_algorithm"] != OID_SM2_WITH_SM3:
        err("signatureAlgorithm 应为 SM2-with-SM3 %s（实际 %s）"
            % (OID_SM2_WITH_SM3, out["sig_algorithm"]))

    # ---- TBS_Sign ----
    if tbs_t["tag"] != 0x30:
        raise ValueError("tbsSign 应为 SEQUENCE（实际 %s）" % tag_name(tbs_t["tag"]))
    tbs_kids = find_children(der, tbs_t)
    if len(tbs_kids) != 5:
        err("TBS_Sign 应为 5 项 {version, eseal, timeInfo, dataHash, propertyInfo}，实际 %d 项"
            % len(tbs_kids))
    ver_t, eseal_t, time_t, hash_t, prop_t = tbs_kids[:5]

    out["tbs_version"] = decode_int(content(der, ver_t))
    if ver_t["tag"] != 0x02:
        err("TBS_Sign.version 应为 INTEGER（实际 %s）" % tag_name(ver_t["tag"]))
    if out["tbs_version"] != 4:
        err("TBS_Sign.version 应为 4（实际 %d）" % out["tbs_version"])
    if time_t["tag"] != 0x18:
        err("TBS_Sign.timeInfo 应为 GeneralizedTime（实际 %s）" % tag_name(time_t["tag"]))
    out["time_info"] = content(der, time_t).decode("ascii", "replace")
    if hash_t["tag"] != 0x03:
        err("TBS_Sign.dataHash 应为 BIT STRING（实际 %s）" % tag_name(hash_t["tag"]))
    out["data_hash"] = content(der, hash_t)[1:]
    if prop_t["tag"] != 0x16:
        err("TBS_Sign.propertyInfo 应为 IA5String（实际 %s）" % tag_name(prop_t["tag"]))
    out["property_info"] = content(der, prop_t).decode("ascii", "replace")

    # ---- SESeal ----
    if eseal_t["tag"] != 0x30:
        raise ValueError("eseal 应为 SEQUENCE（实际 %s）" % tag_name(eseal_t["tag"]))
    seal_kids = find_children(der, eseal_t)
    if len(seal_kids) != 4:
        err("SESeal 应为 4 项 {esealInfo, cert, algorithm, signData}，实际 %d 项"
            % len(seal_kids))
    info_t, seal_cert_t, seal_alg_t, seal_sig_t = seal_kids[:4]

    out["eseal_info_der"] = der_bytes(der, info_t)
    out["eseal_cert_der"] = content(der, seal_cert_t)
    out["eseal_algorithm"] = decode_oid(content(der, seal_alg_t))
    out["eseal_signature"] = content(der, seal_sig_t)[1:]

    if seal_cert_t["tag"] != 0x04:
        err("SESeal.cert 应为 OCTET STRING（实际 %s）" % tag_name(seal_cert_t["tag"]))
    if seal_alg_t["tag"] != 0x06:
        err("SESeal.signatureAlgorithm 应为 OID（实际 %s）" % tag_name(seal_alg_t["tag"]))
    if seal_sig_t["tag"] != 0x03:
        err("SESeal.signData 应为 BIT STRING（实际 %s）" % tag_name(seal_sig_t["tag"]))
    if out["eseal_algorithm"] != OID_SM2_WITH_SM3:
        err("SESeal.signatureAlgorithm 应为 SM2-with-SM3（实际 %s）" % out["eseal_algorithm"])

    # ---- SES_Seal_Info ----
    if info_t["tag"] != 0x30:
        raise ValueError("esealInfo 应为 SEQUENCE")
    info_kids = find_children(der, info_t)
    if len(info_kids) != 4:
        err("SES_Seal_Info 应为 4 项 {header, esID, property, picture}，实际 %d 项"
            % len(info_kids))
    hdr_t, esid_t, propinfo_t, pic_t = info_kids[:4]

    hdr_kids = find_children(der, hdr_t)
    if len(hdr_kids) != 3:
        err("SES_Header 应为 3 项 {id, version, vid}，实际 %d 项" % len(hdr_kids))
    out["header_id"] = content(der, hdr_kids[0]).decode("ascii", "replace")
    out["header_version"] = decode_int(content(der, hdr_kids[1]))
    out["header_vid"] = content(der, hdr_kids[2]).decode("ascii", "replace")
    if hdr_kids[0]["tag"] != 0x16:
        err("SES_Header.id 应为 IA5String")
    if out["header_id"] != "ES":
        err('SES_Header.id 必须是字面量 "ES"（实际 %r）' % out["header_id"])
    if out["header_version"] != 4:
        err("SES_Header.version 应为 4（实际 %d）" % out["header_version"])

    out["es_id"] = content(der, esid_t).decode("ascii", "replace")
    if esid_t["tag"] != 0x16:
        err("SES_Seal_Info.esID 应为 IA5String（实际 %s）" % tag_name(esid_t["tag"]))

    pk = find_children(der, propinfo_t)
    if len(pk) != 6:
        err("SES_ESPropertyInfo 应为 6 项 {type,name,certList,createDate,validStart,validEnd}，"
            "实际 %d 项" % len(pk))
    if len(pk) >= 6:
        out["seal_type"] = decode_int(content(der, pk[0]))
        out["seal_name"] = content(der, pk[1]).decode("utf-8", "replace")
        out["cert_list_count"] = len(find_children(der, pk[2]))
        out["create_date"] = content(der, pk[3]).decode("ascii", "replace")
        out["valid_start"] = content(der, pk[4]).decode("ascii", "replace")
        out["valid_end"] = content(der, pk[5]).decode("ascii", "replace")
        for idx, nm in ((3, "createDate"), (4, "validStart"), (5, "validEnd")):
            if pk[idx]["tag"] != 0x18:
                err("SES_ESPropertyInfo.%s 应为 GeneralizedTime（实际 %s）"
                    % (nm, tag_name(pk[idx]["tag"])))

    if pic_t["tag"] == 0x30:
        pic_kids = find_children(der, pic_t)
        if len(pic_kids) >= 2:
            out["picture_type"] = content(der, pic_kids[0]).decode("ascii", "replace")
            out["picture_len"] = pic_kids[1]["length"]
            if pic_kids[0]["tag"] != 0x16:
                err("SES_ESPictrueInfo.type 应为 IA5String")
            if pic_kids[1]["tag"] != 0x04:
                err("SES_ESPictrueInfo.data 应为 OCTET STRING（实际 %s）"
                    % tag_name(pic_kids[1]["tag"]))

    # ---- 证书一致性：SESeal.cert 应与 SES_Signature.certificate 相同 ----
    if out["eseal_cert_der"] != out["cert_der"]:
        err("SESeal.cert 与 SES_Signature.certificate 不一致")

    return out


# ---------------------------------------------------------------------------
# OpenSSL 辅助
# ---------------------------------------------------------------------------


def run_openssl(args, binary_input=None):
    """跑 openssl，返回 (ok, stdout+stderr)。"""
    try:
        p = subprocess.run(
            ["openssl"] + args,
            input=binary_input,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=60,
        )
        return p.returncode == 0, p.stdout.decode("utf-8", "replace")
    except FileNotFoundError:
        return False, "openssl 未安装或不在 PATH"
    except subprocess.TimeoutExpired:
        return False, "openssl 超时"


def verify_sm2(tmpdir, cert_der, data_bytes, sig_bytes, label):
    """用证书公钥 + distid 验 SM2 签名，返回 (ok, detail)。"""
    cert_p = os.path.join(tmpdir, "c.der")
    pub_p = os.path.join(tmpdir, "pub.pem")
    data_p = os.path.join(tmpdir, "data.bin")
    sig_p = os.path.join(tmpdir, "sig.bin")
    with open(cert_p, "wb") as f:
        f.write(cert_der)
    with open(data_p, "wb") as f:
        f.write(data_bytes)
    with open(sig_p, "wb") as f:
        f.write(sig_bytes)

    ok, out = run_openssl(["x509", "-inform", "DER", "-in", cert_p, "-pubkey", "-noout", "-out", pub_p])
    if not ok:
        return False, "提取公钥失败: " + out.strip()[:120]

    ok, out = run_openssl([
        "dgst", "-sm3", "-verify", pub_p,
        "-signature", sig_p,
        "-sigopt", "distid:" + DIST_ID,
        data_p,
    ])
    if "Verified OK" in out:
        return True, "Verified OK"
    return False, out.strip().split("\n")[0][:160]


def cert_info(tmpdir, cert_der):
    """返回证书关键字段（曲线 / 签名算法 / 主体）。"""
    cert_p = os.path.join(tmpdir, "c2.der")
    with open(cert_p, "wb") as f:
        f.write(cert_der)
    ok, text = run_openssl(["x509", "-inform", "DER", "-in", cert_p, "-noout", "-text"])
    if not ok:
        return {"error": text.strip()[:200]}
    info = {}
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("ASN1 OID:"):
            info["curve"] = s.split(":", 1)[1].strip()
        elif s.startswith("Signature Algorithm:") and "sigalg" not in info:
            info["sigalg"] = s.split(":", 1)[1].strip()
        elif s.startswith("Subject:"):
            info["subject"] = s.split(":", 1)[1].strip()
    return info


# ---------------------------------------------------------------------------
# 入口
# ---------------------------------------------------------------------------


def load_der(path, which=None):
    """支持传 .ofd（自动抽第一个 SignedValue.dat）或直接传 DER。

    `which` 可指定签名目录名（如 `Sign_2`），用于校验非首条签名 ——
    保存会追加封口签名，包内往往有多条，默认取第一条不一定是要验的那一条。
    """
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as z:
            names = [n for n in z.namelist() if n.endswith("SignedValue.dat")]
            if not names:
                raise SystemExit("包内没有 SignedValue.dat：%s" % path)
            names.sort()
            if which:
                picked = [n for n in names if ("/%s/" % which) in n]
                if not picked:
                    raise SystemExit("包内没有 %s 目录下的 SignedValue.dat，可选：%s"
                                     % (which, ", ".join(names)))
                names = picked
            extra = {}
            # 顺手把同目录的 Signature.xml 也取出来，用于摘要核对
            sv = names[0]
            sig_xml = sv.rsplit("/", 1)[0] + "/Signature.xml"
            if sig_xml in z.namelist():
                extra["signature_xml"] = z.read(sig_xml)
            for n in z.namelist():
                if n.endswith("Signatures.xml"):
                    extra["signatures_xml"] = z.read(n)
            return z.read(sv), extra, sv
    with open(path, "rb") as f:
        return f.read(), {}, path


def main():
    if len(sys.argv) < 2:
        print("用法: python tools/verify_ses_openssl.py <file.ofd | SignedValue.dat> [签名目录名，如 Sign_2]")
        return 2

    path = sys.argv[1]
    which = sys.argv[2] if len(sys.argv) > 2 else None
    if not os.path.exists(path):
        print("文件不存在: %s" % path)
        return 2

    der, extra, entry = load_der(path, which)
    print("=" * 72)
    print("SES_Signature 独立复验（OpenSSL + 手写 DER 解析）")
    print("=" * 72)
    print("输入    : %s" % path)
    print("条目    : %s" % entry)
    print("大小    : %d bytes" % len(der))

    try:
        ses = parse_ses_signature(der)
    except ValueError as e:
        print("\n[致命] %s" % e)
        return 1

    passes = 0
    fails = 0

    def check(name, ok, detail=""):
        nonlocal passes, fails
        if ok:
            passes += 1
            print("  ✓ %s%s" % (name, (" — " + detail) if detail else ""))
        else:
            fails += 1
            print("  ✗ %s%s" % (name, (" — " + detail) if detail else ""))

    print("\n【结构字段】")
    check("顶层是 SEQUENCE（SES_Signature，非 PKCS#7）", True)
    check("TBS_Sign.version == 4", ses["tbs_version"] == 4, str(ses["tbs_version"]))
    check('SES_Header.id == "ES"', ses["header_id"] == "ES", repr(ses["header_id"]))
    check("SES_Header.version == 4", ses["header_version"] == 4, str(ses["header_version"]))
    print("  · SES_Header.vid      = %r" % ses["header_vid"])
    print("  · esID                = %r" % ses["es_id"])
    print("  · 印章名称            = %r" % ses.get("seal_name", "?"))
    print("  · 印章类型            = %s" % ses.get("seal_type", "?"))
    print("  · timeInfo            = %s" % ses["time_info"])
    print("  · propertyInfo        = %s" % ses["property_info"])
    print("  · 证书有效期          = %s ~ %s" % (ses.get("valid_start", "?"), ses.get("valid_end", "?")))
    print("  · 图片                = %s, %s bytes" % (ses.get("picture_type", "?"), ses.get("picture_len", 0)))
    check("propertyInfo 指向 Signature.xml", ses["property_info"].endswith("Signature.xml"),
          ses["property_info"])

    print("\n【内嵌证书】")
    ci = cert_info(tempfile.mkdtemp(), ses["cert_der"])
    print("  · 证书 %d bytes" % len(ses["cert_der"]))
    print("  · 曲线   = %s" % ci.get("curve", "?"))
    print("  · 签名   = %s" % ci.get("sigalg", "?"))
    print("  · 主体   = %s" % ci.get("subject", "?"))
    check("证书曲线为 SM2", ci.get("curve") == "SM2", ci.get("curve", "?"))
    check("证书不是 P-256 替代品", ci.get("curve") != "prime256v1")

    print("\n【摘要核对】")
    data_hash_hex = ses["data_hash"].hex().upper()
    print("  · dataHash 声明 = %s…（%d bytes）" % (data_hash_hex[:32], len(ses["data_hash"])))
    if "signature_xml" in extra:
        calc = hashlib.new("sm3", extra["signature_xml"]).hexdigest().upper()
        check("dataHash == SM3(Signature.xml)", data_hash_hex == calc,
              "decl=%s… calc=%s…" % (data_hash_hex[:24], calc[:24]))

    print("\n【SM2 签名验证】")
    tmp = tempfile.mkdtemp()
    ok, detail = verify_sm2(tmp, ses["cert_der"], ses["tbs_der"], ses["signature"], "SES_Signature")
    print("  · SES_Signature.signData 对 TBS_Sign（%d bytes）" % len(ses["tbs_der"]))
    check("OpenSSL 验 SES_Signature.signData", ok, detail)

    ok2, detail2 = verify_sm2(tmp, ses["eseal_cert_der"], ses["eseal_info_der"],
                              ses["eseal_signature"], "SESeal")
    print("  · SESeal.signData 对 esealInfo（%d bytes）" % len(ses["eseal_info_der"]))
    check("OpenSSL 验 SESeal.signData", ok2, detail2)

    print("\n【反证：不带 distid 应失败】")
    # 不带 distid 时验签必须失败，否则说明签名对象里没有 Z 前缀
    pub_p = os.path.join(tmp, "pub.pem")
    data_p = os.path.join(tmp, "data_noid.bin")
    sig_p = os.path.join(tmp, "sig_noid.bin")
    with open(data_p, "wb") as f:
        f.write(ses["tbs_der"])
    with open(sig_p, "wb") as f:
        f.write(ses["signature"])
    _, out = run_openssl(["dgst", "-sm3", "-verify", pub_p, "-signature", sig_p, data_p])
    check("不带 distid 验签失败（证明 Z 值参与）", "Verified OK" not in out,
          "按预期失败" if "Verified OK" not in out else "意外通过")

    if ses["_errors"]:
        print("\n【结构偏差】")
        for e in ses["_errors"]:
            print("  ✗ %s" % e)
        fails += len(ses["_errors"])

    print("\n" + "=" * 72)
    print("%d passed, %d failed" % (passes, fails))
    print("=" * 72)
    return 0 if fails == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
