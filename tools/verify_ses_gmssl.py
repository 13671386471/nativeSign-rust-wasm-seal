# -*- coding: utf-8 -*-
"""独立 SM2 验签：用 gmssl（纯 Python）验证产物 SignedValue.dat 的两个签名。
不依赖 Rust 实现、不依赖 OpenSSL。"""
import zipfile, sys
from gmssl import sm2

def read_tlv(buf, pos):
    tag = buf[pos]; pos += 1
    length = buf[pos]; pos += 1
    if length & 0x80:
        n = length & 0x7f
        length = int.from_bytes(buf[pos:pos+n], 'big'); pos += n
    return tag, buf[pos:pos+length], pos+length

def parse_ses(der):
    tag, content, _ = read_tlv(der, 0)
    assert tag == 0x30, 'SES_Signature 顶层必须是 SEQUENCE'
    pos = 0
    t0 = pos
    tag, _, pos = read_tlv(content, pos)
    assert tag == 0x30
    tbs_full = content[t0:pos]
    tag, cert, pos = read_tlv(content, pos)
    assert tag == 0x04, 'certificate 必须是 OCTET STRING'
    tag, oid, pos = read_tlv(content, pos)
    assert tag == 0x06
    tag, sig_bs, pos = read_tlv(content, pos)
    assert tag == 0x03, 'signData 必须是 BIT STRING'
    return tbs_full, cert, sig_bs[1:]

def parse_eseal(tbs_full):
    tag, content, _ = read_tlv(tbs_full, 0)
    assert tag == 0x30
    pos = 0
    tag, ver, pos = read_tlv(content, pos)
    assert tag == 0x02 and int.from_bytes(ver, 'big') == 4
    e0 = pos
    tag, _, pos = read_tlv(content, pos)
    assert tag == 0x30, 'TBS_Sign 第2项必须是 SESeal SEQUENCE'
    eseal_full = content[e0:pos]
    tag, ec, _ = read_tlv(eseal_full, 0)
    p = 0
    i0 = p
    tag, _, p = read_tlv(ec, p)
    assert tag == 0x30, 'esealInfo 必须是 SEQUENCE'
    einfo_full = ec[i0:p]
    tag, ecert, p = read_tlv(ec, p)
    assert tag == 0x04
    tag, eoid, p = read_tlv(ec, p)
    assert tag == 0x06
    tag, esig_bs, p = read_tlv(ec, p)
    assert tag == 0x03
    return einfo_full, ecert, esig_bs[1:]

def der_sig_to_raw(sig_der):
    tag, content, _ = read_tlv(sig_der, 0)
    assert tag == 0x30, '签名值必须是 DER SEQUENCE{r,s}'
    pos = 0
    tag, r, pos = read_tlv(content, pos)
    assert tag == 0x02
    tag, s, pos = read_tlv(content, pos)
    assert tag == 0x02
    return (int.from_bytes(r,'big').to_bytes(32,'big') + int.from_bytes(s,'big').to_bytes(32,'big')).hex()

def pubkey_from_cert(cert_der):
    idx = cert_der.find(b'\x03\x42\x00\x04')
    assert idx > 0, '未找到 SEC1 未压缩公钥点'
    return cert_der[idx+4:idx+4+64].hex()

path = sys.argv[1] if len(sys.argv) > 1 else '.tmp/verify-ofd-multi-seal.ofd'
sign_entry = sys.argv[2] if len(sys.argv) > 2 else 'Doc_0/Signs/Sign_0/SignedValue.dat'

der = zipfile.ZipFile(path).read(sign_entry) if path.endswith('.ofd') else open(path,'rb').read()
tbs_full, cert, sig_der = parse_ses(der)
einfo_full, ecert, esig_der = parse_eseal(tbs_full)

ok1 = sm2.CryptSM2(public_key=pubkey_from_cert(cert), private_key='').verify_with_sm3(der_sig_to_raw(sig_der), tbs_full)
print('SES_Signature.signData 对 TBS_Sign 验签:', 'PASS' if ok1 else 'FAIL')

ok2 = sm2.CryptSM2(public_key=pubkey_from_cert(ecert), private_key='').verify_with_sm3(der_sig_to_raw(esig_der), einfo_full)
print('SESeal.signData 对 esealInfo 验签    :', 'PASS' if ok2 else 'FAIL')

sys.exit(0 if (ok1 and ok2) else 1)
