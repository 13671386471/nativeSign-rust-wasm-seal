#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
verify_ofd_sign_xml.py — 按 GB/T 33190-2016 第 18 章核对 OFD 签名 XML 结构

## 为什么要独立于 Rust 单测

`cargo test` 烤的是「我以为的标准」，只有拿标准原文逐条比对才能抓出偏差。
本脚本完全不依赖被测代码的解析器（那是另一套实现，两边都错会互相抵消），
直接读 ZIP → XML → 按标准表66~69 断言。

## 核对清单（对应旧实现 12 处偏差）

  OFD.xml
    1. DocBody 下是 <Signatures>（ST_Loc），不是 <Signs><SignID>
  Signatures.xml
    2. 根是 <ofd:Signatures>（复数）
    3. 列表项 <ofd:Signature ID Type BaseLoc>
    4. 有 <ofd:MaxSignId>
  Sign_N.xml
    5. 根是 <ofd:Signature>（单数），无 <SignedData> 中间层
    6. <ofd:SignedInfo> 原名
    7. SignatureMethod 是元素文本（不是 Algorithm 属性）
    8. SignatureDateTime 是 14 位无分隔
    9. References@CheckMethod 存在
   10. 子节点是 <ofd:Reference FileRef>（不是 Ref ID/Type）
   11. FileRef 用包内绝对路径
   12. StampAnnot ID/PageRef/Boundary 全是属性
   13. StampAnnot@ID == 页面注释 Annot@ID
   14. StampAnnot@Boundary == 注释 Appearance@Boundary
   15. Seal 子元素是 <ofd:BaseLoc>，位于 SignedInfo 内
   16. SignedValue 是元素文本
   17. 每个 CheckValue == 对应文件的实际 SM3

用法：
    python tools/verify_ofd_sign_xml.py .tmp/verify-ofd-flat-signed.ofd
    python tools/verify_ofd_sign_xml.py .tmp/*.ofd
"""
import base64
import hashlib
import sys
import zipfile
import xml.etree.ElementTree as ET

NS_OFD = 'http://www.ofdspec.org/2016'
NS_OLD = 'http://ns.ofd.cn/ofd'


class Report:
    def __init__(self, path):
        self.path = path
        self.ok = []
        self.bad = []

    def check(self, name, cond, detail=''):
        (self.ok if cond else self.bad).append(name + (' — ' + str(detail) if detail else ''))

    def dump(self):
        print('=' * 70)
        print('文件:', self.path)
        print('=' * 70)
        for o in self.ok:
            print('  OK   ', o)
        for b in self.bad:
            print('  FAIL ', b)
        print()
        print('  通过 %d / %d' % (len(self.ok), len(self.ok) + len(self.bad)))
        return len(self.bad) == 0


def pick_ns(files, ofd_xml):
    """OFD 有两种命名空间写法：标准 2016 规范 / 早期 ns.ofd.cn

    ⚠️ 关键点：**命名空间是 per-file 的**，同一个包内不同 XML 可以各自声明不同
    命名空间，解析时必须按「每个文件自己声明的那个」来查，不能拿 OFD.xml 的
    命名空间去解析 Signatures.xml。

    实测：`sample.ofd` 的 OFD.xml 是老的 `http://ns.ofd.cn/ofd`，而我方生成的
    Signatures.xml / Sign_N.xml 是标准 `http://www.ofdspec.org/2016` —— 这不是
    bug，标准要求签名文件用 2016 规范命名空间，阅读器按各文件自己的 xmlns 解析。
    """
    if NS_OFD in ofd_xml:
        return NS_OFD
    if NS_OLD in ofd_xml:
        return NS_OLD
    for n in files:
        if n.endswith('Signatures.xml'):
            t = files[n].decode('utf-8', 'ignore')
            if NS_OFD in t:
                return NS_OFD
            if NS_OLD in t:
                return NS_OLD
    return NS_OFD


def file_ns(xml_bytes, default=NS_OFD):
    """读出**该文件自己**声明的命名空间

    判据：xmlns 声明的值。两个候选都找不到时用 default。
    """
    t = xml_bytes.decode('utf-8', 'ignore') if isinstance(xml_bytes, bytes) else xml_bytes
    # 取第一个 xmlns="..." 的值（默认命名空间）
    import re
    m = re.search(r'xmlns\s*=\s*"([^"]+)"', t)
    if m:
        return m.group(1)
    m = re.search(r'xmlns:ofd\s*=\s*"([^"]+)"', t)
    if m:
        return m.group(1)
    if NS_OFD in t:
        return NS_OFD
    if NS_OLD in t:
        return NS_OLD
    return default


def find_stamp_annot(annot_xml, ns, want_id):
    """页面注释里可能有多个 Annot（水印/印章…），必须按 ID 精确定位

    早期脚本用正则抓第一个 Annot，在 loan.ofd（先有水印 160 再有印章 165）
    上会抓错，误判 ID/Boundary 不一致 —— 这是脚本 bug，不是产物问题。
    """
    root = ET.fromstring(annot_xml)
    for a in root.iter():
        if a.tag.endswith('}Annot') or a.tag == 'Annot':
            if a.get('ID') == want_id:
                return a
    return None


def appearance_boundary(annot):
    if annot is None:
        return None
    for c in annot:
        if c.tag.endswith('}Appearance') or c.tag == 'Appearance':
            return c.get('Boundary')
    return None


def verify(path):
    r = Report(path)
    with zipfile.ZipFile(path) as z:
        files = {n: z.read(n) for n in z.namelist()}

        ofd_xml = files.get('OFD.xml', b'').decode('utf-8', 'ignore')
        ns = file_ns(ofd_xml)
        r.check('OFD.xml 有命名空间声明', ns in ofd_xml, ns)

        def q(t):
            return '{%s}%s' % (ns, t)

        # ---------- OFD.xml ----------
        body = ET.fromstring(ofd_xml).find(q('DocBody'))
        r.check('OFD.xml 有 <DocBody>', body is not None)
        sig_loc_el = body.find(q('Signatures')) if body is not None else None
        r.check('DocBody 下有 <Signatures>（不是 <Signs>）', sig_loc_el is not None)
        r.check('DocBody 下无旧 <Signs>', body is not None and body.find(q('Signs')) is None)
        sig_loc = (sig_loc_el.text or '').strip() if sig_loc_el is not None else ''
        r.check('Signatures 指向 Signs/Signatures.xml', sig_loc.rstrip('/').endswith('Signs/Signatures.xml'), sig_loc)

        if not sig_loc:
            return r.dump()

        # ---------- Signatures.xml ----------
        list_path = sig_loc.lstrip('/')
        r.check('签名列表文件存在', list_path in files, list_path)
        if list_path not in files:
            return r.dump()

        lst = ET.fromstring(files[list_path])
        # 列表文件自己声明的命名空间（可能与 OFD.xml 不同，见 pick_ns 注释）
        lns = file_ns(files[list_path], ns)

        def ql(t):
            return '{%s}%s' % (lns, t)

        r.check('签名列表根 = <ofd:Signatures>（复数）', lst.tag == ql('Signatures'), lst.tag)
        entries = [e for e in lst if e.tag == ql('Signature')]
        r.check('列表含 <ofd:Signature> 条目', len(entries) > 0, 'n=%d' % len(entries))
        r.check('有 <ofd:MaxSignId>', lst.find(ql('MaxSignId')) is not None)
        if not entries:
            return r.dump()

        for idx, ent in enumerate(entries):
            tag = '签名[%d] ' % idx
            r.check(tag + '@ID 存在', ent.get('ID') is not None, ent.get('ID'))
            r.check(tag + '@Type 存在', ent.get('Type') is not None, ent.get('Type'))
            base = (ent.get('BaseLoc') or '').strip()
            r.check(tag + '@BaseLoc 指向 .xml', base.endswith('.xml'), base)

            sign_path = base.lstrip('/')
            r.check(tag + '签名文件存在', sign_path in files, sign_path)
            if sign_path not in files:
                continue
            # 签名目录（形如 `Doc_0/Signs/Sign_2`），用于检查 Seal.esl 是否被误写
            base_loc_dir = sign_path.rsplit('/', 1)[0] if '/' in sign_path else ''

            # ---------- Sign_N.xml ----------
            sx = ET.fromstring(files[sign_path])
            # 签名文件自己的命名空间（我方产物固定 2016 规范）
            sns = file_ns(files[sign_path], lns)

            def qs(t):
                return '{%s}%s' % (sns, t)

            r.check(tag + '根 = 单数 <ofd:Signature>', sx.tag == qs('Signature'), sx.tag)
            r.check(tag + '无 <ofd:SignedData> 中间层', sx.find(qs('SignedData')) is None)

            si = sx.find(qs('SignedInfo'))
            r.check(tag + '有 <ofd:SignedInfo>', si is not None)
            if si is None:
                continue

            # SignatureMethod：元素文本
            sm = si.find(qs('SignatureMethod'))
            sm_txt = (sm.text or '').strip() if sm is not None else ''
            r.check(tag + 'SignatureMethod 是元素文本', sm_txt != '', repr(sm_txt))
            r.check(tag + 'SignatureMethod 无 Algorithm 属性', sm is not None and sm.get('Algorithm') is None)

            # SignatureDateTime：14 位
            dt = si.find(qs('SignatureDateTime'))
            dt_txt = (dt.text or '').strip() if dt is not None else ''
            r.check(tag + 'SignatureDateTime 是 14 位数字',
                    len(dt_txt) == 14 and dt_txt.isdigit(), dt_txt)

            # References
            refs = si.find(qs('References'))
            r.check(tag + '有 <ofd:References>', refs is not None)
            if refs is None:
                continue
            r.check(tag + 'References@CheckMethod = SM3 OID',
                    refs.get('CheckMethod') == '1.2.156.10197.1.401', refs.get('CheckMethod'))
            rl = [x for x in refs if x.tag == qs('Reference')]
            r.check(tag + '子节点是 <ofd:Reference>（非 Ref）',
                    len(rl) > 0 and refs.find(qs('Ref')) is None, 'n=%d' % len(rl))
            r.check(tag + 'Reference 用包内绝对路径',
                    all((x.get('FileRef') or '').startswith('/') for x in rl),
                    str([x.get('FileRef') for x in rl]))
            r.check(tag + 'Reference 无旧 ID/Type 属性',
                    all(x.get('ID') is None and x.get('Type') is None for x in rl))
            r.check(tag + '每个 Reference 有 CheckValue',
                    all(x.find(qs('CheckValue')) is not None for x in rl))

            # CheckValue 与实际 SM3 逐字节比对
            for x in rl:
                fref = (x.get('FileRef') or '').lstrip('/')
                cv_el = x.find(qs('CheckValue'))
                cv = (cv_el.text or '').strip() if cv_el is not None else ''
                if fref not in files:
                    r.check(tag + 'CheckValue 目标存在 ' + fref, False)
                    continue
                actual = base64.b64encode(hashlib.new('sm3', files[fref]).digest()).decode()
                r.check(tag + 'CheckValue 与实际 SM3 一致 ' + fref, cv == actual,
                        '' if cv == actual else 'decl=%s actual=%s' % (cv, actual))

            # ── 视觉外观：按签名类型分流 ──
            #
            # GB/T 33190-2016 表66 把签名分成两类：
            #   · Type="Seal" 安全签章 —— 必须有 StampAnnot（位置）+ Seal/BaseLoc（外观）
            #   · Type="Sign" 纯数字签名 —— **按标准就没有任何视觉外观**
            #
            # 早先这里无条件要求每条签名都有 StampAnnot，于是加了保存封口签名
            # （Type="Sign"）之后本工具必然报 FAIL —— 那是断言口径错了，
            # 不是产物错了。封口签名反而是「写了 StampAnnot 才有问题」：
            # 解析端会把无 Boundary 的签名当成一枚章，页面上凭空多出幽灵章。
            sign_type = ent.get('Type') or 'Seal'   # 表66：可选，默认 Seal
            is_seal_type = (sign_type == 'Seal')

            sa = si.find(qs('StampAnnot'))
            if is_seal_type:
                r.check(tag + '有 <ofd:StampAnnot>', sa is not None)
            else:
                r.check(tag + 'Type="Sign" 不得有 <ofd:StampAnnot>', sa is None,
                        '' if sa is None else '出现了 StampAnnot（会被画成幽灵章）')

            if sa is not None:
                r.check(tag + 'StampAnnot@ID 是数字', (sa.get('ID') or '').isdigit(), sa.get('ID'))
                r.check(tag + 'StampAnnot@PageRef 存在', sa.get('PageRef') is not None, sa.get('PageRef'))
                bd = (sa.get('Boundary') or '').split()
                r.check(tag + 'StampAnnot@Boundary 是 4 个数', len(bd) == 4, ' '.join(bd))
                r.check(tag + 'StampAnnot 无旧 PageRef 子元素', sa.find(qs('PageRef')) is None)
                r.check(tag + 'StampAnnot 无旧 Boundary 子元素', sa.find(qs('Boundary')) is None)
            elif not is_seal_type:
                pass  # 封口签名没有外观，后续外观相关断言全部跳过

            # Seal / BaseLoc 在 SignedInfo 内（同样只对 Seal 类型成立）
            #
            # Type="Sign" 是纯数字签名，标准里没有印章数据结构，
            # 因此既不该有 <ofd:Seal>，也不该写 Seal.esl 文件。
            seal = si.find(qs('Seal'))
            if is_seal_type:
                r.check(tag + 'Seal 在 SignedInfo 内', seal is not None)
                r.check(tag + '无旧 <ofd:SealObj>', si.find(qs('SealObj')) is None and
                        (seal is None or seal.find(qs('SealObj')) is None))
                bl = seal.find(qs('BaseLoc')) if seal is not None else None
                r.check(tag + 'Seal 子元素 <ofd:BaseLoc>',
                        bl is not None and (bl.text or '').strip() != '',
                        (bl.text or '').strip() if bl is not None else '')
            else:
                r.check(tag + 'Type="Sign" 不得有 <ofd:Seal>', seal is None,
                        '' if seal is None else '出现了 Seal 区块')
                esl = base_loc_dir + '/Seal.esl'
                r.check(tag + 'Type="Sign" 不写 Seal.esl', esl not in files,
                        '' if esl not in files else '意外存在 ' + esl)

            # SignedValue：元素文本
            sv = sx.find(qs('SignedValue'))
            r.check(tag + 'SignedValue 是元素文本',
                    sv is not None and (sv.text or '').strip() != '',
                    (sv.text or '').strip() if sv is not None else '')
            r.check(tag + 'SignedValue 无 FileRef 属性', sv is not None and sv.get('FileRef') is None)

            # 元素顺序
            order = [c.tag.split('}')[-1] for c in list(si)]
            want_order = ['Provider', 'SignatureMethod', 'SignatureDateTime', 'References']
            if is_seal_type:
                want_order += ['StampAnnot', 'Seal']
            r.check(tag + 'SignedInfo 子元素顺序',
                    order == want_order, str(order))
            top = [c.tag.split('}')[-1] for c in list(sx)]
            r.check(tag + 'Signature 子元素 = SignedInfo, SignedValue',
                    top == ['SignedInfo', 'SignedValue'], str(top))

            # 外观相关交叉验证只对 Seal 类型做
            if sa is None:
                continue

            # StampAnnot@ID / Boundary 与页面注释交叉验证
            want_id = sa.get('ID')
            page_ref = sa.get('PageRef') or ''
            annot_file = None
            # 目录式 Pages/Page_N/Annotation.xml 与扁平式都可能存在，按 PageRef 猜
            cand = 'Doc_0/Pages/Page_%s/Annotation.xml' % page_ref
            if cand in files:
                annot_file = cand
            else:
                # 兜底：扫所有 Annotation.xml，找 ID 匹配的那个
                for n in files:
                    if n.endswith('Annotation.xml') and want_id and b'ID="%s"' % want_id.encode() in files[n]:
                        annot_file = n
                        break
            if annot_file:
                annot = find_stamp_annot(files[annot_file], ns, want_id)
                r.check(tag + 'StampAnnot@ID 能找到对应注释', annot is not None,
                        '%s in %s' % (want_id, annot_file))
                if annot is not None:
                    r.check(tag + '注释 Type=Stamp', annot.get('Type') == 'Stamp', annot.get('Type'))
                    ab = appearance_boundary(annot)
                    r.check(tag + 'Boundary 与注释 Appearance 一致', ab == sa.get('Boundary'),
                            '%s vs %s' % (ab, sa.get('Boundary')))
            else:
                r.check(tag + '找到页面注释文件', False, 'PageRef=%s' % page_ref)

    return r.dump()


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    allok = True
    for p in sys.argv[1:]:
        try:
            allok = verify(p) and allok
        except Exception as e:
            print('=' * 70)
            print('文件:', p)
            print('  FAIL  脚本异常:', e)
            allok = False
    print()
    print('=' * 70)
    print('总体：', 'PASS' if allok else 'FAIL')
    return 0 if allok else 1


if __name__ == '__main__':
    sys.exit(main())
