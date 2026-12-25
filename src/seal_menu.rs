//! 签章右键菜单 + 验证/属性弹框 —— 全部由 Rust/web-sys 构建。
//! 前端只在 contextmenu 时调用 show_seal_context_menu()，命中/选中/菜单/弹框都在引擎层完成。

use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Document, Element};

thread_local! {
    static MENU_KEEP: RefCell<Vec<Closure<dyn FnMut()>>> = RefCell::new(Vec::new());
    static DIALOG_KEEP: RefCell<Vec<Closure<dyn FnMut()>>> = RefCell::new(Vec::new());
}

const MENU_ID: &str = "__seal_menu_root";
const VERIFY_ID: &str = "__seal_verify_modal";
const PROP_ID: &str = "__seal_prop_modal";
const FONT: &str = "'PingFang SC','Microsoft YaHei',sans-serif";

fn doc() -> Result<Document, JsValue> {
    web_sys::window()
        .ok_or_else(|| JsValue::from_str("无 window"))?
        .document()
        .ok_or_else(|| JsValue::from_str("无 document"))
}

fn remove_by_id(d: &Document, id: &str) {
    if let Some(el) = d.get_element_by_id(id) {
        if let Some(parent) = el.parent_node() {
            let _ = parent.remove_child(&el);
        }
    }
}

fn viewport() -> (f64, f64) {
    let w = web_sys::window();
    let vw = w.as_ref().and_then(|w| w.inner_width().ok()).and_then(|v| v.as_f64()).unwrap_or(1024.0);
    let vh = w.as_ref().and_then(|w| w.inner_height().ok()).and_then(|v| v.as_f64()).unwrap_or(768.0);
    (vw, vh)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn nonempty(s: &str, default: &str) -> String {
    if s.trim().is_empty() { default.to_string() } else { s.to_string() }
}

/// 时间格式化：把 PDF / ASN.1 / ISO 时间转成 "YYYY/MM/DD HH:MM:SS"
fn fmt_time(val: &str) -> String {
    if val.is_empty() {
        return "-".to_string();
    }
    if !val.is_ascii() {
        return val.to_string();
    }
    let b = val.as_bytes();

    // PDF: D:YYYYMMDDHHmmSS...
    if val.starts_with("D:") && val.len() >= 16 {
        let t = &val[2..16];
        if t.bytes().all(|c| c.is_ascii_digit()) {
            return format!("{}/{}/{} {}:{}:{}", &t[0..4], &t[4..6], &t[6..8], &t[8..10], &t[10..12], &t[12..14]);
        }
    }
    // ISO 紧凑: YYYYMMDDHHMMSSZ
    if val.len() >= 15 && val.ends_with('Z') && val[..14].bytes().all(|c| c.is_ascii_digit()) {
        let t = &val[..14];
        return format!("{}/{}/{} {}:{}:{}", &t[0..4], &t[4..6], &t[6..8], &t[8..10], &t[10..12], &t[12..14]);
    }
    // "YYYY-MM-DD HH:MM:SS[ UTC]"
    if val.len() >= 19 && b[4] == b'-' && b[7] == b'-' {
        let tz = if val.contains("UTC") { " UTC" } else { "" };
        return format!("{}/{}/{} {}{}", &val[0..4], &val[5..7], &val[8..10], &val[11..19], tz);
    }
    // "Mon DD HH:MM:SS YYYY ..."
    let parts: Vec<&str> = val.split_whitespace().collect();
    if parts.len() >= 4 {
        let months = [
            ("Jan", "01"), ("Feb", "02"), ("Mar", "03"), ("Apr", "04"), ("May", "05"), ("Jun", "06"),
            ("Jul", "07"), ("Aug", "08"), ("Sep", "09"), ("Oct", "10"), ("Nov", "11"), ("Dec", "12"),
        ];
        if let Some((_, m)) = months.iter().find(|(a, _)| *a == parts[0]) {
            let day = format!("{:0>2}", parts[1]);
            return format!("{}/{}/{} {}", parts[3], m, day, parts[2]);
        }
    }
    val.to_string()
}

fn row(label: &str, value: &str) -> String {
    format!(
        r#"<div style="display:flex;padding:4px 0;"><span style="width:96px;color:#999;flex-shrink:0;">{}</span><span style="color:#262626;word-break:break-all;">{}</span></div>"#,
        esc(label),
        esc(value)
    )
}

fn prop_row(label: &str, value: &str, small: bool) -> String {
    let style = if small { "font-size:11px;" } else { "" };
    format!(
        r#"<tr><td style="color:#999;width:110px;vertical-align:top;padding:6px 4px;border-bottom:1px solid #f5f5f5;">{}</td><td style="color:#262626;word-break:break-all;padding:6px 4px;border-bottom:1px solid #f5f5f5;{}">{}</td></tr>"#,
        esc(label),
        style,
        esc(value)
    )
}

/// 隐藏右键菜单
pub fn hide() {
    if let Ok(d) = doc() {
        remove_by_id(&d, MENU_ID);
    }
}

/// 显示右键菜单（"验证" / "属性" / "删除"），全部由 Rust 构建
pub fn show(seal_json: &str, client_x: f64, client_y: f64) -> Result<(), JsValue> {
    let d = doc()?;
    remove_by_id(&d, MENU_ID);
    MENU_KEEP.with(|k| k.borrow_mut().clear());

    // 从上下文里取出印章 id，供「删除印章」回调使用。
    // serde_json 已在依赖里，且 ctx 由 lib.rs 构造，含 "id" 字段。
    let seal_id: Option<i64> = serde_json::from_str::<serde_json::Value>(seal_json)
        .ok()
        .and_then(|v| v.get("id").and_then(|i| i.as_i64()));

    // 文档**自带**签章时不给「删除印章」入口。
    //
    // 自带章是原文件里已有的签署结果，不是本次会话落的临时章；删掉它只会让界面
    // 状态与文件实际内容不一致（原文件的 PKCS#7 签名依然在，动不了）。因此这里
    // 直接不生成该项。
    //
    // 判据用文档级 `builtin_seal_count` 而非逐章标志：`PlacedSeal` 没有「是否自带」
    // 字段，但 builtin_seal_count > 0 时 `add_seal`（lib.rs）会拒绝落章，本次会话
    // 根本造不出新章 —— 此刻文档里的每一枚章必然都是自带的，一刀切语义上是准的。
    //
    // 注意：删除项的事件绑定用的是 `if let Some(btn) = ...`，元素不存在时静默跳过，
    // 所以「不生成」不会引出额外错误路径。
    //
    // 方案 A（落章即嵌入）追加一个条件：本会话落的章一旦已嵌入（signed=true），
    // 也不给删除入口。删除只改内存 `seals`、不动 `raw_data`，删了会出现
    // 「界面没有、导出的 PDF 里有」的错位，并作废该签名的 ByteRange。
    // 引擎侧 delete_seal_by_id / delete_note 有同样的兜底守卫，这里只是把入口藏掉。
    let deletable = crate::with_engine(|e| {
        e.doc.state.builtin_seal_count == 0 && !e.doc.state.seals.iter().any(|s| s.signed)
    });

    let (vw, vh) = viewport();
    let menu_w = 120.0;
    // 菜单高度按实际项数算，用于贴边钳制。若固定写三项的高度，只留两项时
    // 菜单会在靠近屏幕底部时被多推上去一整项，明显偏离鼠标。
    // 单项 = padding 10*2 + 14px 字号行高约 20 = 40（实测两项 81、三项 121），
    // 分隔线 1px。这里必须与真实渲染尺寸对齐，否则贴底钳制会偏几个像素。
    let item_h = 40.0;
    let menu_h = if deletable {
        item_h * 3.0 + 2.0
    } else {
        item_h * 2.0 + 1.0
    };
    let left = client_x.min(vw - menu_w - 8.0).max(8.0);
    let top = client_y.min(vh - menu_h - 8.0).max(8.0);

    // 删除项连同其上方分隔线一起按需拼入。
    let delete_row = if deletable {
        r#"<div style="height:1px;background:#f0f0f0;"></div>
  <div id="__seal_menu_delete" style="padding:10px 18px;cursor:pointer;color:#d93026;">删除印章</div>"#
    } else {
        ""
    };

    let body = d.body().ok_or_else(|| JsValue::from_str("无 body"))?;
    let root = d.create_element("div")?;
    root.set_id(MENU_ID);
    root.set_attribute("style", "position:fixed;inset:0;z-index:100000;")?;
    root.set_inner_html(&format!(
        r#"<div style="position:absolute;left:{left}px;top:{top}px;min-width:120px;background:#fff;border:1px solid #e8e8e8;border-radius:6px;box-shadow:0 4px 16px rgba(0,0,0,.12);overflow:hidden;font-family:{font};font-size:14px;color:#262626;">
  <div id="__seal_menu_verify" style="padding:10px 18px;cursor:pointer;">验证</div>
  <div style="height:1px;background:#f0f0f0;"></div>
  <div id="__seal_menu_prop" style="padding:10px 18px;cursor:pointer;">属性</div>
  {delete_row}
</div>"#,
        left = left,
        top = top,
        font = FONT,
        delete_row = delete_row
    ));
    body.append_child(&root)?;
    let root_el: Element = root.clone();

    // 点击空白关闭
    {
        let root_for_cb = root_el.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            if let Some(parent) = root_for_cb.parent_node() {
                let _ = parent.remove_child(&root_for_cb);
            }
        });
        root_el
            .unchecked_ref::<web_sys::EventTarget>()
            .add_event_listener_with_callback("click", cb.as_ref().unchecked_ref())?;
        MENU_KEEP.with(|k| k.borrow_mut().push(cb));
    }

    // 验证
    if let Some(btn) = d.get_element_by_id("__seal_menu_verify") {
        let json = seal_json.to_string();
        let root = root_el.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            if let Some(parent) = root.parent_node() {
                let _ = parent.remove_child(&root);
            }
            let _ = show_verify(&json);
        });
        btn.unchecked_ref::<web_sys::EventTarget>()
            .add_event_listener_with_callback("click", cb.as_ref().unchecked_ref())?;
        MENU_KEEP.with(|k| k.borrow_mut().push(cb));
    }

    // 属性
    if let Some(btn) = d.get_element_by_id("__seal_menu_prop") {
        let json = seal_json.to_string();
        let root = root_el.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            if let Some(parent) = root.parent_node() {
                let _ = parent.remove_child(&root);
            }
            let _ = show_properties(&json);
        });
        btn.unchecked_ref::<web_sys::EventTarget>()
            .add_event_listener_with_callback("click", cb.as_ref().unchecked_ref())?;
        MENU_KEEP.with(|k| k.borrow_mut().push(cb));
    }

    // 删除印章
    // 子模块可直接使用 crate 根的私有 with_engine / refresh_render（同 crate 内可见）。
    if let Some(btn) = d.get_element_by_id("__seal_menu_delete") {
        let root = root_el.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            if let Some(parent) = root.parent_node() {
                let _ = parent.remove_child(&root);
            }
            if let Some(id) = seal_id {
                let ok = crate::with_engine(|e| e.doc.delete_seal_by_id(id).is_ok());
                if ok {
                    crate::refresh_render();
                    // 通知前端刷新签章列表/徽标/角标（引擎重绘不会自动同步 JS 侧状态）
                    notify_front_seals_changed();
                }
            }
        });
        btn.unchecked_ref::<web_sys::EventTarget>()
            .add_event_listener_with_callback("click", cb.as_ref().unchecked_ref())?;
        MENU_KEEP.with(|k| k.borrow_mut().push(cb));
    }

    Ok(())
}

/// 调用前端注册的钩子，让 JS 侧重新拉取签章列表。
/// 由 index.html 提供 `window.__wasm_on_seals_changed`。
fn notify_front_seals_changed() {
    let Some(win) = web_sys::window() else { return };
    if let Ok(v) = js_sys::Reflect::get(&win, &JsValue::from_str("__wasm_on_seals_changed")) {
        if let Ok(f) = v.dyn_into::<js_sys::Function>() {
            let _ = f.call0(&JsValue::NULL);
        }
    }
}

fn append_modal(d: &Document, id: &str, width: f64, html: &str) -> Result<Element, JsValue> {
    let body = d.body().ok_or_else(|| JsValue::from_str("无 body"))?;
    let root = d.create_element("div")?;
    root.set_id(id);
    root.set_attribute(
        "style",
        "position:fixed;inset:0;background:rgba(0,0,0,.28);z-index:100001;display:flex;align-items:center;justify-content:center;",
    )?;
    root.set_inner_html(html);
    body.append_child(&root)?;
    // 宽度通过内层控制，这里仅占位参数
    let _ = width;
    Ok(root)
}

fn bind_close(d: &Document, root: &Element, ids: &[&str]) -> Result<(), JsValue> {
    let root = root.clone();
    let cb = Closure::<dyn FnMut()>::new(move || {
        if let Some(parent) = root.parent_node() {
            let _ = parent.remove_child(&root);
        }
    });
    for id in ids {
        if let Some(el) = d.get_element_by_id(id) {
            el.unchecked_ref::<web_sys::EventTarget>()
                .add_event_listener_with_callback("click", cb.as_ref().unchecked_ref())?;
        }
    }
    DIALOG_KEEP.with(|k| k.borrow_mut().push(cb));
    Ok(())
}

fn show_verify(seal_json: &str) -> Result<(), JsValue> {
    let d = doc()?;
    remove_by_id(&d, VERIFY_ID);
    DIALOG_KEEP.with(|k| k.borrow_mut().clear());

    let v: serde_json::Value = serde_json::from_str(seal_json).unwrap_or(serde_json::Value::Null);
    let info = v.get("seal_info").cloned().unwrap_or(serde_json::Value::Null);
    let s = |k: &str| info.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let signed = v.get("signed").and_then(|x| x.as_bool()).unwrap_or(false);
    let page_index = v.get("page_index").and_then(|x| x.as_u64()).unwrap_or(0);
    let x = v.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let y = v.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let w = v.get("width").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let h = v.get("height").and_then(|x| x.as_f64()).unwrap_or(0.0);

    // 按实际情况生成提示（目前无信任列表、无密码学验签，故结论为"未知"）：
    //  - 完整性：已签署 → 签名应用后文档没有修改；未签署 → 无法判断
    //  - 身份：未签署 → 无签名证书；已签署但无证书信息 → 未获取到证书；有证书 → 不在信任列表
    // 真实验签结果（由引擎 verify_seal_at 计算后并入上下文）
    let vr = v.get("verify").cloned().unwrap_or(serde_json::Value::Null);
    let avail = vr.get("available").and_then(|x| x.as_bool()).unwrap_or(false);
    let digest_ok = vr.get("digest_ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let sig_ok = vr.get("signature_ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let cert_valid = vr.get("cert_valid_now").and_then(|x| x.as_bool()).unwrap_or(false);
    // 只有"真的算了摘要/验了签名"才允许下"已修改/签名无效"的结论
    let digest_checked = vr.get("digest_checked").and_then(|x| x.as_bool()).unwrap_or(false);
    let sig_checked = vr.get("signature_checked").and_then(|x| x.as_bool()).unwrap_or(false);

    let ts = vr.get("trust_status").and_then(|x| x.as_str()).unwrap_or("");
    let (trusted, trust_line): (bool, &str) = match ts {
        "trusted_chain" => (true, "签名者身份有效（证书链可信）。"),
        "trusted_pinned" => (true, "签名者身份有效（证书已信任）。"),
        "untrusted" => (false, "签名者身份未通过校验（证书链无效）。"),
        _ => (false, "签名者身份未知（证书链未受信，未配置对应根证书）。"),
    };

    // ── 封口签名状态（文档级）──────────────────────────────
    //
    // # 为什么单独一行、且**不影响**上面的有效性结论
    //
    // 两个问题必须分开回答：
    //   1. 「这一枚章的签名有效吗」→ 上面的 title（决定性结论）
    //   2. 「保存后的最终状态被固定住了吗」→ 这一行（补充说明）
    //
    // 标准（GB/T 33190）没要求 OFD 必须有封口签名。把「没有封口」判成
    // 「签名无效」会误伤全部历史文件与本功能上线前的产物 —— 它们的签名
    // 本身完全有效，只是少了一层全包保护。所以这里**只陈述事实**，
    // 措辞上明确区分「缺保护」与「已失效」。
    let closure_present = vr
        .get("closure_present")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let closure_checked = vr
        .get("closure_checked")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let closure_ok = vr
        .get("closure_verify_ok")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let closure_count = vr
        .get("closure_sign_count")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let total_sigs = vr
        .get("total_signatures")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let closure_note = vr
        .get("closure_note")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    // 封口签名自己验不过 —— 决定主结论是否要降级（见下方 title 判断）
    let closure_failed = avail && total_sigs > 0 && closure_present && closure_checked && !closure_ok;

    // ── PDF 的 coversToEof（签名覆盖到文件尾）──────────────────
    //
    // 「签过的字节有没有变」由摘要/签名回答；「有没有没签过的字节」由
    // coversToEof 回答：取全文件覆盖终点最大的那条签名（最后一签），
    // 看它的 ByteRange 终点是否等于当前文件长度。尾部多出来的字节
    // 不受任何签名保护，可以塞一个增量版改写显示内容。
    //
    // ⚠️ 只有「当前点开的这一枚就是最后一签」时，covers_to_eof=false
    // 才代表签后追加。前面章（或本枚后面还有续签）end < file_len 属于
    // 正常的多签结构，绝不能报警。
    let covers_to_eof = vr
        .get("covers_to_eof")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    let is_last_signature = vr
        .get("is_last_signature")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let tail_uncovered = vr
        .get("tail_uncovered_bytes")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    // 文档级判决（pdf_verify::analyze 的 verdict），先取出来给下面各档共用。
    // 取值：clean / appended / appended_denied / appended_allowed /
    //       revision_mismatch / undetermined
    let doc_verdict = vr.get("doc_verdict").and_then(|x| x.as_str()).unwrap_or("");

    // ── 签后追加检测：**文档级**，不取决于当前打开的是哪一枚章 ──────────
    //
    // # 为什么不用 `is_last_signature && !covers_to_eof`
    //
    // 那个组合只看「我这一枚的终点是不是文件尾」，两处会漏：
    //
    //   1. 用户点开的是**前面**某一枚 → `is_last_signature=false` →
    //      条件恒假，追加内容完全看不见。
    //   2. `covers_to_eof` 只看最大终点，两枚签名之间挖洞照样为 true。
    //
    // 实测（`test/verify-pdf-docmdp.mjs` D 段）：签后追加 146 字节伪造增量，
    // 点开第一枚章时界面显示绿色「签名有效 · 该文档没有修改」，下面小字却
    // 写着「有 1 个修订未被签名固定」—— 绿勾和红字同时出现，用户只看绿勾。
    //
    // 改用引擎给的 `doc_verdict`：它由「全部签名的 ByteRange 并集 + 修订数」
    // 算出，与"当前点开哪一枚"无关，是真正的整份文件结论。
    //
    // 四档分开处置（措辞与颜色都不同，不能合并）：
    //   appended_denied  —— 追加 + P=1 禁止任何改动  → 红，一票判死
    //   revision_mismatch—— 覆盖到文件尾但修订数对不上 → 红，中间被挖洞
    //   appended         —— 追加且无认证签名可授权   → 红，无人授权
    //   appended_allowed —— 追加但 P≥2 允许填表/加签 → 橙，可能授权，须人工核对
    let doc_appended_denied = avail && doc_verdict == "appended_denied";
    let doc_appended_plain = avail && doc_verdict == "appended";
    let doc_appended_allowed = avail && doc_verdict == "appended_allowed";
    // ── 基线判定：流程完成后被追加了签章 ──
    //
    // 这一档和上面三档的性质不同，必须分开：
    //   · appended* 系列说「文件尾部有不被签名保护的字节」→ 是**篡改**
    //   · post_baseline_sign 说「多了一枚真实合规的章」→ 是**越权**，
    //     不是篡改。证书真、验签过、覆盖到尾，全部合法，只是不该出现。
    //
    // 这也是唯一能发现「第三方在别的签署平台正规加章」的判据 ——
    // 那种操作会让一个 `%%EOF` 与一条签名同步 +1，`unsigned_revisions`
    // 恒为 0，上面所有结构性判据全部失效。
    let doc_post_baseline = avail && doc_verdict == "post_baseline_sign";
    // 基线里记的条数与实际条数，用于把「多了几枚」直接说清楚
    let baseline_present = vr
        .get("baseline_present")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let baseline_sig_count = vr
        .get("baseline_sig_count")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    // 多出来的那些签署人（CN 列表），给人看「谁加的章」
    let baseline_added_names: Vec<String> = vr
        .get("baseline_check")
        .and_then(|c| c.get("added"))
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .map(|e| {
                    let cn = e.get("cn").and_then(|x| x.as_str()).unwrap_or("");
                    let f = e.get("field").and_then(|x| x.as_str()).unwrap_or("");
                    if cn.is_empty() {
                        if f.is_empty() { "未命名签章".to_string() } else { f.to_string() }
                    } else {
                        cn.to_string()
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    // 兜底：引擎没给 `doc_verdict`（旧产物 / 字段缺失）时，退回原来的
    // 「末签 + 未覆盖到文件尾」判据。有了 verdict 之后这条恒为假，
    // 保证判定顺序只有一条主干，不会两处各说一套。
    let eof_uncovered = avail
        && doc_verdict.is_empty()
        && is_last_signature
        && !covers_to_eof;

    // ── DocMDP 认证签名 ──────────────────────────────────────
    //
    // 「签完之后还允许改什么」由认证签名声明。这里的三条事实必须分开看：
    //   · mdp_present   —— 有没有人声明过（多数历史文件没有，不算错）
    //   · mdp_perm      —— 声明了什么级别（1=禁止任何改动，2=可填表加签，3=再加批注）
    //   · mdp_perms_linked —— 声明有没有真的登记到 Catalog /Perms
    //                       （只写签名自身 /Reference 的话，Acrobat 不认）
    //
    // 关键判据：追加是否被授权，全看 `doc_verdict`（见上面四档）。
    // `appended_allowed` 只是「可能授权」，不能判失效，要给橙色而非红色。
    let mdp_present = vr
        .get("mdp_present")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let mdp_perm = vr.get("mdp_perm").and_then(|x| x.as_i64());
    let mdp_perms_linked = vr
        .get("mdp_perms_linked")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let mdp_is_first = vr.get("mdp_is_first").and_then(|x| x.as_bool()).unwrap_or(true);
    let mdp_unique = vr.get("mdp_unique").and_then(|x| x.as_bool()).unwrap_or(true);
    // 修订版本与签名数不自洽 —— **文档级**事实，与「当前点开的是哪一枚」无关。
    //
    // # 为什么不能只在末签上报
    //
    // `covers_to_eof` 是「某一枚签名自己」的属性，所以前面章报「—（非末签）」
    // 是对的。但 `revision_mismatch` 说的是「文件里有几个修订版本、其中几个
    // 没被任何签名固定」—— 这是整份文件的属性。
    //
    // 实测后果（`test/verify-pdf-docmdp.mjs` D 段）：签后追加一个伪造增量，
    // 若用户点开的是**第一枚**章，界面显示「签名有效、该文档没有修改」，
    // 下面小字却写着「有 1 个修订未被签名固定」—— 绿勾和红字同时出现，
    // 用户只会看绿勾。所以这一档必须升格为主结论。
    let revision_mismatch = avail && doc_verdict == "revision_mismatch";
    let unsigned_rev = vr
        .get("unsigned_revisions")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    // 认证签名结构不合规（不是第一签 / 不唯一 / 未登记 /Perms）——
    // 这类问题不判"文档被改"，但也不能默认生效，所以要单独提示。
    let mdp_malformed = avail && mdp_present && (!mdp_is_first || !mdp_unique || !mdp_perms_linked);

    // Some(文案, 是否警告色)
    let closure_line: Option<(String, bool)> = if !avail || total_sigs == 0 {
        // 没有签名或压根不是 OFD（PDF 没有这个概念）→ 不提这件事，
        // 免得用户以为「PDF 也该有封口签名」
        None
    } else if closure_present && closure_checked && !closure_ok {
        // 这一档已经升格为**主结论**（见 title 的 `closure_failed` 分支），
        // 这里只补工程细节（是哪个文件不符），不重复「已被改动」的结论。
        let detail = vr
            .get("closure_error")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        Some((
            if detail.is_empty() {
                "封口签名校验未通过（未取得具体不符的文件）。".to_string()
            } else {
                format!("封口签名校验未通过：{}", detail)
            },
            true,
        ))
    } else if closure_present && closure_checked && closure_ok {
        Some((
            format!(
                "保存后的全部内容已由封口签名固定（共 {} 条签名{}），当前未被改动。",
                total_sigs,
                if closure_count > 1 {
                    format!("，含 {} 条封口", closure_count)
                } else {
                    String::new()
                }
            ),
            false,
        ))
    } else if !closure_note.is_empty() {
        // 缺封口 / 封口后又追加了章 —— 用引擎给的原文
        Some((closure_note, true))
    } else {
        None
    };

    // (标题, 说明行, 背景, 边框, 图标底色, 图标)
    let (title, lines, bg, bd, ico_bg, ico): (&str, Vec<String>, &str, &str, &str, &str) =
        if !signed {
            (
                "签章验证结果未知",
                vec![
                    "该签章尚未签署，无法判断文档是否被修改。".to_string(),
                    "签名者身份未知，因为没有签名证书。".to_string(),
                ],
                "#fffbe6", "#ffe58f", "#faad14", "?",
            )
        } else if sig_checked && !sig_ok {
            (
                "签名无效",
                vec![
                    "签名验证失败，签名数据可能已被篡改。".to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if digest_checked && !digest_ok {
            (
                "签名无效",
                vec![
                    "签名应用后，该文档已被修改。".to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if doc_post_baseline {
            // ── 签署流程完成后，又被追加了真实合规的签章 ──
            //
            // 这一档最容易被误解成「签名无效」，措辞必须极其明确地分开说：
            //   · 原有签章：**有效**（摘要、签名值、证书全过）
            //   · 追加签章：**也是真的**（别的平台的合法章）
            //   · 问题：**没人授权它出现**
            //
            // 如果这里写成「文档已被篡改」，用户会去找"哪一段被改了"，
            // 而实际上一个字节都没改 —— 那会让结论显得不可信。
            let who = if baseline_added_names.is_empty() {
                "未识别签署人".to_string()
            } else {
                baseline_added_names.join("、")
            };
            (
                "签署完成后被追加了印章",
                vec![
                    format!(
                        "签署流程完成时记录为 {} 枚签章，当前文件有 {} 枚，多出 {} 枚：{}。",
                        baseline_sig_count,
                        total_sigs,
                        total_sigs.saturating_sub(baseline_sig_count),
                        who
                    ),
                    "追加的签章本身是真实有效的（证书可信、签名值通过），但它在签署流程结束之后才盖上，签署各方并不知情。"
                        .to_string(),
                    "原有签章未被改动 —— 本次结论不是「文件被篡改」，而是「多出了未经授权的签章」。"
                        .to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if revision_mismatch {
            // ── 修订版本数与签名数不自洽 ──
            //
            // 存在「没被任何签名固定」的增量版本。这类追加可能落在两枚签名
            // 之间（比如在两签之后又追加，然后又被后面的签覆盖），所以
            // `covers_to_eof` 可能仍是 true —— 只靠尾部检测会漏判。
            // 修订数对不上是更稳的判据：每次增量必然新增一个 `%%EOF`。
            let revs = vr.get("revision_count").and_then(|x| x.as_u64()).unwrap_or(0);
            let sig_n = vr.get("total_signatures").and_then(|x| x.as_u64()).unwrap_or(0);
            (
                "文档已被修改",
                vec![
                    format!(
                        "文件包含 {} 个修订版本，但只有 {} 条签名 —— 有 {} 个修订版本未被任何签名固定。",
                        revs, sig_n, unsigned_rev
                    ),
                    "PDF 的每次增量更新都会新增一个 %%EOF 收尾，所以修订数必然等于「签名数 + 原始文档」。"
                        .to_string(),
                    "上方「签名状态」中的本章签名可能仍然有效 —— 追加的版本落在它的保护范围之外。".to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if doc_appended_denied {
            // ── 追加内容违反了认证签名声明的 P=1（禁止任何修改）──
            //
            // 比 `doc_appended_plain` 更重：不仅"尾部有字节没人签"，
            // 而且**签署人明确声明过不许改**。这是性质最恶劣的一档。
            (
                "文档已被修改",
                vec![
                    "认证签名声明了「不允许任何修改」(DocMDP /P 1)，但文件在签署之后又追加了内容。"
                        .to_string(),
                    format!(
                        "尾部有 {} 字节未被任何签名覆盖，且这部分内容超出了签署人授权的范围。",
                        tail_uncovered
                    ),
                    "上方「签名状态」中的本章签名本身可能仍然有效 —— 追加发生在它的保护范围之外。".to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if doc_appended_plain {
            // ── 有追加，且文档里没有可授权的认证签名 ──
            //
            // 尾部那份增量没有任何签名罩住，也没有人能声明"我允许后续变更"，
            // 所以无法证明它是授权的。那部分字节可以改写页面显示，不能给绿勾。
            let covered_ok = if sig_checked && sig_ok {
                "本枚签名对已覆盖字节的摘要与签名值仍然有效，但追加部分不受保护，可据此改写页面显示内容。"
            } else if digest_checked && digest_ok {
                "本枚签名对已覆盖字节的摘要校验仍然通过，但追加部分不受保护，可据此改写页面显示内容。"
            } else {
                "本枚签名的校验未能完整通过，且追加部分不受任何签名保护，可据此改写页面显示内容。"
            };
            (
                "文档已被修改",
                vec![
                    "最后一枚签名之后，文件又被追加了内容（签后增量）。".to_string(),
                    format!(
                        "文件尾部有 {} 字节未被任何签名覆盖（全文件长度与末签 ByteRange 终点不一致）。",
                        tail_uncovered
                    ),
                    covered_ok.to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if doc_appended_allowed {
            // ── 有追加，但认证签名 P≥2，追加**可能**是授权的 ──
            //
            // 这一档不能判死：P=2 允许填表单与继续签名，P=3 再加批注，
            // 所以尾部增量可能是别人合法的续签。但也不能给绿勾 ——
            // 我们没有能力判断那份追加究竟是"合法续签"还是"伪造内容"，
            // 只能如实告知"文件在签署后变过"，让人去核对。
            //
            // 注意：本条结论必须排在 `digest_ok` 的绿色分支之前，
            // 否则"A 签完、B 又追加"依旧显示"该文档没有修改"。
            (
                "文档在签署后被追加了内容",
                vec![
                    format!(
                        "最后一枚签名之后，文件又增加了 {} 字节，这部分内容没有被任何签名覆盖。",
                        tail_uncovered
                    ),
                    format!(
                        "文档带有认证签名 (DocMDP /P {})，允许填写表单与继续签名，因此该追加可能是他人后续的合法操作。",
                        vr.get("mdp_perm").and_then(|x| x.as_i64()).unwrap_or(2)
                    ),
                    "但追加内容本身未经签名保护，也可能被用来改写页面显示 —— 若本次签署不应再有后续操作，请视为文档已变更。"
                        .to_string(),
                    trust_line.to_string(),
                ],
                "#fffbe6", "#ffe58f", "#faad14", "!",
            )
        } else if eof_uncovered {
            // ── 最后一签未覆盖到文件尾 → 尾部的增量没有任何签名罩住 ──
            //
            // 此时本枚签名自身仍有效（摘要/签名都过），但文件在它之后又被
            // 追加了内容；那部分字节可以改写页面显示，所以不能给出
            // 「签名应用后，该文档没有修改」的安心结论。
            let detail = if tail_uncovered > 0 {
                format!("文件尾部有 {} 字节未被任何签名覆盖（存在签后追加的增量）。", tail_uncovered)
            } else {
                "最后一枚签名的 ByteRange 终点与文件长度不一致（存在未被覆盖的字节）。".to_string()
            };
            // 已覆盖字节的校验结论要按实际完成度说，不能对只做了摘要校验的
            // 国密自定义容器（DJ.GMPkiLite）声称"签名值有效"。
            let covered_ok = if sig_checked && sig_ok {
                "本枚签名对已覆盖字节的摘要与签名值仍然有效，但追加部分不受保护，可据此改写页面显示内容。"
            } else if digest_checked && digest_ok {
                "本枚签名对已覆盖字节的摘要校验仍然通过，但追加部分不受保护，可据此改写页面显示内容。"
            } else {
                "本枚签名的校验未能完整通过，且追加部分不受任何签名保护，可据此改写页面显示内容。"
            };
            (
                "文档已被修改",
                vec![
                    "最后一枚签名之后，文件又被追加了内容（签后增量）。".to_string(),
                    detail,
                    covered_ok.to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if closure_failed {
            // ── 封口签名校验失败 → 必须压过「本章签名有效」的绿色结论 ──
            //
            // ## 为什么这一档要排在「签名有效」之前
            //
            // 落章签名按 18.1 排除了三类文件，其中页注释决定「章画在哪」。
            // 所以「挪章」时落章签名照样全绿、封口签名必然失配。
            //
            // 实测现象（`test/verify-ofd-closure-detect.mjs`）：改动
            // `Boundary` 后，落章那条报「签名应用后，该文档没有修改」，
            // 封口那条报「Annotation.xml 摘要不符」。若主结论仍显示绿色
            // 「签名有效」，用户看到勾就放心了，根本不会往下读那行小字 ——
            // 等于把最严重的告警藏在最不显眼的位置。
            //
            // 结论取舍：**整包在保存后被改过**这个事实，比「这一枚章的
            // 签名本身有效」重要得多。宁可让主结论降级为「文档已被修改」，
            // 也不能给出一个让人安心的绿勾。
            (
                "文档已被修改",
                vec![
                    "封口签名（保存时对全包做的签名）校验失败：保存后文档内容发生过变更。"
                        .to_string(),
                    "上方「签名状态」中的本章签名可能仍然有效 —— 落章签名不保护印章位置所在的注释文件，"
                        .to_string(),
                    "因此「章挪了位置」「多出/少了章」这类篡改只能由封口签名发现。".to_string(),
                    trust_line.to_string(),
                ],
                "#fff2f0", "#ffccc7", "#ff4d4f", "×",
            )
        } else if digest_checked && digest_ok {
            let mut lines = vec![
                "签名应用后，该文档没有修改。".to_string(),
                trust_line.to_string(),
            ];
            // 绿勾旁边必须交代「这份文件有没有基线」。
            //
            // 没有基线时，绿勾只证明「结构自洽」，**不能**说明流程结束后
            // 没被追加签章 —— 一次合法的新签名同样会落到这一档。不写这句，
            // 用户会把绿勾理解成「此后没人动过」，那正是要防的误解。
            if baseline_present {
                lines.push(format!(
                    "已核对签署流程基线：签署完成时为 {} 枚签章，当前一致。",
                    baseline_sig_count
                ));
            } else {
                lines.push(
                    "该文件未记录签署流程基线：结构自洽，但无法排除「流程结束后被追加签章」。"
                        .to_string(),
                );
            }
            if !cert_valid {
                let na = vr
                    .get("cert_not_after")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                lines.push(if na.is_empty() {
                    "提示：签名证书不在有效期内。".to_string()
                } else {
                    format!("提示：签名证书已于 {} 到期。", na)
                });
            }
            let full_valid = sig_checked && sig_ok;
            let colors = if full_valid && trusted && cert_valid {
                ("#f6ffed", "#b7eb8f", "#52c41a")
            } else {
                ("#fffbe6", "#ffe58f", "#faad14")
            };
            (
                if full_valid { "签名有效" } else { "签章验证结果未知" },
                lines,
                colors.0,
                colors.1,
                colors.2,
                if full_valid { "✓" } else { "?" },
            )
        } else if !avail {
            (
                "签章验证结果未知",
                vec![
                    "无法获取该签章的签名数据。".to_string(),
                    trust_line.to_string(),
                ],
                "#fffbe6", "#ffe58f", "#faad14", "?",
            )
        } else {
            (
                "签章验证结果未知",
                vec![
                    "无法验证文档是否被修改（暂不支持该签名格式/算法）。".to_string(),
                    trust_line.to_string(),
                ],
                "#fffbe6", "#ffe58f", "#faad14", "?",
            )
        };

    let mut rows = String::new();
    rows.push_str(&row("签章名称", &nonempty(&s("sealName"), "未命名")));
    rows.push_str(&row("签章时间", &fmt_time(&s("signTime"))));
    rows.push_str(&row("签名方法", &nonempty(&s("signMethod"), "-")));
    rows.push_str(&row("签章人", &nonempty(&s("signerName"), "-")));
    rows.push_str(&row("所在页面", &format!("第 {} 页", page_index + 1)));
    rows.push_str(&row("位置", &format!("({}, {})", x.round(), y.round())));
    rows.push_str(&row("大小", &format!("{} × {} pt", w.round(), h.round())));
    rows.push_str(&row("签名状态", if signed { "已签署" } else { "未签署" }));
    // coversToEof：PDF 验签才有这个字段（OFD 走封口签名那套）
    // 这一行回答的是「**本枚签名**是否覆盖到文件尾」：
    //   - 只有最后一签才可能覆盖到文件尾；非末签显示「—」而不是「否」，
    //     否则会把正常的续签结构误读成异常。
    if avail && vr.get("covers_to_eof").is_some() {
        let cov_text = if is_last_signature {
            if covers_to_eof {
                "是（最后一枚签名覆盖到文件尾）".to_string()
            } else if tail_uncovered > 0 {
                format!("否（文件尾部 {} 字节未被任何签名覆盖）", tail_uncovered)
            } else {
                "否（最后一枚签名的覆盖终点与文件长度不一致）".to_string()
            }
        } else {
            "—（本枚不是最后一签，其后还有签名）".to_string()
        };
        rows.push_str(&row("是否覆盖到文件尾", &cov_text));
    }

    // ── 修订版本自洽性 ──
    //
    // PDF 每次增量更新都以 `%%EOF` 收尾，所以：
    //   修订数 − 签名数 − 1(原始文档) > 0  ⇒ 存在没被任何签名固定的修订版本。
    // 这是 `covers_to_eof` 的补充：一枚签名可以既"覆盖到文件尾"、
    // 又跳过中间某些字节（ByteRange 由攻击者重写），此时只看终点会漏判。
    if avail && vr.get("revision_count").is_some() {
        let revs = vr.get("revision_count").and_then(|x| x.as_u64()).unwrap_or(0);
        let unsigned_rev = vr
            .get("unsigned_revisions")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);
        let sig_n = vr
            .get("total_signatures")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);
        let rev_text = if revs == 0 {
            "—".to_string()
        } else if unsigned_rev == 0 {
            format!("{} 个修订 / {} 条签名（自洽）", revs, sig_n)
        } else {
            format!(
                "{} 个修订 / {} 条签名（有 {} 个修订未被签名固定）",
                revs, sig_n, unsigned_rev
            )
        };
        rows.push_str(&row("修订版本", &rev_text));
    }

    // ── DocMDP 认证签名 ──
    //
    // 只在 PDF 且确实存在认证签名时才展示；没有认证签名不写这一行，
    // 免得用户以为「PDF 都该有认证签名」而误判历史文件有问题。
    if avail && mdp_present {
        let (perm_text, perm_tone) = match mdp_perm {
            Some(1) => ("P=1（不允许任何修改）", true),
            Some(2) => ("P=2（允许填写表单与继续签名）", false),
            Some(3) => ("P=3（允许填写表单、继续签名与批注）", false),
            _ => ("级别未知", true),
        };
        if mdp_malformed {
            let mut why: Vec<&str> = Vec::new();
            if !mdp_is_first {
                why.push("不是文档第一签");
            }
            if !mdp_unique {
                why.push("存在多个认证签名");
            }
            if !mdp_perms_linked {
                why.push("未登记于 Catalog /Perms");
            }
            rows.push_str(&row(
                "认证签名(DocMDP)",
                &format!("{} — 结构不合规：{}", perm_text, why.join("、")),
            ));
        } else {
            rows.push_str(&row("认证签名(DocMDP)", perm_text));
        }
        let _ = perm_tone;
    }
    if !s("signCertSn").is_empty() {
        rows.push_str(&row("证书序列号", &s("signCertSn")));
    }
    if !s("certStartTime").is_empty() {
        rows.push_str(&row("证书有效期起", &fmt_time(&s("certStartTime"))));
    }
    if !s("certEndTime").is_empty() {
        rows.push_str(&row("证书有效期止", &fmt_time(&s("certEndTime"))));
    }
    if !s("sealStartTime").is_empty() {
        rows.push_str(&row("签章有效期起", &fmt_time(&s("sealStartTime"))));
    }
    if !s("sealEndTime").is_empty() {
        rows.push_str(&row("签章有效期止", &fmt_time(&s("sealEndTime"))));
    }
    if !s("certIssuer").is_empty() {
        rows.push_str(&row("颁发者", &s("certIssuer")));
    }
    if !s("certAlgorithm").is_empty() {
        rows.push_str(&row("算法标识", &s("certAlgorithm")));
    }

    let lines_html: String = lines
        .iter()
        .map(|l| {
            format!(
                r#"<div style="font-size:13px;color:#595959;line-height:1.9;margin-top:6px;">- {}</div>"#,
                esc(l)
            )
        })
        .collect();

    // 封口状态行 —— 独立成块，与上面的「这一枚章是否有效」视觉上分开，
    // 避免用户把「缺封口」误读成「章无效」
    let closure_html = match &closure_line {
        Some((text, warn)) => {
            let (cbg, cbd, cico, clabel) = if *warn {
                ("#fffbe6", "#ffe58f", "#faad14", "封口状态")
            } else {
                ("#f6ffed", "#b7eb8f", "#52c41a", "封口状态")
            };
            format!(
                r#"  <div style="padding:10px 14px;border-radius:6px;background:{cbg};border:1px solid {cbd};margin-bottom:14px;">
    <div style="font-size:12px;color:#8c8c8c;margin-bottom:4px;">{clabel}</div>
    <div style="font-size:13px;color:#434343;line-height:1.8;">{text}</div>
  </div>"#,
                cbg = cbg,
                cbd = cbd,
                clabel = clabel,
                text = esc(text)
            )
        }
        None => String::new(),
    };

    let html = format!(
        r#"<div style="width:520px;max-height:82vh;overflow:auto;background:#fff;border-radius:8px;box-shadow:0 8px 32px rgba(0,0,0,.18);padding:18px 20px;box-sizing:border-box;font-family:{font};font-size:13px;color:#262626;">
  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:14px;">
    <span style="font-size:15px;font-weight:500;">签章验证结果</span>
    <span id="__seal_verify_close" style="cursor:pointer;color:#999;font-size:18px;line-height:1;padding:0 2px;">×</span>
  </div>
  <div style="padding:12px 14px;border-radius:6px;background:{bg};border:1px solid {bd};margin-bottom:14px;">
    <div style="display:flex;gap:10px;align-items:flex-start;">
      <div style="width:22px;height:22px;border-radius:50%;background:{ico_bg};color:#fff;display:flex;align-items:center;justify-content:center;font-size:13px;flex-shrink:0;margin-top:1px;">{ico}</div>
      <div>
        <div style="font-size:15px;font-weight:500;margin-bottom:8px;">{title}</div>
        {lines_html}
      </div>
    </div>
  </div>
{closure_html}
  <div>{rows}</div>
  <div style="text-align:right;margin-top:14px;"><button id="__seal_verify_ok" style="padding:6px 20px;border:1px solid #d9d9d9;background:#fff;border-radius:4px;cursor:pointer;font-size:13px;">关闭</button></div>
</div>"#,
        font = FONT,
        bg = bg,
        bd = bd,
        ico_bg = ico_bg,
        ico = ico,
        title = esc(title),
        lines_html = lines_html,
        closure_html = closure_html,
        rows = rows
    );

    let root = append_modal(&d, VERIFY_ID, 520.0, &html)?;
    bind_close(&d, &root, &["__seal_verify_close", "__seal_verify_ok"])?;
    Ok(())
}

fn show_properties(seal_json: &str) -> Result<(), JsValue> {
    let d = doc()?;
    remove_by_id(&d, PROP_ID);
    DIALOG_KEEP.with(|k| k.borrow_mut().clear());

    let v: serde_json::Value = serde_json::from_str(seal_json).unwrap_or(serde_json::Value::Null);
    let info = v.get("seal_info").cloned().unwrap_or(serde_json::Value::Null);
    let s = |k: &str| info.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let n = |k: &str| info.get(k).and_then(|x| x.as_f64());
    let signed = v.get("signed").and_then(|x| x.as_bool()).unwrap_or(false);
    let page_index = v.get("page_index").and_then(|x| x.as_u64()).unwrap_or(0);
    let x = v.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let y = v.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let w = v.get("width").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let h = v.get("height").and_then(|x| x.as_f64()).unwrap_or(0.0);

    let seal_type = match info.get("sealType").and_then(|x| x.as_i64()) {
        Some(0) => "印章注释".to_string(),
        Some(1) => "数字签名域".to_string(),
        Some(t) => format!("类型 {}", t),
        None => "-".to_string(),
    };
    let cert_data = {
        let cd = s("certData");
        if cd.chars().count() > 120 {
            format!("{}...", cd.chars().take(120).collect::<String>())
        } else if cd.is_empty() {
            "-".to_string()
        } else {
            cd
        }
    };

    let mut rows = String::new();
    rows.push_str(&prop_row("签章名称", &nonempty(&s("sealName"), "未命名"), false));
    rows.push_str(&prop_row("签章编号", &nonempty(&s("sealId"), "-"), false));
    rows.push_str(&prop_row("签章类型", &seal_type, false));
    rows.push_str(&prop_row("所在页面", &format!("第 {} 页", page_index + 1), false));
    rows.push_str(&prop_row("签名方法", &nonempty(&s("signMethod"), "-"), false));
    rows.push_str(&prop_row("签章时间", &fmt_time(&s("signTime")), false));
    rows.push_str(&prop_row("签章人", &nonempty(&s("signerName"), "-"), false));
    rows.push_str(&prop_row("签章证书序列号", &nonempty(&s("signCertSn"), "-"), true));
    rows.push_str(&prop_row("签章证书颁发者", &nonempty(&s("certIssuer"), "-"), true));
    rows.push_str(&prop_row("签章证书 DN", &nonempty(&s("certSubject"), "-"), true));
    rows.push_str(&prop_row("签章证书起始时间", &fmt_time(&s("certStartTime")), false));
    rows.push_str(&prop_row("签章证书终止时间", &fmt_time(&s("certEndTime")), false));
    rows.push_str(&prop_row("签章证书算法标识", &nonempty(&s("certAlgorithm"), "-"), false));
    rows.push_str(&prop_row("签章证书数据", &cert_data, true));
    rows.push_str(&prop_row("位置 (pt)", &format!("({}, {})", x.round(), y.round()), false));
    rows.push_str(&prop_row("尺寸 (pt)", &format!("{} × {}", w.round(), h.round()), false));
    let physical = format!(
        "{} × {}",
        n("width").map(|v| v.round().to_string()).unwrap_or_else(|| "-".to_string()),
        n("height").map(|v| v.round().to_string()).unwrap_or_else(|| "-".to_string())
    );
    rows.push_str(&prop_row("物理尺寸 (mm)", &physical, false));
    rows.push_str(&prop_row("签名状态", if signed { "已签署" } else { "未签署" }, false));
    rows.push_str(&prop_row("来源", &nonempty(&s("origin"), "PDF 文档"), false));

    let html = format!(
        r#"<div style="width:560px;max-height:82vh;overflow:auto;background:#fff;border-radius:8px;box-shadow:0 8px 32px rgba(0,0,0,.18);padding:18px 20px;box-sizing:border-box;font-family:{font};font-size:13px;color:#262626;">
  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:12px;">
    <span style="font-size:15px;font-weight:500;">电子签章信息</span>
    <span id="__seal_prop_close" style="cursor:pointer;color:#999;font-size:18px;line-height:1;padding:0 2px;">×</span>
  </div>
  <table style="width:100%;font-size:13px;border-collapse:collapse;">{rows}</table>
  <div style="text-align:right;margin-top:14px;"><button id="__seal_prop_ok" style="padding:6px 20px;border:1px solid #d9d9d9;background:#fff;border-radius:4px;cursor:pointer;font-size:13px;">关闭</button></div>
</div>"#,
        font = FONT, rows = rows
    );

    let root = append_modal(&d, PROP_ID, 560.0, &html)?;
    bind_close(&d, &root, &["__seal_prop_close", "__seal_prop_ok"])?;
    Ok(())
}
