//! 运行时自动嵌入中文字体 — 方案 A 核心实现
//!
//! PDFium WASM 对「未嵌入的 CID 中文字体」(如 STSong-Light) 不会回调系统字体
//! 提供器 (MapFont=0)，导致整页空白或乱码。根本修复是在加载 PDF 前, 把
//! NotoSansSC 字体真正嵌入 PDF, 并把内容流中的字符码改写为字体真实的 CID。
//!
//! 字符码 → Unicode → NotoSansSC CID 的正确推导:
//!   * 源字体是 Unicode 类编码 (UniGB-UCS2-H / UTF-16 等): 字符码即 Unicode 码点
//!   * 源字体是 Identity-H/V 且内嵌了 TrueType (CIDFontType2): 字符码=CID=GID,
//!     用内嵌字体 cmap 的 GID→Unicode 反查得到 Unicode
//!   * 源字体带有效 ToUnicode: 直接用其 CID→Unicode
//!   * 简单字体 (WinAnsi): 1 字节 cp1252 → Unicode
//! 最后 Unicode → NotoSansSC CID (来自预生成的 uni2cid.bin)。

use std::collections::{BTreeMap, HashMap, HashSet};

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use unicode_normalization::UnicodeNormalization;

/// 预生成的 unicode -> cid 映射表 (由 scripts/gen_uni2cid.py 生成)。
/// 注: NotoSansSC 是 CID-keyed CFF 字体, ttf-parser 的 glyph_index 返回的是
/// 字体内部 GID (如 中=8805), 而正确 CID 须从 CFF 字形名 cidNNNNN 解析 (中=9544)。
/// 故此处直接嵌入由 fonttools 正确生成的映射表, 避免 ttf-parser 的歧义。
const UNI2CID_BIN: &[u8] = include_bytes!("../fonts/uni2cid.bin");

/// 字符码编码方式
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CodeEncoding {
    /// 2 字节 Unicode (UCS-2 / UTF-16BE), 如 UniGB-UCS2-H / UniJIS-UTF16-H
    Unicode2Byte,
    /// 1 字节 WinAnsi (cp1252), 如 Helvetica 的 WinAnsiEncoding
    WinAnsi1Byte,
    /// Identity-H/V: 字符码即 CID (需经 cmap/ToUnicode 反查 Unicode)
    IdentityCid,
}

/// 从内嵌的二进制映射表加载 unicode -> cid
///
/// 表格式 (小端): u32 count, 随后 count 条 { u32 unicode, u32 cid }
fn build_unicode_to_cid() -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    if UNI2CID_BIN.len() < 4 {
        return map;
    }
    let count =
        u32::from_le_bytes([UNI2CID_BIN[0], UNI2CID_BIN[1], UNI2CID_BIN[2], UNI2CID_BIN[3]])
            as usize;
    let mut off = 4;
    for _ in 0..count {
        if off + 8 > UNI2CID_BIN.len() {
            break;
        }
        let u = u32::from_le_bytes([
            UNI2CID_BIN[off],
            UNI2CID_BIN[off + 1],
            UNI2CID_BIN[off + 2],
            UNI2CID_BIN[off + 3],
        ]);
        let cid = u32::from_le_bytes([
            UNI2CID_BIN[off + 4],
            UNI2CID_BIN[off + 5],
            UNI2CID_BIN[off + 6],
            UNI2CID_BIN[off + 7],
        ]);
        map.insert(u, cid);
        off += 8;
    }
    map
}

/// 字体字典是否已嵌入 (含 FontFile / FontFile2 / FontFile3, 含后代)
/// 字体字典是否已嵌入 (含 FontFile / FontFile2 / FontFile3, 含后代)
///
/// 需要覆盖 PDF 中几种合法写法, 任一漏判都会让已内嵌字体被误判为"需替换",
/// 进而触发破坏性的字体替换:
///   1. 字体自身直接带 FontFile*
///   2. 简单字体的 FontDescriptor 是**引用** -> 需跟随引用再查 FontFile*
///   3. Type0 的 DescendantFonts 是引用 -> 后代字典/其描述符带 FontFile*
///   4. DescendantFonts 或 FontDescriptor 为内联字典
fn is_font_embedded(doc: &Document, dict: &Dictionary) -> bool {
    if font_has_fontfile(dict) || descriptor_has_fontfile(doc, dict) {
        return true;
    }
    if let Ok(df) = dict.get(b"DescendantFonts".as_ref()) {
        if let Object::Array(arr) = df {
            for d in arr.iter() {
                match d {
                    Object::Reference(rid) => {
                        if let Ok(cdf) = doc.get_dictionary(*rid) {
                            if font_has_fontfile(&cdf) || descriptor_has_fontfile(doc, &cdf) {
                                return true;
                            }
                        }
                    }
                    Object::Dictionary(cdf) => {
                        if font_has_fontfile(cdf) || descriptor_has_fontfile(doc, cdf) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    false
}

/// 检查字体字典的 FontDescriptor (内联或引用形式) 里是否含 FontFile*。
///
/// 注意: 简单字体 (Subtype /TrueType /Type1) 的 FontFile* 一定在 FontDescriptor 里,
/// 而 FontDescriptor 绝大多数以 `N 0 R` 引用形式出现。只查内联字典会漏判,
/// 导致这些字体被误替换 —— 这是"已内嵌字体仍被换成 NotoSansSC"的关键原因之一。
fn descriptor_has_fontfile(doc: &Document, dict: &Dictionary) -> bool {
    match dict.get(b"FontDescriptor".as_ref()) {
        Ok(Object::Dictionary(fd)) => font_has_fontfile(fd),
        Ok(Object::Reference(rid)) => match doc.get_dictionary(*rid) {
            Ok(fd) => font_has_fontfile(&fd),
            Err(_) => false,
        },
        _ => false,
    }
}

/// FontDescriptor 以内联字典形式出现时, 检查其中是否含 FontFile*
fn inline_descriptor_has_fontfile(dict: &Dictionary) -> bool {
    if let Ok(Object::Dictionary(fd)) = dict.get(b"FontDescriptor".as_ref()) {
        return font_has_fontfile(fd);
    }
    false
}

fn font_has_fontfile(dict: &Dictionary) -> bool {
    const KEYS: [&[u8]; 3] = [b"FontFile", b"FontFile2", b"FontFile3"];
    for k in KEYS {
        if dict.get(k).is_ok() {
            return true;
        }
    }
    false
}

/// 校验 FontFile* 是否指向真正非空的字体流(用于排除"键存在但数据为空"的伪内嵌)。
fn fontfile_stream_ok(doc: &Document, dict: &Dictionary) -> bool {
    if local_fontfile_stream_ok(doc, dict) {
        return true;
    }
    // 简单字体的 FontFile* 在 FontDescriptor 里(通常是引用), 需跟随引用再校验
    match dict.get(b"FontDescriptor".as_ref()) {
        Ok(Object::Dictionary(fd)) => local_fontfile_stream_ok(doc, fd),
        Ok(Object::Reference(rid)) => match doc.get_dictionary(*rid) {
            Ok(fd) => local_fontfile_stream_ok(doc, &fd),
            Err(_) => false,
        },
        _ => false,
    }
}

/// 只检查当前字典内直接存在的 FontFile* 流是否非空(不跟随 FontDescriptor)。
fn local_fontfile_stream_ok(doc: &Document, dict: &Dictionary) -> bool {
    const KEYS: [&[u8]; 3] = [b"FontFile", b"FontFile2", b"FontFile3"];
    for k in KEYS {
        match dict.get(k) {
            Ok(Object::Reference(rid)) => {
                if let Ok(obj) = doc.get_object(*rid) {
                    if let Ok(s) = obj.as_stream() {
                        if !s.content.is_empty() {
                            return true;
                        }
                    }
                }
            }
            Ok(Object::Stream(s)) => {
                if !s.content.is_empty() {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

// ============================================================
// 已内嵌字体名清单 — 供 JS 字体提供器做确定性判断
// ============================================================

/// 去掉子集化前缀 (如 "FAAABD+SimSun" -> "SimSun")，并做小写归一。
///
/// PDF 内嵌字体几乎总带 6 位大写字母 + '+' 的子集标记；去掉后可得到规整的字族名。
fn strip_subset_prefix(name: &str) -> String {
    if let Some(pos) = name.find('+') {
        // 只在前缀是 6 位 ASCII 字母时剥离，避免误伤含 '+' 的正常名字
        if pos == 6 && name[..6].bytes().all(|b| b.is_ascii_alphabetic()) {
            return name[7..].to_string();
        }
    }
    name.to_string()
}

/// 收集文档中所有"已内嵌字体"的名字（小写）。
///
/// 返回的集合供 JS 侧字体提供器使用：命中该集合的字体请求一律 return null，
/// 让 PDFium 使用 PDF 内嵌字体原生渲染，从而保住**真实字宽、真实字形、真实字重**。
///
/// 每个已内嵌字体产出两个键：原始 BaseFont 名与去掉子集前缀后的名字，
/// 两者都是小写，便于 JS 端不区分大小写匹配。
pub fn collect_embedded_font_names(pdf_bytes: &[u8]) -> std::collections::HashSet<String> {
    let doc = match Document::load_mem(pdf_bytes) {
        Ok(d) => d,
        Err(_) => return std::collections::HashSet::new(),
    };
    collect_embedded_font_names_from_doc(&doc)
}

/// 从已解析文档收集"已内嵌字体"名单（`embed_cjk_fonts` 的 Pass 1 走内联版本，
/// 此处供独立扫描路径复用，保证两处判定口径一致）。
fn collect_embedded_font_names_from_doc(pdf: &Document) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for (_page_num, page_id) in pdf.get_pages() {
        for (_res_name, fid) in get_page_font_ids(pdf, page_id) {
            let fdict = match pdf.get_dictionary(fid) {
                Ok(d) => d,
                Err(_) => continue,
            };
            if !font_is_embedded_and_renderable(pdf, &fdict) {
                continue;
            }
            if let Ok(Object::Name(n)) = fdict.get(b"BaseFont".as_ref()) {
                let base = String::from_utf8_lossy(n).to_string();
                if !base.is_empty() {
                    out.insert(base.to_lowercase());
                    let stripped = strip_subset_prefix(&base);
                    if !stripped.is_empty() {
                        out.insert(stripped.to_lowercase());
                    }
                }
            }
        }
    }
    out
}

/// 【唯一判据】字体是否"已内嵌且可直接渲染"。
///
/// 门控（是否允许替换）与名单收集（JS 端是否允许顶替）**必须共用本函数**。
/// 历史上这两处曾分别调用 `fontfile_stream_ok` 与 `fontfile_stream_ok_expand`，
/// 导致 Type0 字体（FontFile2 藏在 DescendantFonts 之下）被判为"未内嵌"而遭替换，
/// 42KB 的文档被撑到 16MB，并带来字形/字重/字宽三重失真。
pub fn font_is_embedded_and_renderable(doc: &Document, dict: &Dictionary) -> bool {
    is_font_embedded(doc, dict) && fontfile_stream_ok_expand(doc, dict)
}

/// 与 `fontfile_stream_ok` 等价，但额外覆盖 Type0 的 DescendantFonts 路径。
/// （`fontfile_stream_ok` 只查当前字典；收集清单时需要确保后代字体也校验到。）
fn fontfile_stream_ok_expand(doc: &Document, dict: &Dictionary) -> bool {
    if fontfile_stream_ok(doc, dict) {
        return true;
    }
    if let Ok(Object::Array(arr)) = dict.get(b"DescendantFonts".as_ref()) {
        for d in arr.iter() {
            match d {
                Object::Reference(rid) => {
                    if let Ok(cdf) = doc.get_dictionary(*rid) {
                        if fontfile_stream_ok(doc, &cdf) {
                            return true;
                        }
                    }
                }
                Object::Dictionary(cdf) => {
                    if fontfile_stream_ok(doc, cdf) {
                        return true;
                    }
                }
                _ => {}
            }
        }
    }
    false
}/// 判断字体的 DescendantFont 是否为 CIDFontType2 (TrueType outlines)
/// Identity-H + CIDFontType2 时, 内容流中的字符码通常是 GID
fn is_cidfont_type2(doc: &Document, dict: &Dictionary) -> bool {
    get_cidfont_type2_descendant(doc, dict).is_some()
}

/// 返回 CIDFontType2 后代字体的对象 ID (若有)
fn get_cidfont_type2_descendant(doc: &Document, dict: &Dictionary) -> Option<ObjectId> {
    if let Ok(df) = dict.get(b"DescendantFonts".as_ref()) {
        if let Object::Array(arr) = df {
            for d in arr.iter() {
                if let Object::Reference(rid) = d {
                    if let Ok(cdf) = doc.get_dictionary(*rid) {
                        if let Ok(Object::Name(n)) = cdf.get(b"Subtype".as_ref()) {
                            let s = String::from_utf8_lossy(n);
                            if s.eq_ignore_ascii_case("CIDFontType2") {
                                return Some(*rid);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// 读取 CIDFontType2 的 CIDToGIDMap, 返回 cid -> gid 映射。
/// 若字典显式 /CIDToGIDMap /Identity 或缺失, 返回空 (表示 cid=gid)。
fn read_cid_to_gid_map(doc: &Document, desc_id: ObjectId) -> Option<HashMap<u32, u32>> {
    let cdf = doc.get_dictionary(desc_id).ok()?;
    let cm = cdf.get(b"CIDToGIDMap".as_ref()).ok()?;
    match cm {
        Object::Name(n) if n.as_slice() == b"Identity" => return Some(HashMap::new()),
        Object::Reference(rid) => {
            let obj = doc.get_object(*rid).ok()?;
            let stream = obj.as_stream().ok()?;
            let data = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
            let mut map = HashMap::new();
            for (cid, chunk) in data.chunks_exact(2).enumerate() {
                let gid = u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
                map.insert(cid as u32, gid);
            }
            return Some(map);
        }
        _ => {}
    }
    None
}

/// 根据 (可选) CIDToGIDMap 与 GID->Unicode 映射构建 CID->Unicode 映射。
/// 若 cid_to_gid 为空, 则假设 cid=gid, 直接返回 gid_to_unicode 的克隆。
fn build_cid_to_unicode_from_gid(
    cid_to_gid: &HashMap<u32, u32>,
    gid_to_unicode: &HashMap<u32, u32>,
) -> HashMap<u32, u32> {
    if cid_to_gid.is_empty() {
        return gid_to_unicode.clone();
    }
    let mut map = HashMap::with_capacity(cid_to_gid.len());
    for (cid, gid) in cid_to_gid {
        if let Some(&u) = gid_to_unicode.get(gid) {
            map.insert(*cid, u);
        }
    }
    map
}

/// 取字体字典内嵌字体字节 (优先 TrueType 的 FontFile2, 其次 CFF 的 FontFile3)
fn get_embedded_font_bytes(doc: &Document, dict: &Dictionary) -> Option<Vec<u8>> {
    for key in [b"FontFile2".as_ref(), b"FontFile3".as_ref(), b"FontFile".as_ref()] {
        if let Ok(ff) = dict.get(key) {
            let stream_ref: &Object = match ff {
                Object::Reference(rid) => doc.get_object(*rid).ok()?,
                _ => ff,
            };
            if let Ok(s) = stream_ref.as_stream() {
                // 字体流通常会被 FlateDecode 压缩, 先尝试解压
                return s.decompressed_content().ok().or_else(|| Some(s.content.clone()));
            }
        }
    }
    if let Ok(df) = dict.get(b"DescendantFonts".as_ref()) {
        if let Object::Array(arr) = df {
            for d in arr.iter() {
                if let Object::Reference(rid) = d {
                    if let Ok(cdf) = doc.get_dictionary(*rid) {
                        if let Some(b) = get_embedded_font_bytes(doc, &cdf) {
                            return Some(b);
                        }
                    }
                }
            }
        }
    }
    // 新增：FontFile2/3 也可能在 FontDescriptor 字典中
    if let Ok(fd) = dict.get(b"FontDescriptor".as_ref()) {
        let fd_ref: &Object = match fd {
            Object::Reference(rid) => doc.get_object(*rid).ok()?,
            _ => fd,
        };
        if let Ok(fd_dict) = fd_ref.as_dict() {
            if let Some(b) = get_embedded_font_bytes(doc, fd_dict) {
                return Some(b);
            }
        }
    }
    None
}

/// 取字体字典的 ToUnicode 流字节
fn get_font_tounicode(doc: &Document, dict: &Dictionary) -> Option<Vec<u8>> {
    if let Ok(tu) = dict.get(b"ToUnicode".as_ref()) {
        let stream_ref: &Object = match tu {
            Object::Reference(rid) => doc.get_object(*rid).ok()?,
            _ => tu,
        };
        if let Ok(s) = stream_ref.as_stream() {
            return s.decompressed_content().ok().or_else(|| Some(s.content.clone()));
        }
    }
    None
}

/// 根据字体字典推断内容流字符码编码方式
fn detect_encoding(font_dict: &Dictionary) -> Option<CodeEncoding> {
    let subtype = font_dict.get(b"Subtype".as_ref()).ok();
    let is_type0 = matches!(subtype, Some(Object::Name(s)) if s.as_slice() == b"Type0");

    let encoding = font_dict.get(b"Encoding".as_ref()).ok();
    let enc_lower = match encoding {
        Some(Object::Name(n)) => String::from_utf8_lossy(n).to_lowercase(),
        _ => String::new(),
    };

    if is_type0 {
        if enc_lower.contains("identity") {
            return Some(CodeEncoding::IdentityCid);
        }
        if enc_lower.contains("ucs2")
            || enc_lower.contains("utf16")
            || enc_lower.contains("ucs")
        {
            return Some(CodeEncoding::Unicode2Byte);
        }
        // 非 Unicode 的 Adobe 排序 (GBK/GB/CNS/B5 等) 需要额外 CMap, 暂不处理
        if let Some(Object::Dictionary(cm)) = encoding {
            if let Ok(ordering) = cm.get(b"Ordering".as_ref()) {
                if let Object::String(o, _) = ordering {
                    let ostr = String::from_utf8_lossy(o).to_lowercase();
                    if ostr.contains("gb")
                        || ostr.contains("cns")
                        || ostr.contains("japan")
                        || ostr.contains("korea")
                    {
                        return None;
                    }
                }
            }
        }
        // 兜底: 当作 2 字节 Unicode
        Some(CodeEncoding::Unicode2Byte)
    } else {
        Some(CodeEncoding::WinAnsi1Byte)
    }
}

// ============================================================
// TrueType cmap 解析 — GID -> Unicode
  // ============================================================

  fn parse_truetype_gid_to_unicode(ttf: &[u8]) -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    let head = if ttf.len() >= 4 { format!("{:02x} {:02x} {:02x} {:02x}", ttf[0], ttf[1], ttf[2], ttf[3]) } else { "too short".to_string() };
    web_sys::console::log_1(&format!("[parse_truetype_gid_to_unicode] input len={} head={}", ttf.len(), head).into());
    if ttf.len() < 12 {
        return map;
    }
    let num_tables = u16::from_be_bytes([ttf[4], ttf[5]]) as usize;
    let mut cmap_off: Option<usize> = None;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        if rec + 16 > ttf.len() {
            break;
        }
        if &ttf[rec..rec + 4] == b"cmap" {
            cmap_off = Some(u32::from_be_bytes([ttf[rec + 8], ttf[rec + 9], ttf[rec + 10], ttf[rec + 11]]) as usize);
            break;
        }
    }
    let cmap_off = match cmap_off {
        Some(o) => {
            web_sys::console::log_1(&format!("[parse_truetype_gid_to_unicode] found cmap table at offset={}", o).into());
            o
        }
        None => {
            web_sys::console::log_1(&format!("[parse_truetype_gid_to_unicode] no cmap table found").into());
            return map;
        }
    };
    if cmap_off + 4 > ttf.len() {
        return map;
    }
    let num_sub = u16::from_be_bytes([ttf[cmap_off + 2], ttf[cmap_off + 3]]) as usize;
    // 选 Unicode 子表: 优先 platform=0, 其次 (3,1)/(3,10)
    let mut chosen: Option<usize> = None;
    for i in 0..num_sub {
        let e = cmap_off + 4 + i * 8;
        if e + 8 > ttf.len() {
            break;
        }
        let plat = u16::from_be_bytes([ttf[e], ttf[e + 1]]);
        let enc = u16::from_be_bytes([ttf[e + 2], ttf[e + 3]]);
        let off = u32::from_be_bytes([ttf[e + 4], ttf[e + 5], ttf[e + 6], ttf[e + 7]]) as usize;
        let is_unicode = plat == 0 || (plat == 3 && (enc == 1 || enc == 10));
        if is_unicode {
            if chosen.is_none() || plat == 0 {
                chosen = Some(cmap_off + off);
            }
        }
    }
    let sub = match chosen {
        Some(s) => s,
        None => return map,
    };
    if sub + 2 > ttf.len() {
        return map;
    }
    let fmt = u16::from_be_bytes([ttf[sub], ttf[sub + 1]]);
    web_sys::console::log_1(&format!("[parse_truetype_gid_to_unicode] selected cmap subtable format={}", fmt).into());
    match fmt {
        4 => parse_cmap4(ttf, sub, &mut map),
        12 => parse_cmap12(ttf, sub, &mut map),
        _ => {}
    }
    web_sys::console::log_1(&format!("[parse_truetype_gid_to_unicode] result mappings={}", map.len()).into());
    map
}

fn parse_cmap4(ttf: &[u8], base: usize, map: &mut HashMap<u32, u32>) {
    if base + 14 > ttf.len() {
        return;
    }
    let segcount = u16::from_be_bytes([ttf[base + 6], ttf[base + 7]]) as usize / 2;
    if segcount == 0 {
        return;
    }
    let e = base + 14;
    let mut endcode = Vec::with_capacity(segcount);
    for i in 0..segcount {
        endcode.push(u16::from_be_bytes([ttf[e + i * 2], ttf[e + i * 2 + 1]]));
    }
    let s = e + segcount * 2 + 2; // 跳过保留 u16
    let mut startcode = Vec::with_capacity(segcount);
    for i in 0..segcount {
        startcode.push(u16::from_be_bytes([ttf[s + i * 2], ttf[s + i * 2 + 1]]));
    }
    let id = s + segcount * 2;
    let mut iddelta = Vec::with_capacity(segcount);
    for i in 0..segcount {
        iddelta.push(i16::from_be_bytes([ttf[id + i * 2], ttf[id + i * 2 + 1]]));
    }
    let ir = id + segcount * 2;
    let mut idrangeoff = Vec::with_capacity(segcount);
    for i in 0..segcount {
        idrangeoff.push(u16::from_be_bytes([ttf[ir + i * 2], ttf[ir + i * 2 + 1]]));
    }
    for i in 0..segcount {
        let start = startcode[i];
        let end = endcode[i];
        let delta = iddelta[i];
        let ro = idrangeoff[i];
        if start == 0xFFFF && end == 0xFFFF {
            continue;
        }
        let mut c = start;
        loop {
            let glyph: u16 = if ro == 0 {
                ((c as i32 + delta as i32) & 0xFFFF) as u16
            } else {
                let idx = ir + i * 2 + (c - start) as usize * 2 + ro as usize;
                if idx + 2 > ttf.len() {
                    break;
                }
                let g = u16::from_be_bytes([ttf[idx], ttf[idx + 1]]);
                if g == 0 {
                    0
                } else {
                    ((g as i32 + delta as i32) & 0xFFFF) as u16
                }
            };
            if glyph != 0 {
                map.insert(glyph as u32, c as u32);
            }
            if c == 0xFFFF {
                break;
            }
            c = c.wrapping_add(1);
        }
    }
}

fn parse_cmap12(ttf: &[u8], base: usize, map: &mut HashMap<u32, u32>) {
    // format=12 子表结构: format(2) + reserved(2) + length(4) + language(4) + nGroups(4) + groups[]
    if base + 16 > ttf.len() {
        return;
    }
    let ngroups = u32::from_be_bytes([ttf[base + 12], ttf[base + 13], ttf[base + 14], ttf[base + 15]]) as usize;
    let mut p = base + 16;
    let mut total_inserted = 0usize;
    const MAX_RANGE: u32 = 100_000;
    for i in 0..ngroups {
        if p + 12 > ttf.len() {
            web_sys::console::warn_1(&format!("[parse_cmap12] group {} exceeds table length, stop", i).into());
            break;
        }
        let startc = u32::from_be_bytes([ttf[p], ttf[p + 1], ttf[p + 2], ttf[p + 3]]);
        let endc = u32::from_be_bytes([ttf[p + 4], ttf[p + 5], ttf[p + 6], ttf[p + 7]]);
        let startg = u32::from_be_bytes([ttf[p + 8], ttf[p + 9], ttf[p + 10], ttf[p + 11]]);
        if endc < startc || (endc - startc) > MAX_RANGE {
            web_sys::console::warn_1(&format!("[parse_cmap12] group {} invalid range: start={} end={}", i, startc, endc).into());
            p += 12;
            continue;
        }
        let mut c = startc;
        let mut g = startg;
        loop {
            map.insert(g, c);
            total_inserted += 1;
            if c == endc {
                break;
            }
            c = c.wrapping_add(1);
            g = g.wrapping_add(1);
        }
        p += 12;
    }
    web_sys::console::log_1(&format!("[parse_cmap12] groups={} inserted={}", ngroups, total_inserted).into());
}

// ============================================================
// 源 ToUnicode 解析 — CID -> Unicode
// ============================================================

/// CJK  radicals supplement (U+2E80~2EFF) 没有 NFKC 分解, 用硬编码表把常见字根归一到
/// 对应标准汉字, 避免渲染成字根形 (如 ⺠→民, ⻓→长)。
/// 仅覆盖实测遇到的少量字根, 其余字根保持原值(视觉差异极小)。
const RADICAL_SUPPLEMENT_MAP: &[(u32, u32)] = &[
    (0x2EA0, 0x6C11), // ⺠ → 民
    (0x2ED3, 0x957F), // ⻓ → 长
    (0x2E96, 0x624B), // ⺖ → 手
    (0x2E9F, 0x6708), // ⺟ → 月
    (0x2EA1, 0x6C34), // ⺡ → 水
    (0x2EB3, 0x706B), // ⺳ → 火
    (0x2EC8, 0x6728), // ⺨ → 木
    (0x2EE0, 0x91D1), // ⻠ → 金
    (0x2EE3, 0x571F), // ⻣ → 土
    (0x2EAA, 0x65E5), // ⺪ → 日
];

/// 仅对 CJK 兼容区码点 / Kangxi 字根 (U+F900~FAFF, U+2F800~2FA1F, U+2F00~2FDF) 做
/// NFKC 归一, 使其落到标准统一汉字, 从而命中 uni2cid.bin 中已有的标准 CID,
/// 避免渲染成豆腐块/字根形。全角标点等不在这些区间的码点保持不变, 避免提取文本
/// 与原文出现无谓差异。仅当归一化结果恰好是单个字符时才采用, 否则保留原值。
fn normalize_unicode(u: u32) -> u32 {
    let nfkc_range = (0x2F00..=0x2FDF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0x2F800..=0x2FA1F).contains(&u);
    if nfkc_range {
        if let Some(c) = char::from_u32(u) {
            let s: String = c.nfkc().collect();
            if s.chars().count() == 1 {
                if let Some(nc) = s.chars().next() {
                    return nc as u32;
                }
            }
        }
    }
    if (0x2E80..=0x2EFF).contains(&u) {
        for (k, v) in RADICAL_SUPPLEMENT_MAP {
            if *k == u {
                return *v;
            }
        }
    }
    u
}

fn parse_tounicode_cid_to_unicode(cm: &[u8]) -> HashMap<u32, u32> {
    let mut map: HashMap<u32, u32> = HashMap::new();
    let data = cm;
    let mut i = 0usize;
    const MAX_ENTRIES: u32 = 500_000; // 防止 0xFFFFFFFF 全量范围导致 OOM
    // 最长关键字 (beginbfchar / beginbfrange / endbfchar / endbfrange) 均为 11 字节,
    // 故循环条件必须保证 i+11 不越界, 否则 data[i..i+11] 会 panic。
    while i + 11 <= data.len() {
        if map.len() as u32 >= MAX_ENTRIES {
            break;
        }
        // 查找 "beginbfchar" / "beginbfrange"
        if &data[i..i + 11] == b"beginbfchar" {
            i += 11;
            // 读取到 endbfchar (9 字节); 用 i+11<=len 同时覆盖 endbfrange 的安全性
            while i + 11 <= data.len() && &data[i..i + 9] != b"endbfchar" {
                if map.len() as u32 >= MAX_ENTRIES {
                    break;
                }
                if let (Some(cid), ni) = read_hex(data, i) {
                    if let (Some(uni), ni2) = read_hex(data, ni) {
                        map.insert(cid, normalize_unicode(uni));
                        i = ni2;
                        continue;
                    }
                }
                i += 1;
            }
        } else if &data[i..i + 11] == b"beginbfrange" {
            i += 11;
            while i + 11 <= data.len() && &data[i..i + 11] != b"endbfrange" {
                if map.len() as u32 >= MAX_ENTRIES {
                    break;
                }
                if let (Some(sc), ni) = read_hex(data, i) {
                    if let (Some(ec), ni2) = read_hex(data, ni) {
                        // 下一个要么是 <startunic> 要么是 [ ... ]
                        if let (Some(su), ni3) = read_hex(data, ni2) {
                            let mut c = sc;
                            let mut u = su;
                            let mut steps = 0u32;
                                while c <= ec {
                                map.insert(c, normalize_unicode(u));
                                if c == 0xFFFF_FFFF || steps >= 200_000 {
                                    break;
                                }
                                c = c.wrapping_add(1);
                                u = u.wrapping_add(1);
                                steps += 1;
                            }
                            i = ni3;
                            continue;
                        } else if data[ni2..].starts_with(b"[") {
                            // 逐字映射数组
                            let mut j = ni2 + 1;
                            let mut c = sc;
                            let mut steps = 0u32;
                            while j < data.len() && data[j] != b']' {
                                if steps >= 200_000 {
                                    break;
                                }
                                if let (Some(u), nj) = read_hex(data, j) {
                                    map.insert(c, normalize_unicode(u));
                                    if c == ec {
                                        break;
                                    }
                                    c = c.wrapping_add(1);
                                    j = nj;
                                    steps += 1;
                                    continue;
                                }
                                j += 1;
                            }
                            i = j + 1;
                            continue;
                        }
                    }
                }
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    map
}

/// 从 data[start..] 读取下一个 <hex> 十六进制串, 返回 (value, 下一个绝对索引)
///
/// 注意: 返回的是绝对索引 (相对于 data 起始), 调用方必须直接赋值回游标 i,
/// 不能再叠加子切片偏移, 否则会回到文件头部反复解析同一区域。
fn read_hex(data: &[u8], start: usize) -> (Option<u32>, usize) {
    let mut i = start;
    while i < data.len() && data[i] != b'<' {
        i += 1;
    }
    if i >= data.len() {
        return (None, data.len());
    }
    i += 1; // 跳过 <
    let s = i;
    while i < data.len() && data[i] != b'>' {
        i += 1;
    }
    if i >= data.len() {
        return (None, data.len());
    }
    let hex = &data[s..i];
    i += 1; // 跳过 >
    let v = std::str::from_utf8(hex)
        .ok()
        .and_then(|h| u32::from_str_radix(h, 16).ok());
    match v {
        Some(v) => (Some(v), i),
        None => (None, i),
    }
}

// ============================================================
// ToUnicode CMap 生成 (NotoSansSC CID -> Unicode)
// ============================================================

/// 给 unicode 码点打分: 值越小越"标准"/越优先写入 ToUnicode。
/// 字体 cmap 中同一个 CID 常对应多个码点: 标准统一汉字 / CJK 兼容区 /
/// Kangxi 字根 / CJK 字根补充。文本提取必须映射到最标准的那个, 否则会导出
/// ⼀(Kangxi) 而非 一(统一汉字)。注意 Kangxi 字根 (U+2F00~) 数值小于统一汉字
/// (U+4E00~), 故不能简单按数值最小去重, 必须按"标准度"去重。
fn unicode_priority(u: u32) -> u8 {
    if (0x3400..=0x9FFF).contains(&u) {
        0 // 标准 CJK 统一汉字 (含扩展A): 最优先
    } else if (0xF900..=0xFAFF).contains(&u) {
        1 // CJK 兼容表意文字: 次优先
    } else if (0x2E80..=0x2EFF).contains(&u) {
        2 // CJK 字根补充: 低优先
    } else if (0x2F00..=0x2FDF).contains(&u) {
        3 // Kangxi 字根: 最低优先 (数值虽小, 但非标准)
    } else if (0x2F800..=0x2FA1F).contains(&u) {
        4 // CJK 兼容表意文字补充: 最低优先
    } else {
        0 // 其余 (标点/拉丁/片假名等) 视为标准, 保留
    }
}

fn build_to_unicode_cmap(uni2cid: &HashMap<u32, u32>) -> Vec<u8> {
    let mut cid2uni: Vec<(u32, u32)> = uni2cid.iter().map(|(u, c)| (*c, *u)).collect();
    // 同一 CID 可能同时对应标准码点与 CJK 兼容区/Kangxi 字根码点 (字体 cmap 同时含
    // 两者, 如 U+2F00 与 U+4E00 都指向"一"的同一 CID)。排序时先按 cid, 再按标准度
    // (unicode_priority 越小越标准), 再按 unicode 升序; 然后对每个 cid 保留第一条
    // (=优先级最高=标准统一汉字) 的条目, 使生成的 ToUnicode 文本提取结果与原文一致,
    // 且不影响渲染 (CID 不变, 字形不变)。
    cid2uni.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| unicode_priority(a.1).cmp(&unicode_priority(b.1)))
            .then_with(|| a.1.cmp(&b.1))
    });
    cid2uni.dedup_by_key(|(cid, _)| *cid);

    let mut out = String::new();
    out.push_str("/CIDInit /ProcSet findresource begin\n");
    out.push_str("12 dict begin\n");
    out.push_str("begincmap\n");
    out.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n");
    out.push_str("/CMapName /Adobe-Identity-UCS def\n");
    out.push_str("/CMapType 2 def\n");
    out.push_str("1 begincodespacerange\n");
    out.push_str("<0000> <FFFF>\n");
    out.push_str("endcodespacerange\n");
    for chunk in cid2uni.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (cid, uni) in chunk {
            out.push_str(&format!("<{:04X}> <{:04X}>\n", cid, uni));
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\n");
    out.push_str("CMapName currentdict /CMap defineresource pop\n");
    out.push_str("end end\n");
    out.into_bytes()
}

/// 从 OpenType/CFF 字体文件中提取裸 CFF 表数据。
/// CIDFontType0 的 FontFile3 需要裸 CFF 数据(而非完整 OTF 包装),否则 PDFium 无法解析。
fn extract_cff_from_opentype(font_data: &[u8]) -> Option<Vec<u8>> {
    if font_data.len() < 12 {
        return None;
    }
    let num_tables = u16::from_be_bytes([font_data[4], font_data[5]]) as usize;
    let mut off = 12;
    for _ in 0..num_tables {
        if off + 16 > font_data.len() {
            return None;
        }
        let tag = &font_data[off..off + 4];
        let t_off = u32::from_be_bytes([
            font_data[off + 8],
            font_data[off + 9],
            font_data[off + 10],
            font_data[off + 11],
        ]) as usize;
        let t_len = u32::from_be_bytes([
            font_data[off + 12],
            font_data[off + 13],
            font_data[off + 14],
            font_data[off + 15],
        ]) as usize;
        if tag == b"CFF " {
            if t_off + t_len > font_data.len() {
                return None;
            }
            return Some(font_data[t_off..t_len + t_off].to_vec());
        }
        off += 16;
    }
    None
}

// ============================================================
// 字体度量提取 — 供 /W 字宽表与 /FontDescriptor 使用
// ============================================================

/// 在 OpenType 目录中查找指定表的 (offset, length)。
/// 返回的是相对整份字体数据的绝对偏移。
fn otf_table_range(font_data: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
    if font_data.len() < 12 {
        return None;
    }
    let num_tables = u16::from_be_bytes([font_data[4], font_data[5]]) as usize;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        if rec + 16 > font_data.len() {
            return None;
        }
        if &font_data[rec..rec + 4] == tag {
            let off = u32::from_be_bytes([
                font_data[rec + 8],
                font_data[rec + 9],
                font_data[rec + 10],
                font_data[rec + 11],
            ]) as usize;
            let len = u32::from_be_bytes([
                font_data[rec + 12],
                font_data[rec + 13],
                font_data[rec + 14],
                font_data[rec + 15],
            ]) as usize;
            if off + len > font_data.len() {
                return None;
            }
            return Some((off, len));
        }
    }
    None
}

/// CFF INDEX 解析: 返回各条目在 (整体字体数据) 中的 (起点, 长度)。
/// `base` 是 CFF 表在整份字体数据中的起始偏移(或 0, 当传入的是裸 CFF)。
fn cff_read_index(data: &[u8], base: usize, pos: usize) -> Option<(Vec<(usize, usize)>, usize)> {
    if base + pos + 2 > data.len() {
        return None;
    }
    let count = u16::from_be_bytes([data[base + pos], data[base + pos + 1]]) as usize;
    if count == 0 {
        return Some((Vec::new(), pos + 2));
    }
    let off_size = *data.get(base + pos + 2)? as usize;
    if !(1..=4).contains(&off_size) {
        return None;
    }
    let offs_start = pos + 3;
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let p = base + offs_start + i * off_size;
        if p + off_size > data.len() {
            return None;
        }
        let mut v: usize = 0;
        for k in 0..off_size {
            v = (v << 8) | data[p + k] as usize;
        }
        offsets.push(v);
    }
    // INDEX 的偏移是 1-based, 且所有条目共享同一个 data 基准
    let items_start = offs_start + (count + 1) * off_size - 1;
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let s = items_start + offsets[i];
        let e = items_start + offsets[i + 1];
        if base + e > data.len() || e < s {
            return None;
        }
        items.push((s, e - s));
    }
    let next = items_start + offsets[count];
    Some((items, next))
}

/// 解析 CFF TopDICT, 提取需要定位的字号信息。
/// 返回 (charset_offset, charstrings_offset)。
fn cff_topdict_fields(data: &[u8], base: usize) -> Option<(usize, usize)> {
    let hdr_size = *data.get(base + 2)? as usize;
    let mut pos = hdr_size;
    // Name INDEX
    let (_, next) = cff_read_index(data, base, pos)?;
    pos = next;
    // Top DICT INDEX
    let (topdicts, next) = cff_read_index(data, base, pos)?;
    pos = next;
    let _ = pos;
    let (td_start, td_len) = *topdicts.first()?;
    let td = data.get(base + td_start..base + td_start + td_len)?;

    let mut charset: Option<usize> = None;
    let mut charstrings: Option<usize> = None;
    let mut stack: Vec<f64> = Vec::new();
    let mut i = 0usize;
    while i < td.len() {
        let b = td[i];
        match b {
            // 运算符
            0..=21 => {
                let op: i32 = if b == 12 {
                    i += 1;
                    if i >= td.len() {
                        break;
                    }
                    1200 + td[i] as i32
                } else {
                    b as i32
                };
                if op == 15 {
                    charset = stack.last().map(|v| *v as usize);
                } else if op == 17 {
                    charstrings = stack.last().map(|v| *v as usize);
                }
                stack.clear();
                i += 1;
            }
            28 => {
                if i + 2 >= td.len() {
                    break;
                }
                stack.push(i16::from_be_bytes([td[i + 1], td[i + 2]]) as f64);
                i += 3;
            }
            29 => {
                if i + 4 >= td.len() {
                    break;
                }
                stack.push(i32::from_be_bytes([td[i + 1], td[i + 2], td[i + 3], td[i + 4]]) as f64);
                i += 5;
            }
            30 => {
                // 实数字符串, 本用途不需要其值
                i += 1;
                while i < td.len() {
                    let v = td[i];
                    i += 1;
                    if v & 0x0F == 0x0F || v >> 4 == 0x0F {
                        break;
                    }
                }
                stack.clear();
            }
            32..=246 => {
                stack.push((b as i32 - 139) as f64);
                i += 1;
            }
            247..=250 => {
                if i + 1 >= td.len() {
                    break;
                }
                stack.push(((b as i32 - 247) * 256 + td[i + 1] as i32 + 108) as f64);
                i += 2;
            }
            251..=254 => {
                if i + 1 >= td.len() {
                    break;
                }
                stack.push((-(b as i32 - 251) * 256 - td[i + 1] as i32 - 108) as f64);
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    Some((charset?, charstrings?))
}

/// 由 CFF charset 建立 CID -> GID 映射。
///
/// NotoSansSC 是 CID-keyed CFF, **CID 与 GID 并不相等**(实测 gid=372 之后开始分叉),
/// 因此必须读 charset 建立映射, 不能直接把 CID 当作 hmtx 下标。
fn build_cid_to_gid_from_cff(font_data: &[u8]) -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    let (cff_off, cff_len) = match otf_table_range(font_data, b"CFF ") {
        Some(v) => v,
        None => return map,
    };
    let _ = cff_len;
    let (charset_rel, _) = match cff_topdict_fields(font_data, cff_off) {
        Some(v) => v,
        None => return map,
    };
    // 字形数量取自 maxp.numGlyphs
    let num_glyphs = otf_table_range(font_data, b"maxp")
        .and_then(|(o, l)| {
            if l >= 6 {
                Some(u16::from_be_bytes([font_data[o + 4], font_data[o + 5]]) as usize)
            } else {
                None
            }
        })
        .unwrap_or(0);
    if num_glyphs == 0 {
        return map;
    }
    // charset 偏移: 0=ISOAdobe, 1=Expert, 2=ExpertSubset, 其余为实际偏移
    if charset_rel <= 2 {
        // 预定义 charset 时 GID 顺序即对应预定义顺序, 本项目字体不会走这条
        return map;
    }
    let mut pos = cff_off + charset_rel;
    if pos >= font_data.len() {
        return map;
    }
    let fmt = font_data[pos];
    pos += 1;
    map.insert(0, 0); // GID 0 恒为 .notdef / CID 0
    let mut gid: u32 = 1;
    match fmt {
        0 => {
            while (gid as usize) < num_glyphs {
                if pos + 2 > font_data.len() {
                    return map;
                }
                let cid = u16::from_be_bytes([font_data[pos], font_data[pos + 1]]) as u32;
                map.entry(cid).or_insert(gid);
                pos += 2;
                gid += 1;
            }
        }
        1 | 2 => {
            while (gid as usize) < num_glyphs {
                if pos + 2 > font_data.len() {
                    return map;
                }
                let first = u16::from_be_bytes([font_data[pos], font_data[pos + 1]]) as u32;
                pos += 2;
                let n_left = if fmt == 1 {
                    if pos >= font_data.len() {
                        return map;
                    }
                    let v = font_data[pos] as u32;
                    pos += 1;
                    v
                } else {
                    if pos + 2 > font_data.len() {
                        return map;
                    }
                    let v = u16::from_be_bytes([font_data[pos], font_data[pos + 1]]) as u32;
                    pos += 2;
                    v
                };
                for k in 0..=n_left {
                    if (gid as usize) >= num_glyphs {
                        break;
                    }
                    map.entry(first + k).or_insert(gid);
                    gid += 1;
                }
            }
        }
        _ => {}
    }
    map
}

/// 读取 hmtx 表中每个 GID 的 advance width (已按 unitsPerEm 归一到 1000)。
fn read_gid_advance_widths(font_data: &[u8]) -> Vec<u16> {
    let (ho, hl) = match otf_table_range(font_data, b"hhea") {
        Some(v) if v.1 >= 36 => v,
        _ => return Vec::new(),
    };
    let _ = hl;
    let num_hmetrics = u16::from_be_bytes([font_data[ho + 34], font_data[ho + 35]]) as usize;
    let num_glyphs = otf_table_range(font_data, b"maxp")
        .and_then(|(o, l)| {
            if l >= 6 {
                Some(u16::from_be_bytes([font_data[o + 4], font_data[o + 5]]) as usize)
            } else {
                None
            }
        })
        .unwrap_or(num_hmetrics);
    let units_per_em = otf_table_range(font_data, b"head")
        .and_then(|(o, l)| {
            if l >= 20 {
                Some(u16::from_be_bytes([font_data[o + 18], font_data[o + 19]]) as f64)
            } else {
                None
            }
        })
        .unwrap_or(1000.0);
    let (mo, ml) = match otf_table_range(font_data, b"hmtx") {
        Some(v) => v,
        None => return Vec::new(),
    };
    if num_hmetrics == 0 {
        return Vec::new();
    }
    let scale = if units_per_em > 0.0 { 1000.0 / units_per_em } else { 1.0 };
    let mut adv = Vec::with_capacity(num_glyphs);
    let mut last: u16 = 0;
    for g in 0..num_glyphs {
        let w = if g < num_hmetrics {
            let p = mo + g * 4;
            if p + 2 > mo + ml {
                break;
            }
            let raw = u16::from_be_bytes([font_data[p], font_data[p + 1]]) as f64;
            let scaled = (raw * scale).round() as i64;
            let scaled = scaled.clamp(0, 65535) as u16;
            last = scaled;
            scaled
        } else {
            // 超出 numberOfHMetrics 的字形沿用最后一个 advance width
            last
        };
        adv.push(w);
    }
    adv
}

/// 构建 PDF /W 字宽数组。
///
/// 只收录宽度 ≠ 默认值(DW=1000) 的 CID; 实测 NotoSansSC 中这类 CID 约 669 个,
/// 聚成约 35 个连续段, 序列化后仅约 3KB, 远小于整份字体。
/// 格式: `[ cid [w1 w2 ...] cid_start cid_end w ]`
fn build_cid_width_array(font_data: &[u8], uni2cid: &HashMap<u32, u32>) -> Vec<Object> {
    let mut result: Vec<Object> = Vec::new();
    let cid2gid = build_cid_to_gid_from_cff(font_data);
    if cid2gid.is_empty() {
        return result;
    }
    let adv = read_gid_advance_widths(font_data);
    if adv.is_empty() {
        return result;
    }

    // 收集 cid -> width (仅非默认宽度)
    let mut widths: Vec<(u32, u16)> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    for &cid in uni2cid.values() {
        if !seen.insert(cid) {
            continue;
        }
        if let Some(&gid) = cid2gid.get(&cid) {
            if let Some(&w) = adv.get(gid as usize) {
                if w != 1000 {
                    widths.push((cid, w));
                }
            }
        }
    }
    if widths.is_empty() {
        return result;
    }
    widths.sort_unstable_by_key(|&(c, _)| c);

    // 按连续 CID 合并为段, 段内逐个写宽度 (避免依赖 cid_start..cid_end 的单值语义)
    let mut i = 0usize;
    while i < widths.len() {
        let mut j = i;
        while j + 1 < widths.len() && widths[j + 1].0 == widths[j].0 + 1 {
            j += 1;
        }
        result.push(Object::Integer(widths[i].0 as i64));
        let mut arr = Vec::with_capacity(j - i + 1);
        for k in i..=j {
            arr.push(Object::Integer(widths[k].1 as i64));
        }
        result.push(Object::Array(arr));
        i = j + 1;
    }
    result
}

/// 从字体 OS/2 表判断是否粗体, 并给出 FontDescriptor 的 Flags 与
/// FontWeight / StemV。用于在只有一个 Regular 字体文件时, 通过 PDF 属性
/// 保留"粗体"的视觉语义(PDFium 会按 FontWeight/ForceBold 做合成加粗)。
struct FontWeightInfo {
    bold: bool,
    weight: i64,
    stem_v: i64,
    flags: i64,
}

fn detect_font_weight(font_data: &[u8], base_font_name: &str) -> FontWeightInfo {
    // 1) 字体名是否显式声明 Bold/Black/Heavy 等
    let lower = base_font_name.to_lowercase();
    let name_bold = lower.contains("bold")
        || lower.contains("black")
        || lower.contains("heavy")
        || lower.contains("semibold")
        || lower.contains("demibold");

    // 2) OS/2.usWeightClass (偏移 4, u16) 与 fsSelection (偏移 62) 的 BOLD 位
    let mut os2_bold = false;
    let mut weight: i64 = 400;
    if let Some((o, l)) = otf_table_range(font_data, b"OS/2") {
        if l >= 6 {
            let us = u16::from_be_bytes([font_data[o + 4], font_data[o + 5]]) as i64;
            if (1..=1000).contains(&us) {
                weight = us;
            }
        }
        if l >= 64 {
            let fs = u16::from_be_bytes([font_data[o + 62], font_data[o + 63]]);
            // bit 5 = BOLD
            os2_bold = fs & 0x20 != 0;
        }
    }

    let bold = name_bold || os2_bold;
    // 只有一个物理字体文件时, 若目标需要粗体, 用 700 权重 + ForceBold 标记,
    // 让 PDFium 走合成加粗路径, 而不是静默退化为常规字重。
    let weight = if bold { 700 } else { weight };
    // StemV 粗略估计: 常规 ≈ 58~80, 粗体 ≈ 120~160 (仅影响部分渲染器的加粗判断)
    let stem_v = if bold { 140 } else { 80 };
    // Flags 采用原先已验证可用的 6 (Serif + Symbolic, 适配 Identity-H 的 CID 字体),
    // 粗体时额外置位 ForceBold。PDF 规范中 FontDescriptor 的 Flag 是 1-based 编号:
    //   bit 3 = Symbolic(值 4), bit 4 = Script, bit 19 = ForceBold(值 1<<18)
    let mut flags: i64 = 6;
    if bold {
        flags |= 1 << 18; // ForceBold
    }

    FontWeightInfo {
        bold,
        weight,
        stem_v,
        flags,
    }
}

/// 构建内嵌字体对象 (Type0 / Identity-H + CIDFontType0 / CIDFontType0C + ToUnicode)
/// 字体数据只嵌入一次, 返回的 Type0 对象 ID 可被多个页面/字体引用。
///
/// `base_font_name`: 被替换的原字体名(如 "FAAACA+SimSun,Bold"), 用于继承字重语义。
fn build_embedded_font(
    doc: &mut Document,
    font_data: &[u8],
    uni2cid: &HashMap<u32, u32>,
    base_font_name: &str,
) -> ObjectId {
    // CIDFontType0 的 FontFile3 必须是裸 CFF 数据。如果传入的是 OTF 包装,
    // 先提取 CFF 表;提取失败则回退到原始数据(保持对旧调用的兼容性)。
    let cff_data = extract_cff_from_opentype(font_data).unwrap_or_else(|| font_data.to_vec());
    let weight = detect_font_weight(font_data, base_font_name);
    web_sys::console::log_1(
        &format!(
            "[font_embed] build_embedded_font: input={} bytes, cff={} bytes, src={}, bold={}",
            font_data.len(),
            cff_data.len(),
            base_font_name,
            weight.bold
        )
        .into(),
    );

    // FontFile3 流 (CFF)
    let mut ff_dict = Dictionary::new();
    ff_dict.set(b"Length1".to_vec(), Object::Integer(cff_data.len() as i64));
    let fontfile_id = doc.add_object(Object::Stream(Stream::new(ff_dict, cff_data)));
    if let Ok(Object::Stream(s)) = doc.get_object_mut(fontfile_id) {
        s.dict
            .set(b"Subtype".to_vec(), Object::Name(b"CIDFontType0C".to_vec()));
    }

    // FontDescriptor
    let mut desc = Dictionary::new();
    desc.set(b"Type".to_vec(), Object::Name(b"FontDescriptor".to_vec()));
    desc.set(b"FontName".to_vec(), Object::Name(b"NotoSansSC-Regular".to_vec()));
    desc.set(b"Flags".to_vec(), Object::Integer(weight.flags));
    desc.set(
        b"FontBBox".to_vec(),
        Object::Array(vec![
            Object::Integer(-25),
            Object::Integer(-254),
            Object::Integer(1000),
            Object::Integer(880),
        ]),
    );
    desc.set(b"ItalicAngle".to_vec(), Object::Integer(0));
    desc.set(b"Ascent".to_vec(), Object::Integer(752));
    desc.set(b"Descent".to_vec(), Object::Integer(-271));
    desc.set(b"CapHeight".to_vec(), Object::Integer(737));
    desc.set(b"StemV".to_vec(), Object::Integer(weight.stem_v));
    desc.set(b"FontWeight".to_vec(), Object::Integer(weight.weight));
    if weight.bold {
        // 只有一个物理字体(Regular)时, 通过 ForceBold 让渲染器做合成加粗,
        // 避免原文的粗体标题退化成常规字重。
        desc.set(b"ForceBold".to_vec(), Object::Boolean(true));
    }
    desc.set(b"FontFile3".to_vec(), Object::Reference(fontfile_id));
    let desc_id = doc.add_object(Object::Dictionary(desc));

    // CIDFontType0
    let mut cidfont = Dictionary::new();
    cidfont.set(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    cidfont.set(b"Subtype".to_vec(), Object::Name(b"CIDFontType0".to_vec()));
    cidfont.set(b"BaseFont".to_vec(), Object::Name(b"NotoSansSC-Regular".to_vec()));
    let mut csi = Dictionary::new();
    csi.set(b"Registry".to_vec(), Object::String(b"(Adobe)".to_vec(), StringFormat::Literal));
    csi.set(b"Ordering".to_vec(), Object::String(b"(Identity)".to_vec(), StringFormat::Literal));
    csi.set(b"Supplement".to_vec(), Object::Integer(0));
    cidfont.set(b"CIDSystemInfo".to_vec(), Object::Dictionary(csi));
    cidfont.set(b"FontDescriptor".to_vec(), Object::Reference(desc_id));
    cidfont.set(b"DW".to_vec(), Object::Integer(1000));
    // /W 字宽表: 修正原实现只设 DW=1000 导致所有字形按 1000 计算的问题
    // (原文空格/部分标点实际宽 500, 不改会整体变宽、位置右移)。
    let w_array = build_cid_width_array(font_data, uni2cid);
    if !w_array.is_empty() {
        web_sys::console::log_1(
            &format!("[font_embed] /W 字宽表: {} 个元素", w_array.len()).into(),
        );
        cidfont.set(b"W".to_vec(), Object::Array(w_array));
    }
    let cidfont_id = doc.add_object(Object::Dictionary(cidfont));

    // ToUnicode
    let tou_data = build_to_unicode_cmap(uni2cid);
    let tou_id = doc.add_object(Object::Stream(Stream::new(Dictionary::new(), tou_data)));

    // Type0
    let mut type0 = Dictionary::new();
    type0.set(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    type0.set(b"Subtype".to_vec(), Object::Name(b"Type0".to_vec()));
    type0.set(b"BaseFont".to_vec(), Object::Name(b"NotoSansSC-Regular".to_vec()));
    type0.set(b"Encoding".to_vec(), Object::Name(b"Identity-H".to_vec()));
    type0.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Reference(cidfont_id)]));
    type0.set(b"ToUnicode".to_vec(), Object::Reference(tou_id));
    doc.add_object(Object::Dictionary(type0))
}

/// 取页面字体名 -> 字体对象 ID 的映射 (含继承的资源)
fn get_page_font_ids(doc: &Document, page_id: ObjectId) -> Vec<(String, ObjectId)> {
    let mut result = Vec::new();
    if let Ok((resources, inherited)) = doc.get_page_resources(page_id) {
        let mut dicts: Vec<&Dictionary> = Vec::new();
        if let Some(r) = resources {
            dicts.push(r);
        }
        for id in &inherited {
            if let Ok(d) = doc.get_dictionary(*id) {
                dicts.push(d);
            }
        }
        for dict in dicts {
            if let Ok(fonts) = dict.get(b"Font".as_ref()) {
                if let Object::Dictionary(fd) = fonts {
                    for (name, val) in fd.iter() {
                        if let Object::Reference(rid) = val {
                            result.push((String::from_utf8_lossy(name).to_string(), *rid));
                        }
                    }
                }
            }
        }
    }
    result
}

/// WinAnsi (cp1252) 单字节 -> Unicode
fn winansi_byte_to_unicode(b: u8) -> u32 {
    match b {
        0x00..=0x7F => b as u32,
        0x80 => 0x20AC,
        0x82 => 0x201A,
        0x83 => 0x0192,
        0x84 => 0x201E,
        0x85 => 0x2026,
        0x86 => 0x2020,
        0x87 => 0x2021,
        0x88 => 0x02C6,
        0x89 => 0x2030,
        0x8A => 0x0160,
        0x8B => 0x2039,
        0x8C => 0x0152,
        0x8E => 0x017D,
        0x91 => 0x2018,
        0x92 => 0x2019,
        0x93 => 0x201C,
        0x94 => 0x201D,
        0x95 => 0x2022,
        0x96 => 0x2013,
        0x97 => 0x2014,
        0x98 => 0x02DC,
        0x99 => 0x2122,
        0x9A => 0x0161,
        0x9B => 0x203A,
        0x9C => 0x0153,
        0x9E => 0x017E,
        0x9F => 0x0178,
        0xA0..=0xFF => 0x00A0 + (b as u32 - 0xA0),
        _ => 0xFFFD,
    }
}

/// 该字体是否需要中文替换 (避免对纯拉丁/符号字体无谓嵌入)
/// 判断字体是否"值得替换为 NotoSansSC"(仅 CJK)
///
/// ## 名称判据必须用"完整词", 不能用两字母子串
///
/// 原实现用 `lower.contains("gb")` / `"sc"` / `"tc"` / `"jp"` / `"kr"` 这类
/// **两字母子串**匹配, 会把无关字体名字里的偶然片段当成语言标记。
/// 实测踩坑: 标准 14 号符号字体 `ZapfDingbats` 的 "zapfDin**gb**ats" 含 `gb`,
/// 被判为 CJK 字体而替换。后果是**单字节编码的 Type1 符号字体被换成双字节
/// CID 字体**, `remap_string` 按 WinAnsi 逐字节展开成 2 字节 CID,
/// 字形与字宽全部错位(符号变豆腐块, 空格变宽)。
///
/// 现改为: 两字母语言标记必须在**词边界**上出现(如 `SimSun-GB`,
/// `STSong-SC`, 由 `-` / `,` / 空格 / 字符串边界分隔), 或与常见字体名词
/// (`song`/`hei`/`kai`/...)组合出现。`ZapfDingbats` 因此不再命中。
fn is_cjk_font(name: &str, code_to_unicode: &HashMap<u32, u32>, enc: CodeEncoding) -> bool {
    let lower = name.to_lowercase();

    // 明确的中文字体名词 —— 这些子串足够长, 不会被英文单词偶然包含
    if lower.contains("song")
        || lower.contains("hei")
        || lower.contains("kai")
        || lower.contains("fang")
        || lower.contains("ming")
        || lower.contains("noto")
        || lower.contains("stsong")
        || lower.contains("simsun")
        || lower.contains("cjk")
        || lower.contains("chinese")
        || lower.contains("yahei")
        || lower.contains("dengxian")
    {
        return true;
    }

    // 两字母语言标记必须落在词边界上:
    // 命中 "SimSun-GB" / "STSong,SC" / "MS Mincho JP" 这类命名,
    // 但不会命中 "ZapfDingbats"(gb 在词中间) 这类无关词。
    // 分隔符: 字符串首尾、'-'、','、'_'、'.'、' '、'+'
    for tag in ["gb", "sc", "tc", "jp", "kr"] {
        let bytes = lower.as_bytes();
        let tag_b = tag.as_bytes();
        let mut from = 0usize;
        while let Some(pos) = lower[from..].find(tag) {
            let start = from + pos;
            let end = start + tag_b.len();
            let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
            from = start + 1;
            if from >= lower.len() {
                break;
            }
        }
    }

    // 编码层面判断: Unicode 类 CJK CMap
    if matches!(enc, CodeEncoding::Unicode2Byte) {
        return true;
    }
    // 映射中包含 CJK 统一汉字
    code_to_unicode
        .values()
        .any(|&u| (0x3400..=0x9FFF).contains(&u) || (0xF900..=0xFAFF).contains(&u) || (0x20000..=0x2FA1F).contains(&u))
}

/// 把内容流中的一段字符码按编码方式改写为 2 字节 CID (NotoSansSC)
///
/// `code_to_unicode`: 源字符码 -> Unicode (IdentityCid / 源ToUnicode 时非空;
///                    Unicode2Byte / WinAnsi 时为空, 由 enc 直接推出 Unicode)
fn remap_string(
    s: &[u8],
    enc: CodeEncoding,
    code_to_unicode: &HashMap<u32, u32>,
    uni2cid: &HashMap<u32, u32>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    // 关键: 原实现查不到 CID 时写 unwrap_or(0), 而 CID 0 是 .notdef,
    // 渲染出来就是豆腐块。改为: 先按 Unicode 查 CID, 查不到时退回原字符码,
    // 让 PDFium 用字体自身的 .notdef 或兜底逻辑处理, 避免整字变方块。
    let push_cid = |out: &mut Vec<u8>, unicode: u32, raw_code: u32| {
        let cid = uni2cid.get(&unicode).copied().unwrap_or(raw_code & 0xFFFF);
        out.push((cid >> 8) as u8);
        out.push((cid & 0xFF) as u8);
    };
    match enc {
        CodeEncoding::Unicode2Byte => {
            let mut i = 0;
            while i + 1 < s.len() {
                let u = ((s[i] as u32) << 8) | (s[i + 1] as u32);
                push_cid(&mut out, u, u);
                i += 2;
            }
            if i < s.len() {
                let u = (s[i] as u32) << 8;
                push_cid(&mut out, u, u);
            }
        }
        CodeEncoding::WinAnsi1Byte => {
            for &b in s {
                let u = winansi_byte_to_unicode(b);
                push_cid(&mut out, u, b as u32);
            }
        }
        CodeEncoding::IdentityCid => {
            let mut i = 0;
            while i + 1 < s.len() {
                let code = ((s[i] as u32) << 8) | (s[i + 1] as u32);
                let u = code_to_unicode.get(&code).copied().unwrap_or(code);
                push_cid(&mut out, u, code);
                i += 2;
            }
            if i < s.len() {
                let code = (s[i] as u32) << 8;
                let u = code_to_unicode.get(&code).copied().unwrap_or(code);
                push_cid(&mut out, u, code);
            }
        }
    }
    out
}

/// 把内容流里"作为分隔符使用的"不可见字符归一为空格 (0x20)
///
/// ## 为什么需要这一步
///
/// PDF 规范 7.2.3 定义的空白字符共有 6 个:
/// `NUL(0x00)` `HT(0x09)` `LF(0x0A)` `FF(0x0C)` `CR(0x0D)` `SP(0x20)`。
///
/// 而 `lopdf 0.34` 的 `content_space()`(`src/nom_parser.rs:462`) 只认
/// `b" \t\r\n"` 四个, **漏掉了 NUL 与 FF**。更糟的是 `Content::decode`
/// 内部走 `strip_nom`, 它只取 `r.ok()` 而**不检查剩余输入**; 上层 `many0`
/// 遇到解析失败就停止 —— 于是"解析失败"被静默降级成"只解析出前半截操作列表",
/// 调用方完全无法察觉。
///
/// 实测 `D:/工作文档/高度不一致文件.pdf`(11 页) 每页内容流都夹着大量 NUL
/// 填充(第 1 页 3819 个), 全部落在 `( )` 字符串之外的空白位置。归一化前
/// `Content::decode` 只解析出 **1 个操作 `q`**, 重写并保存后整页内容流只剩
/// `"q "` 两个字节 —— 连图片(`/Im1 Do`)一起消失, 渲染出来就是纯白页。
/// (该文档用 Chrome 内置 PDFium 阅读器打开完全正常, 证明文档本身无误。)
///
/// ## 只改字符串与十六进制串之外的字节
///
/// - `( )` 字面量内是**文字内容**, 改动会破坏文档; 需处理 `\` 转义与嵌套括号
/// - `<...>` 十六进制串内是**二进制数据**, 必须原样保留
/// - `<<...>>` 是字典(出现在 BDC/DP 的属性参数里), 其内部 NUL 同样是分隔符,
///   应当归一化, 故与十六进制串区分对待
fn normalize_content_whitespace(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    // 状态栈: b'L' = 字面量字符串内部, b'D' = 字典内部(仍属"空白有效"区)
    let mut stack: Vec<u8> = Vec::new();
    let mut in_hex = false;
    let mut i = 0usize;
    while i < out.len() {
        let b = out[i];
        if in_hex {
            if b == b'>' {
                in_hex = false;
            }
            i += 1;
            continue;
        }
        if stack.last() == Some(&b'L') {
            // 字面量字符串内部: 只跟踪嵌套与转义, 不做任何替换
            match b {
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'(' => stack.push(b'L'),
                b')' => {
                    stack.pop();
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        // 以下是 Normal 或字典内部: NUL / FF 作为空白归一为空格
        match b {
            b'(' => {
                stack.push(b'L');
                i += 1;
            }
            b'<' => {
                if i + 1 < out.len() && out[i + 1] == b'<' {
                    stack.push(b'D');
                    i += 2;
                } else {
                    in_hex = true;
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < out.len() && out[i + 1] == b'>' {
                    if stack.last() == Some(&b'D') {
                        stack.pop();
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            0x00 | 0x0C => {
                out[i] = b' ';
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// 重写内容流操作: 跟踪当前字体, 对需要替换的字体改写字符码
fn rewrite_operations(
    ops: Vec<Operation>,
    font_map: &HashMap<String, (CodeEncoding, HashMap<u32, u32>)>,
    uni2cid: &HashMap<u32, u32>,
) -> Vec<Operation> {
    let mut out = Vec::with_capacity(ops.len());
    let mut current_font: Option<String> = None;
    use std::sync::{LazyLock, Mutex};
    static SAMPLED: LazyLock<Mutex<HashSet<String>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));

    for op in ops {
        if op.operator == "Tf" {
            if let Some(Object::Name(name)) = op.operands.get(0) {
                current_font = Some(String::from_utf8_lossy(name).to_string());
            }
            out.push(op);
            continue;
        }

        let info = current_font.as_ref().and_then(|f| font_map.get(f).cloned());

        match op.operator.as_str() {
            "Tj" => {
                if let Some((enc, c2u)) = info {
                    if let Some(Object::String(s, _)) = op.operands.get(0) {
                        let new_s = remap_string(s, enc, &c2u, uni2cid);
                        if let Ok(mut sampled) = SAMPLED.lock() {
                            if let Some(ref fname) = current_font {
                                if !s.is_empty() && sampled.insert(fname.clone()) {
                                    let raw_hex = s.iter().take(8).map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join("");
                                    let mapped_hex = new_s.iter().take(8).map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join("");
                                    web_sys::console::log_1(&format!("[font_embed][sample] font={} raw=<{}> mapped=<{}> enc={:?}", fname, raw_hex, mapped_hex, enc).into());
                                }
                            }
                        }
                        let mut new_args = op.operands.clone();
                        new_args[0] = Object::String(new_s, StringFormat::Hexadecimal);
                        out.push(Operation::new(&op.operator, new_args));
                        continue;
                    }
                }
                out.push(op);
            }
            "TJ" => {
                if let Some((enc, c2u)) = info {
                    let mut new_args = op.operands.clone();
                    if let Some(Object::Array(arr)) = new_args.get_mut(0) {
                        for item in arr.iter_mut() {
                            if let Object::String(s, _) = item {
                                *s = remap_string(s, enc, &c2u, uni2cid);
                            }
                        }
                    }
                    out.push(Operation::new(&op.operator, new_args));
                    continue;
                }
                out.push(op);
            }
            "'" => {
                if let Some((enc, c2u)) = info {
                    if let Some(Object::String(s, _)) = op.operands.get(0) {
                        let new_s = remap_string(s, enc, &c2u, uni2cid);
                        let mut new_args = op.operands.clone();
                        new_args[0] = Object::String(new_s, StringFormat::Hexadecimal);
                        out.push(Operation::new(&op.operator, new_args));
                        continue;
                    }
                }
                out.push(op);
            }
            "\"" => {
                if let Some((enc, c2u)) = info {
                    let mut new_args = op.operands.clone();
                    if let Some(Object::String(s, _)) = new_args.last_mut() {
                        *s = remap_string(s, enc, &c2u, uni2cid);
                    }
                    out.push(Operation::new(&op.operator, new_args));
                    continue;
                }
                out.push(op);
            }
            _ => out.push(op),
        }
    }
    out
}

/// 安装一次性 panic hook, 把 wasm 的 abort 改为可读的 console 错误 (报告 file:line)
fn install_panic_hook() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "未知位置".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else {
            "非字符串 panic 载荷".to_string()
        };
        web_sys::console::error_1(&format!("[font_embed][PANIC] {} @ {}", msg, loc).into());
    }));
}

/// 字体预处理报告 — 一次解析同时产出「处理后的字节」与「已内嵌字体名单」
///
/// 这样 `load_file` 无需为收集名单再解析一次 PDF（原实现要解析 4 次）。
pub struct FontEmbedReport {
    /// 处理后的 PDF 字节（无需替换时与输入同一份内容）
    pub data: Vec<u8>,
    /// 文档中**已内嵌轮廓**的字体名（小写, 含原始 BaseFont 名与去子集前缀名）。
    /// 这些字体应由 PDFium 用原生字形/字宽/字重渲染，JS 端字体提供器一律不得顶替。
    pub embedded_names: std::collections::HashSet<String>,
}

/// 进程内缓存的 Unicode → CID 映射表。
///
/// 原实现在每次 `embed_cjk_fonts` 调用时都重建（30890 个条目），
/// 属于可忽略但无意义的重复开销，这里改为首次使用时构建一次。
fn unicode_to_cid_cached() -> &'static HashMap<u32, u32> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<HashMap<u32, u32>> = OnceLock::new();
    CACHE.get_or_init(build_unicode_to_cid)
}

/// 核心: 把未嵌入/不可渲染的中文字体替换为内嵌的 NotoSansSC
///
/// 准入原则(性能关键): 只处理"确实无法渲染"的字体。
/// - 字体已内嵌(FontFile/FontFile2/FontFile3) → PDFium 可自行渲染, 一律跳过。
///   注意 ToUnicode 只影响文本提取/复制, 不影响字形渲染; 字形渲染依赖
///   CIDToGIDMap + 内嵌轮廓, 因此"ToUnicode 有空洞"不构成替换理由。
/// - 若全文档没有一个字体需要替换, 直接返回原始字节, 不做内容流重写与保存,
///   避免 42KB 文件被撑到数 MB 后拖慢后续解析与渲染。
///
/// 返回 `Err` 的第二个分量在任何情况下都携带已扫描到的内嵌字体名单，
/// 便于调用方在嵌入失败时仍能正确门控 JS 字体替换。
pub fn embed_cjk_fonts(
    pdf_bytes: &[u8],
    font_bytes: &[u8],
) -> Result<FontEmbedReport, (String, std::collections::HashSet<String>)> {
    let doc = Document::load_mem(pdf_bytes).map_err(|e| {
        (
            format!("PDF 解析失败: {:?}", e),
            std::collections::HashSet::new(),
        )
    })?;
    embed_cjk_fonts_with_doc(doc, pdf_bytes, font_bytes)
}

/// 同上，但复用调用方已解析好的文档（避免同一份 PDF 被反复完整解析）。
///
/// `pdf_bytes` 仅在「无需替换」时用于原样返回，因此必须与 `doc` 来源一致。
pub fn embed_cjk_fonts_with_doc(
    mut doc: Document,
    pdf_bytes: &[u8],
    font_bytes: &[u8],
) -> Result<FontEmbedReport, (String, std::collections::HashSet<String>)> {
    install_panic_hook();

    let pages: Vec<ObjectId> = doc.page_iter().collect();

    // Pass 1: 分析每个页面字体, 决定哪些需要替换, 并准备 code->unicode 映射
    let mut analysis: Vec<(ObjectId, HashMap<String, (CodeEncoding, HashMap<u32, u32>)>)> = Vec::new();
    let mut to_replace: BTreeMap<ObjectId, String> = BTreeMap::new();
    // 已内嵌字体名单: 与替换判定在同一遍遍历中产出, 避免二次解析 PDF
    let mut embedded_names: std::collections::HashSet<String> = std::collections::HashSet::new();

    for &page_id in &pages {
        let font_entries = get_page_font_ids(&doc, page_id);
        let mut font_map = HashMap::new();
        for (name, fid) in font_entries {
            let fdict = match doc.get_dictionary(fid) {
                Ok(d) => d,
                Err(_) => continue,
            };

            // 先记录"已内嵌轮廓"的字体名。这一步必须在任何提前 `continue`
            // 之前完成, 否则字体会因为编码无法识别等原因漏出名单,
            // 导致 JS 端字体提供器把它顶替掉(正是"偏左 + 加粗"的根因)。
            //
            // 【性能关键】已内嵌字体在这里直接跳到下一个字体, 不再做
            // detect_encoding / ToUnicode 解析 / cmap(GID→Unicode) 反查。
            // 那些步骤只为"重写内容流"服务; 已内嵌字体既然原样保留, 推导出的
            // code→unicode 永远用不到。实测单页 6 字体的文档, 光是
            // parse_truetype_gid_to_unicode 就要 2 秒以上(每次解析生成
            // 65535 条映射), 全部属于纯浪费 —— 这正是"打开比原生引擎慢很多"的主因。
            if font_is_embedded_and_renderable(&doc, &fdict) {
                if let Ok(Object::Name(n)) = fdict.get(b"BaseFont".as_ref()) {
                    let base = String::from_utf8_lossy(n).to_string();
                    if !base.is_empty() {
                        embedded_names.insert(base.to_lowercase());
                        let stripped = strip_subset_prefix(&base);
                        if !stripped.is_empty() {
                            embedded_names.insert(stripped.to_lowercase());
                        }
                    }
                }
                continue;
            }

            let enc = match detect_encoding(&fdict) {
                Some(e) => e,
                None => {
                    web_sys::console::warn_1(
                        &format!("[font_embed] 跳过非Unicode CID 字体: {}", name).into(),
                    );
                    continue;
                }
            };

            // 推导 code -> unicode
            let mut code_to_unicode: HashMap<u32, u32> = HashMap::new();
            if let CodeEncoding::IdentityCid = enc {
                // Identity-H 时, 字符码的含义取决于 DescendantFont 类型:
                // - CIDFontType2 (TrueType outlines): 字符码通常是 GID, 优先用内嵌 TrueType 的 cmap (GID->Unicode)
                // - CIDFontType0 (CFF outlines): 字符码通常是 CID, 优先用 ToUnicode CMap (CID->Unicode)
                let desc_id = get_cidfont_type2_descendant(&doc, &fdict);
                let is_t2 = desc_id.is_some();
                web_sys::console::log_1(&format!("[font_embed] font={} Identity-H descendant_is_CIDFontType2={}", name, is_t2).into());

                if is_t2 {
                    let cid_to_gid = desc_id
                        .and_then(|id| read_cid_to_gid_map(&doc, id))
                        .unwrap_or_default();
                    let has_cidgid = !cid_to_gid.is_empty();
                    web_sys::console::log_1(&format!("[font_embed] font={} CIDToGIDMap entries={}", name, cid_to_gid.len()).into());

                    // 关键修正: 对 CIDFontType2 优先使用 PDF 自带的 ToUnicode CMap。
                    // 很多 PDF 生成器会对内嵌 TrueType 做字形混淆/子集化, 把 cmap 映射到
                    // PUA 码点, 导致 TrueType cmap 反查到的 Unicode 是错的; ToUnicode 才是
                    // 从 CID 到正确 Unicode 的权威映射。
                    if let Some(tu) = get_font_tounicode(&doc, &fdict) {
                        code_to_unicode = parse_tounicode_cid_to_unicode(&tu);
                        web_sys::console::log_1(&format!("[font_embed] font={} ToUnicode mappings={}", name, code_to_unicode.len()).into());
                    }
                    // 修正: 原先只在 ToUnicode 完全为空时才回退, 导致"ToUnicode 非空但
                    // 存在空洞"时(实测 SimSun,Bold 有 10/57 个码位无映射) 对应字符被
                    // remap_string 写成 CID 0 变成豆腐块。此处改为"补齐空洞":
                    // 用内嵌 TrueType 的 GID->Unicode 反查填充 ToUnicode 缺失的条目,
                    // 已有条目仍以 ToUnicode 为准(不被覆盖)。
                    let before = code_to_unicode.len();
                    if before == 0 || code_to_unicode.len() < 512 {
                        if let Some(emb) = get_embedded_font_bytes(&doc, &fdict) {
                            let g2u = parse_truetype_gid_to_unicode(&emb);
                            if !g2u.is_empty() {
                                let from_gid = build_cid_to_unicode_from_gid(&cid_to_gid, &g2u);
                                for (k, v) in from_gid {
                                    code_to_unicode.entry(k).or_insert(v);
                                }
                                web_sys::console::log_1(&format!(
                                    "[font_embed] font={} cmap 补齐: {} -> {} (used CIDToGIDMap={})",
                                    name, before, code_to_unicode.len(), has_cidgid
                                ).into());
                            }
                        }
                    }
                } else {
                    if let Some(tu) = get_font_tounicode(&doc, &fdict) {
                        code_to_unicode = parse_tounicode_cid_to_unicode(&tu);
                        web_sys::console::log_1(&format!("[font_embed] font={} ToUnicode mappings={}", name, code_to_unicode.len()).into());
                    }
                    // 同上: 非 CIDFontType2 也做补齐而非"仅空时回退"
                    if code_to_unicode.len() < 512 {
                        if let Some(emb) = get_embedded_font_bytes(&doc, &fdict) {
                            let g2u = parse_truetype_gid_to_unicode(&emb);
                            if !g2u.is_empty() {
                                for (k, v) in g2u {
                                    code_to_unicode.entry(k).or_insert(v);
                                }
                            }
                        }
                    }
                }
            }

            // 诊断: 打印部分 code->unicode 样例, 帮助判断映射是否正确
            if !code_to_unicode.is_empty() {
                let sample: Vec<String> = code_to_unicode.iter().take(10).map(|(c, u)| {
                    format!("{:04X}->{:04X}({})", c, u, char::from_u32(*u).map(|ch| ch.to_string()).unwrap_or_else(|| "?".to_string()))
                }).collect();
                web_sys::console::log_1(&format!("[font_embed] font={} sample code->unicode: {}", name, sample.join(", ")).into());
            }

            // 是否值得替换 (仅 CJK) — 用字体的真实 BaseFont 名称判断
            // (资源键如 "FT8" 不含语义, 而 BaseFont 如 "ABSEKN+FangSong" 含 "fang"/"song")
            let base_font = fdict
                .get(b"BaseFont".as_ref())
                .ok()
                .and_then(|o| {
                    if let Object::Name(n) = o {
                        Some(String::from_utf8_lossy(n).to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let detect_name = if base_font.is_empty() {
                name.clone()
            } else {
                base_font
            };

            // 【硬门控】非 Type0(复合)字体一律不替换。
            //
            // 目标是 "把缺少汉字轮廓的 CJK 字体替换成内嵌的 NotoSansSC",
            // 而需要内嵌汉字的情形必然是双字节编码的 Type0/CID 字体。
            // Type1 / TrueType 单字节简单字体(含标准 14 号: Helvetica、
            // Times-Roman、ZapfDingbats、Symbol 等)由 PDFium 内置度量与字形
            // 直接渲染, 不需要也不应该替换 —— 强行替换会把单字节字符流
            // 按双字节 CID 重写, 造成字形、字宽、字距全面错位。
            //
            // 实测: 忘记加这道门控时, `ZapfDingbats` 因名字里含 "gb" 被误判为
            // CJK, 替换后符号变豆腐块、空格变宽。
            let is_type0 = matches!(
                fdict.get(b"Subtype".as_ref()),
                Ok(Object::Name(s)) if s.as_slice() == b"Type0"
            );
            if !is_type0 {
                continue;
            }

            let cjk = is_cjk_font(&detect_name, &code_to_unicode, enc);
            if !cjk {
                continue;
            }
            // 说明: "字体已内嵌则跳过"的门控已在循环开头完成(那里还顺带收集了
            // 已内嵌字体名单), 走到这里的都是确实需要替换的未内嵌字体。
            // 两个判据统一由 font_is_embedded_and_renderable 提供, 不得各自实现,
            // 否则会出现"名单里有、却仍被替换"的不一致(曾导致 42KB→16MB 与渲染失真)。
            //
            // IdentityCid 必须能推导出 Unicode, 否则无法安全替换
            if let CodeEncoding::IdentityCid = enc {
                if code_to_unicode.is_empty() {
                    web_sys::console::warn_1(
                        &format!("[font_embed] Identity-H 字体无法推导 Unicode, 跳过: {}", name).into(),
                    );
                    continue;
                }
            }

            font_map.insert(name.clone(), (enc, code_to_unicode));
            to_replace.insert(fid, detect_name.clone());
        }
        analysis.push((page_id, font_map));
    }

    if to_replace.is_empty() {
        // 没有需要替换的字体(绝大多数已内嵌字体的 PDF 都走这条路径):
        // 直接返回原始字节, 既不构建内嵌字体对象, 也不重写内容流与保存。
        web_sys::console::log_1(
            &format!(
                "[font_embed] 无需替换任何字体, 跳过处理 ({} 字节原样返回, 已内嵌字体 {} 个)",
                pdf_bytes.len(),
                embedded_names.len()
            )
            .into(),
        );
        return Ok(FontEmbedReport {
            data: pdf_bytes.to_vec(),
            embedded_names,
        });
    }

    // 惰性构建: 只有确认存在待替换字体后, 才提取 CFF 并生成内嵌字体对象,
    // 避免对无需处理的 PDF 白拷数 MB 字体数据。
    // 注意: uni2cid 表在 Pass 1 期间并不需要, 放到这里才构建(且进程内只构建一次),
    // 使其不进入"无字体需替换"这条最常见路径。
    let uni2cid = unicode_to_cid_cached();

    // 惰性构建: 只有确认存在待替换字体后, 才提取 CFF 并生成内嵌字体对象,
    // 避免对无需处理的 PDF 白拷数 MB 字体数据。
    //
    // 按字重分组: 原文档通常同时存在 "SimSun" 与 "SimSun,Bold" 两种字体,
    // 若统一替换为同一个 Regular 字体对象, 粗体语义会全部丢失。
    // 这里为"常规"与"粗体"各建一个字体对象(共用同一份 CFF 流由 build_embedded_font 内部处理)。
    let mut template_regular: Option<ObjectId> = None;
    let mut template_bold: Option<ObjectId> = None;
    for (_, base_name) in to_replace.iter() {
        let is_bold = detect_font_weight(font_bytes, base_name).bold;
        if is_bold {
            if template_bold.is_none() {
                template_bold = Some(build_embedded_font(&mut doc, font_bytes, uni2cid, base_name));
            }
        } else if template_regular.is_none() {
            template_regular = Some(build_embedded_font(&mut doc, font_bytes, uni2cid, base_name));
        }
    }
    let fallback_id = template_regular.or(template_bold);

    // Pass 2: 重写各页内容流 (可变借用 doc)
    for (page_id, font_map) in &analysis {
        for content_id in doc.get_page_contents(*page_id) {
            let content_data = {
                let obj = doc
                    .get_object(content_id)
                    .map_err(|e| (e.to_string(), embedded_names.clone()))?;
                let stream = obj
                    .as_stream()
                    .map_err(|_| ("内容流不是 Stream".to_string(), embedded_names.clone()))?;
                stream
                    .decompressed_content()
                    .unwrap_or_else(|_| stream.content.clone())
            };
            // 【关键】先把规范允许但 lopdf 不认的空白字符(NUL/FF)归一为空格,
            // 否则 Content::decode 会静默截断, 只解析出前几个操作,
            // 重写保存后整页内容流被清空 → 渲染纯白。
            // 详见 normalize_content_whitespace 的文档注释。
            let normalized = normalize_content_whitespace(&content_data);
            let content = match Content::decode(&normalized) {
                Ok(c) => c,
                Err(e) => {
                    // 解析失败: 该页内容流原样保留, 宁可字体不替换也不能画成白板
                    web_sys::console::warn_1(
                        &format!(
                            "[font_embed] 内容流解码失败, 该页保持原样 (page={:?}, {} 字节): {:?}",
                            page_id,
                            content_data.len(),
                            e
                        )
                        .into(),
                    );
                    continue;
                }
            };
            let rewritten = rewrite_operations(content.operations, font_map, uni2cid);
            let encoded = Content {
                operations: rewritten,
            }
            .encode()
            .map_err(|e| (e.to_string(), embedded_names.clone()))?;

            // 【完整性校验】lopdf 的 Content::decode 在遇到无法解析的字节时会
            // "静默截断"(strip_nom 不校验剩余输入), 返回 Ok 但操作列表严重不全。
            // 这里用"编码结果比原始内容流短太多"作为不可信的判据:
            // 正常重写只会让字节数增加(1 字节字符码 → 2 字节 CID),
            // 缩水到 50% 以下必然意味着解析吞掉了大量内容, 此时保持原样。
            if !content_data.is_empty() && encoded.len() * 2 < content_data.len() {
                web_sys::console::warn_1(
                    &format!(
                        "[font_embed] 内容流解析不完整, 该页保持原样 (page={:?}): 原始 {} 字节 → 重写 {} 字节",
                        page_id,
                        content_data.len(),
                        encoded.len()
                    )
                    .into(),
                );
                continue;
            }

            // 关键: 必须用 set_plain_content 去掉原流上的 /Filter (如 FlateDecode),
            // 否则写入的未压缩内容会被当成压缩数据解压, 导致内容流为空/损坏。
            if let Ok(Object::Stream(s)) = doc.get_object_mut(content_id) {
                s.set_plain_content(encoded);
            }
        }
    }

    // Pass 3: 替换字体对象为内嵌 Type0 字体
    // 常规字体指向常规模板, 粗体字体指向粗体模板(维持原字重语义)。
    for (font_id, base_name) in to_replace.iter() {
        let is_bold = detect_font_weight(font_bytes, base_name).bold;
        let target = if is_bold {
            template_bold.or(fallback_id)
        } else {
            template_regular.or(fallback_id)
        };
        let Some(tid) = target else { continue };
        let template = match doc.get_object(tid) {
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => continue,
        };
        if let Ok(obj) = doc.get_object_mut(*font_id) {
            *obj = Object::Dictionary(template);
        }
    }

    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| {
        (
            format!("PDF 保存失败: {:?}", e),
            embedded_names.clone(),
        )
    })?;
    Ok(FontEmbedReport {
        data: out,
        embedded_names,
    })
}

/// WASM 内部接口: 自动嵌入中文字体, 并同时返回已内嵌字体名单
///
/// 从 JS 已注册的字体中取 NotoSansSC (回退 song 别名)。若 PDF 无需处理或出错,
/// 返回原始字节, 不影响正常渲染。
///
/// 【关键】即便未注册 CJK 字体(必须跳过嵌入)或嵌入失败, 也仍要扫描并返回
/// 已内嵌字体名单 —— JS 端字体提供器据此拒绝顶替这些字体, 否则会同时造成
/// 字宽失真(空格变窄导致整行左移)、字形失真(宋体→黑体)与字重失真(粗上加粗)。
pub fn preprocess_pdf_for_cjk(pdf_bytes: &[u8]) -> FontEmbedReport {
    match Document::load_mem(pdf_bytes) {
        Ok(doc) => preprocess_pdf_for_cjk_with_doc(doc, pdf_bytes),
        Err(_) => FontEmbedReport {
            data: pdf_bytes.to_vec(),
            embedded_names: std::collections::HashSet::new(),
        },
    }
}

/// 同上，但复用调用方已解析好的文档（`load_file` 走这条路径，全程只解析一次 PDF）。
/// 文档里是否已经含有数字签名（/Type /Sig 或带 /V 的 Widget /FT /Sig）
///
/// 字体预处理会重写对象与偏移；已签文档的 /ByteRange 指向原字节，
/// 一旦被改写就全部失效 —— 等于打开文件时把签名篡改了。
fn pdf_has_signature(doc: &Document) -> bool {
    doc.objects.values().any(|o| {
        let d = match o.as_dict() {
            Ok(d) => d,
            Err(_) => return false,
        };
        let type_sig = d
            .get(b"Type")
            .ok()
            .and_then(|x| x.as_name().ok())
            .map(|b| b == b"Sig")
            .unwrap_or(false);
        let sig_widget = d
            .get(b"FT")
            .ok()
            .and_then(|x| x.as_name().ok())
            .map(|b| b == b"Sig")
            .unwrap_or(false)
            && d.get(b"V").is_ok();
        type_sig || sig_widget
    })
}

pub fn preprocess_pdf_for_cjk_with_doc(doc: Document, pdf_bytes: &[u8]) -> FontEmbedReport {
    // ⚠️ 已含签名的 PDF 禁止字体预处理改写字节。
    //
    // 验签现在统一面对当前 raw_data（即将导出的字节）。字体嵌入会重排/
    // 重写对象并改变文件长度与偏移，原签名的 /ByteRange 立刻对不上；
    // 若在这里改写，一份刚打开、尚未有任何操作的已签文件就会验签失败。
    // 已签字节必须逐字节保持原样。
    if pdf_has_signature(&doc) {
        web_sys::console::log_1(
            &"[font_embed] 文档已含签名，跳过字体嵌入以保持已签字节不变".into(),
        );
        let embedded_names = collect_embedded_font_names_from_doc(&doc);
        return FontEmbedReport {
            data: pdf_bytes.to_vec(),
            embedded_names,
        };
    }

    let font_bytes = crate::font_provider::get_registered_font("notosanssc")
        .or_else(|| crate::font_provider::get_registered_font("song"))
        .or_else(|| crate::font_provider::get_registered_font("stsong-light"))
        .or_else(|| crate::font_provider::get_registered_font("default"));

    let font_bytes = match font_bytes {
        Some(f) if !f.is_empty() => f,
        _ => {
            web_sys::console::warn_1(&"[font_embed] 未注册中文字体, 跳过自动嵌入".into());
            let embedded_names = collect_embedded_font_names_from_doc(&doc);
            return FontEmbedReport {
                data: pdf_bytes.to_vec(),
                embedded_names,
            };
        }
    };

    match embed_cjk_fonts_with_doc(doc, pdf_bytes, &font_bytes) {
        Ok(report) => {
            web_sys::console::log_1(
                &format!(
                    "[font_embed] 自动嵌入中文字体完成: {} -> {} 字节, 已内嵌字体 {} 个",
                    pdf_bytes.len(),
                    report.data.len(),
                    report.embedded_names.len()
                )
                .into(),
            );
            report
        }
        Err((e, names)) => {
            web_sys::console::warn_1(&format!("[font_embed] 嵌入失败, 使用原字节: {}", e).into());
            // 失败时名单可能只扫到一部分, 用独立扫描补齐(多一次解析换取正确性,
            // 仅发生在异常路径, 不影响正常打开速度)
            let embedded_names = if names.is_empty() {
                collect_embedded_font_names(pdf_bytes)
            } else {
                names
            };
            FontEmbedReport {
                data: pdf_bytes.to_vec(),
                embedded_names,
            }
        }
    }
}
