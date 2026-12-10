//! 中文字体注册表 — 存放供 font_embed 取用的中文字体字节
//!
//! 定位：**只是字体字节的仓库**，不做任何 PDFium 交互。
//!
//! PDF 里「未内嵌轮廓」的 CJK 字体需要一份可用的字体文件作为替代轮廓。
//! 浏览器端取回字体文件后经 `register_font()` 存入本注册表，
//! 由 `font_embed` 在 load_file 阶段取出并**真正嵌进 PDF 本身**
//! （重写 FontFile2 + /W 字宽表），之后 PDFium 按常规内嵌字体渲染。
//!
//! 曾经的 `ChineseFontProvider`（实现 PdfiumCustomFontProvider trait，让 PDFium
//! 在缺字体时回调取字节）已删除：pdfium-render 会把本 wasm 模块的函数指针交给
//! PDFium 的 FPDF_SetSystemFontInfo，但 PDFium 运行在独立 wasm 模块中，
//! 跨模块 call_indirect 会 trap，该实现从未生效。

use wasm_bindgen::prelude::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

// ============================================================
// 全局字体注册表 — JS 端通过 register_font() 注入字体数据
// ============================================================

/// 已注册的字体数据，key 为字体名（小写），value 为 TTF/OTF 字体的原始字节
static FONT_REGISTRY: LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 从 JS 端注册一个字体文件的数据
/// name: 字体名称（如 "NotoSansSC"，也可以用别名如 "song"）
/// data: 字体文件的原始字节（TTF 或 OTF 格式）
#[wasm_bindgen]
pub fn register_font(name: &str, data: Vec<u8>) {
    let key = name.to_lowercase();
    web_sys::console::log_1(&format!(
        "[font_provider] 注册字体: name={} key={} size={}KB",
        name, key, data.len() / 1024
    ).into());

    if let Ok(mut registry) = FONT_REGISTRY.lock() {
        registry.insert(key, data.clone());

        // 同时注册为常见中文字体的别名，方便 PDF 请求时自动匹配
        let aliases = [
            "notosanssc", "notosanssc-regular",
            "stsong-light", "stsong", "simsun", "nsimsun",
            "fangsong", "stfangsong", "song",
            "simhei", "stheiti", "hei",
            "stkaiti", "kaiti", "kai",
            "microsoftyahei", "msyh",
            "default",
        ];
        for alias in aliases {
            if !registry.contains_key(alias) {
                registry.insert(alias.to_string(), data.clone());
            }
        }
    }
}

/// 检查是否已有系统字体（供 render.rs 判断是否注册字体提供器）
pub fn has_system_font() -> bool {
    if let Ok(registry) = FONT_REGISTRY.lock() {
        !registry.is_empty()
    } else {
        false
    }
}

/// 清空字体注册表
#[wasm_bindgen]
pub fn clear_fonts() {
    if let Ok(mut registry) = FONT_REGISTRY.lock() {
        registry.clear();
    }
}

// ============================================================
// 字体名映射表 — PDF 内部字体名 → 注册的替代字体名
// ============================================================

/// PDF 中常见 CID 中文字体名到替代字体名的映射
fn map_font_name(font_face: &str) -> Option<String> {
    let lower = font_face.to_lowercase();

    // 精确匹配
    let mapped = match lower.as_str() {
        // 宋体家族
        "stsong-light" | "stsong-light-regular" | "stsong"
        | "simsun" | "simsun-extb" | "nsimsun"
        | "songti-sc" | "songti-sc-regular" | "fangsong"
        | "fangsong-regular" | "stfangsong" => "song",
        // 黑体家族
        "stheiti" | "stheiti-regular" | "stheiti-light"
        | "simhei" | "heiiti-sc" | "heiiti-sc-medium"
        | "microsoftyahei" | "microsoftyaheiui" => "hei",
        // 楷体家族
        "stkaiti" | "stkaiti-regular" | "kaiti-sc"
        | "kaiti-sc-regular" | "kaiti" => "kai",
        // 通用中文字体名
        "notosanssc" | "notosanssc-regular" | "notoserifsc"
        | "sourcehansanssc" | "sourcehansanssc-regular"
        | "wenquanyimicrohei" | "wenquanyizenhei" => "song",
        _ => "",
    };

    if !mapped.is_empty() {
        return Some(mapped.to_string());
    }

    // 模糊匹配: 包含中文关键词
    if lower.contains("song") { return Some("song".to_string()); }
    if lower.contains("hei") { return Some("hei".to_string()); }
    if lower.contains("kai") { return Some("kai".to_string()); }

    // 模糊匹配: 包含 cjk/gb 等关键词的 CID 字体
    if lower.contains("cjk") || lower.contains("gb") || lower.contains("big5")
        || lower.contains("cn") || lower.contains("chinese") {
        return Some("song".to_string());
    }

    None
}

/// 从注册表中取出字体字节 (供 font_embed 模块在运行时嵌入 PDF 使用)
pub fn get_registered_font(name: &str) -> Option<Vec<u8>> {
    if let Ok(registry) = FONT_REGISTRY.lock() {
        if let Some(data) = registry.get(&name.to_lowercase()) {
            return Some(data.clone());
        }
    }
    None
}
