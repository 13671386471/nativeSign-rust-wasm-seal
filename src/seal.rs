//! 印章操作模块 — 印章嵌入、落章、印章图像处理
//!
//! 实现真实的 PDF/OFD 签章嵌入:
//! - PDF: 创建签名域 (/FT /Sig), 计算 ByteRange, 嵌入 PKCS#7 签名值, 生成外观流
//! - OFD: 生成 Sign_N.xml 签章描述, Seal.esl (SES_Seal), SignedValue.dat (PKCS#7)

use crate::types::*;
use crate::ses;
use crate::pkcs7;
use crate::crypto;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

/// PKCS#7 /Contents 占位符大小（hex 字符数，必须是偶数）
///
/// ⚠️ 这个值 = 预留的**物理字节数 × 2**，写入时是等长覆盖，改小会让签名放不下、
/// 改大则每枚章都多背一份空白。取值的依据（实测，见 `test/diag-pkcs7-size.mjs`）：
///
/// | 场景                                        | PKCS#7 实际大小 |
/// |---------------------------------------------|-----------------|
/// | Mock 证书 + **真 SM2 DER 签名**（当前实现） | 2738 B          |
/// | 真实 CA 证书（典型 1.5~2KB 证书链）         | 约 4~6 KB       |
/// | 含完整证书链 + 时间戳（RFC3161 token）      | 可达 8 KB 以上  |
///
/// ## 为什么从 4096 上调到 12288（2026-12-23）
///
/// 4096（2KB）是按**旧的假签名**定的：当时 SM2 签名返回 64 字节裸 r||s。
/// 2026-12-14 换成 libsm 真实现后，签名变成 **DER 编码的 ASN.1 SEQUENCE{r,s}**
/// （70~72 字节），叠加 SES 证书后 PKCS#7 涨到 **2738 B，超出 2048 B 预留 34%**，
/// 直接导致 PDF 盖章报「印章未能嵌入文档」并回滚。
///
/// 上调到 12288（6KB）留足富余：
///   · 当前 2738 B 只占 45%
///   · 后续接入真实 CA 证书链（4~6KB）也放得下
///   · 若接入 RFC3161 时间戳仍不够，按报错给出的建议值再上调即可
const SIGNATURE_CONTENTS_SIZE: usize = 12288;

/// 落章印章的默认宽度（PDF 点，约 42mm）
///
/// ⚠️ 提为模块级常量，**唯一来源**。幽灵章预览（`lib.rs::select_point` 注入的 JS）
/// 必须用同一个值算显示尺寸 —— 否则「预览位置 ≠ 落章位置」，
/// 用户看到章浮在某处、点下去却落在另一处。改这个值不需要动 JS。
pub const SEAL_W: f64 = 120.0;
/// 落章印章的默认高度（PDF 点）
pub const SEAL_H: f64 = 120.0;

/// DocMDP 认证签名声明的修改权限级别（`/TransformParams /P`）
///
/// # 为什么是 2，不是 1
///
/// ISO 32000-2 §12.8.2.2.1 规定：**DocMDP 签名必须是文档的第一枚签名，
/// 且一份文档最多只能有一个**。它的作用不是「再加一层封条」，而是
/// 「由签署人预先声明，签完之后还允许改什么」。
///
/// | P | 含义 | 后果 |
/// |---|---|---|
/// | 1 | 不允许任何修改 | 本引擎自己再落第二枚章 → 合规阅读器立刻判认证签名失效 |
/// | 2 | 允许填表单 + 继续签名 | 后续落章属于被授权的变更，第一签仍然有效 |
/// | 3 | 再加批注 | 同 2，且允许加批注 |
///
/// 本产品的核心流程是「多方连续落章」（落一枚章嵌一次增量），所以第一枚章
/// 必须声明 `P=2`。若这里改成 1，第二个人的章一落，第一个人的认证签名
/// 就会被 Acrobat / 福昕判成「文档已被修改」—— 那是**配置错误**，不是安全事件。
///
/// 想获得「落完章就彻底不许改」的强封口效果，正确做法不是把这里改成 1，
/// 而是依靠 `pdf_verify::coverage` 的尾部追加检测 + 本文档末尾的
/// `%%EOF` 修订数比对：这两者能发现「签后又被追加」，且不依赖阅读器的
/// 权限解释，检查端自己就能判。
pub const DOC_MDP_PERM: i32 = 2;

// ── 运行时覆盖（默认不设，走上面的 2）──────────────────────────────
//
// 为什么需要覆盖：`P=1` 的场景是真实存在的 —— 比如「最终归档件，
// 签完就彻底锁死」。但它是**调用方的业务决定**，不能写死在引擎里，
// 否则多方会签的产品流程直接崩掉。
//
// 另外这让我们能真正验证 `appended_denied` 那条一票判死的分支：
// 用 P=2 的产物去「伪造一个 P=1」必须改签名字典，那会破坏第一签的
// 摘要 → 验签先在「签名无效」处截获，永远走不到 DocMDP 判定。
// 只有用**合法签出的 P=1 文档**再追加，才能测到那条路径。
thread_local! {
    static MDP_PERM_OVERRIDE: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

/// 设置本次落章使用的 DocMDP 权限级别；传 `None` 恢复默认（2）
///
/// 只接受 1/2/3，其它值按默认 2 处理 —— 非法 P 会让合规阅读器
/// 直接忽略整条认证签名，不如退回安全默认。
pub fn set_doc_mdp_perm(p: Option<i32>) {
    MDP_PERM_OVERRIDE.with(|c| c.set(p.filter(|v| (1..=3).contains(v))));
}

/// 当前生效的 DocMDP 权限级别
pub fn current_doc_mdp_perm() -> i32 {
    MDP_PERM_OVERRIDE.with(|c| c.get()).unwrap_or(DOC_MDP_PERM)
}

/// 由「章中心在页内的归一化坐标」算落章矩形的左上角（PDF 点）。
///
/// 传进来的鼠标位置语义是「**点击点 = 印章中心**」，这里换算成左上角，
/// 并夹在页面内避免印章越界（靠页边落章时章会被"顶住"回页内）。
///
/// # ⚠️ 幽灵章预览必须走同一套公式
///
/// JS 侧在 `lib.rs::select_point` 注入的 eval 里**内联了同一套公式**
/// （居中摆放 + 同样的 clamp），但参数（`SEAL_W` / `SEAL_H` / 页尺寸）
/// 全部由 Rust 传入，不硬编码任何数值。
///
/// **改这里的夹取规则时，务必同步 JS 那一份**，否则夹取行为出现分歧：
/// 幽灵章画到页外，真实章却落在页内。
pub fn compute_seal_rect(cx_norm: f64, cy_norm: f64, page_w: f64, page_h: f64) -> (f64, f64) {
    let cx = cx_norm * page_w;
    let cy = cy_norm * page_h;
    (
        (cx - SEAL_W / 2.0).clamp(0.0, (page_w - SEAL_W).max(0.0)),
        (cy - SEAL_H / 2.0).clamp(0.0, (page_h - SEAL_H).max(0.0)),
    )
}

/// 印章引擎 — 管理印章的嵌入、位置计算、骑缝章分割
pub struct SealEngine;

impl SealEngine {
    /// 创建新印章数据
    /// 对应 OFD_Plugin.GetCreateSeal(image, type, code, name, company, w, h)
    pub fn create_seal(
        image_base64: &str,
        _seal_type: i32,
        _code: &str,
        _name: &str,
        _company: &str,
        width: f64,
        height: f64,
    ) -> Result<String, String> {
        let seal_data = SealBinaryData {
            seal_type: _seal_type,
            code: _code.to_string(),
            name: _name.to_string(),
            company: _company.to_string(),
            width_mm: width,
            height_mm: height,
            image_data: image_base64.to_string(),
        };

        let json = serde_json::to_string(&seal_data).unwrap_or_default();
        let encoded = BASE64.encode(json.as_bytes());
        Ok(encoded)
    }

    /// 添加印章到文档指定位置
    pub fn add_seal(
        placed_seals: &mut Vec<PlacedSeal>,
        c_pages: &str,
        _sign_data: &str,
        seal_info: &SealInfo,
        page_sizes: &[(f64, f64)],
    ) -> Result<usize, String> {
        if c_pages.starts_with("AUTO_ADD:") {
            return Err("关键字自动落章需先搜索关键字位置".to_string());
        }

        let parts: Vec<&str> = c_pages.split(',').collect();
        if parts.len() < 5 {
            return Err("AddSeal参数格式错误".to_string());
        }

        let page = parts[0].parse::<u32>().unwrap_or(0);
        let x_raw = parts[1].parse::<f64>().unwrap_or(0.0);
        let y_raw = parts[4].parse::<f64>().unwrap_or(0.0);

        // 使用该页实际尺寸（横向页为 841.9×595.3，不能写死 595×842）
        let (page_w, page_h) = page_sizes
            .get(page as usize)
            .copied()
            .unwrap_or((595.0, 842.0));

        // 传进来的 x_raw/y_raw 是鼠标点击点，按"点击点 = 印章中心"换算左上角，
        // 并夹在页面内避免印章越界。公式与幽灵章预览共用（见 `compute_seal_rect`）。
        let (x_pt, y_pt) = compute_seal_rect(
            x_raw / 50000.0,
            y_raw / 50000.0,
            page_w,
            page_h,
        );

        let seal = PlacedSeal {
            id: placed_seals.len(),
            page_index: page,
            x: x_pt,
            y: y_pt,
            width: SEAL_W,
            height: SEAL_H,
            seal_info: seal_info.clone(),
            signature: None,
            signed: false,
            byte_range: None,
            pkcs7: None,
        };

        placed_seals.push(seal);
        Ok(placed_seals.len())
    }

    /// 获取最后添加的印章ID
    pub fn get_last_seal(placed_seals: &[PlacedSeal]) -> Option<String> {
        placed_seals.last().map(|s| s.id.to_string())
    }

    /// 处理印章图像数据 — 生成落章鼠标图标
    pub fn prepare_seal_cursor(seal_image_base64: &str) -> String {
        seal_image_base64.to_string()
    }

    /// 将印章数据嵌入到文档数据中
    ///
    /// 返回：(新文档字节, 本次嵌入各章的签名信息)
    /// 签名信息用于回写 `PlacedSeal.byte_range` / `PlacedSeal.pkcs7`，
    /// 让本次会话里新落的章也能立刻验签（否则要重开文档才有值）。
    pub fn embed_seals_to_document(
        doc_data: &[u8],
        seals: &[PlacedSeal],
        doc_type: DocType,
        algorithm: ses::SealAlgorithm,
    ) -> Result<(Vec<u8>, Vec<SealSignInfo>), String> {
        if seals.is_empty() {
            return Ok((doc_data.to_vec(), Vec::new()));
        }

        match doc_type {
            DocType::Pdf => Self::embed_seals_to_pdf(doc_data, seals, algorithm),
            // OFD 的签名信息已写在 SignedValue.dat 里，不从这条路回传
            DocType::Ofd => crate::ofd_sign::embed_seals_to_ofd(doc_data, seals)
                .map(|b| (b, Vec::new())),
        }
    }
}

// ============================================================
// PDF 签章嵌入 — 使用 lopdf 修改文档 + 两遍签名填充
// ============================================================

impl SealEngine {
    /// PDF 签章嵌入 — 创建签名域并嵌入 PKCS#7
    ///
    /// 采用 **增量更新（incremental update）**：旧字节一个都不动，新对象追加到文件末尾
    /// 的新版本里，trailer 的 /Prev 指回上一版 xref。这是 PDF 签名的标准做法，
    /// 也是多方会签能成立的前提 —— 否则重写一次就把前一方的签名全废了。
    ///
    /// 流程:
    /// 1. 只挑出「本次会话新落、尚未嵌入」的章（signed=false），已嵌的跳过
    /// 2. 用 IncrementalDocument 在旧字节之后追加新版本：复制需修改的对象
    ///    （页面 / Catalog / AcroForm）到新版本，再添加图片 XObject / 外观流 /
    ///    签名字典 / Widget
    /// 3. save_to() 输出「旧文件 + 新版本」
    /// 4. 只在新版本区间内定位 /Contents，算 ByteRange，填 PKCS#7
    fn embed_seals_to_pdf(
        data: &[u8],
        seals: &[PlacedSeal],
        algorithm: ses::SealAlgorithm,
    ) -> Result<(Vec<u8>, Vec<SealSignInfo>), String> {
        // 关键：只处理尚未嵌入的章。
        // signed=true 表示该章已经写进 data 这份字节里了，再嵌一次会在文档中
        // 产生重复的 Widget/Sig 对象（同一枚章出现两次，验签时会看到两个域）。
        let pending: Vec<&PlacedSeal> = seals.iter().filter(|s| !s.signed).collect();
        if pending.is_empty() {
            web_sys::console::log_1(&"[embed_pdf] 没有待嵌入的章，原样返回".into());
            return Ok((data.to_vec(), Vec::new()));
        }

        let prev_len = data.len();

        // ━━ 为什么是「多轮重建」而不是「事后回填」━━
        // /ByteRange 的值依赖 /Contents 的字节位置，而它自己的十进制位数又会影响
        // 后面所有内容的偏移。如果生成完再 splice 进去，xref 表里那些写死的偏移
        // 就全错了，产物连自己都读不回来（典型报错 "Invalid file trailer"）。
        // 所以每一轮都用上一轮测到的 ByteRange **整版重建**，让 lopdf 自己把 xref
        // 算对。正常情况下第二轮就收敛（值不变即稳定）。
        let mut brs: Vec<[u64; 4]> = vec![[0, 0, 0, 0]; pending.len()];

        let mut output = Vec::new();
        let mut metas: Vec<SealEmbedMeta> = Vec::new();

        for round in 1..=6usize {
            let (bytes, m) = Self::build_pdf_version(data, &pending, algorithm, &brs)?;

            // 测出这一版真实的 /Contents 位置，换算成 ByteRange
            let mut measured: Vec<[u64; 4]> = Vec::with_capacity(m.len());
            for meta in &m {
                let (hs, he) = find_contents_hex_range(&bytes, meta.sig_dict_id.0, prev_len)
                    .ok_or_else(|| format!("未找到签名字典 {} 的 /Contents", meta.sig_dict_id.0))?;
                measured.push([
                    0,
                    (hs - 1) as u64,
                    (he + 1) as u64,
                    bytes.len() as u64 - (he + 1) as u64,
                ]);
            }

            web_sys::console::log_1(&format!(
                "[embed_pdf] 第 {} 轮: {} bytes, ByteRange={:?}",
                round, bytes.len(), measured
            ).into());

            let converged = measured.len() == metas.len()
                && measured.iter().zip(brs.iter()).all(|(a, b)| a == b)
                && !measured.is_empty();

            output = bytes;
            metas = m;

            if converged {
                web_sys::console::log_1(&format!(
                    "[embed_pdf] ByteRange 第 {} 轮收敛, 增量大小 {} + {} = {} bytes",
                    round, prev_len, output.len() - prev_len, output.len()
                ).into());
                break;
            }

            if round == 6 {
                return Err("ByteRange 多轮重建未收敛".to_string());
            }
            brs = measured;
        }

        // 收敛后填 PKCS#7。`/Contents` 占位符长度由 SIGNATURE_CONTENTS_SIZE 决定，
        // 写入值不超过它，属于**等长覆盖**，不会移动任何字节，ByteRange 依然成立。
        let sigs = fill_pkcs7_signatures(&mut output, &metas, prev_len)?;

        // 把每枚章的 ByteRange / PKCS#7 回传给调用方，写回 PlacedSeal。
        // 不回传的话，本次会话里新落的章 `byte_range`/`pkcs7` 都是 None，
        // 「验证」会一直返回 available=false（要重新加载文档才有值）。
        let mut out_sigs: Vec<SealSignInfo> = Vec::new();
        for meta in &metas {
            if let Some(s) = sigs.iter().find(|s| s.sig_dict_id == meta.sig_dict_id) {
                out_sigs.push(SealSignInfo {
                    seal_id: meta.seal.id,
                    byte_range: s.byte_range.clone(),
                    pkcs7: s.pkcs7.clone(),
                });
            }
        }

        Ok((output, out_sigs))
    }

    /// 构建一个增量版本：旧字节 + 新对象 + 与内容自洽的 xref/trailer
    ///
    /// `brs` 是给每枚待嵌章用的 ByteRange（初值全零，由调用方多轮收敛）。
    fn build_pdf_version(
        data: &[u8],
        pending: &[&PlacedSeal],
        algorithm: ses::SealAlgorithm,
        brs: &[[u64; 4]],
    ) -> Result<(Vec<u8>, Vec<SealEmbedMeta>), String> {
        let prev = lopdf::Document::load_mem(data)
            .map_err(|e| format!("PDF解析失败: {}", e))?;

        let pages = prev.get_pages();
        web_sys::console::log_1(&format!(
            "[embed_pdf] 页数={}, 待嵌={}, 原文件 {} bytes",
            pages.len(), pending.len(), data.len()
        ).into());

        // 获取 catalog ObjectId（被 create_from 消费前先取出）
        let catalog_id = prev.trailer.get(b"Root")
            .ok()
            .and_then(|o| o.as_reference().ok())
            .map(|(id, _)| id)
            .ok_or("无法获取 Catalog")?;

        // 进入增量模式：新对象写进 inc.new_document，旧字节原样保留。
        let mut inc = lopdf::IncrementalDocument::create_from(data.to_vec(), prev);

        // 判断本次是不是「文档第一次签名」—— 只有第一签才能带 DocMDP。
        //
        // ISO 32000-2 §12.8.2.2.1：认证签名必须是文档的第一枚签名字段，
        // 且一份文档最多一个。判定依据是**现有字节里是否已经有签名**，
        // 不能用「本次 pending 的长度」—— 那可能是同一轮里落的多枚章。
        let is_first_signature = crate::pdf_verify::collect_pdf_signatures(data).is_empty();
        let mut need_perms = is_first_signature;

        let mut seal_metas: Vec<SealEmbedMeta> = Vec::new();

        for (idx, seal) in pending.iter().enumerate() {
            let page_num = seal.page_index + 1; // 1-based
            let page_obj_id = pages.get(&page_num)
                .copied()
                .unwrap_or((0, 0));

            if page_obj_id.0 == 0 {
                web_sys::console::warn_1(&format!("[embed_pdf] 跳过: 页 {} 不存在", page_num).into());
                continue;
            }

            // 增量模式下要改旧对象，必须先把它的副本放进新版本。
            // 页对象的 /Annots 要追加 Widget，所以必须复制。
            inc.opt_clone_object_to_new_document(page_obj_id)
                .map_err(|e| format!("页对象复制到新版本失败: {}", e))?;

            // 获取页面高度 (用于 Y 坐标翻转)。副本已在新版本里，从那里读。
            let page_height = get_page_height(&inc.new_document, page_obj_id);

            // 1. 创建图片 XObject (印章图像)
            let seal_image_bytes = if !seal.seal_info.seal_image.is_empty() {
                BASE64
                    .decode(&seal.seal_info.seal_image)
                    .map_err(|e| format!("印章图片 base64 解码失败: {}", e))?
            } else {
                ses::MOCK_SEAL_PNG.to_vec()
            };

            let img_stream = match build_image_xobject(&seal_image_bytes) {
                Some(v) => v,
                None => {
                    // 明确失败，不塞纯色兜底图。
                    // 历史教训：旧代码在这里退化成 1x1 纯红 (220,40,40)，
                    // 经外观流 120x120 拉伸后整块印章变成实心红方块，
                    // 用户完全看不出出错，只看到「印章被一层红色盖住」。
                    // 典型触发：上传 JPEG 印章（业务里最常见的扫描件格式）。
                    //
                    // 正常情况下走不到这里 —— 落章前已由 `validate_seal_image`
                    // 预校验过。但 `add_seal` 是 wasm 导出函数，控制台可直接绕过
                    // 前端调，所以这里必须保留同一道报错。
                    return Err(seal_image_decode_error(&seal_image_bytes));
                }
            };

            // 有透明通道时单独写一张灰度 SMask（/SMask 是 PDF 里表达透明的标准方式）。
            // 不写它，DeviceRGB 图像就会把 alpha 丢光 —— 这正是透明背景变实色的成因。
            let smask_obj_id = img_stream.alpha.as_ref().map(|alpha_data| {
                let smask_dict = lopdf::Dictionary::from_iter([
                    ("Type", "XObject".into()),
                    ("Subtype", "Image".into()),
                    ("Width", (img_stream.width as i64).into()),
                    ("Height", (img_stream.height as i64).into()),
                    ("ColorSpace", "DeviceGray".into()),
                    ("BitsPerComponent", 8i64.into()),
                    ("Filter", "FlateDecode".into()),
                    ("Length", (alpha_data.len() as i64).into()),
                ]);
                let obj = lopdf::Stream::new(smask_dict, alpha_data.clone());
                inc.new_document.add_object(lopdf::Object::Stream(obj))
            });

            let mut img_pairs: Vec<(&str, lopdf::Object)> = vec![
                ("Type", "XObject".into()),
                ("Subtype", "Image".into()),
                ("Width", (img_stream.width as i64).into()),
                ("Height", (img_stream.height as i64).into()),
                ("ColorSpace", "DeviceRGB".into()),
                ("BitsPerComponent", 8i64.into()),
                ("Filter", "FlateDecode".into()),
                ("Length", (img_stream.data.len() as i64).into()),
            ];
            if let Some(sid) = smask_obj_id {
                img_pairs.push(("SMask", lopdf::Object::Reference(sid)));
            }
            let img_dict = lopdf::Dictionary::from_iter(img_pairs);
            let img_stream_obj = lopdf::Stream::new(img_dict, img_stream.data);
            let img_obj_id = inc.new_document.add_object(lopdf::Object::Stream(img_stream_obj));

            // 2. 创建外观流 (Form XObject)
            let ap_content = format!(
                "q\n{} 0 0 {} 0 0 cm\n/Img Do\nQ\n",
                seal.width, seal.height
            );
            let ap_dict = lopdf::Dictionary::from_iter([
                ("Type", "XObject".into()),
                ("Subtype", "Form".into()),
                ("BBox", lopdf::Object::Array(vec![
                    lopdf::Object::Integer(0),
                    lopdf::Object::Integer(0),
                    lopdf::Object::Real(seal.width as f32),
                    lopdf::Object::Real(seal.height as f32),
                ])),
                ("Resources", lopdf::Object::Dictionary(lopdf::Dictionary::from_iter([
                    ("XObject", lopdf::Object::Dictionary(lopdf::Dictionary::from_iter([
                        ("Img", lopdf::Object::Reference(img_obj_id)),
                    ]))),
                ]))),
            ]);
            let ap_stream_obj = lopdf::Stream::new(ap_dict, ap_content.into_bytes());
            let ap_obj_id = inc.new_document.add_object(lopdf::Object::Stream(ap_stream_obj));

            // 3. 创建签名字典 (独立对象)
            // /Contents 占位符: 长度 = SIGNATURE_CONTENTS_SIZE 个 hex 字符，
            // PKCS#7 写入时等长覆盖，剩余部分保持 '0' 填充。
            let contents_placeholder = vec![0u8; SIGNATURE_CONTENTS_SIZE / 2];
            // /ByteRange 初值为全零，后续轮次由调用方给定真实值
            let br = brs.get(idx).copied().unwrap_or([0, 0, 0, 0]);
            let byte_range = lopdf::Object::Array(vec![
                lopdf::Object::Integer(br[0] as i64),
                lopdf::Object::Integer(br[1] as i64),
                lopdf::Object::Integer(br[2] as i64),
                lopdf::Object::Integer(br[3] as i64),
            ]);

            let sign_time = "D:20260710163000+08'00'";
            let mut sig_pairs: Vec<(&str, lopdf::Object)> = vec![
                ("Type", "Sig".into()),
                ("Filter", "Adobe.PPKLite".into()),
                ("SubFilter", "adbe.pkcs7.detached".into()),
                ("ByteRange", byte_range),
                ("Contents", lopdf::Object::String(contents_placeholder, lopdf::StringFormat::Hexadecimal)),
                ("M", sign_time.into()),
                ("Name", lopdf::Object::String(seal.seal_info.seal_name.as_bytes().to_vec(), lopdf::StringFormat::Literal)),
                ("Reason", lopdf::Object::String(b"Sign".to_vec(), lopdf::StringFormat::Literal)),
            ];

            // ━━ DocMDP：本枚是不是「认证签名」 ━━
            //
            // 只有文档的**第一枚**签名可以带 DocMDP（ISO 32000-2 §12.8.2.2.1），
            // 后续落章一律不带 —— 带了就是「同一文档多个认证签名」，属非法结构。
            //
            // /Data 指向 Catalog：认证签名保护的是「整个文档修订」，语义上就是
            // 指向文档根。Acrobat 校验时会核对这点，指向别的对象会被判不合规。
            let is_mdp = need_perms;
            if is_mdp {
                let sig_ref = lopdf::Dictionary::from_iter([
                    ("Type", "SigRef".into()),
                    ("TransformMethod", lopdf::Object::Name(b"DocMDP".to_vec())),
                    (
                        "TransformParams",
                        lopdf::Object::Dictionary(lopdf::Dictionary::from_iter([
                            ("Type", "TransformParams".into()),
                            ("P", lopdf::Object::Integer(current_doc_mdp_perm() as i64)),
                            ("V", "1.2".into()),
                        ])),
                    ),
                    ("DigestMethod", lopdf::Object::Name(
                        match algorithm {
                            ses::SealAlgorithm::Sm2 => b"SM3".to_vec(),
                            ses::SealAlgorithm::Rsa => b"SHA256".to_vec(),
                        }
                    )),
                    ("Data", lopdf::Object::Reference((catalog_id, 0))),
                ]);
                sig_pairs.push((
                    "Reference",
                    lopdf::Object::Array(vec![lopdf::Object::Dictionary(sig_ref)]),
                ));
            }

            let sig_dict = lopdf::Dictionary::from_iter(sig_pairs);
            let sig_dict_id = inc.new_document.add_object(lopdf::Object::Dictionary(sig_dict));

            // 4. 创建 Widget 注释
            // Y 坐标翻转: seal.y 是从顶部计算的距离, PDF 坐标从底部开始
            let pdf_y = page_height - seal.y - seal.height;
            let widget_dict = lopdf::Dictionary::from_iter([
                ("Type", "Annot".into()),
                ("Subtype", "Widget".into()),
                ("FT", "Sig".into()),
                ("V", lopdf::Object::Reference(sig_dict_id)),
                ("T", lopdf::Object::String(format!("SigSeal_{}", seal.id).into_bytes(), lopdf::StringFormat::Literal)),
                ("Rect", lopdf::Object::Array(vec![
                    lopdf::Object::Real(seal.x as f32),
                    lopdf::Object::Real(pdf_y as f32),
                    lopdf::Object::Real((seal.x + seal.width) as f32),
                    lopdf::Object::Real((pdf_y + seal.height) as f32),
                ])),
                ("F", 4i64.into()),
                ("P", lopdf::Object::Reference(page_obj_id)),
                ("AP", lopdf::Object::Dictionary(lopdf::Dictionary::from_iter([
                    ("N", lopdf::Object::Reference(ap_obj_id)),
                ]))),
            ]);
            let widget_id = inc.new_document.add_object(lopdf::Object::Dictionary(widget_dict));

            // 5. 添加 Widget 到页面的 /Annots
            add_widget_to_page_annots(&mut inc, page_obj_id, widget_id)?;

            // 6. 添加到 AcroForm /Fields
            add_field_to_acroform(&mut inc, catalog_id, widget_id)?;

            // 6b. 登记 Catalog 的 /Perms << /DocMDP <sigref> >>
            //
            // ## 为什么必须写这一处，只写签名自身的 /Reference 不够
            //
            // ISO 32000-1 §12.8.4 / ISO 32000-2 §12.8.4「Permissions」：
            // 认证签名除了在**签名字典**里带 `/Reference /DocMDP`，
            // 还必须在 **Catalog** 的 `/Perms` 字典里被登记：
            //
            // ```text
            // Catalog << /Perms << /DocMDP 12 0 R >> >>
            // ```
            //
            // Acrobat / 福昕 判定「是不是认证签名」读的是 `/Perms /DocMDP`，
            // 而不是去遍历所有签名的 `/Reference`。只写前者时，签名看起来
            // 完全正常（摘要、签名值都对），但阅读器不认为它声明过修改权限 ——
            // 后续追加内容不会被判违规，等于白写。
            //
            // 这也是本引擎 PDF 侧「封口」的落点：认证签名 + `/Perms` 登记
            // 之后，任何未授权的后续增量都会被合规阅读器标红。
            if is_mdp && need_perms {
                set_catalog_perms_docmdp(&mut inc, (catalog_id, 0), sig_dict_id)?;
                // 同一轮里若落了多枚章，只有第一枚是认证签名；
                // 后续枚不能再改 /Perms（否则最后一个覆盖掉第一个，且违反唯一性）。
                need_perms = false;
            }

            seal_metas.push(SealEmbedMeta {
                sig_dict_id,
                widget_id,
                page_obj_id,
                seal: (*seal).clone(),
                algorithm,
            });

            web_sys::console::log_1(&format!(
                "[embed_pdf] 印章 {} 已添加: sig_dict={}, widget={}, page={}, rect=[{:.1},{:.1},{:.1},{:.1}]",
                seal.id, sig_dict_id.0, widget_id.0, page_num,
                seal.x, pdf_y, seal.x + seal.width, pdf_y + seal.height
            ).into());
        }

        // 输出「旧字节 + 新版本」。save_internal 会先原样写出 prev 字节，
        // 再追加新对象和新的 xref/trailer（trailer 带 /Prev 指回旧 xref）。
        let mut out = Vec::new();
        inc.save_to(&mut out)
            .map_err(|e| format!("PDF保存失败: {}", e))?;

        Ok((out, seal_metas))
    }
}

/// 从 lopdf Document 获取指定页面的高度
fn get_page_height(doc: &lopdf::Document, page_id: lopdf::ObjectId) -> f64 {
    if let Ok(obj) = doc.get_object(page_id) {
        if let Ok(dict) = obj.as_dict() {
            if let Ok(media_box) = dict.get(b"MediaBox").and_then(|o| o.as_array()) {
                if media_box.len() >= 4 {
                    let lly = get_obj_f64(&media_box[1]);
                    let ury = get_obj_f64(&media_box[3]);
                    return ury - lly;
                }
            }
        }
    }
    842.0
}

/// 从 lopdf Object 获取 f64
fn get_obj_f64(obj: &lopdf::Object) -> f64 {
    match obj {
        lopdf::Object::Integer(i) => *i as f64,
        lopdf::Object::Real(f) => *f as f64,
        _ => 0.0,
    }
}

/// 添加 Widget 到页面的 /Annots 数组
///
/// 增量模式下 `new_document` 里只有新对象，页面对象和它引用的 /Annots 数组
/// 可能还留在 `prev_documents`。直接 `get_object` 会报
/// "A required object was not found"，所以凡是准备修改的对象都要先 clone 到新版本。
fn add_widget_to_page_annots(
    inc: &mut lopdf::IncrementalDocument,
    page_id: lopdf::ObjectId,
    widget_id: lopdf::ObjectId,
) -> Result<(), String> {
    // 页对象本身（调用方通常已 clone，这里再保险一次，已存在则跳过）
    inc.opt_clone_object_to_new_document(page_id)
        .map_err(|e| format!("页面复制到新版本失败: {}", e))?;

    // 先读取现有 Annots；若 /Annots 是间接引用，必须把被引用的数组对象也 clone 过来
    let existing_annots: Vec<lopdf::Object> = {
        let doc = &mut inc.new_document;
        let page = doc.get_object(page_id).map_err(|e| format!("页面获取失败: {}", e))?;
        let dict = page.as_dict().map_err(|e| format!("页面非字典: {}", e))?;
        if let Ok(annots_val) = dict.get(b"Annots") {
            if let Ok(arr) = annots_val.as_array() {
                arr.clone()
            } else if let Ok(ref_id) = annots_val.as_reference() {
                // Annots 是间接引用 —— 必须 clone 到新版本才能读内容并改
                inc.opt_clone_object_to_new_document(ref_id)
                    .map_err(|e| format!("Annots 复制到新版本失败: {}", e))?;
                let ref_obj = inc.new_document.get_object(ref_id)
                    .map_err(|e| format!("Annots 获取失败: {}", e))?;
                ref_obj.as_array().map(|a| a.clone()).unwrap_or_default()
            } else {
                vec![]
            }
        } else {
            vec![]
        }
    };

    // 构建新的 Annots 数组
    let mut new_annots = existing_annots;
    new_annots.push(lopdf::Object::Reference(widget_id));

    // 写回页面
    let page = inc.new_document.get_object_mut(page_id)
        .map_err(|e| format!("页面获取失败: {}", e))?;
    let dict = page.as_dict_mut().map_err(|e| format!("页面非字典: {}", e))?;
    dict.set("Annots", lopdf::Object::Array(new_annots));

    Ok(())
}

/// 添加字段到 AcroForm (如果不存在则创建)
///
/// 同 `add_widget_to_page_annots`：Catalog 与 AcroForm 对象都还在旧版本里，
/// 必须 clone 到新版本后才能修改。
fn add_field_to_acroform(
    inc: &mut lopdf::IncrementalDocument,
    catalog_id: u32,
    widget_id: lopdf::ObjectId,
) -> Result<(), String> {
    let catalog_oid = (catalog_id, 0);

    // Catalog 必须先进入新版本（否则读取就失败）
    inc.opt_clone_object_to_new_document(catalog_oid)
        .map_err(|e| format!("Catalog复制到新版本失败: {}", e))?;

    // 检查 catalog 是否有 AcroForm
    let acroform_ref = {
        let catalog = inc.new_document.get_object(catalog_oid)
            .map_err(|e| format!("Catalog获取失败: {}", e))?;
        let cat_dict = catalog.as_dict().map_err(|e| format!("Catalog非字典: {}", e))?;
        cat_dict.get(b"AcroForm")
            .ok()
            .and_then(|o| o.as_reference().ok())
            .map(|(id, _)| id)
    };

    if let Some(acro_id) = acroform_ref {
        let acro_oid = (acro_id, 0);
        // AcroForm 对象也要进新版本
        inc.opt_clone_object_to_new_document(acro_oid)
            .map_err(|e| format!("AcroForm复制到新版本失败: {}", e))?;

        // 已有 AcroForm, 添加字段
        let existing_fields: Vec<lopdf::Object> = {
            let acro = inc.new_document.get_object(acro_oid)
                .map_err(|e| format!("AcroForm获取失败: {}", e))?;
            let acro_dict = acro.as_dict().map_err(|e| format!("AcroForm非字典: {}", e))?;
            match acro_dict.get(b"Fields") {
                Ok(o) => o.as_array().map(|a| a.clone()).unwrap_or_default(),
                Err(_) => vec![],
            }
        };

        let mut new_fields = existing_fields;
        new_fields.push(lopdf::Object::Reference(widget_id));

        let acro = inc.new_document.get_object_mut(acro_oid)
            .map_err(|e| format!("AcroForm获取失败: {}", e))?;
        let acro_dict = acro.as_dict_mut().map_err(|e| format!("AcroForm非字典: {}", e))?;
        acro_dict.set("Fields", lopdf::Object::Array(new_fields));
        acro_dict.set("SigFlags", lopdf::Object::Integer(3));
    } else {
        // 创建新的 AcroForm
        let acro_dict = lopdf::Dictionary::from_iter([
            ("Fields", lopdf::Object::Array(vec![lopdf::Object::Reference(widget_id)])),
            ("SigFlags", lopdf::Object::Integer(3)),
        ]);
        let acro_id = inc.new_document.add_object(lopdf::Object::Dictionary(acro_dict));

        let catalog = inc.new_document.get_object_mut(catalog_oid)
            .map_err(|e| format!("Catalog获取失败: {}", e))?;
        let cat_dict = catalog.as_dict_mut().map_err(|e| format!("Catalog非字典: {}", e))?;
        cat_dict.set("AcroForm", lopdf::Object::Reference(acro_id));
    }

    Ok(())
}

/// 在 Catalog 里登记 `/Perms << /DocMDP <sig_dict_id> >>`
///
/// # 标准依据与两个易错点
///
/// ISO 32000-1 §12.8.4 / ISO 32000-2 §12.8.4（Permissions）：
/// Catalog 的 `/Perms` 字典用 `/DocMDP` 指向认证签名的**签名字典**。
/// 阅读器据此认定「这份文档被认证过，且签署人声明了修改权限」。
///
/// 易错点：
/// 1. **`/Perms` 可能已存在**（别的工具写过 `/UR3` 等使用权签名）。
///    必须 merge，不能整个覆盖 —— 直接 `set("Perms", ...)` 会把原有条目抹掉，
///    等于破坏了别人的使用权签名声明。
/// 2. **`/Perms` 可能是间接引用**（`/Perms 5 0 R`）。这时要先把那个对象
///    clone 进新版本再改，不能就地改（旧版本的字节不能动）。
fn set_catalog_perms_docmdp(
    inc: &mut lopdf::IncrementalDocument,
    catalog_id: lopdf::ObjectId,
    sig_dict_id: lopdf::ObjectId,
) -> Result<(), String> {
    inc.opt_clone_object_to_new_document(catalog_id)
        .map_err(|e| format!("Catalog复制到新版本失败: {}", e))?;

    // `/Perms` 是否为间接引用？是则 clone 那个对象
    let perms_ref: Option<lopdf::ObjectId> = {
        let cat = inc
            .new_document
            .get_object(catalog_id)
            .map_err(|e| format!("Catalog获取失败: {}", e))?;
        let dict = cat.as_dict().map_err(|e| format!("Catalog非字典: {}", e))?;
        dict.get(b"Perms")
            .ok()
            .and_then(|o| o.as_reference().ok())
    };

    if let Some(pid) = perms_ref {
        inc.opt_clone_object_to_new_document(pid)
            .map_err(|e| format!("Perms复制到新版本失败: {}", e))?;
        let perms = inc
            .new_document
            .get_object_mut(pid)
            .map_err(|e| format!("Perms获取失败: {}", e))?;
        let pd = perms.as_dict_mut().map_err(|e| format!("Perms非字典: {}", e))?;
        pd.set("DocMDP", lopdf::Object::Reference(sig_dict_id));
        return Ok(());
    }

    // 已有内联 /Perms 字典 → merge
    let mut perms_dict = {
        let cat = inc
            .new_document
            .get_object(catalog_id)
            .map_err(|e| format!("Catalog获取失败: {}", e))?;
        let dict = cat.as_dict().map_err(|e| format!("Catalog非字典: {}", e))?;
        match dict.get(b"Perms") {
            Ok(lopdf::Object::Dictionary(d)) => d.clone(),
            _ => lopdf::Dictionary::new(),
        }
    };
    perms_dict.set("DocMDP", lopdf::Object::Reference(sig_dict_id));

    let cat = inc
        .new_document
        .get_object_mut(catalog_id)
        .map_err(|e| format!("Catalog获取失败: {}", e))?;
    let dict = cat.as_dict_mut().map_err(|e| format!("Catalog非字典: {}", e))?;
    dict.set("Perms", lopdf::Object::Dictionary(perms_dict));

    web_sys::console::log_1(&format!(
        "[embed_pdf] 已登记 Catalog /Perms /DocMDP → {} 0 R（认证签名, P={}）",
        sig_dict_id.0, current_doc_mdp_perm()
    ).into());

    Ok(())
}

/// 印章嵌入元数据
struct SealEmbedMeta {
    sig_dict_id: lopdf::ObjectId,
    widget_id: lopdf::ObjectId,
    page_obj_id: lopdf::ObjectId,
    seal: PlacedSeal,
    algorithm: ses::SealAlgorithm,
}

/// 解压后的图片数据
///
/// `alpha` 有值时表示这张图带透明通道，嵌入时必须以 `/SMask` 单独输出，
/// 否则 PDF 的 DeviceRGB 图像会把 alpha 直接丢掉 —— 透明背景会被填成
/// 最后一个可见像素的颜色（早期就是因此把整块印章区域刷成实心红）。
struct ImageData {
    width: u32,
    height: u32,
    data: Vec<u8>, // RGB raw, FlateDecode 压缩
    /// 灰度 alpha 通道（1 字节/像素），已 FlateDecode 压缩
    alpha: Option<Vec<u8>>,
}

/// 构建图片 XObject 数据 (PNG → RGB raw + 可选 alpha，均 FlateDecode)
///
/// 返回 `None` 表示**无法解码这张图**（不是 PNG、调色板 PNG、16bit 等）。
/// 调用方必须据此显式处理，**不能**静默塞一张纯色兜底图 —— 那会把
/// 整个印章区域刷成一块实心颜色，用户完全看不出原本想盖什么。
fn build_image_xobject(png_data: &[u8]) -> Option<ImageData> {
    let (w, h, rgba) = crate::render::decode_png_to_rgba(png_data)?;
    // RGBA → RGB + alpha 两个平面。
    // 不做「alpha 与白底预乘」：那是把透明变成白色的旧做法，会让印章在
    // 有色背景上出现白边。这里保留真 alpha，交给 /SMask 处理。
    let n = (w as usize) * (h as usize);
    let mut rgb = Vec::with_capacity(n * 3);
    let mut alpha = Vec::with_capacity(n);
    let mut has_transparency = false;

    for i in 0..n {
        let o = i * 4;
        rgb.push(rgba[o]);
        rgb.push(rgba[o + 1]);
        rgb.push(rgba[o + 2]);
        let a = rgba[o + 3];
        if a != 255 {
            has_transparency = true;
        }
        alpha.push(a);
    }

    Some(ImageData {
        width: w,
        height: h,
        data: flate_compress(&rgb),
        alpha: if has_transparency { Some(flate_compress(&alpha)) } else { None },
    })
}

/// 印章图片解码失败的统一报错文案。
///
/// 抽出来是因为它有**两个**使用点：真正的嵌入路径（`embed_seals_to_pdf`）和
/// 落章前的预校验（`validate_seal_image`）。两处文案必须一致，否则用户会在
/// 「落章」和「嵌入」两个阶段看到两套说法，无从判断到底哪一步出了问题。
fn seal_image_decode_error(png_data: &[u8]) -> String {
    format!(
        "印章图片解码失败：仅支持 8 位非隔行的 PNG（当前数据 {} 字节，\
         魔数={}）。请改用以 PNG 格式保存的印章图片。",
        png_data.len(),
        png_data
            .iter()
            .take(4)
            .map(|b| format!("{:02X}", b))
            .collect::<String>()
    )
}

/// 落章前的**印章图片预校验**（请求 P 方案 C）
///
/// 为什么要单独做这一步：印章图片只有在真正嵌入时才会被解码，而嵌入发生在
/// 「章已经落进内存、UI 上已经画出来」之后。此时若解码失败，就会留下一个
/// 「界面上有、文件里没有、`signed` 还是 false」的**幽灵章** ——
/// 它会绕过前端按钮的禁用判断（判据是 `signed`），也能被引擎的 undo/delete
/// 删掉（判据同样是 `signed`），于是「落章即嵌入、不可撤销」的承诺全线失效。
///
/// 在 `AddSeal` 之前先解一次，解码不过就直接拒绝落章，从源头消灭幽灵章。
///
/// 返回 `Ok(())` 表示这张图可以被嵌入；`Err(原因)` 是可直接展示给用户的文案。
pub fn validate_seal_image(png_data: &[u8]) -> Result<(), String> {
    if png_data.is_empty() {
        return Err("印章图片为空：请先选择或生成一枚印章".to_string());
    }
    match build_image_xobject(png_data) {
        Some(img) => {
            if img.width == 0 || img.height == 0 {
                return Err("印章图片尺寸为 0，无法嵌入".to_string());
            }
            Ok(())
        }
        None => Err(seal_image_decode_error(png_data)),
    }
}

/// FlateDecode 压缩 (zlib)
fn flate_compress(data: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).ok();
    encoder.finish().unwrap_or_default()
}

/// FlateDecode 解压 (zlib)
fn flate_decompress(data: &[u8]) -> Option<Vec<u8>> {
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    let mut decoder = ZlibDecoder::new(data);
    let mut result = Vec::new();
    decoder.read_to_end(&mut result).ok()?;
    Some(result)
}

/// 填入 PKCS#7 签名值
///
/// 前置条件：ByteRange 已由调用方多轮重建收敛并写进字典，这里的 /Contents
/// 位置就是最终位置。`/Contents` 占位长度由 SIGNATURE_CONTENTS_SIZE 决定，
/// 写入值只要不超过它，就是**等长覆盖**，不会移动任何字节，ByteRange 依然成立。
///
/// `search_from` 是增量更新的分界点：只在新版本区间内定位，避免认出旧版本里的
/// 同名对象（多方会签时旧版本里已经有 /Sig 字典）。
fn fill_pkcs7_signatures(
    data: &mut Vec<u8>,
    seal_metas: &[SealEmbedMeta],
    search_from: usize,
) -> Result<Vec<FilledSig>, String> {
    let mut out: Vec<FilledSig> = Vec::with_capacity(seal_metas.len());

    for meta in seal_metas {
        // 1. 定位最终的 /Contents <hex> 范围
        let (hex_start, hex_end) = find_contents_hex_range(data, meta.sig_dict_id.0, search_from)
            .ok_or_else(|| format!("未找到签名字典 {} 的 /Contents", meta.sig_dict_id.0))?;

        // 2. 计算文档摘要 (ByteRange 指定的字节范围，即跳过 <...> 之间的 hex)
        let mut hash_data = Vec::with_capacity(data.len() - (hex_end - hex_start + 2));
        hash_data.extend_from_slice(&data[0..hex_start - 1]);    // Part 1 (before <)
        hash_data.extend_from_slice(&data[hex_end + 1..]);       // Part 2 (after >)

        // 3. 构建 SES 参数和 PKCS#7
        let algorithm = meta.algorithm;
        let ses_params = ses::ses_params_from_seal_info(&meta.seal.seal_info, algorithm);

        let doc_hash = match algorithm {
            ses::SealAlgorithm::Sm2 => crypto::sm3_hash(&hash_data),
            ses::SealAlgorithm::Rsa => crypto::sha256(&hash_data),
        };

        // ## 必须用 detached 版本（2026-12-23 16:00 修）
        //
        // 签名字典声明的是 `/SubFilter /adbe.pkcs7.detached`，语义为
        // 「签名值与被签内容分离」：
        //   · 被签内容 = ByteRange 指向的 PDF 原始字节
        //   · `/Contents` 只放 SignedData 骨架，**不能带 eContent**
        //   · eContentType 必须是 `id-data`(1.2.840.113549.1.7.1)
        //
        // 早先调用 `build_mock_pkcs7` 会塞入 SES_Signature 作为 eContent，
        // 且 eContentType 用的是国密 `1.2.156.10197.6.1.4.1`。
        // Acrobat / Foxit / pdfsig 读到 eContent 后会**优先拿它当被签内容**
        // 重算摘要，得到 SM3(SES_Signature) 而非 SM3(ByteRange)，
        // 与 signedAttrs.messageDigest 必然不符 → 报「签名验证失败，文档已被篡改」。
        //
        // 顺带修掉 RSA 分支的双层哈希（见 pkcs7.rs 的铁律说明）。
        let pkcs7_der = pkcs7::build_detached_pkcs7(
            algorithm,
            &doc_hash,
            ses_params.sign_time,
        );

        // 4. 将 PKCS#7 编码为十六进制并填入 /Contents
        let pkcs7_hex = hex::encode(&pkcs7_der);

        if pkcs7_hex.len() > SIGNATURE_CONTENTS_SIZE {
            // 这条报错几乎只会在「接入真实 CA 证书链 / TSA 时间戳」时出现：
            // 当前 4096 hex (2KB) 是按 Mock 证书（约 1.5KB PKCS#7）定的，
            // 真实证书链会把它撑爆。给出可直接照做的修复值。
            let need = ((pkcs7_hex.len() + 1023) / 1024) * 1024;
            return Err(format!(
                "PKCS#7 签名值过大 ({} hex chars = {} bytes), 超过预留 {} hex chars ({} bytes)。\
                 请把 src/seal.rs 的 SIGNATURE_CONTENTS_SIZE 上调到至少 {} \
                 （建议 {}）后重新编译。",
                pkcs7_hex.len(), pkcs7_hex.len() / 2,
                SIGNATURE_CONTENTS_SIZE, SIGNATURE_CONTENTS_SIZE / 2,
                need * 2, need * 2
            ));
        }

        // 等长覆盖: 只改前 N 个字符, 剩余部分保持 '0' 填充
        let pkcs7_bytes = pkcs7_hex.as_bytes();
        for (i, &byte) in pkcs7_bytes.iter().enumerate() {
            data[hex_start + i] = byte;
        }

        web_sys::console::log_1(&format!(
            "[finalize] 签名字典 {} 填充完成: Contents 范围=[{}, {}), PKCS#7={} bytes, hex={} chars",
            meta.sig_dict_id.0, hex_start, hex_end, pkcs7_der.len(), pkcs7_hex.len()
        ).into());

        // 记录本枚章的可验签信息（ByteRange 用最终收敛值，PKCS#7 用原始 DER）
        out.push(FilledSig {
            sig_dict_id: meta.sig_dict_id,
            byte_range: vec![
                0,
                (hex_start - 1) as i64,
                (hex_end + 1) as i64,
                data.len() as i64 - (hex_end + 1) as i64,
            ],
            pkcs7: pkcs7_der,
        });
    }

    Ok(out)
}

/// 一次填充的结果：供回写到 `PlacedSeal` 做验签用
struct FilledSig {
    sig_dict_id: lopdf::ObjectId,
    byte_range: Vec<i64>,
    pkcs7: Vec<u8>,
}

/// 回传给引擎的「章 → 签名信息」映射项
pub struct SealSignInfo {
    pub seal_id: usize,
    pub byte_range: Vec<i64>,
    pub pkcs7: Vec<u8>,
}

/// 判断 `pos` 处是否是某个对象号的**边界**（前面不是数字）
///
/// 对象号的字符串匹配有子串陷阱：找 `"100 0 obj"` 会命中 `"1100 0 obj"` 里的
/// 后半段，于是定位到错误对象的 /Contents。增量更新后新对象号必然大于旧对象
/// （`new_from_prev` 里 `max_id = prev.max_id`），同一个数字更容易与旧对象号的
/// 尾部撞车，因此边界校验不能省。
fn is_obj_boundary(data: &[u8], pos: usize) -> bool {
    pos == 0 || !data[pos - 1].is_ascii_digit()
}

/// 在数据中查找指定签名字典对象的 /Contents <hex> 范围
/// 返回 (hex_start, hex_end): hex_start 是第一个 hex 字符的位置, hex_end 是 > 的位置
///
/// `search_from` 是增量更新的分界点，只在 `>= search_from` 的区间里找对象定义。
/// 旧版本里可能已有同号对象或别的 /Sig 字典（多方会签时），全文件搜会认错。
///
/// 注意: lopdf 0.34 的 write_dictionary 对 String 类型不插入分隔空格,
/// 输出 /Contents<000...000> 而非 /Contents <000...000>。
/// 因此搜索必须兼容两种格式。
fn find_contents_hex_range(
    data: &[u8],
    sig_obj_id: u32,
    search_from: usize,
) -> Option<(usize, usize)> {
    let prefix = format!("{} 0 obj", sig_obj_id);
    let prefix_bytes = prefix.as_bytes();

    // 找到签名字典对象定义（限定在新版本区间内，且校验对象号左边界）
    let region_start = search_from.min(data.len());
    let region = data.get(region_start..)?;
    let mut obj_pos = None;
    for (rel, w) in region.windows(prefix_bytes.len()).enumerate() {
        if w == prefix_bytes && is_obj_boundary(data, region_start + rel) {
            obj_pos = Some(region_start + rel);
            break;
        }
    }
    let obj_pos = obj_pos?;

    // 在对象定义后找 /Contents 后跟 < (中间可能有空白)
    // lopdf 0.34 输出 /Contents< (无空格) 或 /Contents < (有空格), 都需兼容
    let search_start = obj_pos + prefix_bytes.len();
    let contents_key = b"/Contents";
    let contents_pos = data[search_start..]
        .windows(contents_key.len())
        .position(|w| w == contents_key)?;

    let after_key = search_start + contents_pos + contents_key.len();

    // 跳过空白字符 (空格/换行/回车/Tab), 找到 <
    let mut p = after_key;
    while p < data.len() && (data[p] == b' ' || data[p] == b'\n' || data[p] == b'\r' || data[p] == b'\t') {
        p += 1;
    }
    if p >= data.len() || data[p] != b'<' {
        return None;
    }

    let hex_start = p + 1; // < 之后第一个 hex 字符

    // 找到 > (hex 字符串结束)
    // 跳过所有 hex 字符 (0-9, a-f, A-F) 和可能的空白
    let mut hex_end = hex_start;
    while hex_end < data.len() {
        let b = data[hex_end];
        if b == b'>' {
            break;
        }
        if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f') || (b >= b'A' && b <= b'F')) {
            // 非法 hex 字符, 可能是空格或换行 (lopdf 可能插入空白)
            hex_end += 1;
            continue;
        }
        hex_end += 1;
    }

    if hex_end >= data.len() {
        return None;
    }

    // hex_end 现在指向 '>'
    Some((hex_start, hex_end))
}

// ============================================================
// 旧代码保留: OFD 签章嵌入 (已移至 ofd_sign.rs)
// ============================================================

/// 印章二进制数据结构 (内部用)
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SealBinaryData {
    seal_type: i32,
    code: String,
    name: String,
    company: String,
    width_mm: f64,
    height_mm: f64,
    image_data: String,
}

impl Default for SealEngine {
    fn default() -> Self { Self }
}
