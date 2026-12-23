//! OFD 文档**自带**签章解析
//!
//! 与 `ofd_sign.rs`（写签章）相反，本模块只读：加载文档时判断它是否已被签署，
//! 并把签章的位置/名称/签署时间提取出来，供前端展示与只读态判断。
//!
//! ## OFD 签章结构（GB/T 33190-2016）
//! ```text
//! OFD.xml
//!   └─ DocBody
//!        └─ Signs
//!             └─ SignID  →  Doc_0/Signs/Sign_0/Sign_0.xml
//!
//! Doc_0/Signs/Sign_0/Sign_0.xml
//!   <ofd:Signatures>
//!     <ofd:Signature ID="s0" Type="Seal">
//!       <ofd:SignedData>
//!         <ofd:SignatureMethod Algorithm="1.2.156.10197.1.501"/>
//!         <ofd:SignatureDateTime>2026-12-14T10:00:00+08:00</ofd:SignatureDateTime>
//!         <ofd:StampAnnot>
//!           <ofd:PageRef PageRef="0"/>
//!           <ofd:Boundary x="100" y="200" w="42" h="42"/>   ← 单位 mm
//!         </ofd:StampAnnot>
//!       </ofd:SignedData>
//!       <ofd:SignedValue FileRef="SignedValue.dat"/>
//!       <ofd:Seal><ofd:SealObj BaseLoc="Seal.esl"/></ofd:Seal>
//!     </ofd:Signature>
//!   </ofd:Signatures>
//! ```
//!
//! ## 兼容性策略
//! 不同厂商产出的 OFD 差异较大，本解析器**不假设固定路径**：
//! 1. 先从 `OFD.xml` 的 `<Signs>/<SignID>` 拿签章文件路径（最可靠）
//! 2. 拿不到就扫描 ZIP 里所有路径含 `Signs/` 且以 `.xml` 结尾的条目（兜底）
//!
//! 另外，部分实现不写 `Signatures.xml`，而是用**页面批注**（`PageAnnot` 里
//! `Type="Seal"` / `Type="Stamp"`）表示签章，这类也一并识别。

use std::io::{Cursor, Read};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::types::{PlacedSeal, SealInfo};

/// 解析 OFD 文档自带的签章，返回已落章列表（`signed=true`）。
///
/// 解析失败不抛错——一份 OFD 解析不出签章是常态（未签署），
/// 真正的解析异常只记日志，返回空列表，避免影响文档正常打开。
pub fn parse_builtin_seals(data: &[u8]) -> Vec<PlacedSeal> {
    let cursor = Cursor::new(data.to_vec());
    let mut archive = match zip::ZipArchive::new(cursor) {
        Ok(a) => a,
        Err(e) => {
            log(&format!("[ofd_seals] ZIP 解析失败: {}", e));
            return Vec::new();
        }
    };

    // 收集条目名（只取名字，避免不必要地解压全部内容）
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
        .collect();

    // 文档根目录（Doc_0 之类）
    let doc_root = find_doc_root_by_names(&names);

    // 1) 从 OFD.xml 的 <Signs> 拿签章文件列表
    let mut sign_files = collect_sign_ids(&mut archive, "OFD.xml", &doc_root);

    // 2) 兜底：扫描 ZIP 中形如 Sign_N.xml 的条目
    if sign_files.is_empty() {
        for n in &names {
            if n.contains("Signs/") && n.to_lowercase().ends_with(".xml")
                && !n.contains("Signatures.xml")
            {
                sign_files.push(n.clone());
            }
        }
    }

    // 1b) 页 ID → 0-based 索引 的映射
    //
    // `Sign_N.xml` 的 `<PageRef PageRef="...">` 填的是**页 ID**（OFD 规范里通常从 1 开始），
    // 而 `PlacedSeal.page_index` 是**0-based 数组下标**。直接把 ID 当索引用，
    // 会出现「第 1 页的章画到第 2 页」这类错位。
    // 按 Document.xml 里 <Page ID> 的出现顺序建立映射，找不到就退回 0。
    let page_id_order = read_page_id_order(&mut archive, &doc_root);

    let mut seals: Vec<PlacedSeal> = Vec::new();
    for (idx, path) in sign_files.iter().enumerate() {
        match parse_one_sign(&mut archive, path, &page_id_order, doc_root.as_str()) {
            Some(mut s) => {
                s.id = idx;
                seals.push(s);
            }
            None => {
                // 即使结构不完整，也说明文档里存在签章节点 —— 记为"已签署但信息不全"
                log(&format!("[ofd_seals] {} 结构不完整，按已签署处理", path));
                seals.push(empty_seal(idx));
            }
        }
    }

    // 3) 再兜底：页面批注里 Type=Seal/Stamp 的也算自带签章
    if seals.is_empty() {
        seals = parse_annot_seals(&mut archive, &names, &doc_root);
    }

    if !seals.is_empty() {
        log(&format!("[ofd_seals] 检测到 {} 枚自带签章", seals.len()));
    }
    seals
}

// ============================================================
// 工具
// ============================================================

fn log(msg: &str) {
    web_sys::console::log_1(&msg.into());
}

fn read_zip_str(archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>, path: &str) -> Option<String> {
    let mut f = archive.by_name(path).ok()?;
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    Some(s)
}

fn read_zip_bytes(archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>, path: &str) -> Option<Vec<u8>> {
    let mut f = archive.by_name(path).ok()?;
    let mut v = Vec::new();
    f.read_to_end(&mut v).ok()?;
    Some(v)
}

fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    match s.rfind(':') {
        Some(p) => s[p + 1..].to_string(),
        None => s.to_string(),
    }
}

/// 从条目名列表推断文档根目录（含 Document.xml 的那一层）
fn find_doc_root_by_names(names: &[String]) -> String {
    for n in names {
        if n.ends_with("/Document.xml") {
            return n.trim_end_matches("/Document.xml").to_string();
        }
    }
    "Doc_0".to_string()
}

/// 从 OFD.xml 读取 <Signs><SignID> 里的签章文件路径
fn collect_sign_ids(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    ofd_xml_path: &str,
    doc_root: &str,
) -> Vec<String> {
    let xml = match read_zip_str(archive, ofd_xml_path) {
        Some(x) => x,
        None => return Vec::new(),
    };

    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut out: Vec<String> = Vec::new();
    let mut in_sign_id = false;

    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                if local_name(e.name().as_ref()) == "SignID" {
                    in_sign_id = true;
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_sign_id {
                    let t = e.unescape().unwrap_or_default().trim().to_string();
                    if !t.is_empty() {
                        // SignID 可能是绝对路径（Doc_0/Signs/...）或相对 DocRoot
                        let p = if t.starts_with(doc_root) || t.contains('/') {
                            t
                        } else {
                            format!("{}/{}", doc_root, t)
                        };
                        // 有的实现写的是目录，补上文件名
                        let p = if p.to_lowercase().ends_with(".xml") {
                            p
                        } else {
                            let fname = p.rsplit('/').next().unwrap_or("Sign_0.xml");
                            format!("{}/{}", p, fname)
                        };
                        out.push(p);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                if local_name(e.name().as_ref()) == "SignID" {
                    in_sign_id = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    out
}

/// 解析单个 Sign_N.xml
fn parse_one_sign(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    path: &str,
    page_id_order: &[u32],
    doc_root: &str,
) -> Option<PlacedSeal> {
    let xml = read_zip_str(archive, path)?;
    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();

    let mut page_ref: Option<u32> = None;
    let mut boundary: Option<(f64, f64, f64, f64)> = None;
    let mut sign_time = String::new();
    let mut algorithm = String::new();
    let mut provider = String::new();
    let mut seal_base = String::new();

    let mut cur: &str = "";

    loop {
        match r.read_event_into(&mut buf) {
            // ⚠️ `<ofd:Boundary x=".." y=".." w=".." h=".."/>` 是**自闭合空元素**，
            // quick_xml 报的是 `Event::Empty` 而不是 `Event::Start`。
            // 原实现只匹配 Start，导致 Boundary / PageRef 永远读不到 →
            // 重开已签文档时 x/y/w/h 全为 0（章堆在左上角）。
            // 这里两种事件都处理。
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let tag = local_name(e.name().as_ref());
                match tag.as_str() {
                    "PageRef" => {
                        if let Some(v) = attr(e, &r, "PageRef") {
                            page_ref = v.trim().parse::<u32>().ok().or(page_ref);
                        }
                    }
                    "Boundary" => {
                        boundary = Some((
                            attr(e, &r, "x").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0),
                            attr(e, &r, "y").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0),
                            attr(e, &r, "w").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0),
                            attr(e, &r, "h").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0),
                        ));
                    }
                    "SignatureMethod" => {
                        if let Some(a) = attr(e, &r, "Algorithm") {
                            algorithm = a;
                        }
                    }
                    "Provider" => {
                        if let Some(n) = attr(e, &r, "ProviderName") {
                            provider = n;
                        }
                    }
                    "SealObj" => {
                        if let Some(b) = attr(e, &r, "BaseLoc") {
                            seal_base = b;
                        }
                    }
                    "SignatureDateTime" => cur = "time",
                    _ => {}
                }
            }
            Ok(Event::Text(ref e)) => {
                if cur == "time" {
                    sign_time = e.unescape().unwrap_or_default().trim().to_string();
                }
            }
            Ok(Event::End(ref e)) => {
                if local_name(e.name().as_ref()) == "SignatureDateTime" {
                    cur = "";
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    // 必须有 StampAnnot 的 Boundary 才算能定位；缺了也返回（按已签署处理）
    let (x_mm, y_mm, w_mm, h_mm) = boundary.unwrap_or((0.0, 0.0, 42.0, 42.0));
    const MM_TO_PT: f64 = 2.834_645_669_291_338;
    let (x_pt, y_pt, w_pt, h_pt) = (x_mm * MM_TO_PT, y_mm * MM_TO_PT, w_mm * MM_TO_PT, h_mm * MM_TO_PT);

    // PageRef 是**页 ID**，要换算成 0-based 索引。找不到就退回 0（而不是把 ID 当索引用）。
    let raw_page_ref = page_ref.unwrap_or(0);
    let page_index = page_id_order
        .iter()
        .position(|id| *id == raw_page_ref)
        .unwrap_or(0) as u32;

    // 印章图片：Seal.esl 里若内嵌了图片，取出 base64 供前端显示缩略图
    //
    // BaseLoc 有两种写法，都要处理：
    //   · 相对本文件："Seal.esl"        → 拼 {Sign_N 目录}/Seal.esl
    //   · 包内绝对：  "Doc_0/Signs/Sign_0/Seal.esl" → 直接用
    let seal_image = if seal_base.is_empty() {
        String::new()
    } else {
        let esl_path = resolve_seal_base_loc(path, &seal_base, doc_root);
        read_seal_image_base64(archive, &esl_path)
    };

    let title = if !provider.is_empty() { provider.clone() } else { "电子签章".to_string() };

    let info = build_seal_info(
        title,
        w_mm,
        h_mm,
        seal_image,
        Some(sign_time.clone()),
        Some(if algorithm.is_empty() { "OFD 签章".to_string() } else { algorithm }),
    );

    Some(PlacedSeal {
        id: 0,
        page_index,
        x: x_pt,
        y: y_pt,
        width: w_pt,
        height: h_pt,
        seal_info: info,
        signature: None,
        signed: true,
        byte_range: None,
        pkcs7: None,
    })
}


/// 从 Document.xml 读出 `<Page ID>` 的出现顺序，返回 ID 列表。
///
/// 该列表的**下标**就是页在文档中的 0-based 索引，值是对外的 PageID。
fn read_page_id_order(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    doc_root: &str,
) -> Vec<u32> {
    let path = format!("{}/Document.xml", doc_root);
    let xml = match read_zip_str(archive, &path) {
        Some(x) => x,
        None => return Vec::new(),
    };

    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut ids: Vec<u32> = Vec::new();
    let mut in_pages = false;

    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let tag = local_name(e.name().as_ref());
                match tag.as_str() {
                    "Pages" => in_pages = true,
                    // 只要在 <Pages> 里的 <Page> 才计入（避免误吃别处的 Page 元素）
                    "Page" if in_pages => {
                        if let Some(v) = attr(e, &r, "ID").and_then(|s| s.trim().parse::<u32>().ok()) {
                            ids.push(v);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                if local_name(e.name().as_ref()) == "Pages" {
                    in_pages = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    ids
}

/// 把 `SealObj@BaseLoc` 解析成 ZIP 内真实条目路径
///
/// 三种写法（GB/T 33190-2016 允许前两种）：
/// - `Seal.esl`                         相对 Sign_N.xml 所在目录
/// - `./Seal.esl`                       同上，带 ./ 前缀
/// - `Doc_0/Signs/Sign_0/Seal.esl`      包内绝对（以 doc_root 开头）
fn resolve_seal_base_loc(sign_xml_path: &str, base_loc: &str, doc_root: &str) -> String {
    let loc = base_loc.trim();
    let loc = loc.strip_prefix("./").unwrap_or(loc);

    // 以 doc_root 开头 → 视为包内绝对路径
    if !doc_root.is_empty() && (loc == doc_root || loc.starts_with(&format!("{}/", doc_root))) {
        return loc.to_string();
    }

    // 否则相对本文件目录
    let dir = sign_xml_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if dir.is_empty() {
        loc.to_string()
    } else {
        format!("{}/{}", dir, loc)
    }
}

/// 构造 SealInfo（字段多为 Option，不能用 `..Default::default()`）
fn build_seal_info(
    name: String,
    w_mm: f64,
    h_mm: f64,
    image: String,
    sign_time: Option<String>,
    sign_method: Option<String>,
) -> SealInfo {
    SealInfo {
        origin: "pdf".to_string(),
        seal_id: String::new(),
        seal_name: name,
        width: w_mm,
        height: h_mm,
        seal_type: None,
        seal_image: image,
        sign_cert_sn: None,
        sign_data: None,
        sign_cert: None,
        seal_start_time: None,
        seal_end_time: None,
        signer_name: None,
        sign_time,
        sign_method,
        cert_issuer: None,
        cert_subject: None,
        cert_start_time: None,
        cert_end_time: None,
        cert_algorithm: None,
        cert_data: None,
    }
}

/// 从 Seal.esl 中取内嵌印章图片的 base64
fn read_seal_image_base64(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    esl_path: &str,
) -> String {
    let bytes = match read_zip_bytes(archive, esl_path) {
        Some(b) => b,
        None => return String::new(),
    };

    // ⚠️ Seal.esl 有两种实际形态，必须都支持：
    // 1. **XML 形态**：`<ofd:SealImage>iVBORw0...</ofd:SealImage>`（base64 内嵌）
    // 2. **二进制形态**：DER 编码的 SES_Seal 里直接嵌**裸 PNG 字节**
    //    （本引擎 embed_seals_to_ofd 写出的就是这种，`\x89PNG` 能在其中搜到）
    // 原实现只认第 1 种，遇到第 2 种返回空串 → 重开已签文档时缩略图空白。
    if let Ok(xml) = std::str::from_utf8(&bytes) {
        if let Some(s) = xml.find("SealImage") {
            let rest = &xml[s..];
            if let (Some(gt), Some(end)) = (rest.find('>'), rest.find("</")) {
                if end > gt {
                    let b64 = rest[gt + 1..end].trim();
                    if !b64.is_empty() {
                        return b64.to_string();
                    }
                }
            }
        }
    }

    // 形态 2：在二进制里找 PNG/JPEG 起始魔数，切到对应结束标记
    if let Some(img) = extract_embedded_image(&bytes) {
        use base64::Engine as _;
        return base64::engine::general_purpose::STANDARD.encode(img);
    }

    String::new()
}

/// 从二进制块里抠出内嵌的 PNG / JPEG 图片字节
///
/// PNG: 头 `89 50 4E 47 0D 0A 1A 0A`，尾 `IEND` + 4 字节 CRC
/// JPEG: 头 `FF D8 FF`，尾 `FF D9`
fn extract_embedded_image(buf: &[u8]) -> Option<&[u8]> {
    const PNG_SIG: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    const PNG_END: &[u8] = b"IEND";

    if let Some(start) = find_sub(buf, PNG_SIG) {
        // 从 IEND 之后找 4 字节 CRC 结束，即 IEND 块尾 = IEND + 4(CRC)
        if let Some(rel) = find_sub(&buf[start..], PNG_END) {
            let end = start + rel + PNG_END.len() + 4;
            if end <= buf.len() {
                return Some(&buf[start..end]);
            }
            return Some(&buf[start..]);
        }
        return Some(&buf[start..]);
    }

    if let Some(start) = find_sub(buf, &[0xFF, 0xD8, 0xFF]) {
        if let Some(rel) = find_sub(&buf[start..], &[0xFF, 0xD9]) {
            let end = start + rel + 2;
            if end <= buf.len() {
                return Some(&buf[start..end]);
            }
        }
    }

    None
}

/// 朴素子串查找（needle 非空）
fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 页面批注形式的签章（Type=Seal / Stamp）
fn parse_annot_seals(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    names: &[String],
    doc_root: &str,
) -> Vec<PlacedSeal> {
    let mut out = Vec::new();

    // 从 Annotations.xml 拿 PageID → 批注文件
    let mut page_annot: Vec<(u32, String)> = Vec::new();
    let ann_path = format!("{}/Annotations.xml", doc_root);
    if let Some(xml) = read_zip_str(archive, &ann_path) {
        let mut r = Reader::from_str(&xml);
        r.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut cur_page: Option<u32> = None;
        let mut in_fileloc = false;
        loop {
            match r.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    if local_name(e.name().as_ref()) == "Page" {
                        cur_page = attr(e, &r, "PageID").and_then(|v| v.trim().parse().ok());
                    } else if local_name(e.name().as_ref()) == "FileLoc" {
                        in_fileloc = true;
                    }
                }
                Ok(Event::Text(ref e)) => {
                    if in_fileloc {
                        if let Some(pg) = cur_page {
                            let t = e.unescape().unwrap_or_default().trim().to_string();
                            if !t.is_empty() {
                                page_annot.push((pg, format!("{}/{}", doc_root, t)));
                            }
                        }
                    }
                }
                Ok(Event::End(ref e)) => {
                    if local_name(e.name().as_ref()) == "FileLoc" {
                        in_fileloc = false;
                    }
                }
                Ok(Event::Eof) => break,
                Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    }
    // 兜底：直接扫 Page_N/Annotation.xml
    if page_annot.is_empty() {
        for n in names {
            if n.contains("Annotation") && n.to_lowercase().ends_with(".xml") {
                if let Some(seg) = n.split("Page_").nth(1) {
                    let num: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(pid) = num.parse::<u32>() {
                        page_annot.push((pid, n.clone()));
                    }
                }
            }
        }
    }

    let mut idx = 0usize;
    for (page_id, path) in page_annot {
        let xml = match read_zip_str(archive, &path) {
            Some(x) => x,
            None => continue,
        };
        // 粗筛：只有出现 Seal / Stamp 才继续
        let lower = xml.to_lowercase();
        if !lower.contains("type=\"seal\"") && !lower.contains("type=\"stamp\"") {
            continue;
        }
        let mut r = Reader::from_str(&xml);
        r.config_mut().trim_text(true);
        let mut buf = Vec::new();
        loop {
            match r.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                    let tag = local_name(e.name().as_ref());
                    if tag == "Annot" {
                        let ty = attr(e, &r, "Type").unwrap_or_default().to_lowercase();
                        if ty == "seal" || ty == "stamp" {
                            out.push(PlacedSeal {
                                id: idx,
                                page_index: page_id.saturating_sub(1),
                                x: 0.0,
                                y: 0.0,
                                width: 120.0,
                                height: 120.0,
                                seal_info: build_seal_info(
                                    "OFD 签章批注".to_string(),
                                    42.0,
                                    42.0,
                                    String::new(),
                                    None,
                                    Some("批注型签章".to_string()),
                                ),
                                signature: None,
                                signed: true,
                                byte_range: None,
                                pkcs7: None,
                            });
                            idx += 1;
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    }

    out
}

fn empty_seal(idx: usize) -> PlacedSeal {
    PlacedSeal {
        id: idx,
        page_index: 0,
        x: 0.0,
        y: 0.0,
        width: 120.0,
        height: 120.0,
        seal_info: build_seal_info(
            "OFD 签章".to_string(),
            42.0,
            42.0,
            String::new(),
            None,
            Some("OFD 签章".to_string()),
        ),
        signature: None,
        signed: true,
        byte_range: None,
        pkcs7: None,
    }
}

fn attr(e: &quick_xml::events::BytesStart, r: &Reader<&[u8]>, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if local_name(a.key.as_ref()) == key {
            return a.unescape_value().ok().map(|v| v.to_string())
                .or_else(|| Some(String::from_utf8_lossy(&a.value).to_string()));
        }
    }
    let _ = r;
    None
}
