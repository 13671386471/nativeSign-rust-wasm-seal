#!/usr/bin/env python3
"""
verify_pkcs7_sm2.py — 独立验证 OFD 的 PKCS#7 SM2 签名（不依赖我方 Rust 代码）

用法：
    python verify_pkcs7_sm2.py <signed.ofd> <cert.der> [--dump]

验证逻辑（RFC 5652 + GM/T 0003）：
    1. 从 OFD 里取 Signs/Sign_N/SignedValue.dat（PKCS#7 ContentInfo）
    2. 解析出 SignerInfo 的 signedAttrs（IMPLICIT [0]，tag=0xA0）
    3. **把首字节换成 0x31（SET）** —— 这是验签时必须用的编码，
       标准规定签名对象是 SET OF Attribute，不是 [0]
    4. 取出 encryptedDigest（签名值）
    5. 用证书公钥 + SM3 验签

为什么必须换 tag：RFC 5652 §5.4 明确「the IMPLICIT [0] tag is not used
in the DER encoding of the signed attributes; the SET OF tag is used」。
我在多个自研实现里见过直接对 0xA0 版本算摘要导致验签失败。

作者：路径 A 验证脚本
"""
import sys
import subprocess
import tempfile
import os


def tlv(buf, pos):
    """解析一个 TLV 头，返回 (内容起点, 整个TLV总长, 内容长度, tag)"""
    if pos + 2 > len(buf):
        raise ValueError(f"TLV 越界 pos={pos}")
    tag = buf[pos]
    first = buf[pos + 1]
    if first < 0x80:
        ln, hdr = first, 2
    elif first == 0x81:
        ln, hdr = buf[pos + 2], 3
    elif first == 0x82:
        ln, hdr = (buf[pos + 2] << 8) | buf[pos + 3], 4
    elif first == 0x83:
        ln, hdr = (buf[pos + 2] << 16) | (buf[pos + 3] << 8) | buf[pos + 4], 5
    elif first == 0x84:
        ln, hdr = ((buf[pos + 2] << 24) | (buf[pos + 3] << 16)
                   | (buf[pos + 4] << 8) | buf[pos + 5]), 6
    else:
        raise ValueError(f"不支持的 DER 长度形式 @{pos}: 0x{first:02X}")
    if pos + hdr + ln > len(buf):
        raise ValueError(f"TLV 内容越界 pos={pos} len={ln}")
    return pos + hdr, hdr + ln, ln, tag


def iter_tlv(buf, start, end):
    """顺序遍历 [start, end) 内的同级 TLV

    ⚠️ 必须防 total==0 的死循环：DER 里合法 TLV 的 total 至少是 2（tag+len），
    但畸形数据或越界时算出来可能是 0，那样 pos += total 就不前进 → 卡死。
    第一版就栽在这（脚本跑了 6 分钟被 kill）。
    """
    pos = start
    while pos < end:
        cs, total, ln, tag = tlv(buf, pos)
        yield pos, cs, total, ln, tag
        if total <= 0:
            break
        pos += total


def find_deep(buf, start, end, pred, max_depth=12):
    """深度优先找第一个满足 pred(tag, body, depth) 的节点

    用显式栈 + 深度上限，避免递归爆栈或死循环。
    """
    stack = [(start, end, 0)]
    while stack:
        s, e, depth = stack.pop()
        if depth > max_depth:
            continue
        try:
            items = list(iter_tlv(buf, s, e))
        except ValueError:
            continue
        for pos, cs, total, ln, tag in items:
            body = buf[cs:cs + ln]
            if pred(tag, body, depth):
                return pos, cs, total, ln, tag, depth
        for pos, cs, total, ln, tag in reversed(items):
            if tag in (0x30, 0xA0, 0xA1, 0x31) and total > 0:
                stack.append((cs, cs + ln, depth + 1))
    return None


def parse_pkcs7(path):
    """从 PKCS#7 SignedData 中提取 (signedAttrs_for_verify, encryptedDigest, certs)"""
    d = open(path, 'rb').read()
    print(f"[*] SignedValue.dat = {len(d)} bytes")

    # --- 1. 找 signedAttrs ---
    # 判据：IMPLICIT [0] (0xA0) 且内部含 contentType OID 1.2.840.113549.1.9.3
    CT_OID = bytes.fromhex('2A864886F70D010903')

    def is_attrs(tag, body, depth):
        return tag == 0xA0 and CT_OID in body and len(body) < 400

    hit = find_deep(d, 0, len(d), is_attrs)
    if not hit:
        raise ValueError("未找到 signedAttrs（含 contentType 的 [0] 节点）")
    apos, acs, atotal, aln, _, adepth = hit
    print(f"[*] signedAttrs @ {apos}, 长度 {atotal} (depth={adepth})")

    # --- 2. 换 tag：0xA0 -> 0x31 ---
    attrs_raw = bytearray(d[apos:apos + atotal])
    assert attrs_raw[0] == 0xA0, f"预期 0xA0，实际 0x{attrs_raw[0]:02X}"
    attrs_raw[0] = 0x31
    attrs_for_verify = bytes(attrs_raw)

    # --- 3. 找 encryptedDigest ---
    # 在 SignerInfo 内部，signedAttrs 之后、最后一个 OCTET STRING（64~80 字节）
    # 用「signedAttrs 之后出现的 64~80 字节 OCTET STRING，且深度 >= attrs 深度」
    cands = []

    def collect_digest(tag, body, depth):
        return False  # 只用来走位

    # 直接扫 attrs 结束之后的所有同级 TLV（SignerInfo 内 signedAttrs 之后就是
    # digestEncryptionAlgorithm 与 encryptedDigest）
    after = apos + atotal
    pos = after
    while pos < len(d):
        try:
            cs, total, ln, tag = tlv(d, pos)
        except ValueError:
            break
        if tag == 0x04 and 60 <= ln <= 80:
            cands.append((pos, cs, ln))
        if total <= 0:
            break
        pos += total

    if not cands:
        raise ValueError("未找到 encryptedDigest（60~80 字节 OCTET STRING）")
    dpos, dcs, dln = cands[-1]
    encrypted_digest = d[dcs:dcs + dln]
    print(f"[*] encryptedDigest @ {dpos}, 长度 {dln} 字节")

    return d, attrs_for_verify, encrypted_digest


def main():
    if len(sys.argv) < 3:
        print(__doc__)
        sys.exit(2)
    ofd_path, cert_der = sys.argv[1], sys.argv[2]
    dump = '--dump' in sys.argv

    # 从 OFD 抽 SignedValue.dat
    import zipfile
    with zipfile.ZipFile(ofd_path) as z:
        names = [n for n in z.namelist() if n.endswith('SignedValue.dat')]
        if not names:
            print("[!] OFD 里没有 SignedValue.dat")
            sys.exit(1)
        sv = z.read(names[0])
        print(f"[*] 从 {names[0]} 取出 SignedValue.dat")

    tmpdir = tempfile.mkdtemp()
    sv_path = os.path.join(tmpdir, 'sv.dat')
    open(sv_path, 'wb').write(sv)

    d, attrs, sig = parse_pkcs7(sv_path)

    # 写临时文件
    attrs_path = os.path.join(tmpdir, 'attrs.der')
    sig_path = os.path.join(tmpdir, 'sig.der')
    open(attrs_path, 'wb').write(attrs)
    open(sig_path, 'wb').write(sig)

    # 证书 -> 公钥 PEM
    pub_path = os.path.join(tmpdir, 'pub.pem')
    subprocess.run(['openssl', 'x509', '-in', cert_der, '-inform', 'DER',
                    '-pubkey', '-noout', '-out', pub_path], check=True)

    if dump:
        print("\n--- signedAttrs (0x31 形式) ---")
        subprocess.run(['openssl', 'asn1parse', '-in', attrs_path, '-inform', 'DER'])
        print("\n--- 签名值 ---")
        print(sig.hex())

    # 验签
    print("\n[*] openssl dgst -sm3 -verify ...")
    r = subprocess.run([
        'openssl', 'dgst', '-sm3', '-verify', pub_path,
        '-signature', sig_path,
        '-sigopt', 'distid:1234567812345678',
        attrs_path,
    ], capture_output=True, text=True)

    out = (r.stdout or '') + (r.stderr or '')
    print("   " + out.strip().replace('\n', '\n   '))

    if r.returncode == 0 and 'Verified OK' in out:
        print("\n✅ 验签通过 —— 签名算法实现正确（SM2-with-SM3 + distid 默认值）")
        return 0

    # 兜底方式：pkeyutl
    print("\n[*] 尝试 pkeyutl -verify ...")
    r2 = subprocess.run([
        'openssl', 'pkeyutl', '-verify', '-pubin', '-inkey', pub_path,
        '-in', attrs_path, '-sigfile', sig_path,
        '-pkeyopt', 'distid:1234567812345678', '-digest', 'sm3',
    ], capture_output=True, text=True)
    out2 = (r2.stdout or '') + (r2.stderr or '')
    print("   " + out2.strip().replace('\n', '\n   '))
    if r2.returncode == 0:
        print("\n✅ 验签通过（pkeyutl）")
        return 0

    print("\n❌ 两种方式都未通过")
    return 1


if __name__ == '__main__':
    sys.exit(main())
