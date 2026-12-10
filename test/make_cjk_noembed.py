#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
构造一份「中文 CID 字体但不内嵌字体文件」的 PDF，用于验证 font_embed 兜底路径。

结构要点：
  Type0 / CIDFontType0 / Encoding=UniGB-UCS2-H / 无 FontFile
这是老式中文排版软件（以及不少政务/银行系统）导出的典型形态：
字形要由阅读器的系统字体提供，PDF 本身不带轮廓。

内容用 UCS2(UTF-16BE) 编码，PDFium/lopdf 都能直接对应 Unicode。
"""
import sys, zlib, struct

def build(path):
    W, H = 595.0, 842.0
    lines = [
        "中文字体未内嵌测试",
        "本页使用 SimSun 但不嵌入字体文件",
        "如果字体提供器失效，这些字会变成空白或方框",
        "数字与英文混排 ABC 123",
        "第二行中文：申请人签字盖章处",
    ]
    # 构造内容流
    # 先画一个实心矩形做"内容流是否生效"的对照：若矩形可见而文字不可见，
    # 说明问题出在字体解析/提供，而不是内容流没被应用。
    ops = [
        "0.85 0.85 0.85 rg",
        "40 700 515 110 re f",
        "0 0 0 rg",
    ]
    ops += ["BT", "/F1 18 Tf", "60 760 Td"]
    first = True
    for ln in lines:
        if not first:
            ops.append("0 -34 Td")
        enc = ln.encode("utf-16-be")
        hexs = enc.hex().upper()
        ops.append("<%s> Tj" % hexs)
        first = False
    ops.append("ET")
    content = "\n".join(ops).encode("latin-1")
    content_z = zlib.compress(content)

    objs = []  # (objnum, bytes)

    def add(b):
        objs.append(b)
        return len(objs)

    def obj(n, body):
        objs[n-1] = b"%d 0 obj\n" % n + body + b"\nendobj"

    # 1 Catalog
    cat_num = add(b"")  # placeholder
    # 2 Pages
    pages_num = add(b"")
    # 3 Page
    page_num = add(b"")
    # 4 Contents
    cont_num = add(b"")
    # 5 Type0 font
    type0_num = add(b"")
    # 6 CIDFontType0 descendant
    cid_num = add(b"")
    # 7 FontDescriptor  —— 关键：无 FontFile
    fd_num = add(b"")

    # 注意必须带上 "N 0 obj" 对象头，否则 xref 偏移与实际对象对不上
    obj(cont_num,
        b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(content_z)
        + content_z + b"\nendstream")
    obj(cat_num, b"<< /Type /Catalog /Pages %d 0 R >>" % pages_num)
    obj(pages_num,
        b"<< /Type /Pages /Kids [%d 0 R] /Count 1 >>" % page_num)
    obj(page_num,
        (b"<< /Type /Page /Parent %d 0 R /MediaBox [0 0 %.1f %.1f] "
         b"/Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R >>")
        % (pages_num, W, H, type0_num, cont_num))
    # Type0: UniGB-UCS2-H 让 CID == UCS2 码位，便于推导 Unicode
    obj(type0_num,
        (b"<< /Type /Font /Subtype /Type0 /BaseFont /SimSun "
         b"/Encoding /UniGB-UCS2-H /DescendantFonts [%d 0 R] >>") % cid_num)
    # CIDFontType0，无 /FontFile3
    obj(cid_num,
        (b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /SimSun "
         b"/CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 4 >> "
         b"/FontDescriptor %d 0 R /DW 1000 /W [1 95 500] >>") % fd_num)
    # FontDescriptor 无 FontFile / FontFile2 / FontFile3
    obj(fd_num,
        (b"<< /Type /FontDescriptor /FontName /SimSun /Flags 4 "
         b"/FontBBox [-25 -254 1000 880] /ItalicAngle 0 /Ascent 880 "
         b"/Descent -120 /CapHeight 880 /StemV 80 >>"))

    # 写入
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = []
    for b in objs:
        offsets.append(len(out))
        out += b + b"\n"
    xref_pos = len(out)
    n = len(objs) + 1
    out += b"xref\n0 %d\n" % n
    out += b"0000000000 65535 f \n"
    for off in offsets:
        out += b"%010d 00000 n \n" % off
    out += (b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n"
            % (n, cat_num, xref_pos))

    open(path, "wb").write(bytes(out))
    print("written:", path, len(out), "bytes")


if __name__ == "__main__":
    build(sys.argv[1] if len(sys.argv) > 1 else "out/cjk-noembed.pdf")
