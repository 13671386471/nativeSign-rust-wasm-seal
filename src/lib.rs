//! 点聚版式文档签章引擎 — Rust WASM 重构版
//!
//! 提供与原始 OFD_Plugin 兼容的 JavaScript API（98 个 `#[wasm_bindgen]` 导出）。
//!
//! ============================================================
//! 实现状态总览（2026-12-09 核对）
//! ============================================================
//!
//! 已为真实实现：
//! - engine.rs   — PDF 页数（lopdf 页树）/尺寸（MediaBox）、OFD ZIP+XML 解析、
//!                 签名域解析（x509-parser 解证书）、文本搜索、大纲（/Outlines + Outline.xml）、
//!                 命中测试、撤销重做（SealOp 命令栈）
//! - render.rs   — PDFium 位图渲染 + OFD Canvas2D 矢量渲染
//! - seal.rs     — PDF 嵌章（XObject + Form + Widget + AcroForm），两遍迭代算 ByteRange
//! - ofd_sign.rs — OFD 嵌章（Sign_N.xml / Seal.esl / SignedValue.dat）
//! - crypto.rs   — SM2/SM3/SM4（libsm）、RSA PKCS#1 v1.5 + SHA256（rsa crate）、SHA/MD5
//! - ses.rs / pkcs7.rs / der.rs — SES（GM/T 0031）与 PKCS#7 结构，真调签名算法
//! - pdf_verify.rs — 验签：摘要 + RSA PKCS#1v1.5 + 证书有效期 + 信任链
//! - trust.rs    — 信任锚（编译期 certs/trust + 运行期 AddTrustAnchor）
//! - search_ui.rs / seal_menu.rs — 查找弹框、印章右键菜单、验证/属性弹框（DOM 由 Rust 构建）
//! - sign.rs     — 云签真实 HTTP（cloud_sign_http）
//! - ukey.rs     — UKey 真实 WebSocket 请求/响应
//!
//! ============================================================
//! ⚠️ 生产部署前必须处理（P0）
//! ============================================================
//!
//! 1. 真实证书与私钥 — `ses.rs` 的 cert_der()/privkey_der() 仍指向 mock_data/*.der；
//!    SM2 默认密钥由 crypto.rs 首次调用随机生成（OnceLock），每次加载都不同。
//!    通过 `set_sign_cert(alg, cert_b64, key_b64)` 注入真实 CA 证书 + PKCS#8 私钥，
//!    或改为不持私钥、全部走云签（set_cloud_sign_url）／UKey（set_ukey_ws_url）。
//! 2. SM2 签名值验签 — `pdf_verify.rs` 目前仅对 SHA1/SHA256-RSA 做签名校验，
//!    国密容器（verify_gm）只比对 SM3 摘要，不验 SM2 签名值。
//! 3. get_ses_info 返回的 certSubject/certIssuer/certSN 仍取自 get_mock_cert_*，
//!    注入真实证书后不会反映，应改为从注入证书或所落章的 PKCS#7 解析。
//!
//! 未实现：骑缝章、关键字自动落章、手机盾、TSA/LTV/PAdES、DCS 格式转换、
//!         后台文件通道（open_file_back 等仍返回固定值）。
//! 详见 docs/feature-status.md。
//! ============================================================

mod types;
mod crypto;
mod der;
mod ses;
mod pkcs7;
mod engine;
mod seal;
mod sign;
mod ukey;
mod render;
mod utils;
mod ofd_parser;
mod ofd_sign;
mod ofd_seals;
mod font_provider;
mod font_embed;
mod search_ui;
mod seal_menu;
mod pdf_verify;
mod pdf_baseline;
mod ofd_verify;
mod trust;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use std::cell::RefCell;
use std::collections::HashMap;
use web_sys;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
// ============================================================
// 全局单例 — 引擎状态管理
// ============================================================

thread_local! {
    static ENGINE: RefCell<Option<WasmerEngine>> = RefCell::new(None);
    /// 最近一次 OFD 保存产生的锚点（`save_to` → `get_save_anchor` 之间传递）
    ///
    /// 为什么不直接让 `save_to` 返回它：`OFD_Plugin.SaveTo` 的返回契约是
    /// `"1"`（成功）/其他（失败），前端与第三方集成都按这个判。改返回值
    /// 会破坏调用方。用一个「保存后立即可读」的侧信道，双方都不用改协议。
    static SAVE_ANCHOR: RefCell<Option<crate::ofd_verify::OfdAnchor>> = RefCell::new(None);
}

/// 主引擎结构 — 包含所有子模块
struct WasmerEngine {
    doc: engine::DocumentEngine,
    sign: sign::SignEngine,
    seal: seal::SealEngine,
    render: render::RenderEngine,
    /// 当前落章参数
    current_seal_info: Option<types::SealInfo>,
    /// 印章池 (意愿认证后获取的印章列表)
    seal_pool: Vec<types::SealInfo>,
    /// 签署配置
    sign_config: types::SignConfig,
}

impl WasmerEngine {
    fn new() -> Self {
        Self {
            doc: engine::DocumentEngine::new(),
            sign: sign::SignEngine::new(),
            seal: seal::SealEngine,
            render: render::RenderEngine::new("screen"),
            current_seal_info: None,
            seal_pool: Vec::new(),
            sign_config: types::SignConfig::default(),
        }
    }
}

fn with_engine<F, R>(f: F) -> R
where
    F: FnOnce(&mut WasmerEngine) -> R,
{
    ENGINE.with(|cell| {
        let mut engine = cell.borrow_mut();
        if engine.is_none() {
            *engine = Some(WasmerEngine::new());
        }
        f(engine.as_mut().unwrap())
    })
}

/// 触发渲染刷新
fn refresh_render() {
    with_engine(|engine| {
        // 【性能关键】直接借用文档状态, 不做 clone。
        // DocState 内含整份 `raw_data`(原始 PDF 字节, 含数 MB 内嵌字体流),
        // 每次渲染前克隆一遍等于白拷一份文档, 是无谓的内存与时间开销。
        let doc_state = &engine.doc.state;
        web_sys::console::log_1(&format!("[refresh] doc_type={:?} page_count={} is_opened={}",
            doc_state.doc_type, doc_state.page_count, doc_state.is_opened).into());

        // 防御检查：未打开文档或无数据时跳过渲染
        if !doc_state.is_opened || doc_state.raw_data.is_empty() {
            web_sys::console::warn_1(&"[refresh] 文档未打开或数据为空，跳过渲染".into());
            return;
        }

        if let Err(e) = engine.render.refresh(doc_state) {
            web_sys::console::error_1(&format!("[refresh] 渲染失败: {:?}", e).into());
        }
    });
}

// ============================================================
// WASM 对外 API — 与 OFD_Plugin 接口保持兼容
// ============================================================

/// 初始化 WASM 引擎（替代 Qt WASM 的 _InitApplication）
#[wasm_bindgen]
pub fn init_application(spinner_id: &str, screen_id: &str, _status_id: &str) {
    console_error_panic_hook::set_once();

    with_engine(|engine| {
        engine.render = render::RenderEngine::new(screen_id);
        engine.doc = engine::DocumentEngine::new();
        engine.sign = sign::SignEngine::new();
    });

    // 隐藏加载指示器，显示画布
    let hide_spinner = js_sys::Function::new_no_args(&format!(
        r#"
        var s = document.getElementById('{}');
        if (s) s.style.display = 'none';
        var sc = document.getElementById('{}');
        if (sc) sc.style.display = 'block';
        "#,
        spinner_id, screen_id
    ));
    hide_spinner.call0(&JsValue::NULL).ok();
}

/// 注册事件监听器
#[wasm_bindgen]
pub fn regist_listener(event_name: &str, js_func_name: &str, _async: bool) -> Result<(), JsValue> {
    // 注册 JS 回调
    // 对应 OFD_Plugin.registListener("tool_selectpoint", "SelectPoint", true)
    // 对应 OFD_Plugin.registListener("pageindex", "PageIndex", false)

    web_sys::console::log_1(
        &format!("OFD_Plugin.registListener: {} -> {}", event_name, js_func_name).into()
    );

    Ok(())
}

// ---- 文档操作 API ----

/// 加载文件
///
/// 【性能关键】整个加载路径对同一份 PDF 只做**一次** lopdf 完整解析。
/// 原实现串行解析 4 次（签章解析 / 字体预处理 / 页面尺寸 / 文档加载），
/// 同一份含内嵌 CJK 字体流的字节被反复解析，单页文档也要多花数百毫秒。
/// 现在只解析一次，产出：
///   - 页数       → 直接交给 `DocumentEngine::load_file_with_page_count`
///   - 签章列表   → 复用同一 `&Document`
///   - 页面尺寸   → 复用同一 `&Document`
///   - 已内嵌字体名单 → 与字体预处理合并扫描
/// 之后把这份 `Document` 的所有权直接交给字体模块，由它在其上判定/替换并落盘，
/// 不再重新解析。（无需替换时它原样返回输入字节。）
#[wasm_bindgen]
pub async fn load_file(file_data: Vec<u8>, file_name: &str) -> Result<String, JsValue> {
    let result = with_engine(|engine| {
        engine.render.reset(); // 清除旧文档的渲染元素

        let is_pdf = file_name.to_lowercase().ends_with(".pdf");

        // ===== 唯一一次完整解析 =====
        let parsed = if is_pdf {
            engine::DocumentEngine::load_pdf(&file_data)
        } else {
            None
        };

        // 第一步：在原始数据上解析已有签章（预处理可能损坏 PDF 结构）
        // PDF 走 /Annots 解析（Widget+Sig / Stamp），OFD 走 Signs/Sign_N.xml 解析。
        // 两者都必须在**原始字节**上做：字体嵌入预处理会重写 PDF 结构。
        let existing_seals = if is_pdf {
            match parsed.as_ref() {
                Some(pdf) => engine::DocumentEngine::parse_signatures_from_doc(pdf),
                None => Vec::new(),
            }
        } else {
            ofd_seals::parse_builtin_seals(&file_data)
        };

        // 页面尺寸从原始字节计算并缓存：横向页/继承 MediaBox 时，
        // 预处理后的字节可能读不到 MediaBox，导致命中测试按 595×842 兜底而失效。
        let page_sizes = match parsed.as_ref() {
            Some(pdf) => engine::DocumentEngine::page_sizes_from_doc(pdf),
            None => {
                if is_pdf {
                    Vec::new()
                } else {
                    engine::DocumentEngine::compute_ofd_page_sizes(&file_data)
                }
            }
        };

        // 第二步：预处理嵌入中文字体（仅对 PDF）；把解析结果交给它复用
        let (processed, embedded_names) = if is_pdf {
            let report = match parsed {
                Some(pdf) => font_embed::preprocess_pdf_for_cjk_with_doc(pdf, &file_data),
                None => font_embed::FontEmbedReport {
                    data: file_data.to_vec(),
                    embedded_names: std::collections::HashSet::new(),
                },
            };
            (report.data, report.embedded_names)
        } else {
            (file_data.to_vec(), std::collections::HashSet::new())
        };

        // 把已内嵌字体名单交给 JS 字体提供器（供其拒绝顶替这些字体）。
        // 名单很小（几个到几十个字符串），跨边界开销可忽略。
        publish_embedded_font_names(&embedded_names);

        // 原始字节（预处理前）仅在与预处理结果不同（即真的做了字体嵌入）时保留，
        // 供文本搜索使用：搜索基于原始 PDF（体积小、原生 ToUnicode），
        // 避免每次搜索都重新解析内嵌字体后数 MB 的超大 PDF（会慢到不可用）。
        let original_for_search = if is_pdf && processed.len() != file_data.len() {
            file_data.clone()
        } else {
            Vec::new()
        };

        // 页面尺寸已在上面算出，页数可直接由它得出（PDF 一定有页面尺寸记录）
        let known_page_count = if is_pdf && !page_sizes.is_empty() {
            Some(page_sizes.len() as u32)
        } else {
            None
        };

        // 第三步：加载文件（传入已知页数，跳过内部的重复解析）
        engine.doc
            .load_file_with_page_count(processed, file_name, known_page_count)
            .map(|_| "1".to_string())
            .map_err(|e| JsValue::from_str(&e))?;
        engine.doc.state.original_data = original_for_search;
        engine.doc.state.page_sizes = page_sizes;

        // 第四步：恢复已有签章统计（覆盖预处理文件上的空结果）
        if !existing_seals.is_empty() {
            let n = existing_seals.len() as u32;
            engine.doc.state.seals = existing_seals;
            engine.doc.state.seal_count = n;
            engine.doc.state.signed_count = engine.doc.state.seals.iter()
                .filter(|s| s.signed)
                .count() as u32;
            // 记录「自带签章数」：前端据此进入只读态，引擎侧 add_seal 据此拒绝落章。
            // 注意这个值必须在这里写（而不是从 seal_count 读），因为后续撤销/删除会改动
            // seal_count，而 builtin_seal_count 要始终保持加载时的原始值。
            engine.doc.state.builtin_seal_count = n;
            web_sys::console::log_1(&format!(
                "[load_file] 文档自带 {} 枚签章（已签文件，进入只读态）", n
            ).into());
        } else {
            engine.doc.state.builtin_seal_count = 0;
        }

        Ok("1".to_string())
    });

    // 只在加载成功后才触发渲染
    match &result {
        Ok(_) => refresh_render(),
        Err(e) => {
            web_sys::console::error_1(&format!("[load_file] 加载失败，跳过渲染: {:?}", e).into());
        }
    }
    result
}

/// 文档是否已打开
#[wasm_bindgen]
pub fn is_opened() -> i32 {
    with_engine(|engine| {
        if engine.doc.is_opened() { 1 } else { 0 }
    })
}

/// 文档**自带**的签章数量（加载时从文件结构解析，不含本次会话新落的章）。
///
/// 大于 0 表示这是一份已被签署过的文件。前端据此进入只读态（禁用签章入口、
/// 顶部常驻黄色警告条），引擎侧 `add_seal` 也会拒绝落章以防绕过。
#[wasm_bindgen]
pub fn get_builtin_seal_count() -> u32 {
    with_engine(|engine| engine.doc.state.builtin_seal_count)
}

/// 获取总页数
#[wasm_bindgen]
pub async fn get_page_count() -> u32 {
    with_engine(|engine| engine.doc.get_page_count())
}

/// 获取页面宽度(单位: pt)
#[wasm_bindgen]
pub async fn get_page_width(page_index: u32) -> f64 {
    with_engine(|engine| engine.doc.get_page_width(page_index))
}

/// 获取页面高度(单位: pt)
#[wasm_bindgen]
pub async fn get_page_height(page_index: u32) -> f64 {
    with_engine(|engine| engine.doc.get_page_height(page_index))
}

/// 获取文档类型 ("pdf" / "ofd")
#[wasm_bindgen]
pub async fn get_doc_type() -> String {
    with_engine(|engine| engine.doc.get_doc_type().to_string())
}

/// 获取当前文件大小 (KB)
#[wasm_bindgen]
pub async fn get_curr_file_size() -> u64 {
    with_engine(|engine| engine.doc.get_curr_file_size())
}

/// 获取文件 MD5 值
#[wasm_bindgen]
pub async fn get_file_md5_value(param: &str) -> String {
    with_engine(|engine| {
        engine.doc.get_file_md5_value(param).unwrap_or_default()
    })
}

/// 获取文档属性
#[wasm_bindgen]
pub async fn get_doc_property(key: &str) -> String {
    with_engine(|engine| {
        engine.doc.get_doc_property(key).unwrap_or_default()
    })
}

/// 设置文档属性
#[wasm_bindgen]
pub async fn set_doc_property(key: &str, value: &str) {
    with_engine(|engine| engine.doc.set_doc_property(key, value));
}

/// 保存文档
#[wasm_bindgen]
pub async fn save_to(file_name: &str, format: &str, flags: i32) -> Result<String, JsValue> {
    with_engine(|engine| {
        // 如果有未嵌入的印章, 先嵌入到文档中
        let has_unsigned_seals = engine.doc.state.seals.iter().any(|s| !s.signed);
        if has_unsigned_seals {
            let doc_data = engine.doc.state.raw_data.clone();
            let seals = engine.doc.state.seals.clone();
            let doc_type = engine.doc.state.doc_type;

            // 为每枚印章构建 PKCS#7 签名值
            //
            let algorithm = match engine.sign_config.algorithm {
                types::Algorithm::Rsa => ses::SealAlgorithm::Rsa,
                types::Algorithm::Sm2 => ses::SealAlgorithm::Sm2,
            };
            // 注意：这里**不**置 `seal.signed = true`。`signed` 的唯一语义是
            // 「该章已经写进 raw_data 这份字节里了」，由下面的嵌入步骤成功后统一置位。
            // 若在这里就置 true，embed_seals_to_pdf 按 `!signed` 挑待嵌章时会一枚不剩，
            // 整个签章静默丢失（历史 Bug）。
            let mut signed_seals: Vec<types::PlacedSeal> = Vec::new();
            for mut seal in seals {
                if !seal.signed {
                    // ━━ 只有 PDF 需要在这里预生成签名值；OFD 在这里什么都不做 ━━
                    //
                    // OFD 的签名体系完全是另一套：`embed_seals_to_ofd` 自己会
                    // 在 ZIP 里建 `Signs/Sign_N/{Signature.xml, Seal.esl,
                    // SignedValue.dat}`，逐个文件算 SM3 写进 `References`，
                    // 并把**裸 SES_Signature**（GB/T 38540 / GM/T 0031，不是
                    // PKCS#7）写进 `SignedValue.dat`。它只读 `seal.seal_info`
                    // 与落章坐标，**从不读 `seal.signature`**。
                    //
                    // 所以这里以前那段 `build_mock_pkcs7(...)` 算出来的 PKCS#7 ——
                    // 用 `build_mock_ses_signature` 包一层再塞进 ContentInfo ——
                    // 是一份**没人接收的中间产物**，而且有两处实质危害：
                    //   1. `build_mock_ses_signature` 内部真跑了一次 SM2 签名
                    //      （含随机 k 与预计算表），纯属白烧时间；落章主链路
                    //      每枚章都要跑一遍。
                    //   2. 它给 `seal.signature` 留下一个 PKCS#7，而 OFD 产物的
                    //      真实签名值在 `SignedValue.dat` 里、结构是 SES。两者格式
                    //      不同，任何后来者（含未来的自己）顺着 `signature` 字段
                    //      去解析，都会误判成"OFD 签名是 PKCS#7"——P0-4 之前
                    //      福昕认不出签章，根因正是这个误解已经落到产物里了。
                    if matches!(doc_type, types::DocType::Pdf) {
                        // ⚠️ PDF 必须用 **detached** 版本：`/SubFilter adbe.pkcs7.detached`
                        // 的语义是签名值与被签内容分离，容器里不能带 eContent，
                        // 且 eContentType 必须是 id-data。否则验签器会拿 eContent
                        // 当被签内容算摘要，与 messageDigest 不符 → 报「已被篡改」。
                        let ses_params = ses::ses_params_from_seal_info(&seal.seal_info, algorithm);
                        let doc_hash = match algorithm {
                            ses::SealAlgorithm::Sm2 => crypto::sm3_hash(&doc_data),
                            ses::SealAlgorithm::Rsa => crypto::sha256(&doc_data),
                        };
                        seal.signature = Some(pkcs7::build_detached_pkcs7(
                            algorithm,
                            &doc_hash,
                            ses_params.sign_time,
                        ));
                    }
                }
                signed_seals.push(seal);
            }

            // 嵌入签章到文档。只传尚未嵌入的章 —— 已嵌的章若再嵌一次，
            // 会在文档里产生重复的 Widget/Sig 对象（同一枚章出现两次）。
            let pending_seals: Vec<types::PlacedSeal> = signed_seals.iter()
                .filter(|s| !s.signed)
                .cloned()
                .collect();
            let (embedded, sig_infos) = seal::SealEngine::embed_seals_to_document(
                &doc_data, &pending_seals, doc_type, algorithm
            ).map_err(|e| {
                web_sys::console::error_1(&format!("[save_to] 签章嵌入失败: {}", e).into());
                JsValue::from_str(&e)
            })?;

            // 嵌入成功后，这些章才算真正进入文档字节，此时置 signed，
            // 并把 ByteRange / PKCS#7 回写到章上 —— 不回写的话「验证」会一直
            // 返回 available=false，必须重开文档才有值。
            for s in signed_seals.iter_mut() {
                s.signed = true;
                if let Some(info) = sig_infos.iter().find(|i| i.seal_id == s.id) {
                    s.byte_range = Some(info.byte_range.clone());
                    s.pkcs7 = Some(info.pkcs7.clone());
                }
            }

            // 更新文档数据
            engine.doc.state.raw_data = embedded.clone();
            engine.doc.state.seals = signed_seals;
            engine.doc.state.signed_count = engine.doc.state.seals.iter()
                .filter(|s| s.signed).count() as u32;

            web_sys::console::log_1(&format!(
                "[save_to] 签章嵌入完成, 文档大小: {} bytes",
                engine.doc.state.raw_data.len()
            ).into());
        }

        // ━━ 封口签名：每次保存都追加一条 `Type="Sign"` 的全包签名 ━━
        //
        // ## 为什么必须在保存时做（而不是落章时）
        //
        // 落章签名为了「允许后续继续加签」，`References` 按 `GB/T 33190` 18.1
        // 刻意排除了三类「后续必追加」的文件（`Annotations.xml` /
        // `Pages/**/Annotation.xml` / `DocumentRes.xml`）。代价是「把章挪个位置」
        // 这类篡改靠摘要查不出来。
        //
        // 保存是最后一个改动点，此后再无内容变更，正好补上这个缺口：
        // 对**全包**做一次签名，把之前排除的文件也纳入保护。
        // 顺序上必须在落章嵌入**之后**，否则封口签名立刻失效。
        //
        // 用户拍板「每次保存都封口」，所以这里不看有没有新章 ——
        // 反复保存会产生多条封口签名，这是预期行为（与 PDF 多次签署同理）。
        if matches!(engine.doc.state.doc_type, types::DocType::Ofd) {
            let algorithm = match engine.sign_config.algorithm {
                types::Algorithm::Rsa => ses::SealAlgorithm::Rsa,
                types::Algorithm::Sm2 => ses::SealAlgorithm::Sm2,
            };
            let before_len = engine.doc.state.raw_data.len();
            match ofd_sign::seal_ofd_on_save_with_anchor(&engine.doc.state.raw_data, algorithm) {
                Ok((sealed, anchor)) => {
                    let after_len = sealed.len();
                    engine.doc.state.raw_data = sealed;
                    // 锚点必须留到这一轮 `save_to` 的返回值之后才可读，
                    // 业务侧（OpenSign）需要把它存到数据库/邮件/时间戳服务。
                    // 存进 thread_local 而不是塞进返回值，是因为 `save_to`
                    // 的返回契约是 `"1"`（OFD_Plugin 协议），不能改。
                    SAVE_ANCHOR.with(|a| *a.borrow_mut() = Some(anchor));
                    web_sys::console::log_1(&format!(
                        "[save_to] OFD 封口签名完成, {} → {} bytes",
                        before_len, after_len
                    ).into());
                }
                Err(e) => {
                    // ## 封口失败**不能**静默
                    //
                    // 落章本身是成功的，只是补的那层保护没加上。静默吞掉会让
                    // 用户以为「已完整签名」，实际仍是被排除三类文件的旧状态。
                    // 这里向上抛错 —— `save_to` 的调用方（前端 doSave）会提示，
                    // 用户能明确知道这一轮封口没成。
                    web_sys::console::error_1(
                        &format!("[save_to] OFD 封口签名失败: {}", e).into()
                    );
                    return Err(JsValue::from_str(&format!("OFD 封口签名失败: {}", e)));
                }
            }
        }

        engine.doc.save_to(file_name, format, flags)
            .map_err(|e| JsValue::from_str(&e))
    })
}

/// 关闭文档
#[wasm_bindgen]
pub async fn close_doc(flags: i32) {
    with_engine(|engine| engine.doc.close_doc(flags));
}

// ============================================================
// 外部锚定（封口签名的最后一道防线）
// ============================================================

/// 取「最近一次保存」产生的锚点（JSON）
///
/// # 为什么需要这个东西
///
/// 封口签名有个无法自救的弱点：**它可以被整条剥离**。删掉
/// `Signs/Sign_2/` 目录与 `Signatures.xml` 里对应的一行，剩下的签名全部
/// 照常通过 —— 验签器看不出「这里曾经有过一条封口」。签名无法证明自己
/// 存在过，只有文档之外的记录能。
///
/// 所以签发方必须在保存后把这份锚点**递到文档之外**（数据库 / 邮件 /
/// 时间戳服务）。审计时用 `verify_against_anchor` 拿它比对当前文件，
/// 一旦签名条目被删减就会露出来。
///
/// # 返回
/// 成功返回锚点 JSON（字段见 `ofd_verify::OfdAnchor`）；
/// 本次会话没保存过 OFD 则返回 `{"error": "..."}`。
///
/// # 业务侧该怎么用
/// ```js
/// await p.SaveTo(name, 'ofd', 0);
/// const anchor = await p.GetSaveAnchor();   // 存数据库/邮件
/// ```
#[wasm_bindgen]
pub fn get_save_anchor() -> String {
    SAVE_ANCHOR.with(|a| match a.borrow().as_ref() {
        Some(anchor) => anchor.to_json(),
        None => serde_json::json!({
            "error": "本次会话尚未保存过 OFD 文档，没有可用锚点"
        })
        .to_string(),
    })
}

/// 用外部锚点校验**当前已加载**的文档
///
/// # 参数
/// - `anchor_json`: 签发时 `get_save_anchor()` 拿到的 JSON 原文
///
/// # 返回
/// `{ ok, mismatches:[...], note, actual:{...} }`
///
/// | `mismatches` 含 | 含义 |
/// |---|---|
/// | `sign_set_sm3` / `max_sign_id` | 签名条目被增删（**封口可能被剥离**） |
/// | `closure_count` | 封口签名数量减少 |
/// | `package_sm3` | 文件字节变了（另存/改内容） |
///
/// # 判定口径要注意的地方
///
/// `package_sm3` 对**合法重存**极其敏感 —— 任何工具另存一次（哪怕只改
/// ZIP 里的时间戳）字节就变。它只适合回答「是不是我签发的那一份文件」，
/// 日常审计应以 `sign_set_sm3` + `max_sign_id` 为主。
#[wasm_bindgen]
pub fn verify_against_anchor(anchor_json: &str) -> String {
    let expected = crate::ofd_verify::OfdAnchor::from_json(anchor_json);
    with_engine(|engine| {
        if !matches!(engine.doc.state.doc_type, types::DocType::Ofd) {
            return serde_json::json!({
                "ok": false,
                "mismatches": ["file"],
                "note": "当前文档不是 OFD，锚定校验不适用",
            })
            .to_string();
        }
        let data = &engine.doc.state.raw_data;
        if data.is_empty() {
            return serde_json::json!({
                "ok": false,
                "mismatches": ["file"],
                "note": "文档字节为空，无法计算锚点",
            })
            .to_string();
        }
        crate::ofd_verify::verify_against_anchor(data, &expected).to_json()
    })
}

/// 只查「有没有封口签名」（轻量，不验 SM2）
///
/// 给列表页/批量审计用：只想知道「保存后是否已封口」时，不必为此
/// 跑一遍全包 SM3 + SM2（那在 wasm 里是几百毫秒级的开销）。
#[wasm_bindgen]
pub fn get_closure_status() -> String {
    with_engine(|engine| {
        if !matches!(engine.doc.state.doc_type, types::DocType::Ofd) {
            return serde_json::json!({
                "applicable": false,
                "note": "仅 OFD 有封口签名概念",
            })
            .to_string();
        }
        let files = match crate::ofd_verify::unzip_package(&engine.doc.state.raw_data) {
            Ok(f) => f,
            Err(e) => {
                return serde_json::json!({
                    "applicable": true,
                    "error": format!("包解析失败: {}", e),
                })
                .to_string()
            }
        };
        let c = crate::ofd_verify::check_closure(&files);
        serde_json::json!({
            "applicable": true,
            "present": c.present,
            "id": c.id,
            "total_signatures": c.total,
            "closure_sign_count": c.sign_type_count,
            "note": c.note,
        })
        .to_string()
    })
}

/// 获取已签章数量
#[wasm_bindgen]
pub async fn get_signatures_count(seal_type: &str) -> u32 {
    with_engine(|engine| engine.doc.get_signatures_count(seal_type))
}

/// 获取所有签章信息 (JSON 数组)
/// 返回包含每枚印章的位置、名称、大小、签名状态等信息的 JSON 字符串
#[wasm_bindgen]
pub async fn get_seal_info_json() -> String {
    with_engine(|engine| engine.doc.get_seal_info_json())
}

/// 签章命中测试
/// 输入为 canvas 的 CSS 显示尺寸与点击坐标（相对 canvas 左上角），
/// 命中时返回签章信息 JSON（含 css_x/css_y/css_w/css_h 用于前端绘制选框），未命中返回 null。
#[wasm_bindgen]
pub fn hit_test_seal(page: i32, canvas_w: f64, canvas_h: f64, x: f64, y: f64) -> Option<String> {
    if page < 0 {
        return None;
    }
    with_engine(|engine| engine.doc.hit_test_seal(page as u32, canvas_w, canvas_h, x, y))
}

/// 选中命中的签章：更新引擎内选中状态并重绘（选中框由渲染层画进 canvas）。
/// 命中返回签章 JSON，未命中则清除选中并返回 null。
#[wasm_bindgen]
pub fn select_seal_at(page: i32, canvas_w: f64, canvas_h: f64, x: f64, y: f64) -> Option<String> {
    if page < 0 {
        return None;
    }
    let r = with_engine(|engine| engine.doc.select_seal_at(page as u32, canvas_w, canvas_h, x, y));
    refresh_render();
    r
}

/// 清除当前印章选中状态并重绘（移除 canvas 上的选中框）
#[wasm_bindgen]
pub fn clear_seal_selection() {
    with_engine(|engine| engine.doc.clear_seal_selection());
    refresh_render();
}

/// 右键签章：引擎命中并选中，命中后在 Rust 层弹出"验证/属性"右键菜单。
/// 前端只传 canvas CSS 尺寸、canvas 内相对坐标和视口坐标；命中返回 true。
#[wasm_bindgen]
pub fn show_seal_context_menu(
    page: i32,
    canvas_w: f64,
    canvas_h: f64,
    x: f64,
    y: f64,
    client_x: f64,
    client_y: f64,
) -> bool {
    if page < 0 {
        seal_menu::hide();
        return false;
    }
    let hit = with_engine(|e| e.doc.select_seal_at(page as u32, canvas_w, canvas_h, x, y));
    refresh_render();
    match hit {
        Some(json) => {
            // 命中后立即做真实验签，把结果并入菜单上下文
            let mut ctx: serde_json::Value =
                serde_json::from_str(&json).unwrap_or_else(|_| serde_json::json!({}));
            if !ctx.is_object() {
                ctx = serde_json::json!({});
            }
            let vr = with_engine(|e| e.doc.verify_seal_at(page as u32, canvas_w, canvas_h, x, y));
            ctx["verify"] = serde_json::from_str(&vr).unwrap_or(serde_json::Value::Null);
            let _ = seal_menu::show(&ctx.to_string(), client_x, client_y);
            true
        }
        None => {
            seal_menu::hide();
            false
        }
    }
}

/// 隐藏签章右键菜单
#[wasm_bindgen]
pub fn hide_seal_context_menu() {
    seal_menu::hide();
}

/// 添加信任锚（Base64 DER 或 PEM），支持 CA 根或指定叶子证书
#[wasm_bindgen]
pub fn add_trust_anchor(base64_or_pem: &str) -> bool {
    trust::add_base64(base64_or_pem)
}

/// 清空运行时信任锚（编译期内置的也会被清掉）
#[wasm_bindgen]
pub fn clear_trust_anchors() {
    trust::clear();
}

/// 列出当前信任锚（JSON）
#[wasm_bindgen]
pub fn list_trust_anchors() -> String {
    trust::list_json()
}

/// 获取下一页注释节点
#[wasm_bindgen]
pub async fn get_next_note(node_type: &str, index: i32, param: &str) -> Option<String> {
    with_engine(|engine| engine.doc.get_next_note(node_type, index, param))
}

/// 删除指定印章
#[wasm_bindgen]
pub async fn delete_note(note_id: &str) -> i32 {
    with_engine(|engine| match engine.doc.delete_note(note_id) {
        Ok(v) => v,
        Err(e) => {
            // 保留拒绝原因：方案 A 下「已嵌入签名的章不可删除」会走到这里。
            // 对外仍按 OFD_Plugin 契约返回 -1（不抛异常，避免打断调用方），
            // 但把原因打到控制台，便于排查「为什么点了没反应」。
            web_sys::console::warn_1(&format!("[delete_note] 拒绝: {}", e).into());
            -1
        }
    })
}

/// 按印章 id 删除 —— 供右键菜单与前端「删除」入口使用。
/// 与 `delete_note` 的区别：后者参数是数组下标，本函数按印章自身 id 定位，
/// 在经历过删除/撤销导致下标错位时仍能删对。
#[wasm_bindgen]
pub async fn delete_seal_by_id(id: i32) -> i32 {
    let r = with_engine(|engine| match engine.doc.delete_seal_by_id(id as i64) {
        Ok(v) => v,
        Err(e) => {
            web_sys::console::warn_1(&format!("[delete_seal_by_id] 拒绝: {}", e).into());
            -1
        }
    });
    if r > 0 {
        refresh_render();
    }
    r
}

// ---- 印章操作 API ----

/// 创建印章数据
#[wasm_bindgen]
pub async fn get_create_seal(
    image_data: &str,
    seal_type: i32,
    code: &str,
    name: &str,
    company: &str,
    width: f64,
    height: f64,
) -> String {
    seal::SealEngine::create_seal(image_data, seal_type, code, name, company, width, height)
        .unwrap_or_default()
}

/// 添加印章到文档
#[wasm_bindgen]
pub async fn add_seal(c_pages: &str, _reserved: &str, _mode: &str) -> i32 {
    // 防绕过守卫：已签章文档禁止再次落章。
    // 前端会禁用签章按钮，但控制台仍可直接调 AddSeal，所以必须在引擎侧再拦一道。
    let blocked = with_engine(|engine| engine.doc.state.builtin_seal_count > 0);
    if blocked {
        web_sys::console::error_1(
            &"[add_seal] 文档自带签章，已拒绝再次落章".into()
        );
        return -2;
    }

    let result = with_engine(|engine| {
        if let Some(seal_info) = &engine.current_seal_info {
            let sign_data = seal_info.sign_data.as_deref().unwrap_or("");
            let page_sizes = engine.doc.state.page_sizes.clone();
            let mut seals = std::mem::take(&mut engine.doc.state.seals);
            let result = seal::SealEngine::add_seal(&mut seals, c_pages, sign_data, seal_info, &page_sizes);
            engine.doc.state.seals = seals;

            match result {
                Ok(count) => {
                    engine.doc.state.seal_count = count as u32;

                    // 记录撤销操作 (新增的印章)
                    if count > 0 {
                        let idx = (count - 1) as usize;
                        if let Some(seal) = engine.doc.state.seals.get(idx).cloned() {
                            engine.doc.record_add(idx, seal);
                        }
                    }

                    // 准备签名数据 — 存储文档数据和印章信息到 SignEngine
                    let doc_data = engine.doc.state.raw_data.clone();
                    let last_seal = engine.doc.state.seals.last().cloned();
                    if let Some(seal) = last_seal {
                        engine.sign.prepare_for_signing(doc_data, seal.seal_info.clone());
                    }

                    web_sys::console::log_1(&format!(
                        "[add_seal] 印章已添加, 总数={}, 页码={}, 位置=({:.1},{:.1})",
                        count,
                        engine.doc.state.seals.last().map(|s| s.page_index).unwrap_or(0),
                        engine.doc.state.seals.last().map(|s| s.x).unwrap_or(0.0),
                        engine.doc.state.seals.last().map(|s| s.y).unwrap_or(0.0),
                    ).into());

                    count as i32
                }
                Err(e) => {
                    web_sys::console::error_1(&format!("[add_seal] 印章添加失败: {}", e).into());
                    -1
                }
            }
        } else {
            web_sys::console::error_1(&"[add_seal] current_seal_info 未设置".into());
            -1
        }
    });
    // 触发重绘以显示新添加的印章
    refresh_render();
    result
}

/// 获取最后添加的印章
#[wasm_bindgen]
pub async fn get_last_seal() -> Option<String> {
    with_engine(|engine| {
        seal::SealEngine::get_last_seal(&engine.doc.state.seals)
    })
}

// ---- 签名操作 API ----

/// 获取 RSA 签名哈希数据
#[wasm_bindgen]
pub async fn get_sign_sha_data() -> Option<String> {
    with_engine(|engine| engine.sign.get_sign_sha_data().ok())
}

/// 获取扩展值（签名相关）
#[wasm_bindgen]
pub async fn get_value_ex(key: &str, l_type: i32, _reserved1: &str, _reserved2: i32, _reserved3: &str) -> Option<String> {
    with_engine(|engine| engine.sign.get_value_ex(key, l_type).ok())
}

/// 设置扩展值（签名合成）
#[wasm_bindgen]
pub async fn set_value_ex(key: &str, l_type: i32, reserved: i32, signdata: &str) -> i32 {
    with_engine(|engine| {
        engine.sign.set_value_ex(key, l_type, reserved, signdata)
            .unwrap_or(0)
    })
}

/// 获取内部错误码
#[wasm_bindgen]
pub async fn get_re_value() -> i32 {
    with_engine(|engine| engine.sign.get_re_value())
}

/// 获取错误信息
#[wasm_bindgen]
pub async fn get_error_string(code: &str) -> String {
    with_engine(|engine| engine.sign.get_error_string(code))
}

/// 重新加载文档显示
#[wasm_bindgen]
pub async fn repload_doc_data(action: &str) -> Result<(), JsValue> {
    with_engine(|engine| {
        engine.sign.reload_doc_data(action)
            .map_err(|e| JsValue::from_str(&e))
    })
}

// ---- 全局配置 API ----

/// 设置全局值
#[wasm_bindgen]
pub async fn set_value(key: &str, value: &str) {
    with_engine(|engine| {
        engine.sign.set_value(key, value);

        // 同时处理渲染相关设置
        match key {
            "ADD_FORCETYPE_VALUE4" => {
                if let Ok(v) = value.parse::<i32>() {
                    engine.render.set_show_def_menu(v);
                }
            }
            _ => {}
        }
    });
}

/// 获取全局值
#[wasm_bindgen]
pub async fn get_value(key: &str) -> Option<String> {
    with_engine(|engine| engine.sign.get_value(key))
}

/// 设置印章模式
#[wasm_bindgen]
pub async fn set_seal_mode(mode: i32) {
    with_engine(|engine| engine.sign.set_seal_mode(mode));
}

/// 设置单文件模式
#[wasm_bindgen]
pub async fn set_single_mode(enabled: bool) {
    with_engine(|engine| engine.sign.set_single_mode(enabled));
}

// ---- UKey 操作 API ----

/// 设置 UKey WebSocket 代理地址 (REPLACE_WITH_REAL_UKEY_PROXY 接入点)
#[wasm_bindgen]
pub fn set_ukey_ws_url(url: &str) {
    ukey::set_ukey_ws_url(url);
}

/// 建立 UKey WebSocket 连接
#[wasm_bindgen]
pub fn open_ukey_ws() -> Result<(), JsValue> {
    ukey::open_ukey_ws().map_err(|e| JsValue::from_str(&e))
}

/// 关闭 UKey WebSocket 连接
#[wasm_bindgen]
pub fn close_ukey_ws() {
    ukey::close_ukey_ws();
}

/// 获取 UKey 设备信息
#[wasm_bindgen]
pub async fn get_ukey_info(param: i32) -> String {
    ukey::get_ukey_info(param).await.unwrap_or_default()
}

/// 验证 UKey PIN 码
#[wasm_bindgen]
pub async fn verify_pin(pin_code: &str) -> String {
    ukey::verify_pin(pin_code)
        .await
        .unwrap_or_else(|e| format!(r#"{{"status":-1,"errmsg":"{}"}}"#, e))
}

/// 获取 UKey 印章列表 (base64 JSON)
#[wasm_bindgen]
pub async fn get_seal_list_json() -> String {
    ukey::get_seal_list_json().await.unwrap_or_default()
}

/// 获取 UKey 印章图像
#[wasm_bindgen]
pub async fn get_seal_image(dev_id: &str, seal_id: &str) -> String {
    ukey::get_seal_image(dev_id, seal_id).await.unwrap_or_default()
}

/// 获取 UKey 印章数据
#[wasm_bindgen]
pub async fn get_seal_data(dev_id: &str, seal_id: &str) -> String {
    ukey::get_seal_data(dev_id, seal_id).await.unwrap_or_default()
}

/// UKey 硬件签名
#[wasm_bindgen]
pub async fn sign_data(data: &str, pin_code: &str) -> String {
    ukey::sign_data(data, pin_code)
        .await
        .unwrap_or_else(|e| format!("error:{}", e))
}

// ---- 渲染操作 API ----

/// 设置页面模式
#[wasm_bindgen]
pub async fn set_page_mode(mode: i32, param: i32) {
    // 仅在配置真实变化时才重渲染。打开文件后 `LoadFile` 已完成一次全量渲染，
    // 前端紧接着的 `SetPageMode(1,100)` 若配置相同就无需再渲染一遍
    // （全量渲染是逐页 PDFium 位图 + putImageData，开销很大）。
    let changed = with_engine(|engine| engine.render.set_page_mode(mode, param));
    if changed {
        refresh_render();
    } else {
        web_sys::console::log_1(
            &JsValue::from_str("[render] 页面模式未变化, 跳过重复渲染"),
        );
    }
}

/// 惰性渲染：补画当前可视区附近的页面。
///
/// 打开文档时只为可视页渲染位图，其余页仅留占位 canvas 撑出滚动高度。
/// JS 在滚动/翻页/缩放后调用本函数补画。
///
/// 返回实际渲染的页数：0 表示可视区已全部画完，调用方无需再做后续同步。
#[wasm_bindgen]
pub async fn render_visible_pages() -> u32 {
    with_engine(|engine| {
        // 分别借用两个不同字段：`doc`（不可变，提供文档状态）与
        // `render`（可变，记录已绘页），Rust 的字段级借用分离允许这样做，
        // 因此无需为了绕开借用冲突而克隆整份文档字节。
        let doc_state = &engine.doc.state;
        if !doc_state.is_opened || doc_state.raw_data.is_empty() {
            return 0;
        }
        match engine.render.render_visible_pages(doc_state) {
            Ok(n) => n as u32,
            Err(e) => {
                web_sys::console::error_1(&format!("[lazy] 渲染失败: {:?}", e).into());
                0
            }
        }
    })
}

/// 设置当前页
#[wasm_bindgen]
pub async fn set_curr_page(page: u32) {
    let target_page = with_engine(|engine| {
        let max_page = engine.doc.state.page_count;
        let p = page.min(max_page.saturating_sub(1));
        engine.doc.state.current_page = p;
        engine.render.set_current_page(p, max_page);
        p
    });

    // 先告诉 JS 目标页, 再重新渲染全部页面 (渲染完成后自动滚动到该页)
    let _ = js_sys::eval(&format!(
        r#"(function(){{window.__wasm_last_page={};}})()"#,
        target_page
    ));

    refresh_render();

    // 通知 JS 页码已变更
    let _ = js_sys::eval(&format!(
        r#"(function(){{if(typeof window.PageIndex==='function')window.PageIndex(JSON.stringify({{index:{}}}),'');}})()"#,
        target_page
    ));
}

/// 获取当前页码
#[wasm_bindgen]
pub async fn get_current_page() -> u32 {
    with_engine(|engine| engine.render.get_current_page())
}

/// 获取当前操作模式
#[wasm_bindgen]
pub async fn get_curr_action() -> i32 {
    // 0=手型, 2=文本选择, 等
    0
}

/// 设置当前操作模式
#[wasm_bindgen]
pub async fn set_curr_action(action: i32) {
    // 设置工具模式
    web_sys::console::log_1(&format!("SetCurrAction: {}", action).into());
}

/// 执行预定义按钮操作
#[wasm_bindgen]
pub async fn perform_click(action: &str) {
    let needs_refresh = with_engine(|engine| {
        let max_page = engine.doc.state.page_count;
        match action {
            "view_zoomin" => { engine.render.zoom_in(); true }
            "view_zoomout" => { engine.render.zoom_out(); true }
            "view_pagedown" => {
                engine.render.next_page(max_page);
                engine.doc.state.current_page = engine.render.get_current_page();
                let page = engine.render.get_current_page();
                // 通知 JS 丝滑滚动到目标页 (不重新渲染全部页面)
                let _ = js_sys::eval(&format!(
                    r#"(function(){{if(typeof window.__wasm_scroll_to_page==='function')window.__wasm_scroll_to_page({});}})()"#,
                    page
                ));
                let _ = js_sys::eval(&format!(
                    r#"(function(){{if(typeof window.PageIndex==='function')window.PageIndex(JSON.stringify({{index:{}}}),'');}})()"#,
                    page
                ));
                false // 不需要重新渲染,只需滚动
            }
            "view_pageup" => {
                engine.render.prev_page();
                engine.doc.state.current_page = engine.render.get_current_page();
                let page = engine.render.get_current_page();
                let _ = js_sys::eval(&format!(
                    r#"(function(){{if(typeof window.__wasm_scroll_to_page==='function')window.__wasm_scroll_to_page({});}})()"#,
                    page
                ));
                let _ = js_sys::eval(&format!(
                    r#"(function(){{if(typeof window.PageIndex==='function')window.PageIndex(JSON.stringify({{index:{}}}),'');}})()"#,
                    page
                ));
                false
            }
            "navigator" | "view_navigation_outline" => false,
            "doc_antipage" => false, // 左旋
            "doc_clockpage" => false, // 右旋
            _ => false
        }
    });
    if needs_refresh {
        refresh_render();
    }
}

/// 显示文件选择对话框
///
/// 通过 JS 创建隐藏的 `<input type="file">` 并触发点击, 用户在浏览器原生文件选择器中
/// 选好后, Promise 解析为所选文件名 (含扩展名)。取消选择则解析为 None。
/// `_filter` 可传如 ".pdf,.ofd" 作为 accept 过滤。
#[wasm_bindgen]
pub async fn show_dialog(_mode: i32, _title: &str, _default_path: &str, _filter: &str) -> Option<String> {
    let p = js_sys::Promise::new(&mut |resolve, reject| {
        let resolve = resolve.clone();
        let reject = reject.clone();

        let document = match web_sys::window().and_then(|w| w.document()) {
            Some(d) => d,
            None => {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("no document"));
                return;
            }
        };
        let input = match document.create_element("input") {
            Ok(el) => match el.dyn_into::<web_sys::HtmlInputElement>() {
                Ok(i) => i,
                Err(_) => {
                    let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("input cast failed"));
                    return;
                }
            },
            Err(_) => {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("input create failed"));
                return;
            }
        };
        input.set_type("file");
        if !_filter.is_empty() {
            input.set_accept(_filter);
        }

        let input_for_closure = input.clone();
        let onchange = wasm_bindgen::closure::Closure::wrap(Box::new(move || {
            let name = input_for_closure
                .files()
                .and_then(|files| {
                    if files.length() > 0 {
                        files.get(0).map(|f| f.name())
                    } else {
                        None
                    }
                });
            match name {
                Some(n) => {
                    let _ = resolve.call1(&JsValue::NULL, &JsValue::from_str(&n));
                }
                None => {
                    let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("cancelled"));
                }
            }
        }) as Box<dyn FnMut()>);
        input.set_onchange(Some(onchange.as_ref().unchecked_ref()));
        onchange.forget(); // 一次性对话框, 保留闭包

        // 隐藏并挂到 body 上再触发点击
        let _ = input.set_attribute("style", "display:none");
        if let Some(body) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.body())
        {
            let _ = body.append_child(&input);
        }
        let _ = input.click();
    });

    match wasm_bindgen_futures::JsFuture::from(p).await {
        Ok(v) => v.as_string(),
        Err(_) => None,
    }
}

/// 关闭弹出菜单
#[wasm_bindgen]
pub fn close_popup_menu() {
    // 关闭右键菜单
}

/// 搜索文本
///
/// 在文档全文中检索关键词, 返回 JSON:
/// {"found":bool,"query":str,"total":u32,"matches":[{"page":u32,"count":u32,"snippet":str}]}
/// flags 第 0 位置 1 表示区分大小写。PDF 用 lopdf 真实文本抽取, OFD 遍历解析文本对象。
#[wasm_bindgen]
pub async fn search_text(text: &str, flags: i32, _options: i32) -> String {
    with_engine(|engine| engine.doc.search_text(text, flags))
}

/// 打开"查找"弹框：弹框、输入框、全部标记/上一个/下一个按钮均由 Rust 层构建与管理。
#[wasm_bindgen]
pub fn show_search_dialog() -> Result<(), JsValue> {
    search_ui::show()
}

/// 执行搜索并按需标记全部命中；返回 (命中数, 当前命中页)
pub(crate) fn search_run(query: &str, show_all: bool) -> (usize, Option<u32>) {
    let (n, page) = with_engine(|e| {
        let n = e.doc.search_compute(query);
        if show_all {
            e.doc.search_show_all();
        }
        let page = e.doc.state.search_current.and_then(|h| {
            e.doc
                .state
                .search_matches
                .iter()
                .find(|m| m.hit as usize == h)
                .map(|m| m.page_index)
        });
        (n, page)
    });
    refresh_render();
    if let Some(p) = page {
        scroll_to_page_element(p);
    }
    (n, page)
}

/// 上一个/下一个命中；若查询词变化则先重新计算。返回 (命中数, 当前索引, 当前页)
pub(crate) fn search_step(forward: bool, query: &str) -> (usize, Option<usize>, Option<u32>) {
    let (n, cur, page) = with_engine(|e| {
        if e.doc.state.search_query != query.trim() {
            e.doc.search_compute(query);
        }
        let page = if forward { e.doc.search_next() } else { e.doc.search_prev() };
        (e.doc.state.search_hit_count, e.doc.state.search_current, page)
    });
    refresh_render();
    if let Some(p) = page {
        scroll_to_page_element(p);
    }
    (n, cur, page)
}

/// 清除搜索状态（移除所有标记）
pub(crate) fn search_clear() {
    with_engine(|e| e.doc.clear_search());
    refresh_render();
}

/// 滚动到指定页 canvas
pub(crate) fn scroll_to_page_element(page_idx: u32) {
    if let Some(win) = web_sys::window() {
        if let Some(doc) = win.document() {
            let id = format!("__pg_screen_p{}", page_idx);
            if let Some(el) = doc.get_element_by_id(&id) {
                if let Ok(he) = el.dyn_into::<web_sys::HtmlElement>() {
                    let _ = he.scroll_into_view_with_bool(true);
                }
            }
        }
    }
}

/// 设置 JS 环境变量
#[wasm_bindgen]
pub fn set_js_env(env: i32) {
    with_engine(|engine| engine.render.set_js_env(env));
}

/// 设置工具栏显示
#[wasm_bindgen]
pub fn set_show_tool_bar(show: i32) {
    with_engine(|engine| engine.render.set_show_toolbar(show));
}

/// 设置右键菜单显示
#[wasm_bindgen]
pub fn set_show_def_menu(show: i32) {
    with_engine(|engine| engine.render.set_show_def_menu(show));
}

// ---- 印章选择器 API ----

/// 设置落章光标（印章图像作为鼠标光标）
/// 对应 OFD_Plugin.SelectPoint(sealImage)
///
/// **连续落章**：左键每点一次落一枚章，落章模式**保持**，直到右键才结束。
/// 结束的判定放在 contextmenu 上，因此这里挂的是常驻监听（不是 once），
/// 每次点击都会先 ExitSelectPoint 的老逻辑是错误的（那样只能落一枚）。
///
/// # 印章跟手（跟随鼠标的半透明印章预览）
///
/// 进入落章模式后，印章图片以 `opacity:.7` 跟着鼠标走，用户能看清落点再点。
/// 没有它，用户只能盲点，而落章是**落即嵌入、不可撤销**的，点偏了只能重来。
///
/// > 名字叫「印章跟手」而不是「幽灵章」：项目里「幽灵章」已被两处占用 ——
/// > ① `AddSeal` 成功但嵌入失败的脏状态（见 `rollback_unembedded_seals`）；
/// > ② OFD 封口签名缺 `Type` 被误读成落章而凭空画出的章。同一个词三个含义，
/// > 翻笔记时极易搞混，所以这里一律用「印章跟手」。
///
/// ## 为什么放在 Rust 侧而不是 `index.html`
///
/// 不是因为性能 —— WASM 改 DOM 也是走 `eval` 注入 JS，两者跑的都是浏览器
/// JS 引擎，速度完全一样。理由是**防偏**：
///
/// 1. **尺寸唯一来源**：`SEAL_W` / `SEAL_H` 是 `seal.rs` 的模块级常量，
///    这里由 `format` 注入 JS，JS 一个数值都不硬编码。放前端就得多写一份
///    120 —— 将来改尺寸，跟手的章还停在旧值，预览位置与落章位置就会差一截。
/// 2. **夹取规则同源**：靠页边落章时 `compute_seal_rect` 会把章顶回页内，
///    JS 侧内联了同一套 clamp。跟手的章不做夹取的话会画到页外去。
/// 3. **生命周期同步**：跟手的起停绑死在 `select_point` / `exit_select_point`，
///    不依赖前端记得调清理函数。右键 / Esc / 取消按钮 / 落章失败四条退出路径
///    最终都走到 `exit_select_point`，不会漏。
///
/// ## 顺带修正：`__wasm_current_page` 改为鼠标实际命中的页
///
/// 原来这个变量由 `index.html` 的滚动同步维护，但**落章模式下滚动同步被跳过**
/// （`if (S.selecting) return`），所以落章时它可能停在旧页。于是用户在
/// 第 3 页点，`SelectPoint` 却按第 1 页找 canvas，坐标换算成负值后被 clamp 到 0，
/// 章落在第 1 页左上角。这里在 mousemove 命中 canvas 时直接写回真实页码。
#[wasm_bindgen]
pub async fn select_point(seal_image: &str) {
    let _cursor_url = seal::SealEngine::prepare_seal_cursor(seal_image);

    // 页尺寸（pt）与印章尺寸必须**从 Rust 取**，不能在 JS 里写死。
    // 页尺寸用 JSON 传过去，JS 侧按 canvas 显示宽 / page_w 算缩放比。
    let (sizes_json, seal_w, seal_h) = with_engine(|engine| {
        let _ = engine.render.set_pointer_events(true);
        (
            serde_json::to_string(&engine.doc.state.page_sizes)
                .unwrap_or_else(|_| "[]".to_string()),
            seal::SEAL_W,
            seal::SEAL_H,
        )
    });

    // 印章图片是 dataUrl，含 / + = 等字符，必须走 JSON 转义才能安全嵌进 JS 字面量
    let seal_img_json = serde_json::to_string(seal_image).unwrap_or_else(|_| "\"\"".to_string());

    // 挂两路监听：
    //   click       —— 继续落章，不退出模式
    //   contextmenu —— 结束落章模式（右键），清理监听并恢复光标
    //   mousemove   —— 印章跟手（rAF 节流）
    //
    // ⚠️ 这段 JS 用 `__XXX__` 占位符而不是 `format!`：raw string 里全是 `{}`，
    //    走 format! 要把每个花括号都写成 `{{}}`，可读性会烂掉。
    let js = r#"
    (function() {
        var screen = document.getElementById('screen');
        if (!screen) return;

        // 清理上一轮的监听（重复进入落章模式时必须先移除，否则会重复落章）
        if (window.__wasm_select_point_handler) {
            screen.removeEventListener('click', window.__wasm_select_point_handler);
            window.__wasm_select_point_handler = null;
        }
        if (window.__wasm_select_point_cancel) {
            screen.removeEventListener('contextmenu', window.__wasm_select_point_cancel);
            window.__wasm_select_point_cancel = null;
        }
        if (window.__wasm_follow_handler) {
            screen.removeEventListener('mousemove', window.__wasm_follow_handler);
            window.__wasm_follow_handler = null;
        }
        if (window.__wasm_follow_leave) {
            screen.removeEventListener('mouseleave', window.__wasm_follow_leave);
            window.removeEventListener('blur', window.__wasm_follow_leave);
            window.__wasm_follow_leave = null;
        }
        if (window.__wasm_follow_invalidate) {
            window.removeEventListener('resize', window.__wasm_follow_invalidate);
            window.__wasm_follow_invalidate = null;
        }

        // 左键：落一枚章后**留在**落章模式，可继续点
        window.__wasm_select_point_handler = function(e) {
            if (e.button !== undefined && e.button !== 0) return;
            var rect = screen.getBoundingClientRect();
            var x = e.clientX - rect.left;
            var y = e.clientY - rect.top;
            if (typeof window.SelectPoint === 'function') {
                window.SelectPoint(JSON.stringify({left: x, top: y, pageindex: (window.__wasm_current_page || 0)}), '');
            }
        };
        screen.addEventListener('click', window.__wasm_select_point_handler);

        // 右键：结束落章。
        // 注意：Esc 的兜底由前端 index.html 的全局 keydown 处理（那里本来就有
        // `if (S.selecting) cancelPick()`），此处不再重复挂，避免两处同时触发。
        window.__wasm_select_point_cancel = function(e) {
            if (e && e.type === 'contextmenu') e.preventDefault();
            if (e && e.stopPropagation) e.stopPropagation();
            if (typeof window.ExitSelectPoint === 'function') {
                window.ExitSelectPoint();
            }
        };
        screen.addEventListener('contextmenu', window.__wasm_select_point_cancel);

        screen.style.cursor = 'crosshair';

        // 全局记一份鼠标坐标（只存两个数，不算任何东西，开销可忽略）。
        // 目的是冷启动：`select_point` 进来那一刻拿不到事件对象，只能靠这个。
        // 用命名句柄做幂等注册，重复调用不会叠加监听。
        if (!window.__wasm_mouse_tracker) {
            window.__wasm_mouse_tracker = function(e) {
                window.__wasm_last_mx = e.clientX;
                window.__wasm_last_my = e.clientY;
            };
            document.addEventListener('mousemove', window.__wasm_mouse_tracker, { passive: true });
        }

        // ============================================================
        // 印章跟手 —— 半透明印章跟随鼠标
        // ============================================================
        var SIZES = __SIZES__;        // [[w,h],...] 每页 pt 尺寸
        var SEAL_W = __SEAL_W__;      // pt，与 Rust seal::SEAL_W 同源
        var SEAL_H = __SEAL_H__;
        var SEAL_IMG = __SEAL_IMG__;  // dataUrl

        var follow = document.getElementById('sealFollow');
        if (!follow) {
            follow = document.createElement('img');
            follow.id = 'sealFollow';
            follow.className = 'seal-follow';
            follow.alt = '';
            follow.draggable = false;
            screen.appendChild(follow);
        }
        follow.src = SEAL_IMG;

        // ============================================================
        // 页矩形测量 —— 纯数学命中测试
        // ============================================================
        //
        // ⚠️ 刻意**不用** `document.elementFromPoint`。
        //    实测它会命中盖在 canvas 之上的 `#emptyState`（`.empty`）以及
        //    `#sealOverlay` 里的页角角标 `.page-flag`，而不是 canvas 本身 ——
        //    于是鼠标明明在页上，印章跟手却不显示。加一堆 closest 兜底也治不好，
        //    因为覆盖层结构随时会变。
        //
        // 改用 canvas 的 `offsetLeft/offsetTop/offsetWidth/offsetHeight`：
        //   · 这些是**布局缓存值**，读它不触发强制布局（不像 getBoundingClientRect）
        //   · 相对 `#screen`（canvas 的 offsetParent），滚动时不变
        //   · 68 页文档下每帧只是 68 次数字比较，命中测试是纯计算
        //
        // 唯一的每帧布局读取是 `screen.getBoundingClientRect()` 一次 —— 必须的，
        // 因为要把 clientX/clientY 换算到 #screen 坐标系。
        var PAGES = null;

        function measurePages() {
            var cs = screen.querySelectorAll('canvas[data-page]');
            var out = [];
            for (var i = 0; i < cs.length; i++) {
                var c = cs[i];
                // 未渲染的占位 canvas 是 1×1，跳过它（那一页还看不见，落不了章）
                if (!c.offsetWidth || !c.offsetHeight) continue;
                out.push({
                    page: parseInt(c.getAttribute('data-page'), 10) || 0,
                    l: c.offsetLeft, t: c.offsetTop,
                    w: c.offsetWidth, h: c.offsetHeight
                });
            }
            return out;
        }

        var mx = 0, my = 0, raf = 0;

        function update() {
            raf = 0;
            if (!follow) return;

            // 每帧只读一次 #screen 的矩形（唯一的布局读取）
            var sr = screen.getBoundingClientRect();
            // 鼠标换算到 #screen 坐标系（相对内容原点，不受滚动影响）
            var lx = mx - sr.left;
            var ly = my - sr.top;

            // 几何缓存可能过期（缩放/换文档/重排），命中失败时重建一次
            if (!PAGES) PAGES = measurePages();
            var hitPage = null;
            for (var i = 0; i < PAGES.length; i++) {
                var pg = PAGES[i];
                if (lx >= pg.l && lx <= pg.l + pg.w && ly >= pg.t && ly <= pg.t + pg.h) {
                    hitPage = pg;
                    break;
                }
            }
            if (!hitPage) {
                // 缓存可能过期：重建一次再试
                PAGES = measurePages();
                for (var j = 0; j < PAGES.length; j++) {
                    var pj = PAGES[j];
                    if (lx >= pj.l && lx <= pj.l + pj.w && ly >= pj.t && ly <= pj.t + pj.h) {
                        hitPage = pj;
                        break;
                    }
                }
            }
            if (!hitPage) {
                // 落在页缝 / 页面外 → 不显示。那个位置点下去落不了章，显示印章跟手是骗人。
                follow.style.display = 'none';
                return;
            }

            var page = hitPage.page;
            // 页码写回真实命中值：修掉「落章模式下滑动同步被跳过」导致的页错位
            if (page !== window.__wasm_current_page) {
                window.__wasm_current_page = page;
            }

            var sz = SIZES[page] || [595, 842];
            var pw = sz[0] || 595;
            var ph = sz[1] || 842;

            // 鼠标在页内的 pt 坐标 = 章中心
            var cxp = (lx - hitPage.l) / hitPage.w * pw;
            var cyp = (ly - hitPage.t) / hitPage.h * ph;

            // ⚠️ 与 Rust `seal::compute_seal_rect` 同一套夹取：
            //    左上角 = 中心 - 半章，夹在 [0, 页尺寸-章尺寸]。
            //    不夹的话靠页边时印章跟手会画到页外，而真实章被顶回页内 —— 所见非所得。
            var sx = Math.min(Math.max(cxp - SEAL_W / 2, 0), Math.max(pw - SEAL_W, 0));
            var sy = Math.min(Math.max(cyp - SEAL_H / 2, 0), Math.max(ph - SEAL_H, 0));

            // pt → CSS px
            var kx = hitPage.w / pw;
            var ky = hitPage.h / ph;

            follow.style.width = (SEAL_W * kx) + 'px';
            follow.style.height = (SEAL_H * ky) + 'px';
            // translate3d 走合成层，不触发重排
            follow.style.transform =
                'translate3d(' + (hitPage.l + sx * kx) + 'px,' + (hitPage.t + sy * ky) + 'px,0)';
            follow.style.display = 'block';
        }

        window.__wasm_follow_handler = function(e) {
            mx = e.clientX;
            my = e.clientY;
            // mousemove 一帧可能来好几次，用 rAF 合并成每帧最多算一次
            if (!raf) raf = requestAnimationFrame(update);
        };
        screen.addEventListener('mousemove', window.__wasm_follow_handler);

        // 缩放 / 窗口尺寸变化 → 版面重排，offset 缓存必须失效。
        // 这两个事件低频，直接置空比每帧比对便宜。
        window.__wasm_follow_invalidate = function() { PAGES = null; };
        window.addEventListener('resize', window.__wasm_follow_invalidate);

        // 【冷启动】用户刚点完「确认落章」，鼠标还没动过 —— 此时也要让章立刻出现，
        // 否则要挪一下鼠标才看到，等于又把反馈丢了。
        // 优先用「最近一次已知的鼠标位置」（mousemove 监听可能被前一轮清理掉了），
        // 没有就退到视口中心；两者都落不到页上时 update 会自动隐藏。
        var seedX = window.__wasm_last_mx;
        var seedY = window.__wasm_last_my;
        if (typeof seedX !== 'number' || typeof seedY !== 'number') {
            seedX = window.innerWidth / 2;
            seedY = window.innerHeight / 2;
        }
        mx = seedX;
        my = seedY;
        update();

        // 鼠标离开文档区 / 窗口失焦 → 隐藏。
        window.__wasm_follow_leave = function() {
            if (raf) { cancelAnimationFrame(raf); raf = 0; }
            if (follow) follow.style.display = 'none';
        };
        screen.addEventListener('mouseleave', window.__wasm_follow_leave);
        window.addEventListener('blur', window.__wasm_follow_leave);
    })()
    "#
    .replace("__SIZES__", &sizes_json)
    .replace("__SEAL_W__", &seal_w.to_string())
    .replace("__SEAL_H__", &seal_h.to_string())
    .replace("__SEAL_IMG__", &seal_img_json);

    js_sys::eval(&js).ok();
}

/// 退出落章选择模式
///
/// 必须把 click / contextmenu / mousemove / mouseleave / blur 五路监听**都**清掉，
/// 并把 `__wasm_select_point_cancel` 等句柄置空。只清 click 会让右键监听残留，
/// 下次进入落章模式时一按右键就误退出。
///
/// 印章跟手的清理也放在这里 —— 右键 / Esc / 取消按钮 / 落章失败四条退出路径
/// 最终都走到本函数，所以只需要这一个出口，前端不必记着调清理函数。
#[wasm_bindgen]
pub fn exit_select_point() {
    with_engine(|engine| {
        let _ = engine.render.set_pointer_events(false);
    });
    let js = r#"
    (function() {
        var screen = document.getElementById('screen');
        if (screen) screen.style.cursor = 'default';
        if (window.__wasm_select_point_handler) {
            if (screen) screen.removeEventListener('click', window.__wasm_select_point_handler);
            window.__wasm_select_point_handler = null;
        }
        if (window.__wasm_select_point_cancel) {
            if (screen) screen.removeEventListener('contextmenu', window.__wasm_select_point_cancel);
            window.__wasm_select_point_cancel = null;
        }
        if (window.__wasm_follow_handler) {
            if (screen) screen.removeEventListener('mousemove', window.__wasm_follow_handler);
            window.__wasm_follow_handler = null;
        }
        if (window.__wasm_follow_leave) {
            if (screen) screen.removeEventListener('mouseleave', window.__wasm_follow_leave);
            window.removeEventListener('blur', window.__wasm_follow_leave);
            window.__wasm_follow_leave = null;
        }
        if (window.__wasm_follow_invalidate) {
            window.removeEventListener('resize', window.__wasm_follow_invalidate);
            window.__wasm_follow_invalidate = null;
        }
        var follow = document.getElementById('sealFollow');
        if (follow) follow.style.display = 'none';    })()
    "#;
    js_sys::eval(js).ok();
}

// ---- 文件操作 API (后台操作) ----

/// 后台打开文件（用于格式转换）
#[wasm_bindgen]
pub async fn open_file_back(_file_path: &str, _read_only: bool) -> i32 {
    // 返回文件句柄
    1
}

/// 后台保存文件
#[wasm_bindgen]
pub async fn save_to_back(_file_handle: i32, _file_name: &str, _options: &str) -> i32 {
    1
}

/// 后台关闭文件
#[wasm_bindgen]
pub async fn close_file_back(_file_handle: i32, _save: bool) -> i32 {
    1
}

/// 获取文件信息
#[wasm_bindgen]
pub async fn get_file_info(_file_handle: i32, _info_type: &str) -> i32 {
    0
}

// ---- HTTP 上传 API ----

thread_local! {
    static HTTP_POST_PARAMS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    static HTTP_FILE_FIELD: RefCell<Option<String>> = RefCell::new(None);
}

/// 初始化 HTTP 上传 (清空历史参数)
#[wasm_bindgen]
pub fn http_init() {
    HTTP_POST_PARAMS.with(|p| p.borrow_mut().clear());
    HTTP_FILE_FIELD.with(|f| *f.borrow_mut() = None);
}

/// 添加 POST 参数字符串
#[wasm_bindgen]
pub fn http_add_post_string(key: &str, value: &str) {
    HTTP_POST_PARAMS.with(|p| {
        p.borrow_mut().insert(key.to_string(), value.to_string());
    });
}

/// 添加当前已加载的文档到上传表单 (作为文件字段)
///
/// `field_name`: 表单字段名 (如 "file")
#[wasm_bindgen]
pub fn http_add_post_curr_file(field_name: &str) {
    HTTP_FILE_FIELD.with(|f| *f.borrow_mut() = Some(field_name.to_string()));
}

/// HTTP POST 上传 (multipart/form-data)
///
/// 用 web-sys 的 fetch + FormData 真实发起 POST 请求:
/// - 已 add 的字符串参数作为普通字段
/// - 当前文档数据作为文件字段 (字段名由 http_add_post_curr_file 指定)
/// 返回服务端响应文本, 失败返回 None。
#[wasm_bindgen]
pub async fn http_post(url: &str) -> Option<String> {
    let window = match web_sys::window() {
        Some(w) => w,
        None => {
            web_sys::console::error_1(&"[http_post] 无法获取 window".into());
            return None;
        }
    };

    let form = match web_sys::FormData::new() {
        Ok(f) => f,
        Err(e) => {
            web_sys::console::error_1(&format!("[http_post] FormData 创建失败: {:?}", e).into());
            return None;
        }
    };

    // 追加字符串参数
    HTTP_POST_PARAMS.with(|p| {
        for (k, v) in p.borrow().iter() {
            let _ = form.append_with_str(k, v);
        }
    });

    // 追加当前文档作为文件
    if let Some(field) = HTTP_FILE_FIELD.with(|f| f.borrow().clone()) {
        let data = with_engine(|engine| engine.doc.state.raw_data.clone());
        if !data.is_empty() {
            let uint8 = js_sys::Uint8Array::from(data.as_slice());
            let array = js_sys::Array::new();
            array.push(&uint8.unchecked_into::<JsValue>());
            let parts: JsValue = array.unchecked_into();
            match web_sys::Blob::new_with_u8_slice_sequence(&parts) {
                Ok(blob) => {
                    let _ = form.append_with_blob(&field, &blob);
                }
                Err(e) => {
                    web_sys::console::error_1(&format!("[http_post] Blob 创建失败: {:?}", e).into());
                }
            }
        }
    }

    let opts = web_sys::RequestInit::new();
    opts.set_method("POST");
    opts.set_body(&form.into());
    opts.set_mode(web_sys::RequestMode::Cors);

    let promise = window.fetch_with_str_and_init(url, &opts);

    let resp_val = match wasm_bindgen_futures::JsFuture::from(promise).await {
        Ok(v) => v,
        Err(e) => {
            web_sys::console::error_1(&format!("[http_post] 请求失败: {:?}", e).into());
            return None;
        }
    };

    let resp: web_sys::Response = match resp_val.dyn_into() {
        Ok(r) => r,
        Err(_) => {
            web_sys::console::error_1(&"[http_post] 响应类型转换失败".into());
            return None;
        }
    };

    let text_promise = match resp.text() {
        Ok(p) => p,
        Err(e) => {
            web_sys::console::error_1(&format!("[http_post] 读取响应失败: {:?}", e).into());
            return None;
        }
    };

    match wasm_bindgen_futures::JsFuture::from(text_promise).await {
        Ok(v) => v.as_string(),
        Err(e) => {
            web_sys::console::error_1(&format!("[http_post] 响应文本解析失败: {:?}", e).into());
            None
        }
    }
}

// ---- 撤销/重做 ----

/// 检查是否可撤销
#[wasm_bindgen]
pub async fn can_undo() -> i32 {
    with_engine(|engine| if engine.doc.can_undo() { 1 } else { 0 })
}

/// 撤销操作
#[wasm_bindgen]
pub async fn undo() -> String {
    let ok = with_engine(|engine| engine.doc.undo());
    if ok {
        refresh_render();
        "1".to_string()
    } else {
        "0".to_string()
    }
}

/// 检查是否可重做
#[wasm_bindgen]
pub async fn can_redo() -> i32 {
    with_engine(|engine| if engine.doc.can_redo() { 1 } else { 0 })
}

/// 重做操作
#[wasm_bindgen]
pub async fn redo() -> String {
    let ok = with_engine(|engine| engine.doc.redo());
    if ok {
        refresh_render();
        "1".to_string()
    } else {
        "0".to_string()
    }
}

// ---- 引擎生命周期 ----

/// 销毁引擎实例
#[wasm_bindgen]
pub fn destroy_application() {
    ENGINE.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// 初始化完成回调注册
/// 对应 OFD_Plugin._IniCtrlReadytCallback(callback)
#[wasm_bindgen]
pub fn ini_ctrl_ready_callback(callback: &js_sys::Function) {
    // 引擎就绪后调用 JS 回调
    let cb = callback.clone();
    wasm_bindgen_futures::spawn_local(async move {
        // 模拟异步初始化延迟
        let _ = cb.call0(&JsValue::NULL);
    });
}

// ============================================================
// 辅助函数
// ============================================================

/// 日志输出到浏览器控制台
#[wasm_bindgen]
pub fn log(msg: &str) {
    web_sys::console::log_1(&msg.into());
}

/// 自动嵌入中文字体预处理 (方案 A 对外接口)
///
/// 对未嵌入 CID 中文字体的 PDF, 在加载前注入 NotoSansSC 并改写内容流字符码,
/// 使 PDFium WASM 可正确渲染中文。失败或无需处理时返回原始字节。
///
/// 注意: 常规加载路径由 `load_file` 内部直接调用 `font_embed::preprocess_pdf_for_cjk`，
/// 并顺带取得已内嵌字体名单；本导出仅供外部单独调用测试。
#[wasm_bindgen]
pub fn preprocess_pdf_for_cjk(pdf: Vec<u8>) -> Vec<u8> {
    font_embed::preprocess_pdf_for_cjk(&pdf).data
}

/// 收集 PDF 中所有"已内嵌字体"的名字清单 (JSON 数组, 全小写)。
///
/// 独立工具入口: 自行解析一次 PDF。常规加载路径不复用它 ——
/// `load_file` 会把同一份名单通过 `publish_embedded_font_names` 主动推给 JS,
/// 避免为了拿名单再解析一遍 PDF。
#[wasm_bindgen]
pub fn get_embedded_font_names(pdf: Vec<u8>) -> String {
    let set = font_embed::collect_embedded_font_names(&pdf);
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort();
    serde_json::to_string(&v).unwrap_or_else(|_| "[]".to_string())
}

/// 把「已内嵌字体名单」推送到 JS 端（`window.__embeddedFontNames`）。
///
/// 由 `load_file` 在字体预处理阶段直接调用，免去 JS 再解析一次 PDF。
/// 直接操作 JS 全局对象而非经由 `js_sys::eval`，避免字符串拼接与脚本求值开销。
fn publish_embedded_font_names(names: &std::collections::HashSet<String>) {
    let Some(win) = web_sys::window() else { return };
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    let arr = js_sys::Array::new();
    for n in sorted {
        arr.push(&JsValue::from_str(n));
    }
    // new Set([...])
    let set = js_sys::Set::new(&arr.into());
    if js_sys::Reflect::set(
        &win,
        &JsValue::from_str("__embeddedFontNames"),
        &set.into(),
    )
    .is_err()
    {
        web_sys::console::warn_1(&"[load_file] 写入 __embeddedFontNames 失败".into());
    }
}

/// 获取引擎版本
#[wasm_bindgen]
pub fn version() -> String {
    format!("dianju-wasm-seal v{} (Rust WASM + SES)", env!("CARGO_PKG_VERSION"))
}

// ============================================================
// SES 签章 API — 直接操作 SES 结构
// ============================================================

/// 构建 SES 电子印章 (Seal.esl) 并返回 base64
///
/// 使用 MOCK 证书和签名, 生成完整的 SES_Seal DER 结构
#[wasm_bindgen]
pub fn build_ses_seal(
    seal_name: &str,
    seal_image_base64: &str,
    algorithm: &str,
) -> String {
    let algo = if algorithm == "rsa" {
        ses::SealAlgorithm::Rsa
    } else {
        ses::SealAlgorithm::Sm2
    };

    let seal_image = if seal_image_base64.is_empty() {
        ses::MOCK_SEAL_PNG.to_vec()
    } else {
        base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            seal_image_base64
        ).unwrap_or_else(|_| ses::MOCK_SEAL_PNG.to_vec())
    };

    let params = ses::SesParams {
        algorithm: algo,
        seal_name: seal_name.to_string(),
        seal_image,
        ..Default::default()
    };

    let seal_der = ses::build_mock_ses_seal(&params);
    base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &seal_der
    )
}

/// 构建 SES 电子签名 (SES_Signature) 并返回 base64
///
/// 使用 MOCK 签名, 生成完整的 SES_Signature DER 结构
#[wasm_bindgen]
pub fn build_ses_signature(doc_data_base64: &str, algorithm: &str) -> String {
    let algo = if algorithm == "rsa" {
        ses::SealAlgorithm::Rsa
    } else {
        ses::SealAlgorithm::Sm2
    };

    let doc_data = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        doc_data_base64
    ).unwrap_or_default();

    let params = ses::SesParams {
        algorithm: algo,
        ..Default::default()
    };

    let sig_der = ses::build_mock_ses_signature(&params, &doc_data);
    base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &sig_der
    )
}

/// 构建 PKCS#7 SignedData (包含 SES_Signature) 并返回 base64
///
/// ⚠️ **不要把它的输出当作 OFD 的签名值。**
///
/// `GM/T 0099-2020` 7.2.2 规定：签名类型为电子签章（`Type="Seal"`）时，
/// `SignedValue.dat` 的内容**必须**遵循 `GB/T 38540-2020`，即裸的
/// `SES_Signature` 结构，**不能**是 PKCS#7 `ContentInfo`。福昕等第三方
/// 阅读器正是按 SES 去解 `SignedValue.dat` 的，包了 PKCS#7 就解不出来，
/// 表现为"左侧没有『管理数字签名』菜单"。
///
/// 这个函数保留只是为了兼容可能仍在使用旧接口的外部调用，OFD 签署链路
/// （`ofd_sign::embed_seals_to_ofd`）早已改走 `ses::build_mock_ses_signature`
/// 直出 SES，不再经过这里。
#[wasm_bindgen]
pub fn build_pkcs7_signature(doc_data_base64: &str, algorithm: &str) -> String {
    let algo = if algorithm == "rsa" {
        ses::SealAlgorithm::Rsa
    } else {
        ses::SealAlgorithm::Sm2
    };

    let doc_data = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        doc_data_base64
    ).unwrap_or_default();

    let params = ses::SesParams {
        algorithm: algo,
        ..Default::default()
    };

    let ses_sig = ses::build_mock_ses_signature(&params, &doc_data);
    let doc_hash = match algo {
        ses::SealAlgorithm::Sm2 => crypto::sm3_hash(&doc_data),
        ses::SealAlgorithm::Rsa => crypto::sha256(&doc_data),
    };

    let pkcs7_der = pkcs7::build_mock_pkcs7(
        algo,
        &ses_sig,
        &doc_hash,
        params.sign_time,
    );

    base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &pkcs7_der
    )
}

/// 嵌入签章到当前文档 (直接调用, 不通过 save_to)
///
/// 为当前文档中的所有未签章印章构建 SES 结构并嵌入
#[wasm_bindgen]
pub async fn embed_signatures() -> Result<i32, JsValue> {
    with_engine(|engine| {
        let seals = engine.doc.state.seals.clone();
        if seals.is_empty() {
            return Ok(0);
        }

        let doc_data = engine.doc.state.raw_data.clone();
        let doc_type = engine.doc.state.doc_type;

        // 为每枚印章构建签名
        let algorithm = match engine.sign_config.algorithm {
            types::Algorithm::Rsa => ses::SealAlgorithm::Rsa,
            types::Algorithm::Sm2 => ses::SealAlgorithm::Sm2,
        };
        let mut signed_seals: Vec<types::PlacedSeal> = Vec::new();
        for mut seal in seals {
            if !seal.signed {
                // 与 `save_to` 同一套判断：PDF 预生成 detached PKCS#7，
                // OFD 交给 `embed_seals_to_ofd` 自己建 SES 签名体系。
                // 详细理由（为何 OFD 分支必须**不**调 `build_mock_pkcs7`）见 `save_to`。
                if matches!(doc_type, types::DocType::Pdf) {
                    let ses_params = ses::ses_params_from_seal_info(&seal.seal_info, algorithm);
                    let doc_hash = match algorithm {
                        ses::SealAlgorithm::Sm2 => crypto::sm3_hash(&doc_data),
                        ses::SealAlgorithm::Rsa => crypto::sha256(&doc_data),
                    };
                    seal.signature = Some(pkcs7::build_detached_pkcs7(
                        algorithm,
                        &doc_hash,
                        ses_params.sign_time,
                    ));
                }
            }
            signed_seals.push(seal);
        }

        // 只嵌入尚未进过文档字节的章（语义同 save_to，避免重复 Widget/Sig）
        let pending_seals: Vec<types::PlacedSeal> = signed_seals.iter()
            .filter(|s| !s.signed)
            .cloned()
            .collect();
        let (embedded, sig_infos) = seal::SealEngine::embed_seals_to_document(
            &doc_data, &pending_seals, doc_type, algorithm
        ).map_err(|e| {
            web_sys::console::error_1(&format!("[embed_signatures] 嵌入失败: {}", e).into());
            JsValue::from_str(&e)
        })?;

        // 嵌入成功后才置 signed，并回写 ByteRange / PKCS#7 供立即验签
        for s in signed_seals.iter_mut() {
            s.signed = true;
            if let Some(info) = sig_infos.iter().find(|i| i.seal_id == s.id) {
                s.byte_range = Some(info.byte_range.clone());
                s.pkcs7 = Some(info.pkcs7.clone());
            }
        }

        engine.doc.state.raw_data = embedded;
        engine.doc.state.seals = signed_seals;
        engine.doc.state.signed_count = engine.doc.state.seals.iter()
            .filter(|s| s.signed).count() as u32;

        web_sys::console::log_1(&format!(
            "[embed_signatures] 完成, {} 枚签章已嵌入",
            engine.doc.state.signed_count
        ).into());

        Ok(engine.doc.state.signed_count as i32)
    })
}

/// 回滚所有未嵌入的章（请求 P 方案 A）
///
/// 前端在 `EmbedSignatures()` 抛错时调用。此时章已进内存、UI 已画出，
/// 但 `signed` 仍是 false —— 不回滚就是一个"幽灵章"：界面有、文件没有，
/// 却能绕过前端所有以 `signed` 为判据的禁用逻辑（撤销/删除按钮看起来禁用，
/// 实际引擎照收）。
///
/// 已嵌入（`signed=true`）的章不动：它们已经是文档字节的一部分。
///
/// 返回被回滚的章数，调用方应随后 `refreshSeals()` 重绘。
#[wasm_bindgen]
pub fn rollback_unembedded_seals() -> u32 {
    let n = with_engine(|engine| engine.doc.rollback_unembedded_seals());
    if n > 0 {
        web_sys::console::warn_1(
            &format!("[rollback] 嵌入失败，已回滚 {} 枚未嵌入的章", n).into(),
        );
        refresh_render();
    }
    n as u32
}

/// 设置当前印章信息 (在调用 add_seal 之前必须调用)
///
/// 由前端在用户确认印章图片和签署信息后调用,
/// 后续 add_seal 会使用此 SealInfo 创建 PlacedSeal
#[wasm_bindgen]
pub fn set_current_seal_info(
    seal_name: &str,
    seal_image_base64: &str,
    signer_name: &str,
    algorithm: &str,
) {
    with_engine(|engine| {
        // 同步签章算法到引擎配置
        let algo = if algorithm == "rsa" {
            types::Algorithm::Rsa
        } else {
            types::Algorithm::Sm2
        };
        engine.sign_config.algorithm = algo;

        // 去掉 data URL 前缀 (如果有)
        let seal_image_clean = if seal_image_base64.starts_with("data:") {
            seal_image_base64.split(',').nth(1).unwrap_or("").to_string()
        } else {
            seal_image_base64.to_string()
        };

        let seal_id = format!("SEAL_{}", js_sys::Date::now() as u64);

        engine.current_seal_info = Some(types::SealInfo {
            origin: "local".to_string(),
            seal_id,
            seal_name: if seal_name.is_empty() { "电子印章".to_string() } else { seal_name.to_string() },
            width: 40.0,
            height: 40.0,
            seal_type: Some(1),
            seal_image: seal_image_clean,
            sign_cert_sn: None,
            sign_data: None,
            sign_cert: None,
            seal_start_time: None,
            seal_end_time: None,
            signer_name: if signer_name.is_empty() { None } else { Some(signer_name.to_string()) },
            sign_time: None,
            sign_method: None,
            cert_issuer: None,
            cert_subject: None,
            cert_start_time: None,
            cert_end_time: None,
            cert_algorithm: None,
            cert_data: None,
        });

        web_sys::console::log_1(&format!(
            "[set_current_seal_info] 印章: '{}', 签署人: '{}', 算法: {:?}",
            seal_name, signer_name, algo
        ).into());
    });
}

/// 获取当前文档数据 (用于前端下载)
#[wasm_bindgen]
pub async fn get_document_data() -> Vec<u8> {
    with_engine(|engine| engine.doc.state.raw_data.clone())
}

/// 设置第一枚章写入的 DocMDP 认证签名权限级别
///
/// - `perm` = 0 / 不传 → 恢复默认（2：允许填表单与继续签名）
/// - `perm` = 1 → 归档件，禁止任何后续修改
/// - `perm` = 2 / 3 → 允许填表单加签（3 再加批注）
///
/// # 什么时候该用 1
///
/// 默认 2 是因为本产品的核心流程是多方连续落章 —— `P=1` 会让第二个人的章
/// 一落就把第一个人写下的认证签名判成失效（那是配置错误，不是安全事件）。
/// 只有「这一份就是要归档、之后绝不再动」的场景才该设 1。
///
/// 取值越界（负数 / >3）按默认处理：非法 `/P` 会让合规阅读器直接忽略
/// 整条认证签名，静默退化成「没有认证签名」比报错更难排查。
#[wasm_bindgen]
pub fn set_doc_mdp_perm(perm: i32) {
    let p = if (1..=3).contains(&perm) { Some(perm) } else { None };
    crate::seal::set_doc_mdp_perm(p);
    web_sys::console::log_1(&format!(
        "[docmdp] 认证签名权限级别 = P={}",
        crate::seal::current_doc_mdp_perm()
    ).into());
}

/// 读取当前生效的 DocMDP 权限级别（调试 / 测试用）
#[wasm_bindgen]
pub fn get_doc_mdp_perm() -> i32 {
    crate::seal::current_doc_mdp_perm()
}

/// 把「签署流程已完成」这个事实写成 PDF 基线（`/Info /DianjuBaseline`）
///
/// # 什么时候调
///
/// **签署流程全部结束、文件即将发给相关方保存时**调一次。典型用法：
///
/// ```js
/// // 签署方1、签署方2 都盖完章
/// await p.SaveTo(name, 'pdf', 0);
/// // 打上流程完成标记（这一步会向文件追加一个增量版本）
/// const r = await p.SetPdfBaseline();
/// // 之后再看这份文件，就能发现「流程结束后是否被追加了签章」
/// ```
///
/// # 返回值
///
/// ```json
/// { "ok": true,  "baseline": {...}, "sig_count": 2, "revisions": 4 }
/// { "ok": false, "error": "..." }
/// ```
///
/// # 为什么必须写进文件而不是只在内存里
///
/// 验签发生在**文件离开你之后**（对方保存副本、审计时重开）。只有写进
/// 文件，那份标记才能跟着文件走。代价是这个键可被改写 —— 详见
/// `pdf_baseline` 模块头部的安全边界说明。
#[wasm_bindgen]
pub fn set_pdf_baseline() -> String {
    with_engine(|engine| {
        if !matches!(engine.doc.state.doc_type, types::DocType::Pdf) {
            return serde_json::json!({
                "ok": false,
                "error": "仅 PDF 支持签署流程基线（OFD 走封口签名 / SaveAnchor）",
            })
            .to_string();
        }
        let data = &engine.doc.state.raw_data;
        if data.is_empty() {
            return serde_json::json!({
                "ok": false,
                "error": "文档字节为空，无法写入基线",
            })
            .to_string();
        }
        let sigs = crate::pdf_verify::collect_pdf_signatures(data);
        if sigs.is_empty() {
            return serde_json::json!({
                "ok": false,
                "error": "当前文档没有任何签名，不能把「未签署」定为完成态",
            })
            .to_string();
        }
        let baseline = crate::pdf_baseline::PdfBaseline::compute(data);
        match crate::pdf_baseline::write_into_pdf(data, &baseline) {
            Ok(new_bytes) => {
                // 写回引擎，后续 SaveTo 才能导出带基线的字节。
                // 注意：写入基线是**一次增量更新**，字节变长、修订数 +1，
                // 但既有签名的 ByteRange 一个都没动，签名仍然有效。
                engine.doc.state.raw_data = new_bytes;
                let json = serde_json::json!({
                    "ok": true,
                    "baseline": serde_json::from_str::<serde_json::Value>(&baseline.to_json()).ok(),
                    "sig_count": baseline.sig_count,
                    "revisions": baseline.revisions + 1,
                })
                .to_string();
                web_sys::console::log_1(&format!(
                    "[baseline] 已写入签署流程基线: {} 枚签章", baseline.sig_count
                ).into());
                json
            }
            Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
        }
    })
}

/// 读取当前文档里的签署流程基线
#[wasm_bindgen]
pub fn get_pdf_baseline() -> String {
    with_engine(|engine| {
        match crate::pdf_baseline::read_from_pdf(&engine.doc.state.raw_data) {
            Some(b) => serde_json::json!({
                "present": true,
                "baseline": serde_json::from_str::<serde_json::Value>(&b.to_json()).ok(),
            })
            .to_string(),
            None => serde_json::json!({ "present": false }).to_string(),
        }
    })
}

/// 用外部基线核对**当前已加载**的 PDF
///
/// `baseline_json` 可以来自 `SetPdfBaseline()` 的返回，也可以来自你数据库里
/// 存的那一份（推荐 —— 存数据库才真正抗篡改，见 `pdf_baseline` 模块头部）。
///
/// 返回 `{ ok, expected, actual, added:[{field,cn,cert_sha256}], missing, notes }`。
#[wasm_bindgen]
pub fn verify_against_pdf_baseline(baseline_json: &str) -> String {
    let Some(expected) = crate::pdf_baseline::PdfBaseline::from_json(baseline_json) else {
        return serde_json::json!({
            "ok": false,
            "error": "基线 JSON 解析失败",
        })
        .to_string();
    };
    with_engine(|engine| {
        if !matches!(engine.doc.state.doc_type, types::DocType::Pdf) {
            return serde_json::json!({
                "ok": false,
                "error": "当前文档不是 PDF，基线校验不适用",
            })
            .to_string();
        }
        let data = &engine.doc.state.raw_data;
        if data.is_empty() {
            return serde_json::json!({ "ok": false, "error": "文档字节为空" }).to_string();
        }
        crate::pdf_baseline::check(&expected, data).to_json()
    })
}

/// 清除当前文档里的签署流程基线（用于「重新开启流程」）
#[wasm_bindgen]
pub fn clear_pdf_baseline() -> String {
    with_engine(|engine| {
        let data = &engine.doc.state.raw_data;
        if data.is_empty() {
            return serde_json::json!({ "ok": false, "error": "文档字节为空" }).to_string();
        }
        match crate::pdf_baseline::clear_in_pdf(data) {
            Ok(new_bytes) => {
                engine.doc.state.raw_data = new_bytes;
                serde_json::json!({ "ok": true }).to_string()
            }
            Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
        }
    })
}

// ───────────────────── 字节级 API（不依赖引擎实例）─────────────────────
//
// 下面四个函数直接吃 PDF 字节，不需要先 `LoadFile` 进引擎。用途：
//   · 服务端 / 命令行批量审计（把已归档的一批 PDF 逐个过一遍）
//   · 单元测试（纯函数，可离线跑）
//   · 前端在文件还没打开时先做一次「有没有异常」的预检
//
// 与引擎版（`set_pdf_baseline` 等）的关系：引擎版多一层「读当前文档 /
// 把结果写回状态」，判定逻辑完全共用 `pdf_baseline` 模块，不存在两套实现。

/// 从 PDF 字节算出基线 JSON（不修改文件）
#[wasm_bindgen]
pub fn pdf_baseline_compute(pdf: Vec<u8>) -> String {
    if pdf.is_empty() {
        return serde_json::json!({ "error": "字节为空" }).to_string();
    }
    crate::pdf_baseline::PdfBaseline::compute(&pdf).to_json()
}

/// 把基线写进 PDF 字节，返回新字节（失败返回空数组）
///
/// 这是**一次增量更新**：既有签名的 ByteRange 不受影响。
#[wasm_bindgen]
pub fn pdf_baseline_write(pdf: Vec<u8>, baseline_json: &str) -> Vec<u8> {
    let Some(b) = crate::pdf_baseline::PdfBaseline::from_json(baseline_json) else {
        return Vec::new();
    };
    crate::pdf_baseline::write_into_pdf(&pdf, &b).unwrap_or_default()
}

/// 用基线核对任意 PDF 字节
#[wasm_bindgen]
pub fn pdf_baseline_check(pdf: Vec<u8>, baseline_json: &str) -> String {
    let Some(b) = crate::pdf_baseline::PdfBaseline::from_json(baseline_json) else {
        return serde_json::json!({ "ok": false, "error": "基线 JSON 解析失败" }).to_string();
    };
    crate::pdf_baseline::check(&b, &pdf).to_json()
}

/// 对任意 PDF 字节做文档级完整性判定（含基线比对）
///
/// 返回 `PdfDocStatus` 的 JSON 形态：`verdict` / `notes` / `revisions` /
/// `unsigned_revisions` / `baseline_present` / `baseline_check` …
///
/// 给服务端做「上传即审」用：用户传一份已签合同上来，先跑一次这个，
/// `verdict != clean` 的直接进人工复核队列。
#[wasm_bindgen]
pub fn pdf_analyze(pdf: Vec<u8>) -> String {
    if pdf.is_empty() {
        return serde_json::json!({ "verdict": "undetermined", "notes": ["字节为空"] })
            .to_string();
    }
    let st = crate::pdf_verify::analyze(&pdf);
    serde_json::json!({
        "verdict": st.verdict,
        "notes": st.notes,
        "revisions": st.revisions,
        "unsigned_revisions": st.unsigned_revisions,
        "total_signatures": st.coverage.total_signatures,
        "covers_to_eof": st.coverage.covers_to_eof,
        "tail_uncovered_bytes": st.coverage.tail_uncovered_bytes,
        "has_gap": st.coverage.has_gap,
        "baseline_present": st.baseline_present,
        "baseline_sig_count": st.baseline_sig_count,
        "baseline_check": st
            .baseline_check
            .as_ref()
            .map(|c| serde_json::from_str::<serde_json::Value>(&c.to_json()).ok())
            .flatten(),
        "mdp_present": st.mdp.present,
        "mdp_perm": st.mdp.perm,
    })
    .to_string()
}

/// 设置签署配置 (由前端 applyConfig 调用)
#[wasm_bindgen]
pub fn set_sign_config(algorithm: &str, is_sm2_seal: bool, sign_mode: &str, file_format: &str) {
    with_engine(|engine| {
        engine.sign_config.algorithm = if algorithm == "rsa" {
            types::Algorithm::Rsa
        } else {
            types::Algorithm::Sm2
        };
        engine.sign_config.is_sm2_seal = is_sm2_seal;
        engine.sign_config.sign_mode = match sign_mode {
            "ukey" => types::SignMode::Ukey,
            "mobile" => types::SignMode::Mobile,
            _ => types::SignMode::Cloud,
        };
        engine.sign_config.file_format = if file_format == "ofd" {
            types::DocType::Ofd
        } else {
            types::DocType::Pdf
        };

        // 同步到 SignEngine 的算法
        let seal_algo = match engine.sign_config.algorithm {
            types::Algorithm::Rsa => ses::SealAlgorithm::Rsa,
            types::Algorithm::Sm2 => ses::SealAlgorithm::Sm2,
        };
        engine.sign.set_algorithm(seal_algo);

        web_sys::console::log_1(&format!(
            "[set_sign_config] 算法={:?}, 国密章={}, 签署模式={:?}, 输出格式={:?}",
            engine.sign_config.algorithm,
            is_sm2_seal,
            engine.sign_config.sign_mode,
            engine.sign_config.file_format
        ).into());
    });
}

/// 注入真实签名证书与私钥 (base64 DER), 覆盖 MOCK 证书
///
/// `alg`: "sm2" / "rsa"; `cert_b64`: X.509 证书 DER 的 base64;
/// `key_b64`: 私钥 DER(PKCS#8) 的 base64。注入后, 所有 SES/PKCS#7 结构构造将使用
/// 真实证书; SM2 签名将使用真实私钥。这是 REPLACE_WITH_REAL_CERT 的主接入点。
#[wasm_bindgen]
pub fn set_sign_cert(alg: &str, cert_b64: &str, key_b64: &str) -> Result<(), JsValue> {
    ses::set_sign_cert(alg, cert_b64, key_b64)
        .map_err(|e| JsValue::from_str(&e))
}

/// 注入当前签名时间 (epoch 毫秒)
///
/// 由 JS 端传入真实本地时间, 使 SES 签名时间、PKCS#7 SigningTime 与客户端一致。
/// 未注入时回退到固定时间。
#[wasm_bindgen]
pub fn set_current_time(epoch_ms: f64) {
    ses::set_injected_time_ms(epoch_ms);
}

/// 设置云签服务地址 (REPLACE_WITH_REAL_SIGN_SERVICE 接入点)
#[wasm_bindgen]
pub fn set_cloud_sign_url(url: &str) {
    sign::SignEngine::set_cloud_sign_url(url);
}

/// 调用云签服务完成签名 (真实 HTTP 请求)
///
/// 把待签名数据发往 set_cloud_sign_url 配置的远端服务, 由其私钥完成签名。
/// 返回 CloudSignResponse 的 JSON (含 signResult / signCert / signCertSn / code)。
#[wasm_bindgen]
pub async fn cloud_sign(
    file_id: &str,
    cert_sn: &str,
    sign_content: &str,
    data_type: &str,
    data_format: &str,
    seal_id: &str,
) -> Result<String, JsValue> {
    let resp = sign::SignEngine::cloud_sign_http(
        file_id, cert_sn, sign_content, data_type, data_format, seal_id,
    ).await
        .map_err(|e| JsValue::from_str(&e))?;
    serde_json::to_string(&resp).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// 获取当前文档的 SES 签章信息 (JSON)
#[wasm_bindgen]
pub async fn get_ses_info() -> String {
    with_engine(|engine| {
        let seals = &engine.doc.state.seals;
        let infos: Vec<serde_json::Value> = seals.iter().map(|s| {
            serde_json::json!({
                "sealId": s.id,
                "sealName": s.seal_info.seal_name,
                "page": s.page_index,
                "position": {"x": s.x, "y": s.y, "w": s.width, "h": s.height},
                "signed": s.signed,
                "algorithm": "SM2-SM3",
                "certSubject": ses::get_mock_cert_subject(ses::SealAlgorithm::Sm2),
                "certIssuer": ses::get_mock_cert_issuer(ses::SealAlgorithm::Sm2),
                "certSN": ses::get_mock_cert_sn(ses::SealAlgorithm::Sm2),
            })
        }).collect();

        serde_json::to_string(&serde_json::json!({
            "count": seals.len(),
            "signed": seals.iter().filter(|s| s.signed).count(),
            "seals": infos,
        })).unwrap_or_default()
    })
}

// ============================================================
// 国密算法测试接口 — 暴露 SM2/SM3/SM4 供 JS 端直接调用和验证
// ============================================================

/// SM3 哈希计算
#[wasm_bindgen]
pub fn sm3_hash(data: Vec<u8>) -> Vec<u8> {
    crypto::sm3_hash(&data)
}

/// SM2 签名 (返回 DER 编码的签名值)
#[wasm_bindgen]
pub fn sm2_sign(data: Vec<u8>, privkey_der: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    crypto::sm2_sign(&data, &privkey_der)
        .map_err(|e| JsValue::from_str(&e))
}

/// SM2 验签
#[wasm_bindgen]
pub fn sm2_verify(data: Vec<u8>, signature: Vec<u8>, pubkey_der: Vec<u8>) -> Result<bool, JsValue> {
    crypto::sm2_verify(&data, &signature, &pubkey_der)
        .map_err(|e| JsValue::from_str(&e))
}

/// 获取 SM2 公钥 (65字节, 非压缩格式)
#[wasm_bindgen]
pub fn get_sm2_pubkey() -> Vec<u8> {
    crypto::get_sm2_pubkey()
}

/// 预热加密模块 —— 把首次签名的**一次性成本从用户操作路径上挪走**
///
/// 【为什么需要它】
/// `crypto::sm2_sign` 首次调用会触发 `ensure_sm2_keypair()` 的 `OnceLock`
/// 初始化，进而走到 libsm 内部 `g_table()` 的懒初始化：
///
/// ```text
/// ensure_sm2_keypair()
///   └─ SigCtx::new() → EccCtx::new()          （本身很快）
///   └─ ctx.new_keypair() → curve.g_mul(&sk)
///        └─ g_mul() 内部首访 TABLE
///             └─ lazy_static! TABLE = g_table()
///                  └─ 32 行 × 256 列 = 8192 次 256 位点乘   ← 实测 8.4 秒
/// ```
///
/// 这 8.4 秒是一次性的、wasm 实例级的。如果等用户第一次落章时才付，
/// 表现就是「点了左键，印章 8 秒后才出现」（主线程被同步占死，连绘制都排不上）。
///
/// 【调用时机】
/// 前端应在 PDFium 就绪、`init_application()` 之后立即调用一次。此时加载遮罩
/// 还在，用户看到的是"正在初始化签名引擎"，而不是"盖章没反应"。
///
/// 【返回值】
/// 返回 SM2 公钥字节数（65 表示成功）。用 `usize` 而非 `()`，让前端能判断
/// 是否真的初始化成功 —— 失败时 JS 侧会拿到一个异常。
///
/// 【后续】
/// spike 已证实换成 RustCrypto `sm2` crate 可把这段降到最后 11ms
/// （libsm `g_table` 8483ms vs rc 9.5ms，897 倍）。届时本函数可以保留为空操作，
/// 前端调用点不需要改。
#[wasm_bindgen]
pub fn warmup_crypto() -> usize {
    let t0 = js_sys::Date::now();
    let pubkey = crypto::get_sm2_pubkey();
    let cost = js_sys::Date::now() - t0;
    web_sys::console::log_1(
        &format!(
            "[warmup_crypto] SM2 密钥/预计算表初始化完成, 耗时 {:.0}ms, 公钥 {} 字节",
            cost,
            pubkey.len()
        )
        .into(),
    );
    pubkey.len()
}

/// 落章前预校验印章图片（请求 P 方案 C）
///
/// 参数是 base64 编码的 PNG。解码不过就直接返回错误，前端据此**拒绝落章**，
/// 避免产生「界面上有、文件里没有、signed=false」的幽灵章。
///
/// 为什么不能只在嵌入时校验：嵌入发生在章已落进内存、UI 已画出之后。
/// 那时失败只能回滚，而回滚前用户已经看到章了；更重要的是幽灵章会绕过
/// 所有以 `signed` 为判据的守卫（前端按钮禁用、引擎 undo/delete 拒绝）。
///
/// 与 `embed_seals_to_pdf` 用的是**同一个** `build_image_xobject` 和**同一段**
/// 报错文案（`seal_image_decode_error`），所以两阶段的判断绝不会出现分歧。
#[wasm_bindgen]
pub fn validate_seal_image(seal_image_base64: &str) -> Result<(), JsValue> {
    let clean = if seal_image_base64.starts_with("data:") {
        seal_image_base64.split(',').nth(1).unwrap_or("")
    } else {
        seal_image_base64
    };
    let bytes = BASE64
        .decode(clean)
        .map_err(|e| JsValue::from_str(&format!("印章图片 base64 解码失败: {}", e)))?;
    seal::validate_seal_image(&bytes).map_err(|e| JsValue::from_str(&e))
}

/// SM4 CBC 加密
#[wasm_bindgen]
pub fn sm4_encrypt(data: Vec<u8>, key: Vec<u8>, iv: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    crypto::sm4_encrypt(&data, &key, &iv)
        .map_err(|e| JsValue::from_str(&e))
}

/// SM4 CBC 解密
#[wasm_bindgen]
pub fn sm4_decrypt(data: Vec<u8>, key: Vec<u8>, iv: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    crypto::sm4_decrypt(&data, &key, &iv)
        .map_err(|e| JsValue::from_str(&e))
}
