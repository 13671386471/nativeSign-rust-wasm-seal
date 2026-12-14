#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""构造两个「已签」测试样本，用于验证只读态：
   .tmp/loan_signed.ofd  — 在 loan.ofd 基础上加 GB/T 33190 签章节点
   .tmp/signed_sample.pdf — 在原 PDF 上挂一个 Widget+FT=Sig 签章域
"""
import zipfile, os, sys, shutil

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def make_signed_ofd():
    src = os.path.join(ROOT, '.tmp', 'loan.ofd')
    dst = os.path.join(ROOT, '.tmp', 'loan_signed.ofd')
    zin = zipfile.ZipFile(src)
    entries = {n: zin.read(n) for n in zin.namelist()}
    zin.close()

    ofd_xml = entries['OFD.xml'].decode('utf-8')
    sign_id = 'Doc_0/Signs/Sign_0/Sign_0.xml'

    # 在 DocBody 内插入 <ofd:Signs>
    inserted = False
    for tag in ('</ofd:DocBody>', '</DocBody>'):
        if tag in ofd_xml:
            block = ('<ofd:Signs><ofd:SignID>%s</ofd:SignID></ofd:Signs>' % sign_id
                     if 'ofd:' in tag else
                     '<Signs><SignID>%s</SignID></Signs>' % sign_id)
            ofd_xml = ofd_xml.replace(tag, block + tag, 1)
            inserted = True
            break
    if not inserted:
        print('  ! DocBody 未找到，跳过 OFD 样本')
        return None

    sign_xml = """<?xml version="1.0" encoding="UTF-8"?>
<ofd:Signatures xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Signature ID="s0" Type="Seal">
    <ofd:SignedData>
      <ofd:Provider ProviderName="测试签章机构"/>
      <ofd:SignatureMethod Algorithm="1.2.156.10197.1.501"/>
      <ofd:SignatureDateTime>2026-12-14T10:30:00+08:00</ofd:SignatureDateTime>
      <ofd:StampAnnot ID="a0">
        <ofd:PageRef PageRef="0"/>
        <ofd:Boundary x="120" y="200" w="42" h="42"/>
      </ofd:StampAnnot>
    </ofd:SignedData>
    <ofd:SignedValue FileRef="SignedValue.dat"/>
    <ofd:Seal><ofd:SealObj BaseLoc="Seal.esl"/></ofd:Seal>
  </ofd:Signature>
</ofd:Signatures>
"""
    with zipfile.ZipFile(dst, 'w', zipfile.ZIP_DEFLATED) as zout:
        for n, d in entries.items():
            zout.writestr(n, ofd_xml.encode('utf-8') if n == 'OFD.xml' else d)
        zout.writestr(sign_id, sign_xml.encode('utf-8'))
        zout.writestr('Doc_0/Signs/Sign_0/SignedValue.dat',
                      b'0\x82\x01\x00FAKE_PKCS7_FOR_TEST_ONLY')
    # 校验回读
    z = zipfile.ZipFile(dst)
    assert 'OFD.xml' in z.namelist()
    assert 'SignID' in z.read('OFD.xml').decode('utf-8')
    assert sign_id in z.namelist()
    print('  ✓ loan_signed.ofd  %d bytes, entries=%d' % (os.path.getsize(dst), len(z.namelist())))
    return dst


def make_signed_pdf():
    """在 PDF 第一页挂一个 Widget+FT=Sig 的签章域（不写真实 PKCS7）。"""
    src = os.path.join(ROOT, 'test_helvetica.pdf')
    dst = os.path.join(ROOT, '.tmp', 'signed_sample.pdf')
    data = open(src, 'rb').read()

    sig_dict = (b'<< /Type /Annot /Subtype /Widget /FT /Sig /Rect [200 400 320 480] '
                b'/T (Signature1) /F 132 /P 3 0 R >>')

    # 找一个空闲对象号
    import re
    nums = [int(m.group(1)) for m in re.finditer(rb'(\d+) 0 obj', data)]
    new_num = (max(nums) + 1) if nums else 1
    page_num = 3 if 3 in nums else (nums[1] if len(nums) > 1 else 3)

    # 注入签章对象 + 空 sig 值
    extra = (b'\n%d 0 obj\n' % new_num) + sig_dict + b'\nendobj\n'

    # 把 /Annots 挂到页面字典上
    pat = re.compile(rb'(%d 0 obj\s*<<)' % page_num)
    m = pat.search(data)
    if not m:
        print('  ! 未找到页面字典，跳过 PDF 样本')
        return None

    insert_at = m.end()
    annots = b' /Annots [%d 0 R]' % new_num
    out = data[:insert_at] + annots + data[insert_at:]

    # 在 xref 之前追加新对象
    tail = out.rfind(b'startxref')
    out = out[:tail] + extra + b'\n' + out[tail:]

    open(dst, 'wb').write(out)
    print('  ✓ signed_sample.pdf  %d bytes  (obj %d, Annots on page obj %d)'
          % (len(out), new_num, page_num))
    return dst


if __name__ == '__main__':
    print('构造已签测试样本：')
    make_signed_ofd()
    make_signed_pdf()
