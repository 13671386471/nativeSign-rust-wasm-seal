//! OFD 签章嵌入 (GB/T 33190-2016)
//!
//! 在 OFD 文档 (ZIP 包) 中添加签章:
//!
//! ```text
//! OFD.zip
//! ├── OFD.xml                          ← 更新: 添加 Signs 引用
//! ├── Doc_0/
//! │   ├── Document.xml                 ← 计算摘要引用
//! │   ├── DocumentRes.xml              ← 新增: 注册印章图片资源 (MultiMedia)
//! │   ├── Res/Seal_N.png               ← 新增: 印章图片字节
//! │   ├── Pages/Page_1/Content.xml     ← 计算摘要引用
//! │   ├── Pages/Page_1/Annotation.xml  ← 新增: Type="Stamp" 印章外观注释
//! │   ├── Annotations.xml              ← 更新: 注册页注释文件
//! │   └── Signs/
//! │       └── Sign_0/
//! │           ├── Sign_0.xml           ← 新增: 签章描述 XML
//! │           ├── Seal.esl             ← 新增: SES_Seal DER 编码
//! │           └── SignedValue.dat      ← 新增: PKCS#7 签名值
//! ```
//!
//! ## ⚠️ 印章的「视觉呈现」与「签名保护」是两套独立体系
//!
//! 这是本模块最容易搞错的地方，务必读完再改。
//!
//! GB/T 33190-2016 第 18 章把签章拆成两个体系：
//!
//! | 体系 | 载体 | 作用 |
//! |---|---|---|
//! | 签名体系 | `Signs/Sign_N/Sign_N.xml` 的 `<StampAnnot>` | **只描述位置**（PageRef + Boundary），供验签程序定位 |
//! | 文档体系 | `Pages/Page_N/Annotation.xml` 的 `Type="Stamp"` 注释 | **真正的可见外观**，提供印章图片 |
//!
//! 标准 表69 里 `<StampAnnot>` 的属性只有 `PageRef / ID / Boundary / Clip` —— **没有任何图片字段**。
//! 它是个「指针」，告诉验签程序「这枚签名的外观在这一页的这块区域」。
//! 而印章图片本身要么由阅读器从 `Seal.esl`（SES 电子印章结构）解出，
//! 要么由页面的 `Type="Stamp"` 注释通过 `<Appearance><ImageObject>` 提供。
//!
//! 早先的实现只写了 `<StampAnnot>`，没有写页面注释，
//! **自家引擎能显示是因为 `ofd_seals.rs` 按私有约定读了 `StampAnnot` 并手动画图**，
//! 但福昕等第三方阅读器严格按标准解析：`Seal.esl` 解不出图（我们写的是 mock SES），
//! 页面又没有 `Stamp` 注释，于是**什么都不画** —— 用户报的「下载后用福昕打开没有印章」就是这个。
//!
//! 修复思路：**补写标准的 `Type="Stamp"` 页面注释**，图片走 `DocumentRes.xml` 的
//! `MultiMedia` 资源注册。注释属于文档体系，与签名体系独立，任何合规阅读器都必须渲染。
//!
//! Sign_N.xml 结构 (GB/T 33190-2016 第 18 章 签章):
//! ```xml
//! <ofd:Signatures xmlns:ofd="http://www.ofdspec.org/2016">
//!   <ofd:Signature ID="s1" Type="Seal">
//!     <ofd:SignedData>
//!       <ofd:Provider ProviderName="..."/>
//!       <ofd:SignatureMethod Algorithm="1.2.156.10197.1.501"/>
//!       <ofd:SignatureDateTime>2026-07-10T16:30:00+08:00</ofd:SignatureDateTime>
//!       <ofd:References>
//!         <ofd:Ref ID="r1" Type="OFD" FileRef="../../Document.xml">
//!           <ofd:CheckValue>base64(sm3_hash)</ofd:CheckValue>
//!         </ofd:Ref>
//!       </ofd:References>
//!       <ofd:StampAnnot ID="stamp-000">
//!         <ofd:PageRef PageRef="1"/>
//!         <ofd:Boundary x="83.61" y="112.18" w="42.33" h="42.33"/>
//!       </ofd:StampAnnot>
//!     </ofd:SignedData>
//!     <ofd:SignedValue FileRef="SignedValue.dat"/>
//!     <ofd:Seal>
//!       <ofd:SealObj Type="OFD" BaseLoc="Seal.esl"/>
//!     </ofd:Seal>
//!   </ofd:Signature>
//! </ofd:Signatures>
//! ```

use crate::types::*;
use crate::ses;
use crate::pkcs7;
use crate::crypto;
use std::io::{Read, Write};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

/// OFD XML 命名空间
const OFD_NS: &str = "http://www.ofdspec.org/2016";

/// 嵌入签章到 OFD 文档
pub fn embed_seals_to_ofd(data: &[u8], seals: &[PlacedSeal]) -> Result<Vec<u8>, String> {
    if seals.is_empty() {
        return Ok(data.to_vec());
    }

    // 1. 读取 ZIP 中的现有文件
    let cursor = std::io::Cursor::new(data.to_vec());
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| format!("OFD ZIP解析失败: {}", e))?;

    // 收集所有文件内容
    let mut files: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    let mut file_names: Vec<String> = Vec::new();

    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| format!("读取ZIP条目失败: {}", e))?;
        let name = file.name().to_string();
        let mut content = Vec::new();
        file.read_to_end(&mut content).map_err(|e| format!("读取文件内容失败: {}", e))?;
        file_names.push(name.clone());
        files.insert(name, content);
    }

    // 2. 查找文档根路径 (通常 Doc_0/)
    let doc_root = find_doc_root(&files)?;

    // 2b. 解析 Document.xml 拿到**真实的**页列表 (page_id, BaseLoc)
    //
    // ⚠️ 绝对不能按 `Pages/Page_{i}/Content.xml` 拼路径：
    // OFD 有两种常见布局，且同一份文件里还可能混用：
    //   · 目录式：Pages/Page_1/Content.xml   （loan.ofd）
    //   · 扁平式：Pages/Page_1.xml           （sample.ofd）
    // 而且 Page 的 ID 从 1 开始，与我们内部 0-based 的 page_index 不同。
    // 唯一可靠的做法是读 Document.xml 的 <Page ID BaseLoc> 映射。
    let doc_xml_path = format!("{}/Document.xml", doc_root);
    let doc_xml_data = files.get(&doc_xml_path)
        .ok_or_else(|| format!("未找到 {}", doc_xml_path))?
        .clone();
    // ⚠️ 这里**不能**立即算 doc_xml_hash：后面 3h/3i/3j 还会改写 Document.xml
    // （挂 DocumentRes / Annotations 引用、补 MaxUnitID），摘要必须等定稿后再算。
    // 早先在改写前算，导致 Sign_N.xml 里的 <CheckValue> 是改写前的摘要，
    // 与最终文件对不上 —— 实测确实完全不同，任何验签程序第一步就失败。
    // 见 3k 步骤。
    let doc_pages = parse_document_pages(&doc_xml_data);
    if doc_pages.is_empty() {
        return Err(format!("{} 中未解析到任何 <Page> 节点", doc_xml_path));
    }

    // 3. 对每枚印章, 创建签章结构 + 页面可见注释
    //
    // 这里要做**两件互相独立**的事，缺一不可：
    //   (a) 签名体系：写 Signs/Sign_N/{Sign_N.xml, Seal.esl, SignedValue.dat}
    //   (b) 文档体系：写 Pages/Page_N/Annotation.xml 的 Type="Stamp" 注释 + DocumentRes 图片资源
    // 只做 (a) 时自家引擎能显示（读 StampAnnot 私有约定），但第三方阅读器看不到章。
    // 详见模块头注释「印章的『视觉呈现』与『签名保护』是两套独立体系」。
    let mut new_sign_ids: Vec<String> = Vec::new();

    // 页注释累积器的 key 是页 Annotation 文件路径，value 是待追加的 <Annot> 片段。
    // 多枚章可能落在同一页上，必须先聚合再一次性写回，否则后写的会覆盖先写的。
    let mut page_annot_appends: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    // 每页注释文件是否需要"从零创建"（原文件没有这一页的注释文件）
    let mut page_annot_need_create: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 新注册的图片资源：(res_file_name, bytes, MultiMedia ID)
    // ID 必须与注释里 ImageObject@ResourceID 用同一个值，所以在这里一次分配、两处共用。
    let mut new_res_files: Vec<(String, Vec<u8>, u32)> = Vec::new();

    // 下一个可用的资源 ID / 对象 ID。
    // OFD 的 ID 在 Document.xml 的 <MaxUnitID> 之下全局唯一，注释与内容共享同一个 ID 空间。
    // 取不到 MaxUnitID 时用一个够大的兜底值，避免与正文对象 ID 撞号。
    let mut next_id = read_max_unit_id(&doc_xml_data).unwrap_or(1000) + 1;

    // 每枚章待生成签名的元数据：签名在 3k 统一生成（因为要等 Document.xml 定稿）
    struct SignMeta<'a> {
        idx: usize,
        seal: &'a PlacedSeal,
        sign_dir: String,
        page_xml_path: String,
        page_id: u32,
        page_hash: Vec<u8>,
        ses_params: ses::SesParams,
    }
    let mut sign_metas: Vec<SignMeta> = Vec::with_capacity(seals.len());

    for (idx, seal) in seals.iter().enumerate() {
        let sign_id = format!("Sign_{}", idx);
        let sign_dir = format!("{}/Signs/{}", doc_root, sign_id);

        // 3a. 按 0-based page_index 定位页：取不到就用第 0 页，绝不拼死路径
        let (page_id, page_base_loc) = doc_pages
            .get(seal.page_index as usize)
            .or_else(|| doc_pages.first())
            .cloned()
            .ok_or_else(|| "页列表为空".to_string())?;
        let page_xml_path = join_path(&doc_root, &page_base_loc);
        let page_xml_data = files.get(&page_xml_path).ok_or_else(|| {
            format!(
                "未找到页文件 {}（Document.xml 声明 BaseLoc=\"{}\"，doc_root=\"{}\"）",
                page_xml_path, page_base_loc, doc_root
            )
        })?;
        let page_xml_hash = crypto::sm3_hash(page_xml_data);

        // 3c. 构建 SES 参数
        let algorithm = ses::SealAlgorithm::Sm2;
        let ses_params = ses::ses_params_from_seal_info(&seal.seal_info, algorithm);

        // 3d. 构建 Seal.esl (SES_Seal DER 编码)
        let seal_esl_der = ses::build_mock_ses_seal(&ses_params);
        files.insert(format!("{}/Seal.esl", sign_dir), seal_esl_der);

        // 3e/3f. Sign_N.xml 与 SignedValue.dat 延后到 3k 生成 ——
        // 它们内嵌 Document.xml 的 <CheckValue>，必须等 Document.xml 定稿。

        // 3g. 【关键】写页面可见外观：Type="Stamp" 注释
        //
        // 没有这一步，第三方阅读器打开就是「没有印章」—— <StampAnnot> 只是位置描述，
        // 不含图片。图片必须以资源 + ImageObject 的形式挂在页面注释上。
        if let Some((png, iw, ih)) = seal_png_bytes(seal) {
            let res_name = format!("Res/Seal_{}.png", idx);

            let media_id = next_id;
            next_id += 1;
            let obj_id = next_id;
            next_id += 1;
            let annot_id = next_id;
            next_id += 1;

            // 记下 ID，稍后注册资源时原样使用（不能重新编号，否则与 ResourceID 脱节）
            new_res_files.push((res_name.clone(), png, media_id));

            let annot_xml = build_stamp_annot_xml(
                annot_id, obj_id, media_id, iw, ih, seal,
            );

            // 该页的 Annotation 文件路径：与 Content.xml 同目录，名为 Annotation.xml
            let annot_path = page_annotation_path(&page_xml_path, &page_base_loc, &doc_root);
            page_annot_appends.entry(annot_path.clone())
                .or_default()
                .push(annot_xml);
            if !files.contains_key(&annot_path) {
                page_annot_need_create.insert(annot_path);
            }
        }

        sign_metas.push(SignMeta {
            idx,
            seal,
            sign_dir,
            page_xml_path,
            page_id,
            page_hash: page_xml_hash,
            ses_params,
        });
    }

    // 3h. 注册图片资源到 DocumentRes.xml
    //
    // OFD 的 ImageObject 通过 ResourceID 引用资源，资源必须在 DocumentRes（或 PublicRes）
    // 的 <MultiMedias> 里注册，否则阅读器找不到图片文件。
    // 返回新分配的基础 ID 偏移信息，供 ensure_document_res 使用。
    if !new_res_files.is_empty() {
        register_image_resources(&mut files, &doc_root, &new_res_files)?;
    }

    // 3i. 把累积的 Stamp 注释写进各页 Annotation.xml
    if !page_annot_appends.is_empty() {
        write_page_annotations(
            &mut files,
            &doc_root,
            &page_annot_appends,
            &page_annot_need_create,
        )?;
    }

    // 3j. 补齐 Document.xml 的 <MaxUnitID>
    //
    // 原文件可能根本没有这个节点（sample.ofd 就没有）。我们新取的 ID 从
    // max(已有 MaxUnitID, 1000) + 1 起，补写之后阅读器才知道 ID 上界。
    {
        let doc_path = format!("{}/Document.xml", doc_root);
        if let Some(doc_bytes) = files.get(&doc_path).cloned() {
            let doc = String::from_utf8_lossy(&doc_bytes).to_string();
            if let Some(updated) = ensure_max_unit_id(&doc, next_id) {
                files.insert(doc_path, updated.into_bytes());
            }
        }
    }

    // 3k. 【关键】所有改写 Document.xml 的步骤都已完成，现在才计算它的摘要并生成签名
    //
    // 早先 doc_xml_hash 在 3a 之前就算好了，而 3h（挂 DocumentRes 引用）、
    // 3i（挂 Annotations 引用）、3j（补 MaxUnitID）都会改写 Document.xml，
    // 于是 <CheckValue> 记录的是改写前的摘要 → 与最终文件不符 → 验签必失败。
    // 实测：声明 VOM1OvZ... / 实际 OKffPIrea... 完全不同。
    let doc_xml_final = files.get(&doc_xml_path)
        .ok_or_else(|| format!("未找到 {}", doc_xml_path))?
        .clone();
    let doc_xml_hash = crypto::sm3_hash(&doc_xml_final);

    for meta in &sign_metas {
        let sign_id = format!("Sign_{}", meta.idx);

        // 3k-1. 构建 Sign_N.xml（内嵌 doc/page 的 CheckValue）
        let sign_xml = build_sign_xml(
            &meta.sign_dir,
            &meta.page_xml_path,
            meta.page_id,
            meta.seal,
            meta.idx,
            &doc_xml_hash,
            &meta.page_hash,
            &meta.ses_params,
        );
        let sign_xml_bytes = sign_xml.as_bytes();
        let sign_xml_hash = crypto::sm3_hash(sign_xml_bytes);

        // 3k-2. 构建 SignedValue.dat (PKCS#7 SignedData)
        // 待签名数据 = 签章描述 XML 的摘要
        let ses_sig_der = ses::build_mock_ses_signature(&meta.ses_params, sign_xml_bytes);
        let pkcs7_der = pkcs7::build_mock_pkcs7(
            meta.ses_params.algorithm,
            &ses_sig_der,
            &sign_xml_hash,
            meta.ses_params.sign_time,
        );
        files.insert(format!("{}/SignedValue.dat", meta.sign_dir), pkcs7_der);

        // 3k-3. 保存 Sign_N.xml
        files.insert(
            format!("{}/{}.xml", meta.sign_dir, sign_id),
            sign_xml_bytes.to_vec(),
        );
        new_sign_ids.push(format!("{}/{}.xml", meta.sign_dir, sign_id));
    }

    // 4. 更新 OFD.xml, 添加 Signs 引用
    //
    // ⚠️ 这里必须**跟随原文件的命名空间写法**。OFD 有两种常见根元素形态：
    //   · 默认命名空间：<OFD xmlns="http://ns.ofd.cn/ofd">   （sample.ofd）
    //   · 前缀命名空间：<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016">（loan.ofd）
    // 原代码无条件插入 `<ofd:Signs>`，在默认命名空间的文件里 `ofd` 前缀**未声明**，
    // 产物直接是非法 XML（`unbound prefix`），外部阅读器一律拒绝解析。
    let ofd_xml_path = "OFD.xml";
    if let Some(ofd_xml_data) = files.get(ofd_xml_path).cloned() {
        let ofd_xml = String::from_utf8_lossy(&ofd_xml_data).to_string();
        let updated_ofd_xml = update_ofd_xml(&ofd_xml, &new_sign_ids)
            .ok_or_else(|| "无法在 OFD.xml 中定位 <DocBody> 以插入 <Signs>".to_string())?;
        files.insert(ofd_xml_path.to_string(), updated_ofd_xml.into_bytes());
    }

    // 5. 重新打包 ZIP
    //
    // 用「写入前的键集合」做差集来决定追加哪些新条目 —— 不能用 file_names.contains()：
    // 那是**原始**条目列表，新加的签章文件永远不在里面，判空反了就会漏写。
    let original_names: std::collections::HashSet<String> =
        file_names.iter().cloned().collect();
    let mut new_names: Vec<String> = files
        .keys()
        .filter(|k| !original_names.contains(*k))
        .cloned()
        .collect();
    new_names.sort(); // 输出顺序稳定，便于比对与调试

    let mut output = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut output));
        let options = zip::write::FileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        // 写入所有原有文件（保持原始顺序，内容按 files 里的最新值 = 可能已被改写）
        for name in &file_names {
            if let Some(content) = files.get(name) {
                writer.start_file(name.as_str(), options).map_err(|e| format!("ZIP写入失败: {}", e))?;
                writer.write_all(content).map_err(|e| format!("ZIP写入失败: {}", e))?;
            }
        }

        // 写入新增的签章文件
        for name in &new_names {
            if let Some(content) = files.get(name) {
                writer.start_file(name.as_str(), options).map_err(|e| format!("ZIP写入失败: {}", e))?;
                writer.write_all(content).map_err(|e| format!("ZIP写入失败: {}", e))?;
            }
        }

        writer.finish().map_err(|e| format!("ZIP打包失败: {}", e))?;
    }

    Ok(output)
}

/// 解析 Document.xml 里的 `<Page ID BaseLoc>` 列表（按文档顺序）
///
/// 返回 `(page_id, base_loc)`，`base_loc` 是相对 `doc_root` 的路径，
/// 可能是 `Pages/Page_1.xml`（扁平）或 `Pages/Page_1/Content.xml`（目录）。
fn parse_document_pages(doc_xml: &[u8]) -> Vec<(u32, String)> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let xml = String::from_utf8_lossy(doc_xml);
    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut pages: Vec<(u32, String)> = Vec::new();

    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if local_name(e.name().as_ref()) == "Page" {
                    let id = attr(e, "ID").and_then(|s| s.trim().parse::<u32>().ok());
                    let loc = attr(e, "BaseLoc");
                    if let (Some(id), Some(loc)) = (id, loc) {
                        if !loc.trim().is_empty() {
                            pages.push((id, loc.trim().to_string()));
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    pages
}

/// 拼接 `doc_root` 与 `BaseLoc`，兼容前导 `/`（表示包内绝对路径）
fn join_path(doc_root: &str, base_loc: &str) -> String {
    if base_loc.starts_with('/') {
        base_loc[1..].to_string()
    } else if doc_root.is_empty() {
        base_loc.to_string()
    } else {
        format!("{}/{}", doc_root, base_loc)
    }
}

/// 取元素去掉命名空间前缀后的本地名（`ofd:Page` → `Page`）
fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    match s.rfind(':') {
        Some(pos) => s[pos + 1..].to_string(),
        None => s.to_string(),
    }
}

/// 读元素属性（按本地名匹配，不区分命名空间前缀）
fn attr(e: &quick_xml::events::BytesStart, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if local_name(a.key.as_ref()) == key {
            return Some(String::from_utf8_lossy(&a.value).to_string());
        }
    }
    None
}

/// 查找 OFD 文档根路径 (如 "Doc_0")
fn find_doc_root(files: &std::collections::HashMap<String, Vec<u8>>) -> Result<String, String> {
    // 优先从 OFD.xml 解析 DocRoot
    if let Some(ofd_xml_data) = files.get("OFD.xml") {
        let ofd_xml = String::from_utf8_lossy(ofd_xml_data);
        // 查找 <DocRoot>Doc_0/Document.xml</DocRoot>
        if let Some(start) = ofd_xml.find("<ofd:DocRoot>") {
            let content_start = start + "<ofd:DocRoot>".len();
            if let Some(end) = ofd_xml[content_start..].find("</ofd:DocRoot>") {
                let doc_root_path = &ofd_xml[content_start..content_start + end];
                // 提取 Doc_0 部分
                if let Some(slash_pos) = doc_root_path.find('/') {
                    return Ok(doc_root_path[..slash_pos].to_string());
                }
                return Ok(doc_root_path.to_string());
            }
        }
        // 也尝试不带命名空间前缀
        if let Some(start) = ofd_xml.find("<DocRoot>") {
            let content_start = start + "<DocRoot>".len();
            if let Some(end) = ofd_xml[content_start..].find("</DocRoot>") {
                let doc_root_path = &ofd_xml[content_start..content_start + end];
                if let Some(slash_pos) = doc_root_path.find('/') {
                    return Ok(doc_root_path[..slash_pos].to_string());
                }
                return Ok(doc_root_path.to_string());
            }
        }
    }

    // 回退: 查找 Doc_N/Document.xml
    for name in files.keys() {
        if name.ends_with("/Document.xml") && name.contains("Doc_") {
            if let Some(slash_pos) = name.find('/') {
                return Ok(name[..slash_pos].to_string());
            }
        }
    }

    Err("未找到OFD文档根路径".to_string())
}

/// 取出印章的 PNG 字节和原始像素尺寸
///
/// `seal.seal_info.seal_image` 是 **base64 编码的 PNG**（前端 `previewSealImage`
/// 统一重编码过，可能是 data URL 前缀形式）。返回 `(png_bytes, width_px, height_px)`。
///
/// 尺寸用于生成 `<ImageObject>` 的 `Boundary` / `CTM` —— OFD 里图片是按
/// 「把图放进 Boundary 指定的矩形」来画的，`CTM` 里的缩放必须与像素尺寸匹配，
/// 否则印章会被压扁或拉伸。
fn seal_png_bytes(seal: &PlacedSeal) -> Option<(Vec<u8>, u32, u32)> {
    let raw = seal.seal_info.seal_image.trim();
    if raw.is_empty() {
        return None;
    }
    // 兼容 data URL 前缀：`data:image/png;base64,xxxx`
    let b64 = match raw.find("base64,") {
        Some(pos) => &raw[pos + "base64,".len()..],
        None => raw,
    };
    let png = BASE64.decode(b64.trim()).ok()?;
    // 复用唯一的 PNG 解析器（render::decode_png_to_rgba），只取尺寸
    let (w, h, _rgba) = crate::render::decode_png_to_rgba(&png)?;
    Some((png, w, h))
}

/// 从 `Document.xml` 读 `<MaxUnitID>`
///
/// OFD 规定文档内所有对象 ID 共享一个 ID 空间，`<MaxUnitID>` 是已用的最大值。
/// 写新对象（图片资源、注释、外观对象）时必须从它往后取号，否则与正文对象撞号，
/// 阅读器可能只渲染其中一个。
fn read_max_unit_id(doc_xml: &[u8]) -> Option<u32> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let xml = String::from_utf8_lossy(doc_xml);
    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut in_max = false;

    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                if local_name(e.name().as_ref()) == "MaxUnitID" {
                    in_max = true;
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_max {
                    return e.unescape().unwrap_or_default().trim().parse::<u32>().ok();
                }
            }
            Ok(Event::End(ref e)) => {
                if local_name(e.name().as_ref()) == "MaxUnitID" {
                    in_max = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    None
}

/// 推出某页的 Annotation 文件在包内的路径
///
/// OFD 两种布局下注释文件的位置规律：
///   · 目录式：页内容 `Pages/Page_1/Content.xml` → 注释 `Pages/Page_1/Annotation.xml`
///   · 扁平式：页内容 `Pages/Page_1.xml`        → 注释 `Pages/Page_1/Annotation.xml`
///
/// 注意扁平式不能简单地把 `.xml` 换成 `/Annotation.xml`（那会得到 `Pages/Page_1/Annotation.xml`，
/// 其实也对），但目录式必须放在 `Content.xml` 同级。统一规则：
/// 取页文件的**目录部分**，拼 `Annotation.xml`。
fn page_annotation_path(page_xml_path: &str, page_base_loc: &str, doc_root: &str) -> String {
    // 目录式：.../Page_1/Content.xml → 父目录 .../Page_1
    // 扁平式：.../Page_1.xml        → 父目录 .../Pages
    // 扁平式若直接用父目录会与所有页共用同一个 Annotation.xml，仍然可用
    // （PageAnnot 是按页独立的，Annotations.xml 会做 PageID → FileLoc 映射），
    // 但为了页面之间互不干扰，扁平式改为 `Page_1/Annotation.xml`（专属子目录）。
    let is_flat = !page_base_loc.to_lowercase().ends_with("/content.xml");
    if is_flat {
        // .../Pages/Page_1.xml → .../Pages/Page_1/Annotation.xml
        let stem = page_xml_path
            .rsplit_once('/')
            .map(|(dir, file)| {
                let base = file.trim_end_matches(".xml").trim_end_matches(".XML");
                format!("{}/{}/Annotation.xml", dir, base)
            })
            .unwrap_or_else(|| format!("{}/Annotation.xml", page_xml_path));
        let _ = doc_root;
        stem
    } else {
        let dir = page_xml_path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        format!("{}/Annotation.xml", dir)
    }
}

/// 生成一个 `<Annot Type="Stamp">` 片段
///
/// 结构参照 GB/T 33190-2016 第 15 章（注释）+ 表51（Appearance）：
/// ```xml
/// <ofd:Annot ID=".." Type="Stamp" Creator=".." LastModTime="..">
///   <ofd:Appearance Boundary="x y w h">
///     <ofd:ImageObject ID=".." ResourceID=".." Boundary="0 0 w h" CTM="w 0 0 h 0 0"/>
///   </ofd:Appearance>
/// </ofd:Annot>
/// ```
///
/// 坐标单位是 **mm**，`Appearance@Boundary` 是注释在页面上的位置，
/// 内部 `ImageObject@Boundary` 是相对该位置的局部坐标（从 0 0 起）。
///
/// ## CTM 的正确写法：`[w 0 0 h 0 0]`，不是 `[w/iw 0 0 h/ih 0 0]`
///
/// OFD 里 `ImageObject` 的语义是「**把整张图铺满 CTM 变换后的单位方框**」，
/// 而不是「1 个图像像素 = 1 个用户单位」。证据是真实文件的写法
/// （`loan.ofd` 的水印注释）：
/// ```xml
/// <ofd:ImageObject ResourceID="161" Boundary="0 0 19.05 8.46"
///                  CTM="19.05 0 0 8.46 0 0"/>
/// ```
/// 图片本身是 161.png，像素尺寸远大于 19.05 —— 但 CTM 直接写目标的毫米尺寸，
/// 说明阅读器是把「单位方框 (0,0)-(1,1)」映射到 (0,0)-(w,h)，再把图片拉伸填满。
///
/// 我方 `render_ofd_image` 也正是这个语义：有 CTM 时执行
/// `ctx.transform(ctm)` 后 `drawImage(tmp, 0, 0, 1, 1)`。所以这里必须写 `w h`，
/// 写成 `w/iw` 只会画出 `w/iw` 毫米大的一小块（印章小到看不见）。
fn build_stamp_annot_xml(
    annot_id: u32,
    obj_id: u32,
    media_id: u32,
    _img_w_px: u32,
    _img_h_px: u32,
    seal: &PlacedSeal,
) -> String {
    const PT_TO_MM: f64 = 25.4 / 72.0;

    // 印章在页面上的位置与尺寸（pt → mm）
    let x = seal.x * PT_TO_MM;
    let y = seal.y * PT_TO_MM;
    let w = seal.width * PT_TO_MM;
    let h = seal.height * PT_TO_MM;

    let creator = xml_escape(
        seal.seal_info.signer_name.clone()
            .unwrap_or_else(|| seal.seal_info.seal_name.clone())
            .as_str(),
    );

    format!(
        concat!(
            "<ofd:Annot ID=\"{annot_id}\" Type=\"Stamp\" Creator=\"{creator}\">",
            "<ofd:Appearance Boundary=\"{bx:.3} {by:.3} {bw:.3} {bh:.3}\">",
            "<ofd:ImageObject ID=\"{obj_id}\" ResourceID=\"{media_id}\" ",
            "Boundary=\"0 0 {bw:.3} {bh:.3}\" CTM=\"{bw:.4} 0 0 {bh:.4} 0 0\"/>",
            "</ofd:Appearance>",
            "</ofd:Annot>"
        ),
        annot_id = annot_id,
        creator = creator,
        bx = x, by = y, bw = w, bh = h,
        obj_id = obj_id,
        media_id = media_id,
    )
}

/// XML 属性值转义（只处理会破坏属性引号的最小集合）
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// 把印章图片注册进 `DocumentRes.xml` 的 `<MultiMedias>`
///
/// 新建 `{doc_root}/Res/Seal_N.png`，并在文档资源索引里追加
/// `<MultiMedia ID=".." Type="Image" Format="png"><MediaFile>Seal_N.png</MediaFile></MultiMedia>`。
///
/// 若文档没有 `DocumentRes.xml`，则新建一个并在 `Document.xml` 里挂上引用 ——
/// 缺少 `<DocumentRes>` 指向时，`ImageObject@ResourceID` 无处可查，图片不会被渲染。
///
/// ⚠️ `res_files` 里的第三个元素是**调用方已经分配好的 MultiMedia ID**，
/// 必须原样使用。早先这里用 `first_id + i` 重新编号，与实际写进
/// `ImageObject@ResourceID` 的值脱节（实测注释里是 1001、资源表里是 1004），
/// 阅读器按 ResourceID 查不到图片 → 印章不显示。
fn register_image_resources(
    files: &mut std::collections::HashMap<String, Vec<u8>>,
    doc_root: &str,
    res_files: &[(String, Vec<u8>, u32)],
) -> Result<(), String> {
    // 1. 先把图片字节写进包内
    for (rel_name, bytes, _id) in res_files {
        // rel_name 形如 "Res/Seal_0.png"，落到 {doc_root}/Res/Seal_0.png
        let full = format!("{}/{}", doc_root, rel_name);
        files.insert(full, bytes.clone());
    }

    // 2. 更新或新建 DocumentRes.xml
    let res_xml_path = format!("{}/DocumentRes.xml", doc_root);
    // ID 必须与注释里 ImageObject@ResourceID 完全一致，直接用调用方分配的号
    let mut media_entries = String::new();
    for (rel_name, _bytes, id) in res_files.iter() {
        // rel_name = "Res/Seal_0.png" → 只取文件名，因为 BaseLoc="Res" 已经是目录
        let fname = rel_name.rsplit('/').next().unwrap_or(rel_name);
        media_entries.push_str(&format!(
            "<ofd:MultiMedia ID=\"{}\" Type=\"Image\" Format=\"png\">\
<ofd:MediaFile>{}</ofd:MediaFile></ofd:MultiMedia>",
            id, fname
        ));
    }

    match files.get(&res_xml_path).cloned() {
        Some(existing) => {
            let xml = String::from_utf8_lossy(&existing).to_string();
            let (open, close) = namespace_tags(&xml, "MultiMedias");
            let updated = if xml.contains("<ofd:MultiMedias") || xml.contains("<MultiMedias") {
                // 已有 MultiMedias：把新条目插到结束标签前
                match xml.find(&close) {
                    Some(pos) => {
                        let mut s = String::with_capacity(xml.len() + media_entries.len());
                        s.push_str(&xml[..pos]);
                        s.push_str(&media_entries);
                        s.push_str(&xml[pos..]);
                        s
                    }
                    None => return Err("DocumentRes.xml 中 <MultiMedias> 未闭合".to_string()),
                }
            } else {
                // 没有 MultiMedias：整个插到 </Res> 前
                match xml.rfind("</ofd:Res>").or_else(|| xml.rfind("</Res>")) {
                    Some(pos) => {
                        let mut s = String::with_capacity(xml.len() + media_entries.len() + 32);
                        s.push_str(&xml[..pos]);
                        s.push_str(&open);
                        s.push_str(&media_entries);
                        s.push_str(&close);
                        s.push_str(&xml[pos..]);
                        s
                    }
                    None => return Err("DocumentRes.xml 中找不到 <Res> 结束标签".to_string()),
                }
            };
            files.insert(res_xml_path, updated.into_bytes());
        }
        None => {
            // 没有 DocumentRes.xml：新建，并在 Document.xml 里挂引用
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<ofd:Res xmlns:ofd=\"{ns}\" BaseLoc=\"Res\">\
<ofd:MultiMedias>{entries}</ofd:MultiMedias></ofd:Res>",
                ns = OFD_NS,
                entries = media_entries
            );
            files.insert(res_xml_path.clone(), xml.into_bytes());

            // ⚠️ 必须在 Document.xml 的 <CommonData> 里挂 <DocumentRes> 引用。
            // 只有资源文件、没有引用时，标准阅读器根本不知道它存在
            // （我方解析器是按默认路径 DocumentRes.xml 兜底找的，所以自家能显示，
            //  第三方一律看不到图 —— 这正是"福昕打开没有印章"的另一半原因）。
            let doc_path = format!("{}/Document.xml", doc_root);
            if let Some(doc_bytes) = files.get(&doc_path).cloned() {
                let doc = String::from_utf8_lossy(&doc_bytes).to_string();
                if !doc.contains("DocumentRes") {
                    if let Some(updated) = insert_into_common_data(&doc, "DocumentRes", "DocumentRes.xml") {
                        files.insert(doc_path, updated.into_bytes());
                    }
                }
            }
        }
    }

    Ok(())
}

/// 把 `<X>value</X>` 插进 `Document.xml` 的 `<CommonData>` 里
///
/// `DocumentRes` 按 GB/T 33190-2016 属于 `<CommonData>` 下的节点（与 `<PageArea>` 同级）。
/// 同时处理两种命名空间写法，并保证 `<CommonData>` 缺失时先补出来。
fn insert_into_common_data(doc: &str, tag: &str, value: &str) -> Option<String> {
    let (open, close) = namespace_tags(doc, tag);
    let elem = format!("{}{}{}", open, value, close);

    // 已有 <CommonData>：插到它的结束标签前
    for end_tag in ["</ofd:CommonData>", "</CommonData>"] {
        if let Some(pos) = doc.rfind(end_tag) {
            let mut s = String::with_capacity(doc.len() + elem.len());
            s.push_str(&doc[..pos]);
            s.push_str(&elem);
            s.push_str(&doc[pos..]);
            return Some(s);
        }
    }

    // 没有 <CommonData>：先造一个，插到 </Document> 前
    let (cd_open, cd_close) = namespace_tags(doc, "CommonData");
    let block = format!("{}{}{}", cd_open, elem, cd_close);
    for end_tag in ["</ofd:Document>", "</Document>"] {
        if let Some(pos) = doc.rfind(end_tag) {
            let mut s = String::with_capacity(doc.len() + block.len());
            s.push_str(&doc[..pos]);
            s.push_str(&block);
            s.push_str(&doc[pos..]);
            return Some(s);
        }
    }
    None
}

/// 确保 `Document.xml` 的 `<CommonData>` 里有 `<MaxUnitID>`，且不小于实际用到的最大值
///
/// OFD 的 ID 空间全局唯一，`<MaxUnitID>` 是已用最大值。原文件可能根本没有这个节点
/// （`sample.ofd` 就没有），补写之后第三方阅读器才知道 ID 的上界。
fn ensure_max_unit_id(doc: &str, needed_max: u32) -> Option<String> {
    if let Some(pos) = doc.find("<ofd:MaxUnitID>").or_else(|| doc.find("<MaxUnitID>")) {
        // 已存在：取出原值，只有比 needed_max 小时才改写
        let start = pos;
        let tag_end = doc[start..].find('>')? + start + 1;
        let val_end = doc[tag_end..].find('<')? + tag_end;
        let cur: u32 = doc[tag_end..val_end].trim().parse().unwrap_or(0);
        if cur >= needed_max {
            return None;
        }
        let mut s = String::with_capacity(doc.len() + 8);
        s.push_str(&doc[..tag_end]);
        s.push_str(&needed_max.to_string());
        s.push_str(&doc[val_end..]);
        return Some(s);
    }
    // 不存在：往 <CommonData> 里补一个
    insert_into_common_data(doc, "MaxUnitID", &needed_max.to_string())
}

/// 按原文件的命名空间写法，返回一对开/闭标签
///
/// 同 `update_ofd_xml` 的考虑：OFD 有两种根元素形态，
///   · 前缀式：`<ofd:OFD xmlns:ofd="...">`  → 用 `<ofd:X>` / `</ofd:X>`
///   · 默认式：`<OFD xmlns="...">`          → 用 `<X>` / `</X>`
/// 混用会产出 `unbound prefix` 的非法 XML。
fn namespace_tags(xml: &str, tag: &str) -> (String, String) {
    let use_prefix = xml.contains("<ofd:Res") || xml.contains("<ofd:Document") || xml.contains("<ofd:OFD");
    if use_prefix {
        (format!("<ofd:{}>", tag), format!("</ofd:{}>", tag))
    } else {
        (format!("<{}>", tag), format!("</{}>", tag))
    }
}

/// 把累积的 `Type="Stamp"` 注释写入各页的 Annotation.xml
///
/// 三种情形：
///   1. 页已有 Annotation.xml → 把 `<Annot>` 片段插到 `</PageAnnot>` 前
///   2. 页没有 Annotation.xml → 新建
///   3. 无论新建还是已有，都要确保 `Annotations.xml` 里有 `PageID → FileLoc` 映射，
///      否则阅读器根本不知道这一页有注释文件
fn write_page_annotations(
    files: &mut std::collections::HashMap<String, Vec<u8>>,
    doc_root: &str,
    appends: &std::collections::HashMap<String, Vec<String>>,
    need_create: &std::collections::HashSet<String>,
) -> Result<(), String> {
    // 页 Annotation 路径 → 该页的 PageID（从 Document.xml 反查）
    let doc_xml_path = format!("{}/Document.xml", doc_root);
    let doc_xml = files.get(&doc_xml_path)
        .ok_or_else(|| format!("未找到 {}", doc_xml_path))?
        .clone();
    let doc_pages = parse_document_pages(&doc_xml);

    // Annotation.xml 路径 → PageID
    let mut path_to_page_id: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for (pid, base_loc) in &doc_pages {
        let p = join_path(doc_root, base_loc);
        let annot = page_annotation_path(&p, base_loc, doc_root);
        path_to_page_id.insert(annot, *pid);
    }

    let mut new_page_locs: Vec<(u32, String)> = Vec::new();

    for (annot_path, fragments) in appends {
        let body = fragments.join("");
        let xml = if need_create.contains(annot_path) {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<ofd:PageAnnot xmlns:ofd=\"{ns}\">{body}</ofd:PageAnnot>",
                ns = OFD_NS,
                body = body
            )
        } else {
            let existing = files.get(annot_path)
                .map(|b| String::from_utf8_lossy(b).to_string())
                .unwrap_or_default();
            match existing.rfind("</ofd:PageAnnot>").or_else(|| existing.rfind("</PageAnnot>")) {
                Some(pos) => {
                    let mut s = String::with_capacity(existing.len() + body.len());
                    s.push_str(&existing[..pos]);
                    s.push_str(&body);
                    s.push_str(&existing[pos..]);
                    s
                }
                None => return Err(format!("{} 中找不到 </PageAnnot>", annot_path)),
            }
        };
        files.insert(annot_path.clone(), xml.into_bytes());

        if let Some(pid) = path_to_page_id.get(annot_path) {
            // FileLoc 相对 doc_root，形如 "Pages/Page_1/Annotation.xml"
            let loc = annot_path
                .strip_prefix(&format!("{}/", doc_root))
                .unwrap_or(annot_path)
                .to_string();
            new_page_locs.push((*pid, loc));
        }
    }

    // 更新 Annotations.xml（文档级注释索引）
    if !new_page_locs.is_empty() {
        let annot_idx_path = format!("{}/Annotations.xml", doc_root);
        let entry_xml: String = new_page_locs.iter()
            .map(|(pid, loc)| format!(
                "<ofd:Page PageID=\"{}\"><ofd:FileLoc>{}</ofd:FileLoc></ofd:Page>",
                pid, loc
            ))
            .collect();

        match files.get(&annot_idx_path).cloned() {
            Some(existing) => {
                let xml = String::from_utf8_lossy(&existing).to_string();
                // 跳过已注册过同一 PageID 的条目，避免重复
                let mut to_add = String::new();
                for (pid, loc) in &new_page_locs {
                    let marker = format!("PageID=\"{}\"", pid);
                    if xml.contains(&marker) {
                        continue;
                    }
                    to_add.push_str(&format!(
                        "<ofd:Page PageID=\"{}\"><ofd:FileLoc>{}</ofd:FileLoc></ofd:Page>",
                        pid, loc
                    ));
                }
                if !to_add.is_empty() {
                    match xml.rfind("</ofd:Annotations>").or_else(|| xml.rfind("</Annotations>")) {
                        Some(pos) => {
                            let mut s = String::with_capacity(xml.len() + to_add.len());
                            s.push_str(&xml[..pos]);
                            s.push_str(&to_add);
                            s.push_str(&xml[pos..]);
                            files.insert(annot_idx_path, s.into_bytes());
                        }
                        None => return Err("Annotations.xml 中找不到 </Annotations>".to_string()),
                    }
                }
            }
            None => {
                let xml = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<ofd:Annotations xmlns:ofd=\"{ns}\">{entries}</ofd:Annotations>",
                    ns = OFD_NS,
                    entries = entry_xml
                );
                files.insert(annot_idx_path, xml.into_bytes());

                // Document.xml 必须指向 Annotations.xml，否则索引文件形同不存在
                let mut doc = String::from_utf8_lossy(&doc_xml).to_string();
                if !doc.contains("<Annotations") {
                    if let Some(pos) = doc.rfind("</ofd:Document>").or_else(|| doc.rfind("</Document>")) {
                        let (open, close) = namespace_tags(&doc, "Annotations");
                        let tag = format!("{}{}{}", open, "Annotations.xml", close);
                        doc.insert_str(pos, &tag);
                        files.insert(doc_xml_path, doc.into_bytes());
                    }
                }
            }
        }
    }

    Ok(())
}

/// 构建签章描述 XML (Sign_N.xml)

///
/// `page_xml_path` 是 Document.xml 里 `BaseLoc` 解析出的**真实**页文件路径，
/// `page_id` 是该页的 `ID`（OFD 从 1 开始）。原先这里写死
/// `{doc_root}/Pages/Page_{page_index}/Content.xml` 并用 0-based 下标填 `PageRef`，
/// 在扁平式布局（`Pages/Page_1.xml`）或上来 ID 不从 1 起的文件上全部错位。
fn build_sign_xml(
    sign_dir: &str,
    page_xml_path: &str,
    page_id: u32,
    seal: &PlacedSeal,
    sign_index: usize,
    doc_xml_hash: &[u8],
    page_xml_hash: &[u8],
    ses_params: &ses::SesParams,
) -> String {
    let doc_xml_hash_b64 = BASE64.encode(doc_xml_hash);
    let page_xml_hash_b64 = BASE64.encode(page_xml_hash);

    let sign_time = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+08:00",
        ses_params.sign_time.0, ses_params.sign_time.1, ses_params.sign_time.2,
        ses_params.sign_time.3, ses_params.sign_time.4, ses_params.sign_time.5
    );

    // 签名文件内部引用一律用**相对本文件所在目录**的路径（GB/T 33190-2016）。
    // Sign_N.xml 位于 {doc_root}/Signs/Sign_N/ 下，所以：
    //   · Seal.esl        → "Seal.esl"
    //   · SignedValue.dat → "SignedValue.dat"
    //   · Document.xml    → "../../Document.xml"
    //   · 页文件          → "../../Pages/Page_1.xml"（按真实 BaseLoc 换算）
    // 原先 doc_root 写的是包内绝对路径，严格按规范应相对化；两种写法多数阅读器都容忍，
    // 但相对路径才是规范写法，也更不容易被"整目录换位置"弄坏。
    let _ = sign_dir; // 仅用于语义说明，路径已改为相对
    let doc_xml_ref = "../../Document.xml";
    let page_rel = to_relative_from_sign_dir(page_xml_path);

    let signed_value_path = "SignedValue.dat";
    let seal_esl_path = "Seal.esl";

    // 坐标转换: pt → mm
    //
    // ⚠️ 1pt = 25.4/72 mm = 0.352777...，不能用 0.3528 近似 —— 在 200pt 尺度上差
    // 0.05mm，累计到整页会明显偏移。用 25.4/72 精确值。
    const PT_TO_MM: f64 = 25.4 / 72.0;
    let x_mm = seal.x * PT_TO_MM;
    let y_mm = seal.y * PT_TO_MM;
    let w_mm = seal.width * PT_TO_MM;
    let h_mm = seal.height * PT_TO_MM;

    let signature_method = ses_params.algorithm.signature_oid();

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Signatures xmlns:ofd="{ns}">
  <ofd:Signature ID="s{idx}" Type="Seal">
    <ofd:SignedData>
      <ofd:Provider ProviderName="DianJu WASM Seal Engine" Version="1.0"/>
      <ofd:SignatureMethod Algorithm="{method}"/>
      <ofd:SignatureDateTime>{time}</ofd:SignatureDateTime>
      <ofd:References>
        <ofd:Ref ID="r1" Type="OFD" FileRef="{doc_ref}">
          <ofd:CheckValue>{doc_hash}</ofd:CheckValue>
        </ofd:Ref>
        <ofd:Ref ID="r2" Type="OFD" FileRef="{page_ref}">
          <ofd:CheckValue>{page_hash}</ofd:CheckValue>
        </ofd:Ref>
      </ofd:References>
      <ofd:StampAnnot ID="stamp-{idx:03}">
        <ofd:PageRef PageRef="{page}"/>
        <ofd:Boundary x="{x:.2}" y="{y:.2}" w="{w:.2}" h="{h:.2}"/>
      </ofd:StampAnnot>
    </ofd:SignedData>
    <ofd:SignedValue FileRef="{sv_path}"/>
    <ofd:Seal>
      <ofd:SealObj Type="OFD" BaseLoc="{seal_path}"/>
    </ofd:Seal>
  </ofd:Signature>
</ofd:Signatures>
"#,
        ns = OFD_NS,
        idx = sign_index,
        method = signature_method,
        time = sign_time,
        doc_ref = doc_xml_ref,
        doc_hash = doc_xml_hash_b64,
        page_ref = page_rel,
        page_hash = page_xml_hash_b64,
        page = page_id,
        x = x_mm, y = y_mm, w = w_mm, h = h_mm,
        sv_path = signed_value_path,
        seal_path = seal_esl_path,
    )
}

/// 把包内绝对路径（如 `Doc_0/Pages/Page_1.xml`）换算成
/// 「相对 `Doc_0/Signs/Sign_N/`」的路径（如 `../../Pages/Page_1.xml`）
fn to_relative_from_sign_dir(abs_path: &str) -> String {
    // 去掉最外层的 doc_root（形如 "Doc_0"）后，剩下 "Pages/Page_1.xml"
    let rest = match abs_path.find('/') {
        Some(pos) => &abs_path[pos + 1..],
        None => abs_path,
    };
    format!("../../{}", rest)
}

/// 更新 OFD.xml，在 `<DocBody>` 内追加/扩充 `<Signs>` 引用
///
/// **命名空间感知**：跟随原文件的写法决定用不用 `ofd:` 前缀。
/// 原实现无条件插 `<ofd:Signs>`，遇到 `<OFD xmlns="http://ns.ofd.cn/ofd">`
/// （默认命名空间、无 ofd 前缀声明）的文件会产出非法 XML。
/// 返回 `None` 表示找不到 `<DocBody>`，调用方据此报错而不是硬塞。
fn update_ofd_xml(ofd_xml: &str, new_sign_paths: &[String]) -> Option<String> {
    // 判断原文件用的是前缀式还是默认命名空间
    //   · 前缀式：<ofd:OFD ...>          → 我们也用 ofd:
    //   · 默认式：<OFD xmlns="...">       → 我们不加前缀
    let use_prefix = ofd_xml.contains("<ofd:OFD") || ofd_xml.contains("<ofd:DocBody");
    let (signs_open, signs_close, sign_id_tag) = if use_prefix {
        ("<ofd:Signs>", "</ofd:Signs>", "ofd:SignID")
    } else {
        ("<Signs>", "</Signs>", "SignID")
    };

    // 缩进：Signs 在 DocBody 内一层（4 空格），SignID 再进一层（6 空格）
    let ids: String = new_sign_paths
        .iter()
        .map(|p| format!("      <{}>{}</{}>\n", sign_id_tag, p, sign_id_tag))
        .collect();

    // 情形 A：已有 <Signs>，把新 SignID 追加到它内部
    if let Some(pos) = ofd_xml.find(signs_close) {
        // 找到 <Signs ...> 开标签的结束位置（可能是 <Signs> 或 <Signs 属性...>）
        let open_forms = [signs_open, "<ofd:Signs ", "<Signs "];
        let mut insert_at = pos;
        for f in open_forms {
            if let Some(op) = ofd_xml.find(f) {
                let after = op + f.len();
                if after <= pos {
                    let seg = &ofd_xml[after..pos];
                    let close_of_tag = seg.find('>').map(|i| after + i + 1).unwrap_or(after);
                    insert_at = close_of_tag.min(pos);
                    break;
                }
            }
        }
        let mut out = String::with_capacity(ofd_xml.len() + ids.len());
        out.push_str(&ofd_xml[..insert_at]);
        if !out.ends_with('\n') && !ofd_xml[..insert_at].trim_end().ends_with('>') {
            out.push('\n');
        }
        // 保证换行后接条目
        if ofd_xml[..insert_at].ends_with('>') {
            out.push('\n');
        }
        out.push_str(&ids);
        out.push_str("    ");
        out.push_str(&ofd_xml[insert_at..]);
        return Some(out);
    }

    // 情形 B：没有 <Signs>，插到 DocBody 结束前
    let docbody_close = if use_prefix { "</ofd:DocBody>" } else { "</DocBody>" };
    let pos = ofd_xml.find(docbody_close)?;

    // 定位 DocBody 开标签之后（跳过 DocRoot 等子元素）
    let mut out = String::with_capacity(ofd_xml.len() + ids.len() + 64);
    out.push_str(&ofd_xml[..pos]);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("    {}\n", signs_open));
    out.push_str(&ids);
    out.push_str(&format!("    {}\n  ", signs_close));
    out.push_str(&ofd_xml[pos..]);
    Some(out)
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_sign_xml() {
        let seal = PlacedSeal {
            id: 0,
            page_index: 0,
            x: 100.0,
            y: 200.0,
            width: 100.0,
            height: 100.0,
            seal_info: SealInfo {
                origin: "cloud".to_string(),
                seal_id: "test-001".to_string(),
                seal_name: "测试印章".to_string(),
                width: 100.0,
                height: 100.0,
                seal_type: Some(1),
                seal_image: String::new(),
                sign_cert_sn: None,
                sign_data: None,
                sign_cert: None,
                seal_start_time: None,
                seal_end_time: None,
                signer_name: None,
                sign_time: None,
                sign_method: None,
                cert_issuer: None,
                cert_subject: None,
                cert_start_time: None,
                cert_end_time: None,
                cert_algorithm: None,
                cert_data: None,
            },
            signature: None,
            signed: false,
            byte_range: None,
            pkcs7: None,
        };

        let params = ses::SesParams::default();
        let doc_hash = crypto::sm3_hash(b"<Document/>");
        let page_hash = crypto::sm3_hash(b"<Page/>");

        let xml = build_sign_xml(
            "Doc_0/Signs/Sign_0", "Doc_0", &seal, 0,
            &doc_hash, &page_hash, &params
        );

        assert!(xml.contains("ofd:Signatures"));
        assert!(xml.contains("ofd:Signature"));
        assert!(xml.contains("Seal.esl"));
        assert!(xml.contains("SignedValue.dat"));
        assert!(xml.contains("StampAnnot"));
    }
}
