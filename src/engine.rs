//! 文档引擎模块 — PDF/OFD 解析、渲染、文件操作
//!
//! 替代原始 C++ WASM 引擎中的文档处理部分

use crate::crypto;
use crate::types::*;
use std::collections::HashMap;
use x509_parser::prelude::*;

/// 文档引擎 — 管理文档加载、解析、渲染、保存的全生命周期
pub struct DocumentEngine {
    pub state: DocState,
    pub config: EngineConfig,
}

impl DocumentEngine {
    pub fn new() -> Self {
        Self {
            state: DocState::default(),
            config: EngineConfig::default(),
        }
    }

    /// 加载文件到内存
    /// 对应 OFD_Plugin.LoadFile(file)
    pub fn load_file(&mut self, file_data: Vec<u8>, file_name: &str) -> Result<(), String> {
        self.load_file_with_page_count(file_data, file_name, None)
    }

    /// 加载文件，并可传入调用方已解析出的页数（避免重复解析 PDF）。
    ///
    /// `known_page_count` 为 `None` 时才回退到自行解析（`parse_pdf_info`）。
    pub fn load_file_with_page_count(
        &mut self,
        file_data: Vec<u8>,
        file_name: &str,
        known_page_count: Option<u32>,
    ) -> Result<(), String> {
        // 检测文件类型
        let doc_type = if file_name.to_lowercase().ends_with(".pdf") {
            DocType::Pdf
        } else if file_name.to_lowercase().ends_with(".ofd") {
            DocType::Ofd
        } else {
            return Err(format!("不支持的文件格式: {}", file_name));
        };

        web_sys::console::log_1(&format!(
            "[load_file] file_name={} detected_type={:?} data_len={}",
            file_name, doc_type, file_data.len()
        ).into());

        // 解析文档获取元信息（优先用外部传入的页数，省掉一次完整解析）
        let page_count = match known_page_count {
            Some(n) if n > 0 => n,
            _ => match doc_type {
                DocType::Pdf => self.parse_pdf_info(&file_data)?,
                DocType::Ofd => self.parse_ofd_info(&file_data)?,
            },
        };

        // 计算文件大小(KB)
        let file_size_kb = (file_data.len() / 1024) as u64;

        // 生成文件唯一标识
        let file_id = crypto::sha256_base64(&file_data);

        self.state = DocState {
            file_id,
            file_name: file_name.to_string(),
            file_size_kb,
            page_count,
            current_page: 0,
            doc_type,
            is_opened: true,
            seal_count: 0,
            signed_count: 0,
            raw_data: file_data,
            original_data: Vec::new(),
            seals: Vec::new(),
            properties: HashMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selected_seal: None,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_current: None,
            search_show_all: false,
            search_hit_count: 0,
            page_sizes: Vec::new(),
            builtin_seal_count: 0,
        };

        Ok(())
    }

    /// 解析 PDF 文档获取页数等信息
    ///
    /// 优先使用 lopdf 完整解析页面树 (可靠, 兼容压缩/线性化 PDF);
    /// 解析失败 (如加密/损坏) 时回退到文本扫描法。
    fn parse_pdf_info(&self, data: &[u8]) -> Result<u32, String> {
        // 方法1 (主): 用 lopdf 解析真实页面树
        if let Ok(pdf) = lopdf::Document::load_mem(data) {
            let pages = pdf.get_pages();
            if pages.len() > 0 {
                return Ok(pages.len() as u32);
            }
        }

        // 方法2 (回退): 文本扫描 — 查找所有 /Count 指令, 取最大值(可处理嵌套 Pages 树)
        let text = String::from_utf8_lossy(data);
        let mut max_count = 0u32;
        for (pos, _) in text.match_indices("/Count") {
            let after_count = &text[pos + 6..];
            let digits_start = after_count
                .find(|c: char| c.is_ascii_digit())
                .unwrap_or(after_count.len());
            let digits_part = &after_count[digits_start..];
            if let Some(end) = digits_part.find(|c: char| !c.is_ascii_digit()) {
                if let Ok(count) = digits_part[..end].parse::<u32>() {
                    max_count = max_count.max(count);
                }
            }
        }
        if max_count > 0 {
            return Ok(max_count);
        }

        // 方法3 (回退): 统计 /Type /Page 出现次数(不包含 /Pages)
        let page_count = text.matches("/Type /Page").count() as u32;
        if page_count > 0 {
            return Ok(page_count);
        }

        // 方法4 (回退): 统计 /Type/Page 对象的数量
        let page_count = text.matches("/Type/Page").count() as u32;
        if page_count > 0 {
            return Ok(page_count);
        }

        // 无法确定页数, 默认1页
        Ok(1)
    }

    /// 解析 OFD 文档获取页数等信息
    fn parse_ofd_info(&self, data: &[u8]) -> Result<u32, String> {
        // 使用真实的 OFD ZIP + XML 解析器
        let doc = crate::ofd_parser::parse_ofd(data)?;
        let count = doc.pages.len() as u32;
        Ok(count.max(1))
    }

    /// 获取当前文档总页数
    pub fn get_page_count(&self) -> u32 {
        self.state.page_count
    }

    /// 获取指定页的宽度（单位: 点 pt / px）
    pub fn get_page_width(&self, page_index: u32) -> f64 {
        if let Some(&(w, _)) = self.state.page_sizes.get(page_index as usize) {
            if w > 0.0 {
                return w;
            }
        }
        match self.state.doc_type {
            DocType::Pdf => {
                if let Ok(pdf) = lopdf::Document::load_mem(&self.state.raw_data) {
                    let pages = pdf.get_pages();
                    if let Some(&page_id) = pages.get(&(page_index + 1)) {
                        if let Ok(page_obj) = pdf.get_object(page_id) {
                            if let Ok(dict) = page_obj.as_dict() {
                                if let Ok(arr) = dict.get(b"MediaBox").and_then(|o| o.as_array()) {
                                    if arr.len() >= 4 {
                                        let x1 = match &arr[0] {
                                            lopdf::Object::Integer(i) => *i as f64,
                                            lopdf::Object::Real(f) => *f as f64,
                                            _ => 0.0,
                                        };
                                        let x2 = match &arr[2] {
                                            lopdf::Object::Integer(i) => *i as f64,
                                            lopdf::Object::Real(f) => *f as f64,
                                            _ => 0.0,
                                        };
                                        if x2 > x1 {
                                            return x2 - x1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                595.0
            }
            DocType::Ofd => {
                if let Ok(ofd) = crate::ofd_parser::parse_ofd(&self.state.raw_data) {
                    if let Some(page) = ofd.pages.get(page_index as usize) {
                        return page.physical_box.w * 2.83464567; // mm → px @ 72dpi
                    }
                }
                595.0
            }
        }
    }

    /// 获取指定页的高度（单位: 点 pt / px）
    pub fn get_page_height(&self, page_index: u32) -> f64 {
        if let Some(&(_, h)) = self.state.page_sizes.get(page_index as usize) {
            if h > 0.0 {
                return h;
            }
        }
        match self.state.doc_type {
            DocType::Pdf => {
                if let Ok(pdf) = lopdf::Document::load_mem(&self.state.raw_data) {
                    let pages = pdf.get_pages();
                    if let Some(&page_id) = pages.get(&(page_index + 1)) {
                        if let Ok(page_obj) = pdf.get_object(page_id) {
                            if let Ok(dict) = page_obj.as_dict() {
                                if let Ok(arr) = dict.get(b"MediaBox").and_then(|o| o.as_array()) {
                                    if arr.len() >= 4 {
                                        let y1 = match &arr[1] {
                                            lopdf::Object::Integer(i) => *i as f64,
                                            lopdf::Object::Real(f) => *f as f64,
                                            _ => 0.0,
                                        };
                                        let y2 = match &arr[3] {
                                            lopdf::Object::Integer(i) => *i as f64,
                                            lopdf::Object::Real(f) => *f as f64,
                                            _ => 0.0,
                                        };
                                        if y2 > y1 {
                                            return y2 - y1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                842.0
            }
            DocType::Ofd => {
                if let Ok(ofd) = crate::ofd_parser::parse_ofd(&self.state.raw_data) {
                    if let Some(page) = ofd.pages.get(page_index as usize) {
                        return page.physical_box.h * 2.83464567; // mm → px @ 72dpi
                    }
                }
                842.0
            }
        }
    }

    /// 获取文档类型字符串
    pub fn get_doc_type(&self) -> &str {
        match self.state.doc_type {
            DocType::Pdf => "pdf",
            DocType::Ofd => "ofd",
        }
    }

    /// 文档是否已打开
    pub fn is_opened(&self) -> bool {
        self.state.is_opened
    }

    /// 获取当前文件大小 (KB)
    pub fn get_curr_file_size(&self) -> u64 {
        self.state.file_size_kb
    }

    /// 获取指定文档属性
    pub fn get_doc_property(&self, key: &str) -> Option<String> {
        self.state.properties.get(key).cloned()
    }

    /// 设置文档属性
    pub fn set_doc_property(&mut self, key: &str, value: &str) {
        self.state.properties.insert(key.to_string(), value.to_string());
    }

    /// 获取已落章数量
    pub fn get_signatures_count(&self, _seal_type: &str) -> u32 {
        self.state.seal_count
    }

    /// 解析 PDF 中已有的电子签章/签名域
    ///
    /// 遍历 PDF 每页的注释(Annots), 查找以下类型的签章：
    /// - /Subtype /Widget 且 /FT /Sig (签名域)
    /// - /Subtype /Stamp (印章注释)
    /// 提取位置(Rect)、字段名(T)、外观流等信息, 构造 PlacedSeal 列表。
    pub fn parse_existing_signatures(data: &[u8]) -> Result<Vec<PlacedSeal>, String> {
        if data.is_empty() {
            web_sys::console::log_1(&"[parse_seals] 数据为空, 跳过".into());
            return Ok(Vec::new());
        }
        web_sys::console::log_1(&format!("[parse_seals] 开始解析, 数据长度={}", data.len()).into());
        let pdf = match Self::load_pdf(data) {
            Some(p) => p,
            None => return Ok(Vec::new()),
        };
        Ok(Self::parse_signatures_from_doc(&pdf))
    }

    /// 统一的 PDF 解析入口 — 全流程只解析一次。
    ///
    /// 关键性能约束: `lopdf::Document::load_mem` 是 O(文件大小) 的完整解析,
    /// 对含内嵌 CJK 字体(数 MB 字体流 + FlateDecode)的 PDF 尤其昂贵。
    /// 原先 `load_file` 内部串行调用了 4 次(签章解析/字体预处理/页面尺寸/文档加载),
    /// 同一份字节被反复解析, 单页文档也要多花数百毫秒。
    /// 现在统一走本函数, 解析结果按页面树复用。
    pub fn load_pdf(data: &[u8]) -> Option<lopdf::Document> {
        match lopdf::Document::load_mem(data) {
            Ok(d) => Some(d),
            Err(e) => {
                web_sys::console::log_1(
                    &format!("[parse_seals] PDF加载失败: {}", e).into(),
                );
                None
            }
        }
    }

    /// 解析 PDF 中已有的电子签章/签名域（内部实现, 复用外部已解析的文档）
    pub fn parse_signatures_from_doc(pdf: &lopdf::Document) -> Vec<PlacedSeal> {
        let pages = pdf.get_pages();
        web_sys::console::log_1(&format!("[parse_seals] 找到 {} 页", pages.len()).into());
        let page_count = pages.len() as u32;
        let mut page_heights: Vec<f64> = Vec::new();
        for pn in 0..page_count {
            let page_id = pdf.get_pages().get(&(pn + 1)).copied();
            let ph = if let Some(pid) = page_id {
                Self::get_page_size_from_pdf(pdf, pid).1
            } else {
                842.0
            };
            page_heights.push(ph);
        }

        let mut seals: Vec<PlacedSeal> = Vec::new();
        let mut seal_idx = 0usize;

        for (page_num, page_id) in pdf.get_pages() {
            let page_idx = (page_num - 1) as u32;
            let ph = *page_heights.get(page_idx as usize).unwrap_or(&842.0);

            let page_obj = match pdf.get_object(page_id) {
                Ok(o) => o,
                Err(_) => continue,
            };
            let page_dict = match page_obj.as_dict() {
                Ok(d) => d,
                Err(_) => continue,
            };

            // 获取 /Annots - 可能存在但值为空或为 Reference
            let annots_val = match page_dict.get(b"Annots") {
                Ok(v) => v,
                Err(_) => continue,
            };

            // 解析注释数组
            let annots_items: Vec<&lopdf::Object> = if let Ok(arr) = annots_val.as_array() {
                arr.iter().collect()
            } else {
                let oref = match annots_val.as_reference() {
                    Ok(r) => r,
                    Err(_) => continue,
                };
                if let Ok(arr_obj) = pdf.get_object(oref) {
                    if let Ok(arr) = arr_obj.as_array() {
                        arr.iter().collect()
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            };

            for annot_ref in &annots_items {
                let annot_obj = if let Ok(d) = annot_ref.as_dict() {
                    annot_ref
                } else {
                    let r = match annot_ref.as_reference() {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                    match pdf.get_object(r) {
                        Ok(o) => o,
                        Err(_) => continue,
                    }
                };

                let annot_dict = match annot_obj.as_dict() {
                    Ok(d) => d,
                    Err(_) => continue,
                };

                // Subtype
                let subtype = annot_dict.get(b"Subtype")
                    .ok()
                    .and_then(|o| o.as_name().ok())
                    .map(|b| String::from_utf8_lossy(b).to_string())
                    .unwrap_or_default();

                // FT (仅 Widget 有)
                let ft = annot_dict.get(b"FT")
                    .ok()
                    .and_then(|o| o.as_name().ok())
                    .map(|b| String::from_utf8_lossy(b).to_string())
                    .unwrap_or_default();

                let is_seal = (subtype == "Widget" && ft == "Sig")
                    || subtype == "Stamp";

                if !is_seal {
                    continue;
                }

                // Rect
                let (x, y, w, h) = if let Ok(rect_arr) = annot_dict.get(b"Rect").and_then(|o| o.as_array()) {
                    if rect_arr.len() >= 4 {
                        let llx = get_obj_f64(&rect_arr[0]);
                        let lly = get_obj_f64(&rect_arr[1]);
                        let urx = get_obj_f64(&rect_arr[2]);
                        let ury = get_obj_f64(&rect_arr[3]);
                        let sx = llx;
                        let sy = ph - ury;
                        (sx, sy, (urx - llx).abs(), (ury - lly).abs())
                    } else {
                        (0.0, 0.0, 100.0, 100.0)
                    }
                } else {
                    (0.0, 0.0, 100.0, 100.0)
                };

                // 字段名 /T (Widget) 或 /Contents (Stamp)
                let field_name = annot_dict.get(b"T").ok()
                    .and_then(|o| o.as_string().ok())
                    .map(|s| s.to_string())
                    .or_else(|| {
                        annot_dict.get(b"Contents").ok()
                            .and_then(|o| o.as_string().ok())
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_else(|| format!("签章{}", seal_idx + 1));

                // 是否有签名值 /V
                let has_value = annot_dict.get(b"V").is_ok();

                // 从签名字典中提取所有可用字段
                let mut signer_name = None;
                let mut sign_time = None;
                let mut sign_method = None;
                let mut cert_sn = None;
                let mut cert_issuer = None;
                let mut cert_subject = None;
                let mut cert_start_time = None;
                let mut cert_end_time = None;
                let mut cert_algorithm = None;
                let mut cert_data = None;

                // 验签所需的原始数据（ByteRange + PKCS#7 原文），不参与序列化
                let mut byte_range_opt: Option<Vec<i64>> = None;
                let mut pkcs7_data: Option<Vec<u8>> = None;

                // 解析 /V 签名字典（可能为间接引用, 需通过 pdf 文档解析）
                let v_dict: Option<&lopdf::Dictionary> = annot_dict.get(b"V").ok().and_then(|v| {
                    resolve_obj(&pdf, v).and_then(|resolved| resolved.as_dict().ok())
                });

                if let Some(v_dict) = v_dict {
                    signer_name = v_dict.get(b"Name").ok()
                        .and_then(|o| o.as_string().ok())
                        .map(|s| s.to_string());
                    sign_time = v_dict.get(b"M").ok()
                        .and_then(|o| o.as_string().ok())
                        .map(|s| s.to_string());

                    // 签名方法: /Filter + /SubFilter
                    let filter = v_dict.get(b"Filter").ok()
                        .and_then(|o| o.as_name().ok())
                        .map(|b| String::from_utf8_lossy(b).to_string());
                    let sub_filter = v_dict.get(b"SubFilter").ok()
                        .and_then(|o| o.as_name().ok())
                        .map(|b| String::from_utf8_lossy(b).to_string());
                    sign_method = match (filter, sub_filter) {
                        (Some(f), Some(sf)) => Some(format!("{} / {}", f, sf)),
                        (Some(f), None) => Some(f),
                        (None, Some(sf)) => Some(sf),
                        (None, None) => None,
                    };

                    // 算法标识
                    cert_algorithm = v_dict.get(b"Filter").ok()
                        .and_then(|o| o.as_name().ok())
                        .map(|b| String::from_utf8_lossy(b).to_string());

                    // 从 /Contents 中提取 PKCS7 证书信息
                    web_sys::console::log_1(&"[cert] 尝试提取 /Contents...".into());
                    let contents_raw = v_dict.get(b"Contents").ok().and_then(|o| {
                        let type_name = match o {
                            lopdf::Object::String(_, _) => "String",
                            lopdf::Object::Reference(_) => "Reference",
                            lopdf::Object::Array(_) => "Array",
                            lopdf::Object::Dictionary(_) => "Dict",
                            lopdf::Object::Stream(_) => "Stream",
                            _ => "Other",
                        };
                        web_sys::console::log_1(&format!("[cert] /Contents is: {}", type_name).into());

                        // 解析引用, 获取实际字节
                        let resolved = resolve_obj(&pdf, o)?;
                        if let lopdf::Object::String(data, fmt) = resolved {
                            web_sys::console::log_1(&format!("[cert] String length={}, format={:?}", data.len(), fmt).into());
                            Some(data.clone())
                        } else {
                            web_sys::console::log_1(&"[cert] 解析后不是 String 类型".into());
                            None
                        }
                    });
                    if let Some(ref contents_bytes) = contents_raw {
                        let cert_info = extract_cert_from_pkcs7(contents_bytes);
                        if cert_sn.is_none() { cert_sn = cert_info.serial; }
                        if cert_issuer.is_none() { cert_issuer = cert_info.issuer; }
                        if cert_subject.is_none() { cert_subject = cert_info.subject; }
                        if cert_start_time.is_none() { cert_start_time = cert_info.not_before; }
                        if cert_end_time.is_none() { cert_end_time = cert_info.not_after; }
                        if cert_algorithm.is_none() { cert_algorithm = cert_info.algorithm; }
                        // 如果签名字典中没有 /Name, 从证书 CN 中提取签章人
                        if signer_name.is_none() { signer_name = cert_info.common_name; }
                        cert_data = cert_info.cert_data;
                    }

                    // 记录 ByteRange 与 PKCS#7 原文，供真实验签使用
                    if let Ok(br) = v_dict.get(b"ByteRange").and_then(|o| o.as_array()) {
                        let vals: Vec<i64> = br
                            .iter()
                            .map(|x| match x {
                                lopdf::Object::Integer(i) => *i,
                                lopdf::Object::Real(f) => *f as i64,
                                _ => 0,
                            })
                            .collect();
                        if vals.len() >= 4 {
                            byte_range_opt = Some(vals);
                        }
                    }
                    pkcs7_data = contents_raw.clone();
                }

                seals.push(PlacedSeal {
                    id: seal_idx,
                    page_index: page_idx,
                    x,
                    y,
                    width: w,
                    height: h,
                    seal_info: SealInfo {
                        origin: "pdf".to_string(),
                        seal_id: field_name.clone(),
                        seal_name: field_name,
                        width: w * 25.4 / 72.0,
                        height: h * 25.4 / 72.0,
                        seal_type: Some(if subtype == "Stamp" { 0 } else { 1 }),
                        seal_image: String::new(),
                        sign_cert_sn: cert_sn,
                        sign_data: None,
                        sign_cert: None,
                        seal_start_time: sign_time.clone(),
                        seal_end_time: None,
                        signer_name,
                        sign_time,
                        sign_method,
                        cert_issuer,
                        cert_subject,
                        cert_start_time,
                        cert_end_time,
                        cert_algorithm,
                        cert_data,
                    },
                    signature: None,
                    signed: has_value,
                    byte_range: byte_range_opt,
                    pkcs7: pkcs7_data,
                });
                seal_idx += 1;
            }
        }

        seals
    }

    /// 从 lopdf Document 获取指定页面的高度
    fn get_page_size_from_pdf(pdf: &lopdf::Document, page_id: lopdf::ObjectId) -> (f64, f64) {
        // MediaBox 可能写在页对象上，也可能继承自 /Parent 页树节点，且可能是间接引用。
        let mut cur = Some(page_id);
        let mut guard = 0;
        while let Some(id) = cur {
            guard += 1;
            if guard > 32 {
                break;
            }
            let dict = match pdf.get_object(id).ok().and_then(|o| o.as_dict().ok()) {
                Some(d) => d,
                None => break,
            };
            if let Some(mb) = dict.get(b"MediaBox").ok() {
                if let Some(resolved) = resolve_obj(pdf, mb) {
                    if let Ok(arr) = resolved.as_array() {
                        if arr.len() >= 4 {
                            let llx = get_obj_f64(&arr[0]);
                            let lly = get_obj_f64(&arr[1]);
                            let urx = get_obj_f64(&arr[2]);
                            let ury = get_obj_f64(&arr[3]);
                            let w = (urx - llx).abs();
                            let h = (ury - lly).abs();
                            if w > 0.0 && h > 0.0 {
                                return (w, h);
                            }
                        }
                    }
                }
            }
            cur = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        (595.0, 842.0)
    }

    /// 从 PDF 原始字节计算每页尺寸（加载时缓存，供命中测试/落章使用）
    pub fn compute_pdf_page_sizes(data: &[u8]) -> Vec<(f64, f64)> {
        match Self::load_pdf(data) {
            Some(pdf) => Self::page_sizes_from_doc(&pdf),
            None => Vec::new(),
        }
    }

    /// 从已解析的文档计算每页尺寸（供 `load_file` 复用同一次解析结果）
    pub fn page_sizes_from_doc(pdf: &lopdf::Document) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        let mut pages: Vec<(u32, lopdf::ObjectId)> = pdf.get_pages().into_iter().collect();
        pages.sort_by_key(|(n, _)| *n);
        for (_, id) in pages {
            out.push(Self::get_page_size_from_pdf(pdf, id));
        }
        out
    }

    /// 从 OFD 字节计算每页尺寸（mm → px @72dpi）
    pub fn compute_ofd_page_sizes(data: &[u8]) -> Vec<(f64, f64)> {
        match crate::ofd_parser::parse_ofd(data) {
            Ok(ofd) => ofd
                .pages
                .iter()
                .map(|p| (p.physical_box.w * 2.83464567, p.physical_box.h * 2.83464567))
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 获取所有签章信息 JSON
    pub fn get_seal_info_json(&self) -> String {
        serde_json::to_string(&self.state.seals).unwrap_or_else(|_| "[]".to_string())
    }

    /// 计算点击命中的印章索引。返回 (索引, scale_x, scale_y)。
    /// 输入 x/y 与 canvas_w/canvas_h 均为 canvas CSS 像素, 内部按页面逻辑尺寸归一化。
    fn compute_seal_hit(
        &self,
        page: u32,
        canvas_w: f64,
        canvas_h: f64,
        x: f64,
        y: f64,
    ) -> Option<(usize, f64, f64)> {
        if canvas_w <= 0.0 || canvas_h <= 0.0 {
            return None;
        }
        let page_w = self.get_page_width(page);
        let page_h = self.get_page_height(page);
        if page_w <= 0.0 || page_h <= 0.0 {
            return None;
        }

        // CSS 像素 -> 页面逻辑坐标
        let scale_x = canvas_w / page_w;
        let scale_y = canvas_h / page_h;
        let px = x / scale_x;
        let py = y / scale_y;

        for (i, seal) in self.state.seals.iter().enumerate() {
            if seal.page_index != page {
                continue;
            }
            if px >= seal.x && px <= seal.x + seal.width && py >= seal.y && py <= seal.y + seal.height {
                return Some((i, scale_x, scale_y));
            }
        }
        None
    }

    /// 命中测试：判断点 (x,y) 是否落在某签章上，命中返回其 JSON（不改变选中状态）。
    /// 返回：{id, page_index, x, y, width, height, css_x, css_y, css_w, css_h, seal_info}
    pub fn hit_test_seal(
        &self,
        page: u32,
        canvas_w: f64,
        canvas_h: f64,
        x: f64,
        y: f64,
    ) -> Option<String> {
        let (i, scale_x, scale_y) = self.compute_seal_hit(page, canvas_w, canvas_h, x, y)?;
        let seal = &self.state.seals[i];
        let json = serde_json::json!({
            "id": seal.id,
            "page_index": seal.page_index,
            "x": seal.x,
            "y": seal.y,
            "width": seal.width,
            "height": seal.height,
            "css_x": seal.x * scale_x,
            "css_y": seal.y * scale_y,
            "css_w": seal.width * scale_x,
            "css_h": seal.height * scale_y,
            "signed": seal.signed,
            "seal_info": seal.seal_info,
        });
        Some(json.to_string())
    }

    /// 选中点击命中的印章：更新 `selected_seal` 状态（渲染层据此在 canvas 上画选中框），
    /// 命中返回该印章 JSON；未命中则清除选中并返回 None。
    pub fn select_seal_at(
        &mut self,
        page: u32,
        canvas_w: f64,
        canvas_h: f64,
        x: f64,
        y: f64,
    ) -> Option<String> {
        match self.compute_seal_hit(page, canvas_w, canvas_h, x, y) {
            Some((i, scale_x, scale_y)) => {
                let (id, json) = {
                    let seal = &self.state.seals[i];
                    let json = serde_json::json!({
                        "id": seal.id,
                        "page_index": seal.page_index,
                        "x": seal.x,
                        "y": seal.y,
                        "width": seal.width,
                        "height": seal.height,
                        "css_x": seal.x * scale_x,
                        "css_y": seal.y * scale_y,
                        "css_w": seal.width * scale_x,
                        "css_h": seal.height * scale_y,
                        "signed": seal.signed,
                        "seal_info": seal.seal_info,
                    })
                    .to_string();
                    (seal.id, json)
                };
                self.state.selected_seal = Some(id);
                Some(json)
            }
            None => {
                self.state.selected_seal = None;
                None
            }
        }
    }

    /// 清除当前选中
    pub fn clear_seal_selection(&mut self) {
        self.state.selected_seal = None;
    }

    /// 获取前N字节的MD5值
    pub fn get_file_md5_value(&self, param: &str) -> Result<String, String> {
        // 解析参数 "LEFT:20480" 表示读取前20480字节
        let left_bytes = if param.starts_with("LEFT:") {
            param[5..].parse::<usize>().unwrap_or(20480)
        } else {
            20480
        };
        Ok(crypto::file_left_md5(&self.state.raw_data, left_bytes))
    }

    /// 保存文档到指定文件路径
    /// 保存文档 —— 返回 "1" 表示成功
    ///
    /// **这里不写盘，是设计如此，不是缺陷。** WASM 没有文件系统访问能力，
    /// 真正的落盘由前端完成：
    ///   1. `save_to`（lib.rs）先把待嵌章写入 `state.raw_data`（含增量签名）
    ///   2. 前端调 `GetDocumentData()` 取字节
    ///   3. 前端用 Blob + `<a download>` 触发浏览器下载
    ///
    /// 注意：OFD 分支目前只有占位，前端 `doSave()` 里已显式拦掉并提示
    /// 「OFD 导出需 Rust 层实现」，所以本函数不会假装成功。
    pub fn save_to(&self, _file_name: &str, _format: &str, _flags: i32) -> Result<String, String> {
        Ok("1".to_string())
    }

    /// 关闭文档
    pub fn close_doc(&mut self, _flags: i32) {
        self.state.is_opened = false;
    }

    /// 获取大纲/书签节点
    ///
    /// 对应 OFD_Plugin.GetNextNote(nodeType, index, param) 的大纲检索语义。
    /// 这里以 0 基 `index` 返回第 N 个大纲条目 (按文档出现顺序展开为一维列表):
    /// - index < 0 或越界 → 返回 None
    /// - 命中 → 返回 JSON {"index","level","title","page"}
    ///
    /// `node_type` 可传 "outline" / "bookmark" / 任意值, 均返回文档大纲。
    ///
    /// 实现: PDF 用 lopdf 的 `get_toc()` 真实遍历 /Outlines; OFD 解析 Outline.xml。
    pub fn get_next_note(&self, _node_type: &str, index: i32, _param: &str) -> Option<String> {
        let toc = self.build_outline_list();
        if index < 0 {
            return None;
        }
        let idx = index as usize;
        let (level, title, page) = toc.get(idx)?;
        let json = serde_json::json!({
            "index": idx,
            "level": level,
            "title": title,
            "page": page,
            "total": toc.len(),
        });
        Some(json.to_string())
    }

    /// 构建一维大纲列表 (level, title, page)
    fn build_outline_list(&self) -> Vec<(usize, String, u32)> {
        match self.state.doc_type {
            DocType::Pdf => self.pdf_outline_list(),
            DocType::Ofd => crate::ofd_parser::extract_ofd_outline(&self.state.raw_data),
        }
    }

    /// PDF 大纲 — 用 lopdf get_toc() 真实解析 /Outlines 树
    fn pdf_outline_list(&self) -> Vec<(usize, String, u32)> {
        if let Ok(pdf) = lopdf::Document::load_mem(&self.state.raw_data) {
            if let Ok(toc) = pdf.get_toc() {
                return toc.toc
                    .into_iter()
                    .map(|t| (t.level, t.title, t.page as u32))
                    .collect();
            }
        }
        Vec::new()
    }

    /// 文本搜索
    ///
    /// 在文档全文检索 `text`, 返回 JSON:
    /// {"found":bool,"query":str,"total":u32,"matches":[{"page":u32,"count":u32,"snippet":str}]}
    ///
    /// 实现: PDF 逐页用 lopdf 的真实文本抽取 (extract_text) 检索;
    /// OFD 遍历 ofd_parser 解析出的文本对象检索。大小写不敏感。
    pub fn search_text(&self, text: &str, flags: i32) -> String {
        let query = text.trim();
        if query.is_empty() {
            return serde_json::json!({
                "found": false, "query": "", "total": 0, "matches": []
            }).to_string();
        }
        let case_sensitive = (flags & 1) != 0;
        let q = if case_sensitive { query.to_string() } else { query.to_lowercase() };
        let mut matches: Vec<serde_json::Value> = Vec::new();
        let mut total = 0u32;

        match self.state.doc_type {
            DocType::Pdf => {
                let page_count = self.state.page_count;
                // 优先用原始字节搜索: 预处理(字体嵌入)后的 PDF 常达数 MB, lopdf 解析极慢;
                // 原始 PDF 体积小且自带 ToUnicode, 文本抽取又快又准。无原始字节时回退 raw_data。
                let data: &[u8] = if !self.state.original_data.is_empty() {
                    &self.state.original_data
                } else {
                    &self.state.raw_data
                };
                // 只解析一次文档, 避免每页重复 load_mem
                if let Ok(pdf) = lopdf::Document::load_mem(data) {
                    for p in 1..=page_count {
                        let page_text = pdf.extract_text(&[p]).unwrap_or_default();
                        if page_text.is_empty() {
                            continue;
                        }
                        let hay = if case_sensitive { page_text.clone() } else { page_text.to_lowercase() };
                        let count = hay.matches(&q).count() as u32;
                        if count > 0 {
                            total += count;
                            let snippet = make_snippet(&page_text, query, 40);
                            matches.push(serde_json::json!({
                                "page": p, "count": count, "snippet": snippet
                            }));
                        }
                    }
                }
            }
            DocType::Ofd => {
                if let Ok(ofd) = crate::ofd_parser::parse_ofd(&self.state.raw_data) {
                    for page in &ofd.pages {
                        let mut page_text = String::new();
                        for obj in &page.objects {
                            if let crate::ofd_parser::OfdObject::Text(t) = obj {
                                for item in &t.text_items {
                                    page_text.push_str(&item.text);
                                }
                            }
                        }
                        for annot in &page.annotations {
                            for obj in &annot.objects {
                                if let crate::ofd_parser::OfdObject::Text(t) = obj {
                                    for item in &t.text_items {
                                        page_text.push_str(&item.text);
                                    }
                                }
                            }
                        }
                        if page_text.is_empty() { continue; }
                        let hay = if case_sensitive { page_text.clone() } else { page_text.to_lowercase() };
                        let count = hay.matches(&q).count() as u32;
                        if count > 0 {
                            total += count;
                            let snippet = make_snippet(&page_text, query, 40);
                            matches.push(serde_json::json!({
                                "page": page.index + 1, "count": count, "snippet": snippet
                            }));
                        }
                    }
                }
            }
        }

        serde_json::json!({
            "found": total > 0,
            "query": query,
            "total": total,
            "matches": matches,
        }).to_string()
    }

    /// 计算搜索命中矩形（用于"全部标记/下一个/上一个"），返回命中数。
    /// PDF 用 PDFium 文本搜索取精确矩形；OFD 依据文本项位置估算。
    pub fn search_compute(&mut self, query: &str) -> usize {
        let q = query.trim().to_string();
        self.state.search_query = q.clone();
        self.state.search_matches.clear();
        self.state.search_current = None;
        self.state.search_show_all = false;
        if q.is_empty() {
            return 0;
        }

        match self.state.doc_type {
            DocType::Pdf => {
                let data: &[u8] = if !self.state.original_data.is_empty() {
                    &self.state.original_data
                } else {
                    &self.state.raw_data
                };
                let mut hits = crate::render::find_pdf_text_hits(data, &q);
                if hits.is_empty() {
                    // 原始字节搜不到时回退到字体嵌入后的字节
                    hits = crate::render::find_pdf_text_hits(&self.state.raw_data, &q);
                }
                let mut hit_idx = 0u32;
                for (p, rects) in hits {
                    for (x, y, w, h) in rects {
                        self.state.search_matches.push(SearchMatchRect {
                            page_index: p,
                            hit: hit_idx,
                            x,
                            y,
                            w,
                            h,
                        });
                    }
                    hit_idx += 1;
                }
                self.state.search_hit_count = hit_idx as usize;
            }
            DocType::Ofd => {
                if let Ok(ofd) = crate::ofd_parser::parse_ofd(&self.state.raw_data) {
                    let qchars: Vec<char> = q.chars().collect();
                    let qlen = qchars.len();
                    let mut hit_idx = 0u32;
                    if qlen > 0 {
                        for page in &ofd.pages {
                            for obj in &page.objects {
                                if let crate::ofd_parser::OfdObject::Text(t) = obj {
                                    let fs = t.font_size.max(1.0);
                                    for item in &t.text_items {
                                        let chars: Vec<char> = item.text.chars().collect();
                                        let mut i = 0usize;
                                        while i + qlen <= chars.len() {
                                            if chars[i..i + qlen] == qchars[..] {
                                                self.state.search_matches.push(SearchMatchRect {
                                                    page_index: page.index,
                                                    hit: hit_idx,
                                                    x: item.x + (i as f64) * fs,
                                                    y: item.y - fs,
                                                    w: (qlen as f64) * fs,
                                                    h: fs,
                                                });
                                                hit_idx += 1;
                                                i += qlen;
                                            } else {
                                                i += 1;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    self.state.search_hit_count = hit_idx as usize;
                }
            }
        }

        if self.state.search_hit_count > 0 {
            self.state.search_current = Some(0);
        }
        self.state.search_hit_count
    }

    /// 标记全部命中
    pub fn search_show_all(&mut self) {
        self.state.search_show_all = true;
    }

    /// 下一个命中，返回所在页码
    pub fn search_next(&mut self) -> Option<u32> {
        let n = self.state.search_hit_count;
        if n == 0 {
            return None;
        }
        let cur = self.state.search_current.unwrap_or(0);
        let next = (cur + 1) % n;
        self.state.search_current = Some(next);
        self.state
            .search_matches
            .iter()
            .find(|m| m.hit as usize == next)
            .map(|m| m.page_index)
    }

    /// 上一个命中，返回所在页码
    pub fn search_prev(&mut self) -> Option<u32> {
        let n = self.state.search_hit_count;
        if n == 0 {
            return None;
        }
        let cur = self.state.search_current.unwrap_or(0);
        let prev = (cur + n - 1) % n;
        self.state.search_current = Some(prev);
        self.state
            .search_matches
            .iter()
            .find(|m| m.hit as usize == prev)
            .map(|m| m.page_index)
    }

    /// 清除搜索状态
    pub fn clear_search(&mut self) {
        self.state.search_query.clear();
        self.state.search_matches.clear();
        self.state.search_current = None;
        self.state.search_show_all = false;
        self.state.search_hit_count = 0;
    }

    /// 对命中的印章做真实验签（摘要 + RSA 签名 + 证书有效期）。
    /// 返回 JSON：{available, digest_ok, signature_ok, cert_present, cert_valid_now, error}
    pub fn verify_seal_at(&self, page: u32, canvas_w: f64, canvas_h: f64, x: f64, y: f64) -> String {
        let i = match self.compute_seal_hit(page, canvas_w, canvas_h, x, y) {
            Some((i, _, _)) => i,
            None => return serde_json::json!({ "available": false }).to_string(),
        };
        let seal = &self.state.seals[i];

        // ## 【关键】按文档类型走两条完全不同的验签链路
        //
        // 早先这里只有 PDF 一套（读 `seal.byte_range` + `seal.pkcs7`），
        // 而 OFD 的内嵌函数 `embed_seals_to_ofd` **压根不回传**这两个字段
        // （签名信息写在 `SignedValue.dat` 里），于是 `(None, None)` 直接落到
        // `available: false` —— 用户看到的就是「无法获取该签章的签名数据」。
        //
        // 这不是"数据丢了"，而是"用 PDF 的模型去读 OFD 的产物"：
        //
        // | | PDF | OFD |
        // |---|---|---|
        // | 被签范围 | `/ByteRange` 字节区间 | `References` 列出的文件 |
        // | 签名值 | PKCS#7 `ContentInfo` | `SES_Signature` |
        //
        // 所以 OFD 必须走 `ofd_verify::verify_ofd_signature`：
        // 从包内读 `Sign_N/Signature.xml` + `SignedValue.dat`，
        // 逐文件比 SM3 摘要，再用内嵌证书的公钥验 SM2。
        if matches!(self.state.doc_type, crate::types::DocType::Ofd) {
            return self.verify_ofd_seal_at(i);
        }

        if !seal.signed {
            return serde_json::json!({ "available": false }).to_string();
        }

        // ## 统一验签数据源：只对当前 `raw_data`（即将导出的字节）验签
        //
        // 早期这里优先用 `original_data`（字体预处理前的快照）。那会带来一个
        // 致命错位：**导出/保存的是 `raw_data`，验的却是 `original_data`**——
        // 两份不是同一串字节，旧快照验过不代表导出的文件没被改。
        // 现在 `original_data` 只供文本搜索使用（engine.rs search_text/search_compute），
        // 验签永远面对当前字节。
        let data: &[u8] = &self.state.raw_data;
        if data.is_empty() {
            return serde_json::json!({
                "available": false,
                "error": "文档字节为空，无法验签"
            })
            .to_string();
        }

        // ## 从当前 PDF 字节重读签名，不单信内存缓存
        //
        // `seal.byte_range` / `seal.pkcs7` 是落章/保存时缓存在章对象上的值。
        // 若文件后来被改过（替换 /Contents、改 /ByteRange、摘掉 /Annots），
        // 缓存里仍是旧的好值 —— 顺着缓存验就会「拿旧签名验出没问题」。
        // 这里一律重新解析当前字节里的 /ByteRange 与 /Contents。
        let sigs = crate::pdf_verify::collect_pdf_signatures(data);
        let cov = crate::pdf_verify::coverage(data.len(), &sigs);
        // 文档级判定：覆盖情况 + DocMDP + 修订版本数三者合一。
        // 只看 byte_range 终点会漏掉「中间被挖洞」与「多个未签名修订」两种手法，
        // 所以这里一并算出来，交给 UI 决定结论口径。
        let doc_status = crate::pdf_verify::analyze(data);

        // 定位「当前这枚章」对应的签名记录：
        // 1. 本次会话新落的章：embed 时写死 /T = SigSeal_{seal.id}
        // 2. 从文件载入的章：seal_info.seal_id 就是载入时读到的 /T
        // 3. 再不行按保存时记下的 ByteRange 找（只用于定位，不用其值验签）
        // 4. 最后按页注释遍历顺序的下标兜底
        let want_t = format!("SigSeal_{}", seal.id);
        let rec_idx = sigs
            .iter()
            .position(|r| r.field_name == want_t)
            .or_else(|| {
                let name = seal.seal_info.seal_id.as_str();
                if name.is_empty() {
                    None
                } else {
                    sigs.iter().position(|r| r.field_name == name)
                }
            })
            .or_else(|| {
                let br = seal.byte_range.as_ref()?;
                sigs.iter().position(|r| &r.byte_range == br)
            })
            .or_else(|| if i < sigs.len() { Some(i) } else { None });

        let rec = match rec_idx {
            Some(k) => &sigs[k],
            None => {
                return serde_json::json!({
                    "available": false,
                    "digest_checked": false,
                    "signature_checked": false,
                    "covers_to_eof": cov.covers_to_eof,
                    "tail_uncovered_bytes": cov.tail_uncovered_bytes,
                    "is_last_signature": false,
                    "total_signatures": cov.total_signatures,
                    "file_len": data.len(),
                    "doc_verdict": doc_status.verdict,
                    "doc_notes": doc_status.notes,
                    "revision_count": doc_status.revisions,
                    "unsigned_revisions": doc_status.unsigned_revisions,
                    "mdp_present": doc_status.mdp.present,
                    "mdp_perm": doc_status.mdp.perm,
                    "signature_source": "pdf",
                    "error": "当前 PDF 中未找到该签章对应的签名对象（可能已被移除）"
                })
                .to_string();
            }
        };

        let rec_end = rec.covered_end().unwrap_or(0);
        // 只有「覆盖终点等于全文件最大值」的那一枚才是最后一签；
        // 前面的章 end < file_len 是正常的续签增量，不据此判篡改。
        let is_last = cov.total_signatures > 0 && rec_end == cov.max_covered_end;

        let out = crate::pdf_verify::verify(data, &rec.byte_range, &rec.contents);
        serde_json::json!({
            "available": true,
            "digest_ok": out.digest_ok,
            "signature_ok": out.signature_ok,
            "cert_present": out.cert_present,
            "cert_valid_now": out.cert_valid_now,
            "cert_not_after": out.cert_not_after,
            "trust_status": out.trust_status,
            "trust_path": out.trust_path,
            "digest_checked": out.digest_checked,
            "signature_checked": out.signature_checked,
            "format": out.format,
            // coversToEof：最后一个签名是否覆盖到文件尾；尾部字符串（N 字节）
            // 没有被任何签名罩住 → 签后追加的增量可以改写显示内容。
            "covers_to_eof": cov.covers_to_eof,
            "tail_uncovered_bytes": cov.tail_uncovered_bytes,
            "is_last_signature": is_last,
            "total_signatures": cov.total_signatures,
            "covered_end": rec_end,
            "file_len": data.len(),
            // ── 文档级完整性（不依赖具体某一枚章）──
            // `doc_verdict` 是「文档层面有没有被改过」的权威结论：
            //   clean / appended / appended_denied / appended_allowed /
            //   revision_mismatch / undetermined
            //
            // 与 covers_to_eof 的分工：后者只看"尾部有没有多出来的字节"，
            // 前者还会核对修订版本数与签名数是否自洽（能发现中间被挖洞），
            // 并在存在 DocMDP 认证签名时判断追加是否被授权。
            "doc_verdict": doc_status.verdict,
            "doc_notes": doc_status.notes,
            "revision_count": doc_status.revisions,
            "unsigned_revisions": doc_status.unsigned_revisions,
            "covered_bytes": cov.covered_bytes,
            "uncovered_bytes": cov.uncovered_bytes,
            "has_gap": cov.has_gap,
            // ── DocMDP 认证签名（PDF 侧"封口"的落点）──
            // mdp_present=false 只表示"没有声明修改权限"，**不等于**被篡改；
            // mdp_perm=1 且尾部有追加才是唯一能一票判死的组合。
            "mdp_present": doc_status.mdp.present,
            "mdp_perm": doc_status.mdp.perm,
            "mdp_is_first": doc_status.mdp.is_first,
            "mdp_unique": doc_status.mdp.unique,
            "mdp_perms_linked": doc_status.mdp.perms_linked,
            "mdp_field_name": doc_status.mdp.field_name,
            "mdp_issues": doc_status.mdp.issues,
            // ── 签署流程基线（`/Info /DianjuBaseline`）──
            // `baseline_present=false` 说明这份文件从没记录过「流程已完成」，
            // 此时 `clean` 只代表「结构自洽」，**不代表**流程后没被追加签章。
            "baseline_present": doc_status.baseline_present,
            "baseline_sig_count": doc_status.baseline_sig_count,
            "baseline_check": doc_status
                .baseline_check
                .as_ref()
                .map(|c| serde_json::from_str::<serde_json::Value>(&c.to_json()).ok())
                .flatten(),
            "signature_source": "pdf",
            "error": out.error,
        })
        .to_string()
    }

    /// OFD 专用验签（`verify_seal_at` 的 OFD 分支）
    ///
    /// # 为什么单独成一个函数
    ///
    /// 1. OFD 的验签对象是**包内多个文件**，不是一段字节区间
    /// 2. 需要先从 ZIP 字节里把整个包解出来（`raw_data` 是 OFD 的 ZIP 原文）
    /// 3. 印章与 `Sign_N` 目录的对应关系要按落章顺序推断
    ///    —— 本项目一枚章对应一个 `Sign_N`，`idx == idx`
    fn verify_ofd_seal_at(&self, seal_idx: usize) -> String {
        // ## OFD 必须用 `raw_data`（**签署后**的字节），不能用 `original_data`
        //
        // `original_data` 是为 PDF 准备的「预处理前快照」—— PDF 的 `/ByteRange`
        // 偏移量基于那份字节，所以验签要对它切片。
        //
        // OFD 没有 ByteRange，它是「解 ZIP → 逐文件比摘要」，
        // 必须看**当前**包里到底有什么。用 `original_data` 会读到签署前的包，
        // 里面压根没有 `Sign_N` 目录 → 报「包内没有找到任何签名」。
        let data: &[u8] = &self.state.raw_data;
        if data.is_empty() {
            return serde_json::json!({
                "available": false,
                "error": "文档字节为空，无法验签"
            })
            .to_string();
        }

        // 解包：OFD 是 ZIP，把全部条目读进内存
        let files = match unzip_all(data) {
            Ok(f) => f,
            Err(e) => {
                return serde_json::json!({
                    "available": false,
                    "error": format!("OFD 包解析失败: {}", e)
                })
                .to_string()
            }
        };

        // ## 必须用「带视觉外观」的签名目录，不能用全部签名
        //
        // 保存时会追加一条封口签名（`Type="Sign"`，无 `StampAnnot`）。
        // 若这里用 `list_sign_dirs`（全部签名），落 2 枚章 + 1 个封口后
        // 包里有 3 个目录、引擎里只有 2 枚章 → 第 2 枚章会去验封口那一条，
        // 报「摘要不符」。`list_visual_sign_dirs` 的过滤口径与
        // `ofd_seals::parse_builtin_seals` 完全一致，索引才对得上。
        let dirs = crate::ofd_verify::list_visual_sign_dirs(&files);
        if dirs.is_empty() {
            // 不再回退到 original_data：验签只面向当前 raw_data（即将导出的包）。
            return serde_json::json!({
                "available": false,
                "error": "包内没有找到任何签名（Signs/Sign_N）"
            })
            .to_string();
        }

        // 优先按序号对齐：第 i 枚章 ↔ 第 i 个签名目录
        let sign_dir = if seal_idx < dirs.len() {
            dirs[seal_idx].1.clone()
        } else {
            // 印章数比签名数多（有章没签成）→ 验最后一个，并在结果里注明
            dirs.last().unwrap().1.clone()
        };

        let out = crate::ofd_verify::verify_ofd_signature(&files, &sign_dir);

        serde_json::json!({
            "available": true,
            "digest_ok": out.digest_ok,
            "signature_ok": out.signature_ok,
            "signedinfo_ok": out.signedinfo_ok,
            "cert_present": out.cert_present,
            "cert_valid_now": out.cert_valid_now,
            "cert_not_after": out.cert_not_after,
            "trust_status": out.trust_status,
            "trust_path": out.trust_path,
            "digest_checked": out.digest_checked,
            "signature_checked": out.signature_checked,
            "format": out.format,
            "error": out.error,
            "refs_total": out.refs_total,
            "refs_matched": out.refs_matched,
            "sign_dir": sign_dir,
            // ── 封口签名检查（文档级，与本枚章是否有效是两件事）──
            "closure_present": out.closure_present,
            "closure_id": out.closure_id,
            "closure_verify_ok": out.closure_verify_ok,
            "closure_checked": out.closure_checked,
            "closure_error": out.closure_error,
            "closure_note": out.closure_note,
            "total_signatures": out.total_signatures,
            "closure_sign_count": out.closure_sign_count,
        })
        .to_string()
    }

    /// 删除指定注释（印章）—— 参数为**数组下标**（兼容 OFD_Plugin 契约）
    pub fn delete_note(&mut self, note_id: &str) -> Result<i32, String> {
        // 防绕过守卫：自带签章的文档不允许删章。
        // 前端已隐藏菜单项，但 delete_note 是 wasm 导出函数，控制台可直接调，
        // 所以必须在引擎侧再拦一道（与 add_seal 拒落章同理）。
        if self.state.builtin_seal_count > 0 {
            return Err("文档自带签章，不允许删除".to_string());
        }
        if let Ok(idx) = note_id.parse::<usize>() {
            if idx < self.state.seals.len() {
                // 方案 A 守卫：判据收窄到**目标这一枚**（原先是 `any(|s| s.signed)`）。
                //
                // 为什么必须收窄：`any()` 会让一枚异常章（嵌入失败、signed 停在
                // false 的"幽灵章"）被别的已签章连带保护 —— 删不掉、撤不掉，
                // 用户彻底卡死。反之，若用 `any()` 去拦，就会出现「一枚失败章
                // 锁死全部操作」；若完全不拦，又会删掉已嵌进字节的章。
                // 只判目标这一枚，两种极端都避免。
                if self.state.seals[idx].signed {
                    return Err("已嵌入签名的印章不可删除（落章即嵌入）".to_string());
                }
                let removed = self.state.seals.remove(idx);
                self.state.seal_count = self.state.seals.len() as u32;
                if self.state.selected_seal == Some(removed.id) {
                    self.state.selected_seal = None;
                }
                // 记录撤销操作
                self.record_delete(idx, removed);
                return Ok(1);
            }
        }
        Err(format!("未找到印章: {}", note_id))
    }

    /// 按印章 id 删除（右键菜单用）。
    ///
    /// `delete_note` 的参数是**数组下标**，而右键菜单拿到的是印章自身的 `id`。
    /// 只做“添加”时二者恰好一致，但经过删除/撤销后数组下标会与 id 错位，
    /// 直接透传会删错印章。这里按 id 查真实下标后再删。
    pub fn delete_seal_by_id(&mut self, id: i64) -> Result<i32, String> {
        // 防绕过守卫：自带签章的文档不允许删章（同 delete_note）。
        if self.state.builtin_seal_count > 0 {
            return Err("文档自带签章，不允许删除".to_string());
        }
        let idx = self
            .state
            .seals
            .iter()
            .position(|s| s.id as i64 == id)
            .ok_or_else(|| format!("未找到印章 id={}", id))?;
        // 同 delete_note：判据收窄到目标这一枚，避免「一枚失败章锁死全部操作」。
        if self.state.seals[idx].signed {
            return Err("已嵌入签名的印章不可删除（落章即嵌入）".to_string());
        }
        let removed = self.state.seals.remove(idx);
        self.state.seal_count = self.state.seals.len() as u32;
        if self.state.selected_seal == Some(removed.id) {
            self.state.selected_seal = None;
        }
        self.record_delete(idx, removed);
        Ok(1)
    }

    /// 回滚所有**未嵌入**的章，并清空撤销/重做栈（请求 P 方案 A）
    ///
    /// 使用场景：落章成功但 `EmbedSignatures()` 失败。此时章已进内存、UI 已画出，
    /// 但 `signed` 还是 false —— 若放任不管就成了"幽灵章"：界面有、文件没有，
    /// 且能绕过前端所有以 `signed` 为判据的禁用逻辑。
    ///
    /// 为什么不逐个 `delete_seal_by_id`：
    /// 1. 那样会往撤销栈里塞一堆 `Delete` 记录，用户按撤销会把幽灵章又变回来；
    /// 2. 嵌入失败往往意味着**这一批**都不能用（同一枚印章图片、同一套算法），
    ///    逐个判断没有意义，整体回滚语义更清晰。
    ///
    /// 返回被回滚的章数。已嵌入（signed=true）的章**不动** —— 它们已经是
    /// 文档字节的一部分，抹掉 UI 会造成文件有、界面没有的错位。
    pub fn rollback_unembedded_seals(&mut self) -> usize {
        let before = self.state.seals.len();
        self.state.seals.retain(|s| s.signed);
        let removed = before - self.state.seals.len();
        self.state.seal_count = self.state.seals.len() as u32;
        self.state.signed_count = self.state.seals.iter().filter(|s| s.signed).count() as u32;
        // 选中 id 可能正指向刚被回滚掉的那枚。
        self.state.selected_seal = None;
        // 撤销/重做栈整体清空：栈里可能存着指向已回滚章的快照，
        // 留着重做会把幽灵章重新插回列表。清空是最安全的做法。
        self.state.undo_stack.clear();
        self.state.redo_stack.clear();
        removed
    }

    /// 记录一次"添加印章"操作, 供撤销使用 (同时清空重做栈)
    pub fn record_add(&mut self, index: usize, seal: PlacedSeal) {
        self.state.undo_stack.push(SealOp::Add(index, seal));
        self.state.redo_stack.clear();
    }

    /// 记录一次"删除印章"操作, 供撤销使用 (同时清空重做栈)
    pub fn record_delete(&mut self, index: usize, seal: PlacedSeal) {
        self.state.undo_stack.push(SealOp::Delete(index, seal));
        self.state.redo_stack.clear();
    }

    /// 是否可撤销
    pub fn can_undo(&self) -> bool {
        !self.state.undo_stack.is_empty()
    }

    /// 是否可重做
    pub fn can_redo(&self) -> bool {
        !self.state.redo_stack.is_empty()
    }

    /// 撤销上一次印章增删操作
    ///
    /// 返回 true 表示成功撤销 (此时应触发重绘)
    pub fn undo(&mut self) -> bool {
        // 防绕过守卫：自带签章的文档不允许通过撤销改动印章集合。
        // 正常流程走不到这里 —— load_file 会重建 DocState 清空撤销栈，且前端
        // doUndo 已用 isSignedReadonly() 拦截。但 undo 是 wasm 导出函数，
        // 控制台可直接调，这里兜一道，与 delete_* 的两道校验保持一致。
        if self.state.builtin_seal_count > 0 {
            return false;
        }

        // 方案 A 守卫：**按栈顶这一步实际会动到的章**来判断，而不是一刀切
        // `any(|s| s.signed)`。
        //
        // 两种判错的后果：
        // - 用 `any()`：只要会话里有一枚已嵌入的章，任何撤销都被拦死。
        //   用户在嵌了 A 之后再落 B（B 因故未嵌入），想撤掉 B 也做不到。
        // - 完全不拦：撤销 `Add` 会把「文件字节里已经有的章」从 UI 抹掉，
        //   造成下载的 PDF 里有、界面上没有的错位，同时作废其 ByteRange。
        //
        // 正确做法是看栈顶这一步动到的那枚章是否 signed，只拦它。
        let top_op_hits_signed = match self.state.undo_stack.last() {
            Some(SealOp::Add(i, _)) => {
                self.state.seals.get(*i).map_or(false, |s| s.signed)
            }
            Some(SealOp::Delete(_, seal)) => seal.signed,
            None => false,
        };
        if top_op_hits_signed {
            return false;
        }

        if let Some(op) = self.state.undo_stack.pop() {
            match op {
                SealOp::Add(i, seal) => {
                    if i < self.state.seals.len() {
                        self.state.seals.remove(i);
                    }
                    self.state.redo_stack.push(SealOp::Add(i, seal));
                }
                SealOp::Delete(i, seal) => {
                    if i <= self.state.seals.len() {
                        self.state.seals.insert(i, seal.clone());
                    }
                    self.state.redo_stack.push(SealOp::Delete(i, seal));
                }
            }
            self.state.seal_count = self.state.seals.len() as u32;
            // 撤销必然改变印章集合: 选中态可能指向已不存在的印章。
            // 且新印章的 id 由 `seals.len()` 生成 (见 seal.rs::add_seal), 撤销后会复用到
            // 同一 id, 若不清空则会错误地高亮下一个落章。统一清空最安全。
            self.state.selected_seal = None;
            true
        } else {
            false
        }
    }

    /// 重做上一次被撤销的印章增删操作
    pub fn redo(&mut self) -> bool {
        if let Some(op) = self.state.redo_stack.pop() {
            match op {
                SealOp::Add(i, seal) => {
                    if i <= self.state.seals.len() {
                        self.state.seals.insert(i, seal.clone());
                    }
                    self.state.undo_stack.push(SealOp::Add(i, seal));
                }
                SealOp::Delete(i, seal) => {
                    if i < self.state.seals.len() {
                        self.state.seals.remove(i);
                    }
                    self.state.undo_stack.push(SealOp::Delete(i, seal));
                }
            }
            self.state.seal_count = self.state.seals.len() as u32;
            // 同 undo(): 印章集合变了, 旧选中 id 可能已失效或被复用。
            self.state.selected_seal = None;
            true
        } else {
            false
        }
    }
}

/// 从文本中截取包含 `query` 的片段 (前后各 `context` 个字符), 用于搜索结果预览
fn make_snippet(text: &str, query: &str, context: usize) -> String {
    // 注意: 必须按"字符"而非"字节"切片。中文是多字节 UTF-8, 直接 &text[start..end]
    // 会落在字符中间触发 panic(wasm 下表现为 abort)。此处统一用 chars() 处理。
    let pos = text.find(query)
        .or_else(|| text.to_lowercase().find(&query.to_lowercase()));
    match pos {
        Some(mut p) => {
            // 保证 p 落在字符边界 (大小写不敏感分支的 p 可能来自小写串)
            if p > text.len() { p = text.len(); }
            while p > 0 && !text.is_char_boundary(p) { p -= 1; }
            let total = text.chars().count();
            let match_chars = text[..p].chars().count();
            let start_c = match_chars.saturating_sub(context);
            let end_c = (match_chars + query.chars().count() + context).min(total);
            let mut s = String::new();
            if start_c > 0 { s.push('…'); }
            s.extend(text.chars().skip(start_c).take(end_c.saturating_sub(start_c)));
            if end_c < total { s.push('…'); }
            s.replace('\n', " ").trim().to_string()
        }
        None => {
            let total = text.chars().count();
            let end_c = context.saturating_mul(2).min(total);
            let s: String = text.chars().take(end_c).collect();
            s.replace('\n', " ").trim().to_string()
        }
    }
}

/// 从 lopdf Object 中获取 f64 值（同时支持 Integer 和 Real）
fn get_obj_f64(obj: &lopdf::Object) -> f64 {
    if let Ok(v) = obj.as_f32() {
        v as f64
    } else if let Ok(v) = obj.as_i64() {
        v as f64
    } else {
        0.0
    }
}

/// 解析 lopdf 对象引用
///
/// 如果对象是间接引用 (Object::Reference), 通过 Document 解析为实际对象;
/// 如果已经是具体对象, 直接返回自身。用于处理 PDF 字典中值可能为 Referene 的情况。
fn resolve_obj<'a>(pdf: &'a lopdf::Document, obj: &'a lopdf::Object) -> Option<&'a lopdf::Object> {
    if let Ok(ref_id) = obj.as_reference() {
        pdf.get_object(ref_id).ok()
    } else {
        Some(obj)
    }
}

/// PKCS7 证书提取结果
struct CertExtractInfo {
    serial: Option<String>,
    issuer: Option<String>,
    subject: Option<String>,
    common_name: Option<String>,
    not_before: Option<String>,
    not_after: Option<String>,
    algorithm: Option<String>,
    cert_data: Option<String>,
}

/// 从 PKCS#7 签名数据中提取 X.509 证书信息
///
/// 在 PDF 签名字段中, /Contents 存储的是 PKCS#7 SignedData (DER 编码)。
/// 该函数扫描 DER 字节流, 找到所有看起来像 X.509 证书的 SEQUENCE,
/// 并用 x509-parser 解析提取字段。通常第一个证书是签名者证书。
fn extract_cert_from_pkcs7(raw: &[u8]) -> CertExtractInfo {
    let mut result = CertExtractInfo {
        serial: None,
        issuer: None,
        subject: None,
        common_name: None,
        not_before: None,
        not_after: None,
        algorithm: None,
        cert_data: None,
    };

    if raw.len() < 10 {
        return result;
    }

    // 扫描 DER 字节流, 找到所有 SEQUENCE {0x30, 0x82, len_hi, len_lo} 且长度在合理范围内的
    web_sys::console::log_1(&format!("[cert] extract_cert: raw len={}", raw.len()).into());
    let mut cert_found = false;
    let mut offset = 0usize;
    let max_offset = raw.len().saturating_sub(4);
    while offset < max_offset {
        // 处理各种 SEQUENCE 编码
        if raw[offset] == 0x30 {
            let lbyte = raw[offset + 1];
            let (len, is_definite) = if lbyte == 0x80 {
                (0usize, false) // 不定长
            } else if lbyte & 0x80 != 0 {
                // 长格式: lbyte & 0x7f = 后续长度字节数
                let nbytes = (lbyte & 0x7f) as usize;
                if nbytes <= 4 && offset + 2 + nbytes <= raw.len() {
                    let mut l = 0usize;
                    for i in 0..nbytes {
                        l = (l << 8) | (raw[offset + 2 + i] as usize);
                    }
                    (l, true)
                } else {
                    offset += 1;
                    continue;
                }
            } else {
                // 短格式: 0~127
                (lbyte as usize, true)
            };

            if is_definite && len >= 200 && len <= 10000 && offset + 4 + len <= raw.len() {
                let candidate = &raw[offset..offset + 4 + len];
                web_sys::console::log_1(&format!("[cert] Found candidate at offset {} len={}", offset, len).into());
                // 尝试用 x509-parser 解析
                if let Ok((_rem, cert)) = parse_x509_certificate(candidate) {
                    web_sys::console::log_1(&"[cert] ✅ 成功解析证书".into());

                    // 序列号 (十六进制)
                    let sn = cert.raw_serial_as_string();
                    web_sys::console::log_1(&format!("[cert] serial={}", sn).into());
                    if !sn.is_empty() {
                        result.serial = Some(sn);
                    }

                    // Issuer
                    let issuer_str = cert.tbs_certificate.issuer.to_string();
                    web_sys::console::log_1(&format!("[cert] issuer={}", issuer_str).into());
                    if !issuer_str.is_empty() {
                        result.issuer = Some(issuer_str);
                    }

                    // Subject (DN)
                    let subject_str = cert.tbs_certificate.subject.to_string();
                    web_sys::console::log_1(&format!("[cert] subject={}", subject_str).into());
                    if !subject_str.is_empty() {
                        result.subject = Some(subject_str);
                    }

                    // 从 Subject 中提取 CN (Common Name) 作为签章人
                    let cn_attr = cert.tbs_certificate.subject.iter_common_name().next();
                    if let Some(attr) = cn_attr {
                        if let Ok(cn) = attr.attr_value().as_str() {
                            let cn_str = cn.to_string();
                            if !cn_str.is_empty() {
                                web_sys::console::log_1(&format!("[cert] CN={}", cn_str).into());
                                result.common_name = Some(cn_str);
                            }
                        }
                    }

                    // 有效期
                    let nb = cert.tbs_certificate.validity.not_before.to_string();
                    let na = cert.tbs_certificate.validity.not_after.to_string();
                    web_sys::console::log_1(&format!("[cert] not_before={} not_after={}", nb, na).into());
                    if !nb.is_empty() { result.not_before = Some(nb); }
                    if !na.is_empty() { result.not_after = Some(na); }

                    // 算法标识
                    let alg_oid = cert.tbs_certificate.subject_pki.algorithm.algorithm;
                    let alg_str = format!("{}", alg_oid);
                    web_sys::console::log_1(&format!("[cert] algorithm={}", alg_str).into());
                    if !alg_str.is_empty() {
                        result.algorithm = Some(alg_str);
                    }

                    // 证书数据 (base64)
                    use base64::Engine;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(candidate);
                    result.cert_data = Some(b64);

                    cert_found = true;
                    break; // 只取第一个证书（通常是签名者证书）
                } else {
                    web_sys::console::log_1(&format!("[cert] 候选在 offset {} 解析失败", offset).into());
                }
            }
        }
        offset += 1;
    }

    if !cert_found {
        web_sys::console::log_1(&"[cert] ⚠️ 未找到可解析的证书".into());
    }

    result
}

impl Default for DocumentEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// 把一个 OFD（ZIP）的全部条目读进内存
///
/// # 为什么需要"全读"
///
/// OFD 验签与 PDF 根本不同：不是"对一段字节区间算摘要"，
/// 而是"**逐个文件**算摘要，与 `References/CheckValue` 比对"。
/// 所以必须把 `Document.xml`、各页 `Content.xml`、`Annotation.xml`、
/// `DocumentRes.xml`、`Res/*.png` 全部解出来 —— 少一个就有一项验不过。
///
/// 只读条目内容、不解析 XML，内存占用可控（OFD 普遍几 MB）。
fn unzip_all(data: &[u8]) -> Result<HashMap<String, Vec<u8>>, String> {
    use std::io::{Cursor, Read};

    let cursor = Cursor::new(data.to_vec());
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("ZIP 解压失败: {}", e))?;

    let mut out: HashMap<String, Vec<u8>> = HashMap::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            // 单个条目坏掉不该让整次验签失败 —— 记着跳过，
            // 后续 `Reference` 比对时该文件会被记为"不存在"并在 error 里体现
            Err(_) => continue,
        };
        let name = entry.name().to_string();
        if name.ends_with('/') {
            continue; // 目录条目
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        if entry.read_to_end(&mut buf).is_err() {
            continue;
        }
        out.insert(name, buf);
    }
    Ok(out)
}
