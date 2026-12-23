//! 文档渲染模块 — 基于 PDFium 的真实 PDF 渲染 + Canvas 2D
//!
//! 替代原 Qt WASM 渲染管线:
//!   - PDF 文档: 使用 pdfium-render 在 WASM 内部渲染为位图,绘制到 Canvas
//!   - 全部页面一次性渲染, 垂直堆叠在滚动容器中, 实现丝滑连续滚动
//!   - OFD 文档: 使用 Canvas 2D 占位渲染(待实现完整 OFD 解析)
//!   - 印章叠加: Canvas 覆盖层绘制

use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};
use pdfium_render::prelude::*;
use crate::types::*;
use crate::ofd_parser;

// ============================================================
// PDFium 全局单例 — 只初始化一次,避免重复绑定报错
// ============================================================

static mut PDFIUM: Option<Pdfium> = None;
static PDFIUM_INIT: std::sync::Once = std::sync::Once::new();

fn get_pdfium() -> Result<&'static Pdfium, JsValue> {
    unsafe {
        PDFIUM_INIT.call_once(|| {
            // 中文字体：本项目不注册运行时字体提供器（set_custom_font_provider）。
            // 原因：pdfium-render 会把本 wasm 模块的函数指针交给 PDFium 的
            // FPDF_SetSystemFontInfo，而 PDFium 运行在独立的 wasm 模块中，
            // 跨模块 call_indirect 会 trap。
            //
            // 替代方案（当前采用）：由 font_embed 在 load_file 阶段把中文字体
            // 真正**嵌进 PDF 本身**（重写 FontFile2 + /W 字宽表），之后 PDFium
            // 按常规内嵌字体渲染。这样既不需要跨模块回调，也不会有字宽/字形失真。
            // 已内嵌字体一律跳过，交还 PDFium 原生渲染。
            web_sys::console::log_1(&"[render] PDFium 实例初始化 (中文由 font_embed 内嵌处理)".into());
            let pdfium = Pdfium::default();
            PDFIUM = Some(pdfium);
        });
        PDFIUM.as_ref()
            .ok_or_else(|| JsValue::from_str("PDFium 初始化失败"))
    }
}

/// 用 PDFium 文本搜索获取命中。
/// 每一次命中返回 (page_index, 该命中的矩形列表)，坐标已转成页面坐标（点，原点左上）。
/// 注意：一处命中可能由多个文本段矩形组成（例如"甲""方"分属不同文本段），
/// 不能把每个矩形当成一次独立命中，否则"下一个/上一个"会只高亮其中一个字。
pub(crate) fn find_pdf_text_hits(raw: &[u8], query: &str) -> Vec<(u32, Vec<(f64, f64, f64, f64)>)> {
    let mut out: Vec<(u32, Vec<(f64, f64, f64, f64)>)> = Vec::new();
    if query.is_empty() {
        return out;
    }
    let pdfium = match get_pdfium() {
        Ok(p) => p,
        Err(_) => return out,
    };
    let doc = match pdfium.load_pdf_from_byte_vec(raw.to_vec(), None) {
        Ok(d) => d,
        Err(_) => return out,
    };
    let options = PdfSearchOptions::new();
    for (i, page) in doc.pages().iter().enumerate() {
        let page_h = page.height().value as f64;
        let text = match page.text() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let search = match text.search(query, &options) {
            Ok(s) => s,
            Err(_) => continue,
        };
        while let Some(segments) = search.find_next() {
            let mut rects: Vec<(f64, f64, f64, f64)> = Vec::new();
            for seg in segments.iter() {
                let r = seg.bounds();
                let left = r.left().value as f64;
                let top = r.top().value as f64;
                let right = r.right().value as f64;
                let bottom = r.bottom().value as f64;
                let w = (right - left).max(1.0);
                let h = (top - bottom).max(1.0);
                rects.push((left, page_h - top, w, h));
            }
            if !rects.is_empty() {
                out.push((i as u32, rects));
            }
        }
    }
    out
}

// ============================================================
// 渲染引擎配置
// ============================================================

/// 页面之间的间距(px)。多页文档靠这条缝隙区分"一页一页"，
/// 8px 在 100% 缩放下几乎不可见（且旧版被 #screen::before 的白纸盖住），
/// 调整为 16px 让分页边界清晰可辨。
const PAGE_GAP: i32 = 16;

#[derive(Debug, Clone)]
pub struct RenderConfig {
    pub zoom: f64,
    pub page_mode: PageMode,
    pub columns: u32,
    pub rotation: i32,
    pub show_toolbar: bool,
    pub show_menu: bool,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            page_mode: PageMode::FitWidth,
            columns: 1,
            rotation: 0,
            show_toolbar: true,
            show_menu: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageMode {
    SinglePage = 1,
    FitWidth = 2,
    FitPage = 4,
    MultiColumn = 8,
    Continuous = 16,
    Original = 32,
    TwoPage = 64,
}

// ============================================================
// 惰性渲染策略
// ============================================================

/// 可视区上下各预渲染多少像素。约半页的高度,
/// 让快速滚动时下一屏已经在画, 但不会一上来就画很多页。
const LAZY_MARGIN_PX: f64 = 420.0;
/// 一次惰性渲染最多补画几页, 防止"滚到很远"时一次性卡死。
const LAZY_MAX_PER_BATCH: usize = 3;

/// 阶段性耗时打点开关。
///
/// 打开后在控制台输出 `[profile] xxx 123 ms`，用于定位打开慢在哪一段。
/// 关闭时只付一次布尔判断，不产生字符串格式化与 console 调用。
const PROFILE_TIMING: bool = true;

/// 输出一条 `[profile]` 耗时日志（受 `PROFILE_TIMING` 控制）。
fn profile_log(msg: &str, elapsed_ms: f64) {
    if PROFILE_TIMING {
        web_sys::console::log_1(&format!("[profile] {} {:.0} ms", msg, elapsed_ms).into());
    }
}

/// 占位 canvas 的底纹。
///
/// 未渲染的页是**空 canvas**（不是白底），保持默认透明会露出容器的灰色底，
/// 观感上像"页面缺失"。这里给它一个白底，视觉上就是一页尚未绘制的白纸。
const PLACEHOLDER_BG: &str = " background: #fff;";

// ============================================================
// 渲染引擎
// ============================================================

pub struct RenderEngine {
    config: RenderConfig,
    container_id: String,
    current_page: u32,
    /// 每页的版面信息（创建占位 canvas 时算好，惰性渲染直接取用）
    layout: Vec<PageLayout>,
    /// 已真正绘制位图的页（惰性渲染据此跳过重复渲染）
    painted: std::collections::HashSet<u32>,
}

/// 单页版面信息
#[derive(Clone, Copy)]
struct PageLayout {
    /// PDF 页面逻辑尺寸（pt）
    page_w: f64,
    page_h: f64,
    /// canvas 像素尺寸
    target_w: i32,
    target_h: i32,
}

impl RenderEngine {
    pub fn new(container_id: &str) -> Self {
        Self {
            config: RenderConfig::default(),
            container_id: container_id.to_string(),
            current_page: 0,
            layout: Vec::new(),
            painted: std::collections::HashSet::new(),
        }
    }

    // ===== 页面模式 =====

    /// 设置页面模式。
    ///
    /// 返回 `true` 表示配置确实发生了变化（调用方据此决定是否需要重新渲染）。
    /// 【性能关键】原实现无条件重渲染全部页面，而打开文件后前端紧接着会调用
    /// `SetPageMode(1,100)`，导致同一份文档被完整渲染两遍（PDFium 逐页位图 +
    /// putImageData），这是"打开比原生引擎慢很多"的主要来源之一。
    pub fn set_page_mode(&mut self, mode: i32, param: i32) -> bool {
        let before = (self.config.page_mode, self.config.zoom, self.config.columns);
        match mode {
            1 => {
                self.config.page_mode = PageMode::Original;
                self.config.zoom = param as f64 / 100.0;
            }
            2 => self.config.page_mode = PageMode::FitWidth,
            4 => self.config.page_mode = PageMode::FitPage,
            8 => {
                self.config.page_mode = PageMode::MultiColumn;
                self.config.columns = param as u32;
            }
            32 => {
                self.config.page_mode = PageMode::Original;
                self.config.zoom = 1.0;
            }
            _ => {}
        }
        let after = (self.config.page_mode, self.config.zoom, self.config.columns);
        before != after
    }

    // ===== 指针事件控制 =====

    /// 切换全部页面 canvas 的 `pointer-events`。
    ///
    /// ## 为什么只改 `pointer-events` 而不是重写整个 `style`
    ///
    /// 旧实现读 `canvas.get_attribute("width/height")` 重建整条 style。但占位 canvas
    /// 的后备缓冲是 **1×1**（见 `create_page_canvas`，为省内存故意的），于是
    /// style 里被写成 `width: 1px; height: 1px` —— 进入落章模式的一瞬间，
    /// 整篇文档的 canvas 全部塌成 1px，页面视觉上直接消失、滚动高度也跟着崩。
    /// 真正决定布局尺寸的是 CSS 的 `width/height`（在 style 里），与 `width` 属性无关，
    /// 因此这里只对 style 做单点修改。
    ///
    /// ## 为什么"关闭"时要移除属性而不是写 `none`
    ///
    /// 退出落章模式后 canvas 必须能继续接收点击（左键选中签章、右键弹验证菜单
    /// 都依赖 `e.target` 命中 canvas）。旧实现写 `pointer-events: none`，点击会
    /// 直接穿过 canvas 落到 `#screen` 上，命中测试就再也拿不到页码。
    pub fn set_pointer_events(&self, enabled: bool) -> Result<(), JsValue> {
        let window = web_sys::window().ok_or(JsValue::from_str("无 window"))?;
        let document = window.document().ok_or(JsValue::from_str("无 document"))?;

        let container = document
            .get_element_by_id(&self.container_id)
            .ok_or_else(|| JsValue::from_str("找不到容器"))?;

        // 遍历全部子元素, 处理 canvas 元素
        let mut child = container.first_element_child();
        while let Some(el) = child {
            if el.tag_name().to_lowercase() == "canvas" {
                if let Ok(html_el) = el.clone().dyn_into::<web_sys::HtmlElement>() {
                    let style = html_el.style();
                    if enabled {
                        style.set_property("pointer-events", "auto").ok();
                    } else {
                        // 移除即回到默认值 auto，正是我们要的"可交互"
                        style.remove_property("pointer-events").ok();
                    }
                }
            }
            child = el.next_element_sibling();
        }
        Ok(())
    }

    // ===== 页面导航 (兼容旧 API, 现在主要由 JS 滚动控制) =====

    pub fn set_current_page(&mut self, page: u32, max_page: u32) {
        self.current_page = page.min(max_page.saturating_sub(1));
    }

    pub fn get_current_page(&self) -> u32 {
        self.current_page
    }

    pub fn next_page(&mut self, max_page: u32) {
        if self.current_page + 1 < max_page {
            self.current_page += 1;
        }
    }

    pub fn prev_page(&mut self) {
        if self.current_page > 0 {
            self.current_page -= 1;
        }
    }

    // ===== 清除全部页面 canvas =====

    fn clear_all_canvases(&self) {
        let window = match web_sys::window() {
            Some(w) => w,
            None => return,
        };
        let document = match window.document() {
            Some(d) => d,
            None => return,
        };
        let container = match document.get_element_by_id(&self.container_id) {
            Some(c) => c,
            None => return,
        };

        // 移除以 __pg_ 开头的 canvas 子元素
        let mut to_remove: Vec<web_sys::Element> = Vec::new();
        let mut child = container.first_element_child();
        while let Some(el) = child {
            if el.tag_name().to_lowercase() == "canvas" {
                if el.id().starts_with("__pg_") {
                    to_remove.push(el.clone());
                }
            }
            child = el.next_element_sibling();
        }
        for el in to_remove {
            container.remove_child(&el).ok();
        }
    }

    // ===== 主渲染入口 =====

    /// 刷新渲染 — 渲染全部页面为连续滚动画布
    pub fn refresh(&mut self, doc_state: &DocState) -> Result<(), JsValue> {
        // 先清除旧页面
        self.clear_all_canvases();
        // 版面与已绘标记必须随文档/缩放变化一并失效
        self.layout.clear();
        self.painted.clear();

        // 二次防御：检查是否可以渲染
        if !doc_state.is_opened || doc_state.raw_data.is_empty() || doc_state.page_count == 0 {
            web_sys::console::warn_1(&"[refresh] 无法渲染：文档未打开或数据为空或无页面".into());
            return Ok(());
        }

        match doc_state.doc_type {
            DocType::Pdf => self.render_all_pdf_pages(doc_state)?,
            DocType::Ofd => self.render_all_ofd_pages(doc_state)?,
        }

        // 通知 JS 重新绑定滚动监听
        let js = r#"
        (function() {
            if (typeof window.__wasm_on_pages_rendered === 'function') {
                window.__wasm_on_pages_rendered();
            }
        })()
        "#;
        js_sys::eval(js).ok();

        Ok(())
    }

    /// 计算当前可视区（容器内容坐标），供惰性渲染判断哪些页需要真正绘制。
    ///
    /// 返回 `(视口上部 y, 视口下部 y)`，已向外各扩 `LAZY_MARGIN_PX`。
    ///
    /// ## 为什么不用 `scrollTop + clientHeight`
    ///
    /// 踩过两次坑，都出现在"打开文档的瞬间"这一次调用上：
    ///
    /// 1. 滚动不一定发生在 `#screen` 上。本页结构是 `.doc-body`（滚动容器）
    ///    包着 `#screen`（canvas 容器）。对着 `#screen` 读 `scrollTop` 永远是 0，
    ///    而它的 `clientHeight` 等于内容总高，视口会被算成"整篇文档"。
    /// 2. 于是改成沿祖先链找 `scrollHeight > clientHeight` 的元素。结果依然错：
    ///    本函数在 `render_all_pdf_pages` 里紧跟 `appendChild` 之后调用，
    ///    此刻 20 个 canvas 刚挂上 DOM，**浏览器还没重排**，
    ///    `.doc-body` 的 `scrollHeight` 仍等于 `clientHeight`（都是 800），
    ///    判定"不可滚动"而被跳过，又一路退到 `#screen` → 视口再变整篇文档
    ///    → 首屏画出来的是中间那几页（按到视口中心距离排序）。
    ///
    /// 现在改用 `getBoundingClientRect()` 直接量容器在视口中的位置。
    /// 该调用会**强制同步布局**（flush pending layout），不依赖重排是否已发生；
    /// 同时"谁在滚动"这件事被彻底绕开 —— 无论 scrollTop 落在哪一层，
    /// 容器内容顶部的屏幕坐标都会如实反映滚动量。
    fn lazy_view_range(&self) -> Option<(f64, f64)> {
        let window = web_sys::window()?;
        let document = window.document()?;
        let container = document.get_element_by_id(&self.container_id)?;

        // 容器内容顶边在视口中的 y 坐标（会随任意祖先滚动而移动）
        // Element 本身没有 getBoundingClientRect，需转成 HtmlElement
        let cont_rect = container
            .clone()
            .dyn_into::<web_sys::HtmlElement>()
            .ok()?
            .get_bounding_client_rect();
        let cont_top = cont_rect.top();

        // 窗口可视区（屏幕坐标）
        let mut vis_top = 0.0f64;
        let mut vis_bottom = window.inner_height().ok()?.as_f64()?;

        // 沿祖先链收紧：祖先元素的盒边界之外的内容看不见。
        // 例：`.doc-body` 高 800、窗口高 1000，真正可见的只有中间 800。
        let mut cur = container.parent_element();
        let mut guard = 0;
        while let Some(el) = cur {
            guard += 1;
            if guard > 16 {
                break;
            }
            if let Ok(html_el) = el.clone().dyn_into::<web_sys::HtmlElement>() {
                let r = html_el.get_bounding_client_rect();
                if r.height() > 0.0 {
                    vis_top = vis_top.max(r.top());
                    vis_bottom = vis_bottom.min(r.bottom());
                }
            }
            cur = el.parent_element();
        }
        if vis_bottom <= vis_top {
            return None;
        }

        // 换成"相对容器内容顶部"的坐标
        let view_top = (vis_top - cont_top).max(0.0);
        let view_bottom = (vis_bottom - cont_top).max(view_top);

        let top = (view_top - LAZY_MARGIN_PX).max(0.0);
        let mut bottom = view_bottom + LAZY_MARGIN_PX;

        // 【兜底】视口高度不该接近整篇文档。若真算出这种结果（说明上面某步
        // 仍然失真），宁可只画首屏，也不要把全篇都渲染一遍 —— 那正是惰性
        // 渲染要避免的开销。首屏取"前一页半"。
        let total_h: f64 = self
            .layout
            .iter()
            .map(|l| l.target_h as f64 + PAGE_GAP as f64)
            .sum();
        if total_h > 0.0 && (bottom - top) > total_h * 0.6 {
            let first_h = self.layout.first().map(|l| l.target_h as f64).unwrap_or(842.0);
            bottom = first_h * 1.5 + LAZY_MARGIN_PX;
        }

        Some((top, bottom))
    }

    /// 页面在文档中的纵向范围 `(top, bottom)`（含页间距按页高均摊后的近似值）。
    ///
    /// 与 `create_page_canvas` 设置的样式保持一致：
    /// 每页 `height: target_h px` + `margin-bottom: PAGE_GAP px`（末页无外边距）。
    fn page_doc_range(&self, page_idx: u32) -> Option<(f64, f64)> {
        let layout = self.layout.get(page_idx as usize)?;
        let mut top = 0.0;
        for i in 0..page_idx {
            let l = self.layout.get(i as usize)?;
            top += l.target_h as f64 + PAGE_GAP as f64;
        }
        let bottom = top + layout.target_h as f64;
        Some((top, bottom))
    }

    /// 惰性渲染主逻辑：只为"可视区附近且尚未绘制"的页面真正渲染位图。
    ///
    /// 要求 `self.layout` 已填好、占位 canvas 已创建。
    /// 返回本次实际渲染的页数。
    fn render_visible_pdf_pages(&mut self, doc_state: &DocState) -> Result<usize, JsValue> {
        let pdfium = get_pdfium()?;
        let document = pdfium
            .load_pdf_from_byte_slice(&doc_state.raw_data, None)
            .map_err(|e| JsValue::from_str(&format!("PDF 加载失败: {}", e)))?;
        self.render_visible_pdf_pages_with(&document, doc_state)
    }

    /// `render_visible_pdf_pages` 的实现体，文档由调用方提供以复用解析结果。
    fn render_visible_pdf_pages_with(
        &mut self,
        document: &pdfium_render::prelude::PdfDocument,
        doc_state: &DocState,
    ) -> Result<usize, JsValue> {
        let Some((view_top, view_bottom)) = self.lazy_view_range() else {
            // 拿不到视口信息时退化为"渲染第一页", 保证至少能看到内容
            return self.paint_pdf_page_batch_with(document, doc_state, &[0]);
        };

        // 挑出可视区附近且未绘制的页
        let mut candidates: Vec<u32> = Vec::new();
        for idx in 0..self.layout.len() as u32 {
            if self.painted.contains(&idx) {
                continue;
            }
            if let Some((top, bottom)) = self.page_doc_range(idx) {
                // 与视口有交集即命中（已含 LAZY_MARGIN_PX 余量）
                if bottom >= view_top && top <= view_bottom {
                    candidates.push(idx);
                }
            }
        }

        if candidates.is_empty() {
            return Ok(0);
        }
        // 优先靠近视口中心的页：按"页中心到视口中心距离"排序，并限制单批数量
        let view_center = (view_top + view_bottom) / 2.0;
        candidates.sort_by(|a, b| {
            let ca = self.page_doc_range(*a).map(|(t, b2)| (t + b2) / 2.0).unwrap_or(0.0);
            let cb = self.page_doc_range(*b).map(|(t, b2)| (t + b2) / 2.0).unwrap_or(0.0);
            (ca - view_center).abs().partial_cmp(&(cb - view_center).abs()).unwrap_or(std::cmp::Ordering::Equal)
        });
        candidates.truncate(LAZY_MAX_PER_BATCH);

        self.paint_pdf_page_batch_with(document, doc_state, &candidates)
    }

    /// 真正把指定页渲染成位图并写入对应的占位 canvas。
    ///
    /// `preloaded` 允许复用调用方已加载好的 `PdfDocument`，避免同一份 PDF
    /// 被 PDFium 解析两次（实测 5.5MB / 68 页文档单次加载 ~100-150ms）。
    fn paint_pdf_page_batch(&mut self, doc_state: &DocState, pages: &[u32]) -> Result<usize, JsValue> {
        let pdfium = get_pdfium()?;
        let t_reload0 = js_sys::Date::now();
        let document = pdfium
            .load_pdf_from_byte_slice(&doc_state.raw_data, None)
            .map_err(|e| JsValue::from_str(&format!("PDF 加载失败: {}", e)))?;
        profile_log("按需绘制时重新载入 PDFium 文档", js_sys::Date::now() - t_reload0);
        self.paint_pdf_page_batch_with(&document, doc_state, pages)
    }

    /// `paint_pdf_page_batch` 的实现体，文档由调用方提供。
    fn paint_pdf_page_batch_with(
        &mut self,
        document: &pdfium_render::prelude::PdfDocument,
        doc_state: &DocState,
        pages: &[u32],
    ) -> Result<usize, JsValue> {
        if pages.is_empty() {
            return Ok(0);
        }

        let window = web_sys::window().ok_or(JsValue::from_str("无 window"))?;
        let document_js = window.document().ok_or(JsValue::from_str("无 document"))?;

        let mut painted_count = 0usize;
        for &idx in pages {
            let Some(layout) = self.layout.get(idx as usize).copied() else {
                continue;
            };
            let Some(el) = document_js.get_element_by_id(&self.canvas_id(idx)) else {
                continue;
            };
            let Ok(canvas) = el.dyn_into::<HtmlCanvasElement>() else {
                continue;
            };
            let Ok(page) = document.pages().get(idx as i32) else {
                continue;
            };
            web_sys::console::log_1(
                &format!("[lazy] 渲染 page[{}] target={}x{}", idx, layout.target_w, layout.target_h).into(),
            );
            self.render_page_to_canvas(&page, &canvas, layout.target_w, layout.target_h, idx, doc_state)?;
            self.painted.insert(idx);
            painted_count += 1;
        }
        Ok(painted_count)
    }

    fn canvas_id(&self, page_idx: u32) -> String {
        format!("__pg_{}_p{}", self.container_id, page_idx)
    }

    /// 预排版 PDF 全部页面 — 只为每页创建**占位** canvas（不渲染位图）。
    ///
    /// 占位 canvas 的作用是撑出正确的滚动高度并占住版面位置，
    /// 位图由 `render_visible_pdf_pages` 在需要时按需填充。
    /// 这样打开 100 页文档时不需要一次性渲染 100 张位图。
    fn render_all_pdf_pages(&mut self, doc_state: &DocState) -> Result<(), JsValue> {
        web_sys::console::log_1(&format!("[render_pdf] START raw_data_len={}", doc_state.raw_data.len()).into());

        let pdfium = get_pdfium()?;
        web_sys::console::log_1(&format!("[render_pdf] PDFium instance obtained").into());

        let t_load0 = js_sys::Date::now();
        // 只加载一次 PDF
        // 用 byte_slice 版本：byte_vec 版本会先把整份文档克隆进 WASM 堆
        // （含数 MB 内嵌字体流时是纯粹的额外开销与 GC 压力）。
        let document = pdfium
            .load_pdf_from_byte_slice(&doc_state.raw_data, None)
            .map_err(|e| {
                web_sys::console::log_1(&format!("[render_pdf] PDF 加载失败: {}", e).into());
                JsValue::from_str(&format!("PDF 加载失败: {}", e))
            })?;
        profile_log("PDFium 载入文档", js_sys::Date::now() - t_load0);
        web_sys::console::log_1(&format!("[render_pdf] PDF loaded successfully").into());

        let page_count = document.pages().len() as u32;
        web_sys::console::log_1(&format!("[render_pdf] page_count={}", page_count).into());
        if page_count == 0 {
            web_sys::console::log_1(&"[render_pdf] page_count=0, returning early".into());
            return Ok(());
        }

        // 获取容器宽度作为 FitWidth/FitPage 的参考
        let window = web_sys::window().ok_or(JsValue::from_str("无 window"))?;
        let document_js = window.document().ok_or(JsValue::from_str("无 document"))?;
        let container = document_js
            .get_element_by_id(&self.container_id)
            .ok_or_else(|| JsValue::from_str(&format!("找不到容器 #{}", self.container_id)))?;
        let container_w = container.client_width() as f64;
        let container_h_for_fit = (container.client_height() as f64).max(600.0);
        web_sys::console::log_1(&format!("[render_pdf] container_w={} container_h={}", container_w, container_h_for_fit).into());

        // 预计算每页版面 { page_w, page_h, target_w, target_h }
        //
        // 【性能关键】用 `pages.page_size(i)` 而非 `pages.get(i)`。
        // `get()` 会 FPDF_LoadPage 真正加载页面（解析内容流、资源、字体），
        // 只为拿宽高却付出整页解析的代价。实测 68 页文档 263ms。
        // `page_size()` 走 FPDF_GetPageSizeByIndexF，只读页对象的 /MediaBox，
        // 不加载页面内容，通常把这一步压到个位数毫秒。
        let t_layout0 = js_sys::Date::now();
        self.layout.clear();
        self.layout.reserve(page_count as usize);
        for i in 0..page_count {
            if let Ok(rect) = document.pages().page_size(i as i32) {
                // 注意 pdfium-render 的 PdfRect 构造把 width/height 传反了（见其源码），
                // 这里按实际语义取：rect.width() 是横向、rect.height() 是纵向。
                let pw = rect.width().value as f64;
                let ph = rect.height().value as f64;
                let (tw, th) = self.calc_render_size(pw, ph, container_w, container_h_for_fit);
                web_sys::console::log_1(
                    &format!("[layout] page[{}] pdf={:.1}x{:.1} → {}x{}", i, pw, ph, tw, th).into(),
                );
                self.layout.push(PageLayout {
                    page_w: pw,
                    page_h: ph,
                    target_w: tw,
                    target_h: th,
                });
            } else {
                // 单页读取失败仍要占位, 否则后续页的纵向位置会整体上移
                self.layout.push(PageLayout {
                    page_w: 595.0,
                    page_h: 842.0,
                    target_w: 595,
                    target_h: 842,
                });
            }
        }

        profile_log(&format!("计算 {} 页版面", page_count), js_sys::Date::now() - t_layout0);

        // 为全部页面创建占位 canvas（撑出滚动高度，但不渲染位图）
        let t_canvas0 = js_sys::Date::now();
        for i in 0..page_count {
            let layout = self.layout[i as usize];
            self.create_page_canvas(i, layout.target_w, layout.target_h, page_count)?;
        }
        profile_log(&format!("创建 {} 个占位 canvas", page_count), js_sys::Date::now() - t_canvas0);

        // 只为可视区附近的页面真正渲染位图。
        // 【性能关键】直接把上面这份 document 传下去复用 —— 不要 drop 掉再重新
        // load_pdf_from_byte_slice，否则同一份 PDF 被 PDFium 解析两次
        // （5.5MB / 68 页文档实测多花 94-160ms）。
        let painted = self.render_visible_pdf_pages_with(&document, doc_state)?;
        web_sys::console::log_1(
            &format!(
                "[render_pdf] 预排版 {} 页完成, 本次实际渲染 {} 页 (惰性渲染)",
                page_count, painted
            )
            .into(),
        );

        Ok(())
    }

    /// 为一页创建**占位** canvas。
    ///
    /// ## 为什么后备缓冲只给 1×1
    ///
    /// CSS 的 `width/height` 决定布局尺寸（撑出滚动高度、占住版面），
    /// 而 `canvas.width/height` 决定**后备位图内存** = `w * h * 4` 字节。
    ///
    /// 两者本来可以分离。早先这里也把后备缓冲设成真实尺寸，
    /// 结果 68 页文档一打开就分配 `68 * 595 * 841 * 4 ≈ 129.8 MB`，
    /// 浏览器要为这 130MB 位图做合成准备，打开耗时凭空多出 100~200ms
    /// （表现为 `requestAnimationFrame` 迟迟不回调）。
    ///
    /// 占位阶段根本不需要像素，给 1×1 即可；真正要画这一页时，
    /// `render_page_to_canvas` 会先把后备缓冲扩到真实尺寸再 `putImageData`。
    fn create_page_canvas(&self, page_idx: u32, w: i32, h: i32, total_pages: u32) -> Result<HtmlCanvasElement, JsValue> {
        let window = web_sys::window().ok_or(JsValue::from_str("无 window"))?;
        let document = window.document().ok_or(JsValue::from_str("无 document"))?;

        let container = document
            .get_element_by_id(&self.container_id)
            .ok_or_else(|| JsValue::from_str(&format!("找不到容器 #{}", self.container_id)))?;

        let canvas_id = format!("__pg_{}_p{}", self.container_id, page_idx);
        let margin_bottom = if page_idx + 1 < total_pages { PAGE_GAP } else { 0 };
        let style = format!(
            "display: block; margin: 0 auto {}px auto; width: {}px; height: {}px;{}",
            margin_bottom, w, h, PLACEHOLDER_BG
        );

        // 如果已存在则复用（保持 1×1 后备缓冲，别在这里撑大）
        if let Some(existing) = document.get_element_by_id(&canvas_id) {
            let canvas: HtmlCanvasElement = existing
                .dyn_into()
                .map_err(|_| JsValue::from_str("元素不是 canvas"))?;
            canvas.set_attribute("style", &style)?;
            return Ok(canvas);
        }

        let canvas: HtmlCanvasElement = document
            .create_element("canvas")
            .map_err(|_| JsValue::from_str("创建 canvas 失败"))?
            .dyn_into()
            .map_err(|_| JsValue::from_str("类型转换失败"))?;

        canvas.set_id(&canvas_id);
        // 占位：1×1 后备缓冲，仅靠 CSS 尺寸撑版面
        canvas.set_width(1);
        canvas.set_height(1);
        canvas.set_attribute("style", &style)?;

        // 设置 data-page 属性方便 JS 识别
        canvas.set_attribute("data-page", &page_idx.to_string())?;

        container.append_child(&canvas)
            .map_err(|_| JsValue::from_str("添加 canvas 到容器失败"))?;

        Ok(canvas)
    }

    /// 将单个 PDF 页面渲染到 canvas
    fn render_page_to_canvas(
        &self,
        page: &PdfPage,
        canvas: &HtmlCanvasElement,
        target_w: i32,
        target_h: i32,
        page_idx: u32,
        doc_state: &DocState,
    ) -> Result<(), JsValue> {
        web_sys::console::log_1(&format!("[render_page] page[{}] target={}x{}", page_idx, target_w, target_h).into());

        let render_cfg = PdfRenderConfig::new()
            .set_target_width(target_w)
            .set_maximum_height(target_h * 2)
            .render_form_data(true);

        let bitmap = page
            .render_with_config(&render_cfg)
            .map_err(|e| {
                web_sys::console::log_1(&format!("[render_page] page[{}] render_with_config FAILED: {:?}", page_idx, e).into());
                JsValue::from_str(&format!("页面 {} 渲染失败: {:?}", page_idx, e))
            })?;

        let bmp_w = bitmap.width() as u32;
        let bmp_h = bitmap.height() as u32;
        web_sys::console::log_1(&format!("[render_page] page[{}] bitmap rendered, size={}x{}", page_idx, bmp_w, bmp_h).into());

        // 只转换一次位图字节: 原实现调用两次 as_rgba_bytes()(诊断一次 + 使用一次),
        // 对整页位图多做了一次完整拷贝, 大页面上开销可观。
        let rgba = bitmap.as_rgba_bytes();

        // 诊断: 统计非白色像素, 用于确认文字是否真的被渲染 (字体是否生效)。
        // 仅在 debug 断言开启时才做全图遍历, 避免 release 下每页都多扫一遍像素。
        #[cfg(debug_assertions)]
        {
            let expected = bmp_w as usize * bmp_h as usize * 4;
            let non_white = rgba
                .chunks_exact(4)
                .filter(|px| px[0] != 255 || px[1] != 255 || px[2] != 255)
                .count();
            web_sys::console::log_1(&format!(
                "[render_page] page[{}] non_white_pixels={} (rgba_len={}, expected={})",
                page_idx, non_white, rgba.len(), expected
            ).into());
            if non_white == 0 {
                web_sys::console::warn_1(&format!(
                    "[render_page] page[{}] 位图全白! 若文档含文字, 请检查字体提供器是否生效",
                    page_idx
                ).into());
            }
        }

        // 转换为 ImageData 并直接绘制到 canvas
        let image_data = web_sys::ImageData::new_with_u8_clamped_array_and_sh(
            wasm_bindgen::Clamped(&rgba),
            bmp_w,
            bmp_h,
        ).map_err(|e| {
            web_sys::console::log_1(&format!("[render_page] page[{}] ImageData 创建失败: {:?}", page_idx, e).into());
            JsValue::from_str("ImageData 创建失败")
        })?;

        // 将 canvas 尺寸调整为 bitmap 实际尺寸, 避免 put_image_data 因尺寸不匹配而裁剪/报错
        canvas.set_width(bmp_w);
        canvas.set_height(bmp_h);
        let margin_bottom = if page_idx + 1 < doc_state.page_count { PAGE_GAP } else { 0 };
        canvas.set_attribute(
            "style",
            &format!(
                "display: block; margin: 0 auto {}px auto; width: {}px; height: {}px;",
                margin_bottom, bmp_w, bmp_h
            ),
        )?;

        let ctx = canvas
            .get_context("2d")
            .map_err(|_| JsValue::from_str("无法获取 Canvas 2D 上下文"))?
            .unwrap()
            .dyn_into::<CanvasRenderingContext2d>()
            .map_err(|_| JsValue::from_str("无法转换为 CanvasRenderingContext2d"))?;

        ctx.put_image_data(&image_data, 0.0, 0.0)
            .map_err(|e| {
                web_sys::console::log_1(&format!("[render_page] page[{}] put_image_data FAILED: {:?}", page_idx, e).into());
                JsValue::from_str(&format!("ImageData 绘制到 Canvas 失败: {:?}", e))
            })?;
        web_sys::console::log_1(&format!("[render_page] page[{}] put_image_data OK", page_idx).into());

        // 印章叠加
        // 注意: 已存在于 PDF 中的签章 (origin == "pdf") 会由 PDFium 渲染注释(/Widget /Sig 的
        // 外观流)时一并绘制。若此处再叠加一层 render_seal() 的回退外观(红圈 + 名称 + 绿勾),
        // 就会出现"真实印章 + 红圈 + 一串名称/ID"的重影。因此只叠加本会话新添加、尚未嵌入
        // PDF 的印章(origin != "pdf")。
        let pdf_pw = page.width().value as f64;
        let pdf_ph = page.height().value as f64;
        for seal in &doc_state.seals {
            if seal.page_index == page_idx && seal.seal_info.origin != "pdf" {
                self.render_seal(&ctx, seal, pdf_pw, pdf_ph, bmp_w as f64, bmp_h as f64)?;
            }
        }

        // 搜索命中标记: 全部标记(黄色) + 当前命中(橙色)
        if !doc_state.search_matches.is_empty() {
            let sx_scale = bmp_w as f64 / pdf_pw;
            let sy_scale = bmp_h as f64 / pdf_ph;
            for m in doc_state.search_matches.iter() {
                if m.page_index != page_idx {
                    continue;
                }
                let is_current = doc_state.search_current == Some(m.hit as usize);
                if !is_current && !doc_state.search_show_all {
                    continue;
                }
                ctx.set_fill_style_str(if is_current { "rgba(255,150,0,0.45)" } else { "rgba(255,235,0,0.35)" });
                ctx.fill_rect(m.x * sx_scale, m.y * sy_scale, m.w * sx_scale, m.h * sy_scale);
                if is_current {
                    ctx.set_stroke_style_str("#FF8C00");
                    ctx.set_line_width(1.5);
                    let _ = ctx.stroke_rect(m.x * sx_scale, m.y * sy_scale, m.w * sx_scale, m.h * sy_scale);
                }
            }
        }

        // 选中框: 在 canvas 像素层绘制在当前选中印章处 (空心红框)
        if let Some(sel_id) = doc_state.selected_seal {
            let sx_scale = bmp_w as f64 / pdf_pw;
            let sy_scale = bmp_h as f64 / pdf_ph;
            for seal in &doc_state.seals {
                if seal.page_index == page_idx && seal.id == sel_id {
                    draw_selection_rect(
                        &ctx,
                        seal.x * sx_scale,
                        seal.y * sy_scale,
                        seal.width * sx_scale,
                        seal.height * sy_scale,
                    );
                }
            }
        }

        Ok(())
    }

    /// 计算页面的渲染目标尺寸
    fn calc_render_size(&self, page_w: f64, page_h: f64, container_w: f64, container_h: f64) -> (i32, i32) {
        let result = match self.config.page_mode {
            PageMode::FitWidth => {
                let w = (container_w * self.config.zoom) as i32;
                let h = ((page_h / page_w) * container_w * self.config.zoom) as i32;
                (w.max(1), h.max(1))
            }
            PageMode::FitPage => {
                let scale_w = container_w / page_w;
                let scale_h = container_h / page_h;
                let scale = scale_w.min(scale_h) * self.config.zoom;
                ((page_w * scale) as i32, (page_h * scale) as i32)
            }
            _ => {
                ((page_w * self.config.zoom) as i32, (page_h * self.config.zoom) as i32)
            }
        };
        web_sys::console::log_1(&format!(
            "[calc_render_size] mode={:?} zoom={:.3} page={:.1}x{:.1} container={:.1}x{:.1} => canvas={}x{}",
            self.config.page_mode, self.config.zoom, page_w, page_h, container_w, container_h, result.0, result.1
        ).into());
        result
    }

    // ============================================================
    // OFD 全部页面渲染 — 基于 quick-xml + zip 真实解析
    // ============================================================

    fn render_all_ofd_pages(&self, doc_state: &DocState) -> Result<(), JsValue> {
        web_sys::console::log_1(&format!("[render] render_all_ofd_pages called, doc_type={:?}, raw_data_len={}",
            doc_state.doc_type, doc_state.raw_data.len()).into());

        // 解析 OFD 文档
        let ofd = match ofd_parser::parse_ofd(&doc_state.raw_data) {
            Ok(doc) => doc,
            Err(e) => {
                web_sys::console::error_1(&format!("[render] OFD 解析失败: {}", e).into());
                return Err(JsValue::from_str(&format!("OFD 解析失败: {}", e)));
            }
        };

        let page_count = ofd.pages.len() as u32;
        web_sys::console::log_1(&format!("[render] OFD parsed: {} pages", page_count).into());
        if page_count == 0 {
            web_sys::console::warn_1(&"[render] OFD 页数为 0".into());
            return Ok(());
        }

        // 获取容器宽度
        let window = web_sys::window().ok_or(JsValue::from_str("无 window"))?;
        let document_js = window.document().ok_or(JsValue::from_str("无 document"))?;
        let container = document_js
            .get_element_by_id(&self.container_id)
            .ok_or_else(|| JsValue::from_str("找不到容器"))?;
        let container_w = container.client_width() as f64;
        web_sys::console::log_1(&format!("[render] container client_width={}", container_w).into());

        // 防御：容器宽度为 0 时（隐藏或尺寸为 0），使用默认宽度
        let container_w = container_w.max(800.0);

        // 获取容器高度用于 FitPage 计算
        let container_h = window.inner_height()
            .ok()
            .and_then(|h| h.as_f64())
            .unwrap_or(800.0);

        for page in &ofd.pages {
            let pb = &page.physical_box;

            // 统计对象数量
            let text_count = page.objects.iter().filter(|o| matches!(o, ofd_parser::OfdObject::Text(_))).count();
            let path_count = page.objects.iter().filter(|o| matches!(o, ofd_parser::OfdObject::Path(_))).count();
            let img_count = page.objects.iter().filter(|o| matches!(o, ofd_parser::OfdObject::Image(_))).count();
            web_sys::console::log_1(&format!(
                "[render] page[{}] text={} path={} img={} physical={:.1}x{:.1}",
                page.index, text_count, path_count, img_count, pb.w, pb.h
            ).into());

            // 页面基础像素尺寸 (mm → px @ 72dpi)
            let page_w_px_base = pb.w * 2.83464567;
            let page_h_px_base = pb.h * 2.83464567;

            // 根据 PageMode 计算目标渲染尺寸
            let (pw, ph) = self.calc_render_size(page_w_px_base, page_h_px_base, container_w, container_h);

            // 实际渲染 scale (px/mm)
            let base_scale = pw as f64 / pb.w;

        let canvas = self.create_page_canvas(page.index, pw, ph, page_count)?;
        web_sys::console::log_1(&format!("[render] rendering page[{}] canvas={}x{} base_scale={:.3} zoom={:.2}",
            page.index, pw, ph, base_scale, self.config.zoom).into());
        let _ctx = self.render_ofd_canvas(&canvas, page, pb, base_scale, pw, ph, doc_state, &ofd.public_images)?;
        }

        Ok(())
    }

    /// 将 OFD 页面渲染到 canvas
    ///
    /// ## 为什么必须显式接收 `target_w` / `target_h` 并扩容后备缓冲
    ///
    /// `create_page_canvas` 有意把占位 canvas 的后备缓冲设成 **1×1**（省内存，
    /// 见该函数注释）。PDF 路径在 `put_image_data` 之前会把尺寸扩到真实值
    /// （见 `render_page_to_canvas` 里的 `canvas.set_width(bmp_w)`）。
    ///
    /// 但 OFD 路径是直接用 Canvas 2D 矢量绘制的，没有 `put_image_data` 这一步，
    /// 早先直接从 `canvas.width()` 取宽高 —— 拿到的就是占位的 1×1，
    /// 于是整页 155 个对象全部画在了一个 1×1 的位图上（标准行为是超出部分被裁掉），
    /// 表现为**页面完全空白**。这是引入惰性渲染后留下的回归。
    /// 修复：进入绘制前先用目标尺寸扩容，与 PDF 路径保持一致。
    #[allow(clippy::too_many_arguments)]
    fn render_ofd_canvas(
        &self,
        canvas: &HtmlCanvasElement,
        page: &ofd_parser::OfdPage,
        physical_box: &ofd_parser::OfdRect,
        base_scale: f64,
        target_w: i32,
        target_h: i32,
        doc_state: &DocState,
        public_images: &std::collections::HashMap<String, Vec<u8>>,
    ) -> Result<CanvasRenderingContext2d, JsValue> {
        // 【关键】先把后备缓冲扩到真实尺寸。占位阶段是 1×1，
        // 不扩容则所有绘制都落在 1×1 位图上被裁掉，页面全白。
        // 用 CSS 尺寸（style 里的 width/height）而非 canvas.width 作为依据，
        // 保证矢量坐标系与版面一致。
        if canvas.width() != target_w as u32 || canvas.height() != target_h as u32 {
            canvas.set_width(target_w as u32);
            canvas.set_height(target_h as u32);
        }

        let ctx = canvas
            .get_context("2d")
            .map_err(|_| JsValue::from_str("无法获取 Canvas 2D 上下文"))?
            .unwrap()
            .dyn_into::<CanvasRenderingContext2d>()
            .map_err(|_| JsValue::from_str("无法转换为 CanvasRenderingContext2d"))?;

        let w = canvas.width() as f64;
        let h = canvas.height() as f64;

        // 白色背景
        ctx.set_fill_style_str("#FFFFFF");
        ctx.fill_rect(0.0, 0.0, w, h);

        // base_scale 已由 calc_render_size 根据 zoom 计算好 (包含 zoom 因子),
        // 这里直接使用, 避免 zoom 被二次乘入。
        let scale = base_scale;

        // OFD 坐标系: 原点在左上角, X 向右, Y 向下
        // Canvas 2D 坐标系相同, 直接应用 scale
        ctx.save();
        ctx.scale(scale, scale)?;

        let mut rendered = 0usize;
        for obj in &page.objects {
            match obj {
                ofd_parser::OfdObject::Text(text_obj) => {
                    self.render_ofd_text(&ctx, text_obj, scale, rendered)?;
                    rendered += 1;
                }
                ofd_parser::OfdObject::Path(path_obj) => {
                    self.render_ofd_path(&ctx, path_obj, scale, rendered)?;
                    rendered += 1;
                }
                ofd_parser::OfdObject::Image(img_obj) => {
                    self.render_ofd_image(&ctx, img_obj, scale, public_images)?;
                    rendered += 1;
                }
            }
        }

        // 渲染页面注释 (Annotation, 如印章/水印), 在普通对象之上
        for annot in &page.annotations {
            self.render_ofd_annotation(&ctx, annot, scale, public_images)?;
        }

        web_sys::console::log_1(&format!("[render] page[{}] rendered {} objects + {} annotations",
            page.index, rendered, page.annotations.len()).into());

        // 搜索命中标记 (mm 坐标, 当前 ctx 已按 scale 缩放)
        if !doc_state.search_matches.is_empty() {
            for m in doc_state.search_matches.iter() {
                if m.page_index != page.index {
                    continue;
                }
                let is_current = doc_state.search_current == Some(m.hit as usize);
                if !is_current && !doc_state.search_show_all {
                    continue;
                }
                ctx.set_fill_style_str(if is_current { "rgba(255,150,0,0.45)" } else { "rgba(255,235,0,0.35)" });
                ctx.fill_rect(m.x, m.y, m.w, m.h);
                if is_current {
                    ctx.set_stroke_style_str("#FF8C00");
                    ctx.set_line_width(1.5);
                    let _ = ctx.stroke_rect(m.x, m.y, m.w, m.h);
                }
            }
        }

        ctx.restore();

        // 印章叠加 (坐标换算见 render_seal_ofd 注释)
        //
        // ⚠️ 已保存的 OFD 里印章信息有**两处**来源：
        //   · `Signs/Sign_N/Sign_N.xml` 的 `<StampAnnot>` —— 只是位置描述
        //   · `Pages/Page_N/Annotation.xml` 的 `Type="Stamp"` 注释 —— 真正的可见外观
        // 重开文档时注释会被 `render_ofd_annotation` 画出；若此处再按 `doc_state.seals`
        // 画一遍就是**双份重影**。但也不能直接删掉本循环 —— 本次新落、尚未保存的章
        // 还没有注释，只能靠这里画。
        //
        // 判据用「该页是否存在与章位置重合的 Stamp 注释」，而不是 `origin == "pdf"`：
        // 旧版产物只有 `<StampAnnot>` 没有注释，按 origin 判断会让旧文件里的章直接消失。
        let cw = w;
        let ch = h;
        for seal in &doc_state.seals {
            if seal.page_index != page.index {
                continue;
            }
            if Self::annot_already_renders(&page.annotations, seal) {
                continue;
            }
            self.render_seal_ofd(&ctx, seal, physical_box, cw, ch)?;
        }

        // 选中框 (与 render_seal_ofd 使用同一套换算)
        if let Some(sel_id) = doc_state.selected_seal {
            const MM_TO_PX: f64 = 2.83464567;
            let base_w = (physical_box.w * MM_TO_PX).max(1.0);
            let base_h = (physical_box.h * MM_TO_PX).max(1.0);
            let kx = cw / base_w;
            let ky = ch / base_h;
            for seal in &doc_state.seals {
                if seal.page_index == page.index && seal.id == sel_id {
                    draw_selection_rect(&ctx, seal.x * kx, seal.y * ky, seal.width * kx, seal.height * ky);
                }
            }
        }

        Ok(ctx)
    }

    /// 判断某枚章是否已经由页面注释（Type="Stamp"）画出来了
    ///
    /// 用途见 `render_ofd_canvas` 里印章叠加循环的注释：避免重开已签文档时画两遍。
    ///
    /// 判据是**位置重合**而不是 ID 相等 —— 写进注释时并没有把 `PlacedSeal.id` 落到
    /// OFD 里（`<Annot ID>` 是自己新取的流水号，与 `PlacedSeal.id` 无关），
    /// 所以只能按几何位置匹配。单位换算：注释 `Boundary` 是 mm，
    /// `PlacedSeal` 是 pt，1pt = 25.4/72 mm。
    fn annot_already_renders(
        annotations: &[ofd_parser::OfdAnnotation],
        seal: &PlacedSeal,
    ) -> bool {
        const PT_TO_MM: f64 = 25.4 / 72.0;
        // 容差 0.5mm：位置在写入时保留 3 位小数，重新解析可能有微小浮点差
        const TOL: f64 = 0.5;

        let sx = seal.x * PT_TO_MM;
        let sy = seal.y * PT_TO_MM;
        let sw = seal.width * PT_TO_MM;
        let sh = seal.height * PT_TO_MM;

        annotations.iter().any(|a| {
            if !a.annot_type.eq_ignore_ascii_case("Stamp") {
                return false;
            }
            (a.boundary.x - sx).abs() < TOL
                && (a.boundary.y - sy).abs() < TOL
                && (a.boundary.w - sw).abs() < TOL
                && (a.boundary.h - sh).abs() < TOL
        })
    }

    /// 渲染 OFD 文本对象
    fn render_ofd_text(
        &self,
        ctx: &CanvasRenderingContext2d,
        obj: &ofd_parser::OfdTextObject,
        scale: f64,
        idx: usize,
    ) -> Result<(), JsValue> {
        // 打印每个文本对象的调试信息（前20个）
        if idx < 20 {
            let text_preview = obj.text_items.get(0).map(|t| t.text.clone()).unwrap_or_default();
            let ctm = obj.ctm;
            // 按字符截断预览(不能按字节 &str[..15], 中文会落在字符中间触发 panic)
            let preview: String = text_preview.chars().take(15).collect();
            web_sys::console::log_1(&format!(
                "[render_text #{}] font={} size={:.2}mm→{:.1}px items={} ctm=[{:.1},{:.1},{:.1},{:.1},{:.1},{:.1}] text={:?}",
                idx, obj.font_family, obj.font_size, obj.font_size * scale,
                obj.text_items.len(),
                ctm[0], ctm[1], ctm[2], ctm[3], ctm[4], ctm[5],
                preview
            ).into());
        }

        if obj.text_items.is_empty() {
            web_sys::console::warn_1(&format!("[render_text #{}] 无文本内容，跳过", idx).into());
            return Ok(());
        }

        ctx.save();

        // 应用 CTM 变换
        // OFD CTM [a b c d e f] ↔ Canvas setTransform(a, b, c, d, e, f)
        let ctm = obj.ctm;
        ctx.transform(ctm[0], ctm[1], ctm[2], ctm[3], ctm[4], ctm[5])?;

        // 字体映射: OFD 字体名 → CSS 字体栈
        let font_family = if obj.font_family.is_empty() {
            "sans-serif".to_string()
        } else {
            ofd_parser::map_font_family(&obj.font_family)
        };

        // 字体大小: OFD 单位为 mm; render_page_ofd 已经调用 ctx.scale(scale, scale),
        // Canvas 的字体大小会随当前变换矩阵一起缩放, 因此这里直接使用 mm 值作为 px 值,
        // 实际渲染高度 = font_size * scale。
        let screen_font_size = obj.font_size.max(1.0);
        ctx.set_font(&format!("{}px {}", screen_font_size, font_family));

        // 文字颜色
        // 优先使用 stroke 颜色（OFD 中 Stroke="true" 表示文字只有外轮廓）
        if let Some(ref sc) = obj.stroke_color {
            ctx.set_stroke_style_str(&sc.to_css());
            ctx.set_line_width(0.3);
            // 如果 fill_color 是黑色（默认）且 stroke_color 有值，则使用 stroke 渲染
            ctx.set_fill_style_str(&sc.to_css());
        } else {
            ctx.set_fill_style_str(&obj.fill_color.to_css());
        }
        ctx.set_text_baseline("alphabetic");
        ctx.set_text_align("start");

        // 绘制各文本段
        for item in &obj.text_items {
            if item.text.is_empty() { continue; }
            if idx < 5 {
                web_sys::console::log_1(&format!(
                    "[render_text #{}] draw text={:?} at ({:.2},{:.2})",
                    idx, item.text, item.x, item.y
                ).into());
            }
            ctx.fill_text(&item.text, item.x, item.y).ok();
        }

        ctx.restore();
        Ok(())
    }

    /// 渲染 OFD 路径对象 (SVG 风格缩略路径)
    fn render_ofd_path(
        &self,
        ctx: &CanvasRenderingContext2d,
        obj: &ofd_parser::OfdPathObject,
        scale: f64,
        idx: usize,
    ) -> Result<(), JsValue> {
        if idx < 10 {
            web_sys::console::log_1(&format!(
                "[render_path #{}] data_len={} fill={:?} stroke={:?} line_w={:.2}",
                idx, obj.path_data.len(), obj.fill_color.is_some(), obj.stroke_color.is_some(), obj.line_width
            ).into());
        }

        ctx.save();

        let ctm = obj.ctm;
        ctx.transform(ctm[0], ctm[1], ctm[2], ctm[3], ctm[4], ctm[5])?;

        // 尝试识别轴对齐矩形, 用 fill_rect 精确绘制以避免 path 抗锯齿导致的粗边
        if let Some(rect) = try_parse_axis_aligned_rect(&obj.path_data) {
            if let Some(ref fill) = obj.fill_color {
                ctx.set_fill_style_str(&fill.to_css());
                ctx.fill_rect(rect.0, rect.1, rect.2, rect.3);
            }
            if let Some(ref stroke) = obj.stroke_color {
                ctx.set_stroke_style_str(&stroke.to_css());
                let lw = (obj.line_width * scale).max(0.05);
                ctx.set_line_width(lw);
                ctx.stroke_rect(rect.0, rect.1, rect.2, rect.3);
            }
        } else {
            // 解析并执行路径命令
            exec_path_commands(ctx, &obj.path_data)?;

            // 填充
            if let Some(ref fill) = obj.fill_color {
                ctx.set_fill_style_str(&fill.to_css());
                ctx.fill();
            }

            // 描边
            if let Some(ref stroke) = obj.stroke_color {
                ctx.set_stroke_style_str(&stroke.to_css());
                let lw = (obj.line_width * scale).max(0.05);
                ctx.set_line_width(lw);
                ctx.stroke();
            }
        }

        ctx.restore();
        Ok(())
    }

    /// 渲染 OFD 注释 (Annotation): 把 Appearance 内的对象渲染到 Annotation 的 Boundary 上
    fn render_ofd_annotation(
        &self,
        ctx: &CanvasRenderingContext2d,
        annot: &ofd_parser::OfdAnnotation,
        scale: f64,
        public_images: &std::collections::HashMap<String, Vec<u8>>,
    ) -> Result<(), JsValue> {
        if annot.objects.is_empty() {
            return Ok(());
        }

        ctx.save();
        // Annotation 的 Boundary 定义了 Appearance 的坐标系原点
        ctx.translate(annot.boundary.x, annot.boundary.y)?;

        let mut idx = 0usize;
        for obj in &annot.objects {
            match obj {
                ofd_parser::OfdObject::Text(text_obj) => {
                    self.render_ofd_text(ctx, text_obj, scale, idx)?;
                    idx += 1;
                }
                ofd_parser::OfdObject::Path(path_obj) => {
                    self.render_ofd_path(ctx, path_obj, scale, idx)?;
                    idx += 1;
                }
                ofd_parser::OfdObject::Image(img_obj) => {
                    self.render_ofd_image(ctx, img_obj, scale, public_images)?;
                }
            }
        }

        ctx.restore();
        Ok(())
    }

    /// 渲染 OFD 图片对象
    fn render_ofd_image(
        &self,
        ctx: &CanvasRenderingContext2d,
        obj: &ofd_parser::OfdImageObject,
        scale: f64,
        public_images: &std::collections::HashMap<String, Vec<u8>>,
    ) -> Result<(), JsValue> {
        // 获取图片数据: 优先使用内嵌数据, 否则通过 ResourceID 查找
        let img_bytes = if !obj.image_data.is_empty() {
            &obj.image_data[..]
        } else if !obj.resource_id.is_empty() {
            match public_images.get(&obj.resource_id) {
                Some(data) => &data[..],
                None => {
                    web_sys::console::warn_1(&format!(
                        "[render_image] 未找到图片资源: {}", obj.resource_id
                    ).into());
                    return Ok(());
                }
            }
        } else {
            return Ok(());
        };

        // 尝试解码 PNG
        let (iw, ih, rgba) = match decode_png_to_rgba(img_bytes) {
            Some(v) => v,
            None => {
                web_sys::console::warn_1(&"[render_image] 不支持的图片格式 (仅支持 PNG)".into());
                return Ok(());
            }
        };

        // 创建临时 canvas 用于绘制图片
        let window = web_sys::window().ok_or(JsValue::from_str("无 window"))?;
        let document = window.document().ok_or(JsValue::from_str("无 document"))?;
        let tmp_canvas = document
            .create_element("canvas")
            .map_err(|_| JsValue::from_str("创建 canvas 失败"))?;
        let tmp: HtmlCanvasElement = tmp_canvas
            .dyn_into()
            .map_err(|_| JsValue::from_str("canvas 转换失败"))?;
        tmp.set_width(iw);
        tmp.set_height(ih);

        let tmp_ctx = tmp
            .get_context("2d")
            .map_err(|_| JsValue::from_str("无法获取 2d 上下文"))?
            .unwrap()
            .dyn_into::<CanvasRenderingContext2d>()
            .map_err(|_| JsValue::from_str("无法转换为 CanvasRenderingContext2d"))?;

        let img_data_obj = web_sys::ImageData::new_with_u8_clamped_array_and_sh(
            wasm_bindgen::Clamped(&rgba),
            iw,
            ih,
        ).map_err(|_| JsValue::from_str("ImageData 创建失败"))?;
        tmp_ctx.put_image_data(&img_data_obj, 0.0, 0.0).ok();

        // 应用 CTM 变换并绘制
        ctx.save();
        let ctm = obj.ctm;

        // 单位矩阵
        let identity = [1.0f64, 0.0, 0.0, 1.0, 0.0, 0.0];
        let has_ctm = ctm.iter().zip(identity.iter()).any(|(a, b)| (a - b).abs() > 1e-9);

        if has_ctm {
            // CTM 已包含从图像坐标系到对象坐标系的完整变换,
            // 因此把图像绘制在 (0,0) 到 (1,1) 的单位矩形上即可
            ctx.transform(ctm[0], ctm[1], ctm[2], ctm[3], ctm[4], ctm[5])?;
            ctx.draw_image_with_html_canvas_element_and_dw_and_dh(&tmp, 0.0, 0.0, 1.0, 1.0).ok();
        } else if let Some(boundary) = &obj.boundary {
            // 无 CTM 时, 使用 Boundary 作为目标位置和大小
            ctx.draw_image_with_html_canvas_element_and_dw_and_dh(
                &tmp, boundary.x, boundary.y, boundary.w, boundary.h
            ).ok();
        } else {
            ctx.draw_image_with_html_canvas_element_and_dw_and_dh(
                &tmp, 0.0, 0.0, iw as f64 / scale, ih as f64 / scale
            ).ok();
        }

        ctx.restore();
        Ok(())
    }

    /// OFD 印章渲染
    ///
    /// ## 坐标系与缩放：与 `render_seal`（PDF 路径）保持同一套换算
    ///
    /// 本函数由 `render_ofd_canvas` 在 `ctx.restore()` **之后**调用，
    /// 此时变换矩阵已恢复为单位矩阵，1 个绘图单位 = 1 个 canvas 像素。
    ///
    /// `seal.x/y/width/height` 的单位是 **px @72dpi**（`add_seal` 用
    /// `page_sizes` 换算得出，OFD 的 `page_sizes` 是
    /// `physical_box.mm * 2.83464567`，与 PDF 点坐标同一量纲）。
    /// 这个存储值始终对应 **zoom = 1.0 时的基准尺寸**，不随当前缩放变化。
    ///
    /// 因此必须像 PDF 路径（`render_seal` 里 `seal.x * bmp_w / pdf_page_w`）
    /// 那样，按 **canvas 实际像素 / 页面基准像素** 的比例换算：
    ///
    /// ```text
    /// k  = canvas.width  / (physical_box.w * 2.83464567)   // 当前渲染倍率
    /// sx = seal.x * k
    /// sw = seal.width * k
    /// ```
    ///
    /// ## 早先实现的三个错误
    ///
    /// 1. `sx = (seal.x / physical_box.w) * physical_box.w` 是**数学恒等**
    ///    （自乘自除同一个数），等于什么都没做，纯属误导
    /// 2. `sw = seal.width * zoom / scale` **多除了 mm→px 系数 2.8346**，
    ///    印章缩小到 42.3px（应为 120px）
    /// 3. 因为 `cx = sx + sw/2`，`sw` 缩小后圆心向左上各偏
    ///    `(120 - 42.3) / 2 ≈ 38.8px` —— 表现为"点经办人后面，
    ///    章却盖到了经办人上面"
    fn render_seal_ofd(
        &self,
        ctx: &CanvasRenderingContext2d,
        seal: &PlacedSeal,
        physical_box: &ofd_parser::OfdRect,
        canvas_w: f64,
        canvas_h: f64,
    ) -> Result<(), JsValue> {
        // 页面基准像素尺寸（zoom = 1.0 时），与 add_seal 里 page_sizes 的口径一致
        const MM_TO_PX: f64 = 2.83464567;
        let base_w = (physical_box.w * MM_TO_PX).max(1.0);
        let base_h = (physical_box.h * MM_TO_PX).max(1.0);

        // 当前渲染倍率 = canvas 实际像素 / 基准像素（等价于 PDF 路径的 bmp_w / pdf_page_w）
        let kx = canvas_w / base_w;
        let ky = canvas_h / base_h;

        let sx = seal.x * kx;
        let sy = seal.y * ky;
        let sw = seal.width * kx;
        let sh = seal.height * ky;

        // ⚠️ 必须与 PDF 路径（render_seal）一样**真的把印章图画出来**。
        // 早先这里只画了「红圈 + 印章名 + signed 时的绿勾」，导致 OFD 文档上
        // 无论用户选了哪枚印章，落章后看到的都是同一个默认外观
        // （用户报的"章不是我选的那枚"就是这个）。
        if Self::draw_seal_image(ctx, &seal.seal_info.seal_image, sx, sy, sw, sh) {
            // 选中框由调用方单独绘制，这里只管印章本体
            return Ok(());
        }

        // 回退: 没有任何可用图片时才画圆形 + 文字
        let cx = sx + sw / 2.0;
        let cy = sy + sh / 2.0;
        let radius = sw.min(sh) / 2.0;

        ctx.save();
        ctx.begin_path();
        ctx.arc(cx, cy, radius, 0.0, std::f64::consts::PI * 2.0)
            .map_err(|_| JsValue::from_str("印章路径绘制失败"))?;
        ctx.set_stroke_style_str("#D81E06");
        ctx.set_line_width(0.5);
        ctx.stroke();

        ctx.set_font("3px sans-serif");
        ctx.set_fill_style_str("#D81E06");
        ctx.set_text_align("center");
        ctx.set_text_baseline("middle");
        ctx.fill_text(&seal.seal_info.seal_name, cx, cy).ok();

        if seal.signed {
            ctx.set_fill_style_str("#52C41A");
            ctx.set_font("4px sans-serif");
            ctx.fill_text("✓", cx + radius * 0.7, cy - radius * 0.7).ok();
        }
        ctx.restore();

        Ok(())
    }

// ============================================================
// 印章图片绘制（PDF / OFD 两条路径共用）
// ============================================================

/// 把 base64 PNG 印章图绘制到 canvas 指定矩形内。
///
/// 返回 `true` 表示成功画上了图片；`false` 表示没有可用图片（调用方应走回退外观）。
///
/// ### 为什么抽成公共函数
///
/// PDF 路径（`render_seal`）原本内联了这一整套逻辑，而 OFD 路径
/// （`render_seal_ofd`）**漏掉了** —— 只画「红圈 + 印章名 + 绿勾」，
/// 于是 OFD 文档上无论用户选哪枚印章，看到的都是同一个默认外观。
/// 同样是"画章"，两处逻辑必须共用一份，否则迟早再偏一次。
///
/// ### 为什么用临时 canvas 中转
///
/// `putImageData` 是**直接覆盖**、不做 alpha 混合；`drawImage` 才做 alpha 混合。
/// 印章 PNG 大量像素 alpha=0（实测 89.3%），必须经 `drawImage` 缩放绘制，
/// 否则透明区会变成黑块或杂色。
fn draw_seal_image(
    ctx: &CanvasRenderingContext2d,
    seal_image_b64: &str,
    sx: f64,
    sy: f64,
    sw: f64,
    sh: f64,
) -> bool {
    if seal_image_b64.is_empty() {
        return false;
    }

    use base64::Engine;
    let img_bytes = match base64::engine::general_purpose::STANDARD.decode(seal_image_b64) {
        Ok(b) => b,
        Err(_) => return false,
    };

    // 只保留一份 PNG 解析器（见 decode_png_to_rgba 注释）
    let (iw, ih, rgba) = match decode_png_to_rgba(&img_bytes) {
        Some(v) => v,
        None => return false,
    };

    let window = match web_sys::window() {
        Some(w) => w,
        None => return false,
    };
    let document = match window.document() {
        Some(d) => d,
        None => return false,
    };
    let tmp: HtmlCanvasElement = match document
        .create_element("canvas")
        .ok()
        .and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok())
    {
        Some(c) => c,
        None => return false,
    };

    tmp.set_width(iw);
    tmp.set_height(ih);

    let tmp_ctx: CanvasRenderingContext2d = match tmp
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
    {
        Some(c) => c,
        None => return false,
    };

    let img_data = match web_sys::ImageData::new_with_u8_clamped_array_and_sh(
        wasm_bindgen::Clamped(&rgba),
        iw,
        ih,
    ) {
        Ok(d) => d,
        Err(_) => return false,
    };

    if tmp_ctx.put_image_data(&img_data, 0.0, 0.0).is_err() {
        return false;
    }

    ctx.draw_image_with_html_canvas_element_and_dw_and_dh(&tmp, sx, sy, sw, sh)
        .is_ok()
}

// ============================================================
// 印章渲染
// ============================================================

    fn render_seal(
        &self,
        ctx: &CanvasRenderingContext2d,
        seal: &PlacedSeal,
        pdf_page_w: f64,
        pdf_page_h: f64,
        bmp_w: f64,
        bmp_h: f64,
    ) -> Result<(), JsValue> {
        // seal.x/y 是 PDF 点坐标 (0~595, 0~842), 原点在左上角 (由点击坐标转换而来)
        // 需要缩放到位图像素坐标
        let scale_x = bmp_w / pdf_page_w;
        let scale_y = bmp_h / pdf_page_h;
        let sx = seal.x * scale_x;
        let sy = seal.y * scale_y;
        let sw = seal.width * scale_x;
        let sh = seal.height * scale_y;

        let cx = sx + sw / 2.0;
        let cy = sy + sh / 2.0;
        let radius = sw.min(sh) / 2.0;

        // 如果有印章图片, 尝试绘制
        if Self::draw_seal_image(ctx, &seal.seal_info.seal_image, sx, sy, sw, sh) {
            return Ok(());
        }

        // 回退: 绘制圆形+文字
        ctx.save();
        ctx.begin_path();
        ctx.arc(cx, cy, radius, 0.0, std::f64::consts::PI * 2.0)
            .map_err(|_| JsValue::from_str("绘制印章失败"))?;

        ctx.set_stroke_style_str("#D81E06");
        ctx.set_line_width(2.0);
        ctx.stroke();

        ctx.set_font(format!("{}px sans-serif", (radius * 0.3) as i32).as_str());
        ctx.set_fill_style_str("#D81E06");
        ctx.set_text_align("center");
        ctx.set_text_baseline("middle");
        ctx.fill_text(&seal.seal_info.seal_name, cx, cy).ok();

        if seal.signed {
            ctx.set_fill_style_str("#52C41A");
            ctx.set_font(format!("{}px sans-serif", (radius * 0.5) as i32).as_str());
            ctx.fill_text("\u{2713}", cx + radius * 0.7, cy - radius * 0.7).ok();
        }
        ctx.restore();

        Ok(())
    }

    // ============================================================
    // 缩放控制
    // ============================================================

    /// 惰性渲染入口 — 滚动后补画当前可视区附近的页面。
    ///
    /// 只处理 PDF：OFD 走 Canvas2D 矢量绘制，本身很快，仍一次性画完。
    /// 返回本次实际渲染的页数（0 表示无需渲染，调用方可据此省掉后续同步）。
    pub fn render_visible_pages(&mut self, doc_state: &DocState) -> Result<usize, JsValue> {
        if doc_state.doc_type != DocType::Pdf || self.layout.is_empty() {
            return Ok(0);
        }
        self.render_visible_pdf_pages(doc_state)
    }

    pub fn zoom_in(&mut self) {
        self.config.zoom = (self.config.zoom * 1.2).min(5.0);
    }

    pub fn zoom_out(&mut self) {
        self.config.zoom = (self.config.zoom / 1.2).max(0.1);
    }

    pub fn get_zoom(&self) -> f64 {
        self.config.zoom
    }

    // ============================================================
    // 重置
    // ============================================================

    pub fn reset(&mut self) {
        self.current_page = 0;
        self.config.zoom = 1.0;
        self.clear_all_canvases();
    }

    // ============================================================
    // 兼容原 API
    // ============================================================

    pub fn set_js_env(&mut self, _env: i32) {}

    pub fn set_show_toolbar(&mut self, show: i32) {
        self.config.show_toolbar = show != 0;
    }

    pub fn set_show_def_menu(&mut self, show: i32) {
        self.config.show_menu = show != 0;
    }
}

impl Default for RenderEngine {
    fn default() -> Self {
        Self::new("screen")
    }
}

// ============================================================
// SVG 风格路径命令执行器 (用于 OFD AbbreviatedData)
// ============================================================

/// SVG 椭圆弧 → Canvas ellipse 绘制
/// 参考 SVG 规范 https://www.w3.org/TR/SVG/implnote.html#ArcConversionCenterToEndpoint
/// 在 canvas 上绘制"选中印章"红色方框：空心、直角、实线，像素层绘制（与原 Qt 引擎观感一致）。
fn draw_selection_rect(ctx: &CanvasRenderingContext2d, x: f64, y: f64, w: f64, h: f64) {
    let _ = ctx.save();
    ctx.set_stroke_style_str("#FF0000");
    ctx.set_line_width(2.0);
    let _ = ctx.stroke_rect(x, y, w, h);
    let _ = ctx.restore();
}

fn draw_svg_arc(
    ctx: &CanvasRenderingContext2d,
    x0: f64,
    y0: f64,
    mut rx: f64,
    mut ry: f64,
    phi_deg: f64,
    large_arc: bool,
    sweep: bool,
    x: f64,
    y: f64,
) -> Result<(), JsValue> {
    if x0 == x && y0 == y {
        return Ok(());
    }

    let phi = phi_deg.to_radians();
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();

    // Step 1: 计算中点坐标 (在旋转后的坐标系中)
    let dx2 = (x0 - x) / 2.0;
    let dy2 = (y0 - y) / 2.0;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    // Step 2: 确保半径足够大
    let mut lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        lambda = lambda.sqrt();
        rx *= lambda;
        ry *= lambda;
    }

    // Step 3: 计算圆心
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let sq = ((rx * rx * ry * ry) - (rx * rx * y1p * y1p) - (ry * ry * x1p * x1p))
        / ((rx * rx * y1p * y1p) + (ry * ry * x1p * x1p));
    let sq = sq.max(0.0);
    let coef = sign * sq.sqrt();
    let cxp = coef * ((rx * y1p) / ry);
    let cyp = coef * -((ry * x1p) / rx);

    let cx = cos_phi * cxp - sin_phi * cyp + (x0 + x) / 2.0;
    let cy = sin_phi * cxp + cos_phi * cyp + (y0 + y) / 2.0;

    // Step 4: 计算起始和终止角度
    let theta1 = {
        let vx = (x1p - cxp) / rx;
        let vy = (y1p - cyp) / ry;
        let mut angle = vy.atan2(vx);
        if angle.is_nan() { angle = 0.0; }
        angle
    };

    let mut delta_theta = {
        let vx1 = (-x1p - cxp) / rx;
        let vy1 = (-y1p - cyp) / ry;
        let mut angle = vy1.atan2(vx1) - theta1;
        if angle.is_nan() { angle = 0.0; }
        // 规范化到 [-2π, 2π]
        while angle > std::f64::consts::PI * 2.0 {
            angle -= std::f64::consts::PI * 2.0;
        }
        while angle < -std::f64::consts::PI * 2.0 {
            angle += std::f64::consts::PI * 2.0;
        }
        // 根据 large_arc 和 sweep 调整角度方向
        if !sweep && angle > 0.0 {
            angle -= std::f64::consts::PI * 2.0;
        } else if sweep && angle < 0.0 {
            angle += std::f64::consts::PI * 2.0;
        }
        angle
    };

    // 如果 large_arc 为 true 但角度太小, 或者 large_arc 为 false 但角度太大, 调整
    let abs_dt = delta_theta.abs();
    if large_arc && abs_dt < std::f64::consts::PI {
        if delta_theta >= 0.0 {
            delta_theta = std::f64::consts::PI * 2.0 - abs_dt;
        } else {
            delta_theta = -(std::f64::consts::PI * 2.0 - abs_dt);
        }
    } else if !large_arc && abs_dt > std::f64::consts::PI {
        if delta_theta >= 0.0 {
            delta_theta = abs_dt - std::f64::consts::PI * 2.0;
        } else {
            delta_theta = -(abs_dt - std::f64::consts::PI * 2.0);
        }
    }

    let theta2 = theta1 + delta_theta;

    // 使用 Canvas ellipse 绘制
    // ellipse(x, y, radiusX, radiusY, rotation, startAngle, endAngle)
    // 注: web-sys 的 ellipse 不暴露 counterClockwise 参数, 通过角度方向控制
    ctx.ellipse(cx, cy, rx, ry, phi, theta1, theta2).ok();

    Ok(())
}

/// 解析并执行 OFD 缩略路径数据 (兼容 SVG path 子集)
/// 支持: M/m, L/l, C/c, Q/q, A/a, Z/z, H/h, V/v
fn exec_path_commands(
    ctx: &CanvasRenderingContext2d,
    data: &str,
) -> Result<(), JsValue> {
    let tokens = tokenize_path(data);
    let mut i = 0usize;
    let (mut cx, mut cy) = (0.0f64, 0.0f64); // current point
    let (mut sx, mut sy) = (0.0f64, 0.0f64); // sub-path start

    while i < tokens.len() {
        let cmd = &tokens[i];
        i += 1;

        match cmd.as_str() {
            // ---- 绝对命令 ----
            "M" => {
                // 收集连续的坐标对
                while i + 1 < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = tokens[i].parse().unwrap_or(cx);
                    let y: f64 = tokens[i + 1].parse().unwrap_or(cy);
                    ctx.move_to(x, y);
                    cx = x; cy = y; sx = x; sy = y;
                    i += 2;
                }
            }
            "L" => {
                while i + 1 < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = tokens[i].parse().unwrap_or(cx);
                    let y: f64 = tokens[i + 1].parse().unwrap_or(cy);
                    ctx.line_to(x, y);
                    cx = x; cy = y;
                    i += 2;
                }
            }
            "C" | "c" => {
                // OFD 中 C = close path (不同于 SVG 的 cubic bezier)
                ctx.close_path();
                cx = sx; cy = sy;
            }
            "B" => {
                // OFD 中 B = cubic bezier: B x1 y1 x2 y2 x y
                while i + 5 < tokens.len() && is_num(&tokens[i]) {
                    let x1: f64 = tokens[i].parse().unwrap_or(0.0);
                    let y1: f64 = tokens[i + 1].parse().unwrap_or(0.0);
                    let x2: f64 = tokens[i + 2].parse().unwrap_or(0.0);
                    let y2: f64 = tokens[i + 3].parse().unwrap_or(0.0);
                    let x: f64 = tokens[i + 4].parse().unwrap_or(cx);
                    let y: f64 = tokens[i + 5].parse().unwrap_or(cy);
                    ctx.bezier_curve_to(x1, y1, x2, y2, x, y);
                    cx = x; cy = y;
                    i += 6;
                }
            }
            "Q" => {
                while i + 3 < tokens.len() && is_num(&tokens[i]) {
                    let x1: f64 = tokens[i].parse().unwrap_or(0.0);
                    let y1: f64 = tokens[i + 1].parse().unwrap_or(0.0);
                    let x: f64 = tokens[i + 2].parse().unwrap_or(cx);
                    let y: f64 = tokens[i + 3].parse().unwrap_or(cy);
                    ctx.quadratic_curve_to(x1, y1, x, y);
                    cx = x; cy = y;
                    i += 4;
                }
            }
            "A" => {
                // Arc: rx ry x-axis-rotation large-arc-flag sweep-flag x y
                if i + 6 <= tokens.len() {
                    let rx: f64 = tokens[i].parse().unwrap_or(0.0);
                    let ry: f64 = tokens[i + 1].parse().unwrap_or(0.0);
                    let rot_deg: f64 = tokens[i + 2].parse().unwrap_or(0.0);
                    let large_arc: bool = tokens[i + 3].parse::<f64>().unwrap_or(0.0) != 0.0;
                    let sweep: bool = tokens[i + 4].parse::<f64>().unwrap_or(0.0) != 0.0;
                    let x: f64 = tokens[i + 5].parse().unwrap_or(cx);
                    let y: f64 = tokens[i + 6].parse().unwrap_or(cy);

                    // 使用 ellipse 绘制椭圆弧
                    if rx > 0.0 && ry > 0.0 {
                        draw_svg_arc(ctx, cx, cy, rx, ry, rot_deg, large_arc, sweep, x, y)?;
                    }
                    cx = x; cy = y;
                    i += 7;
                }
            }
            "T" => {
                // Smooth quadratic bezier: T x y (control point = reflection of previous Q control)
                while i + 1 < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = tokens[i].parse().unwrap_or(cx);
                    let y: f64 = tokens[i + 1].parse().unwrap_or(cy);
                    // 使用上一个 Q 的控制点关于当前点的对称点作为控制点
                    // 简化处理：用直线连接
                    ctx.line_to(x, y);
                    cx = x; cy = y;
                    i += 2;
                }
            }
            "Z" | "z" => {
                ctx.close_path();
                cx = sx; cy = sy;
            }
            // ---- 相对命令 ----
            "m" => {
                while i + 1 < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = cx + tokens[i].parse::<f64>().unwrap_or(0.0);
                    let y: f64 = cy + tokens[i + 1].parse::<f64>().unwrap_or(0.0);
                    ctx.move_to(x, y);
                    cx = x; cy = y; sx = x; sy = y;
                    i += 2;
                }
            }
            "l" => {
                while i + 1 < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = cx + tokens[i].parse::<f64>().unwrap_or(0.0);
                    let y: f64 = cy + tokens[i + 1].parse::<f64>().unwrap_or(0.0);
                    ctx.line_to(x, y);
                    cx = x; cy = y;
                    i += 2;
                }
            }
            "c" => {
                while i + 5 < tokens.len() && is_num(&tokens[i]) {
                    let x1 = cx + tokens[i].parse::<f64>().unwrap_or(0.0);
                    let y1 = cy + tokens[i + 1].parse::<f64>().unwrap_or(0.0);
                    let x2 = cx + tokens[i + 2].parse::<f64>().unwrap_or(0.0);
                    let y2 = cy + tokens[i + 3].parse::<f64>().unwrap_or(0.0);
                    let x = cx + tokens[i + 4].parse::<f64>().unwrap_or(0.0);
                    let y = cy + tokens[i + 5].parse::<f64>().unwrap_or(0.0);
                    ctx.bezier_curve_to(x1, y1, x2, y2, x, y);
                    cx = x; cy = y;
                    i += 6;
                }
            }
            "q" => {
                while i + 3 < tokens.len() && is_num(&tokens[i]) {
                    let x1 = cx + tokens[i].parse::<f64>().unwrap_or(0.0);
                    let y1 = cy + tokens[i + 1].parse::<f64>().unwrap_or(0.0);
                    let x = cx + tokens[i + 2].parse::<f64>().unwrap_or(0.0);
                    let y = cy + tokens[i + 3].parse::<f64>().unwrap_or(0.0);
                    ctx.quadratic_curve_to(x1, y1, x, y);
                    cx = x; cy = y;
                    i += 4;
                }
            }
            "h" => {
                while i < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = cx + tokens[i].parse::<f64>().unwrap_or(0.0);
                    ctx.line_to(x, cy);
                    cx = x;
                    i += 1;
                }
            }
            "v" => {
                while i < tokens.len() && is_num(&tokens[i]) {
                    let y: f64 = cy + tokens[i].parse::<f64>().unwrap_or(0.0);
                    ctx.line_to(cx, y);
                    cy = y;
                    i += 1;
                }
            }
            "H" => {
                while i < tokens.len() && is_num(&tokens[i]) {
                    let x: f64 = tokens[i].parse().unwrap_or(cx);
                    ctx.line_to(x, cy);
                    cx = x;
                    i += 1;
                }
            }
            "V" => {
                while i < tokens.len() && is_num(&tokens[i]) {
                    let y: f64 = tokens[i].parse().unwrap_or(cy);
                    ctx.line_to(cx, y);
                    cy = y;
                    i += 1;
                }
            }
            _ => {
                // 未知命令, 跳过
            }
        }
    }

    Ok(())
}

/// 将路径数据字符串拆分为 token 列表 (命令字母和数字分开)
fn tokenize_path(data: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();

    for ch in data.chars() {
        if ch.is_whitespace() || ch == ',' {
            // 分隔符
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else if ch.is_ascii_alphabetic() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            tokens.push(ch.to_string());
        } else if ch == '-' && !current.is_empty() {
            // 负号 → 新数字的开始 (但要是前一个 token 是数字才行)
            tokens.push(std::mem::take(&mut current));
            current.push(ch);
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

/// 判断 token 是否为数字
fn is_num(s: &str) -> bool {
    s.parse::<f64>().is_ok()
}

/// 尝试识别 OFD 缩略路径是否为轴对齐矩形 (M/L/C/Z 命令组成的矩形)
/// 返回 Some((x, y, w, h)) 如果识别成功
fn try_parse_axis_aligned_rect(data: &str) -> Option<(f64, f64, f64, f64)> {
    let tokens = tokenize_path(data);
    if tokens.is_empty() {
        return None;
    }

    // 期望格式之一:
    // M x1 y1 L x2 y1 L x2 y2 L x1 y2 C
    // M x1 y1 L x2 y1 L x2 y2 L x1 y2 Z
    // M x1 y1 L x2 y1 L x2 y2 C
    // M x1 y1 L x2 y2 L x1 y2 C (三角形? 不识别)
    let mut coords: Vec<(f64, f64)> = Vec::new();
    let mut i = 0;
    let mut last_cmd = String::new();

    while i < tokens.len() {
        let t = &tokens[i];
        if t.len() == 1 && t.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) {
            last_cmd = t.clone();
            i += 1;
        } else if is_num(t) {
            match last_cmd.as_str() {
                "M" | "L" => {
                    if i + 1 < tokens.len() && is_num(&tokens[i + 1]) {
                        let x: f64 = t.parse().ok()?;
                        let y: f64 = tokens[i + 1].parse().ok()?;
                        coords.push((x, y));
                        i += 2;
                    } else {
                        return None;
                    }
                }
                _ => i += 1,
            }
        } else {
            i += 1;
        }
    }

    // 过滤出矩形: 至少 4 个不同的角点, 且所有点都在矩形的 4 条边上
    if coords.len() < 4 {
        return None;
    }

    let xs: Vec<f64> = coords.iter().map(|p| p.0).collect();
    let ys: Vec<f64> = coords.iter().map(|p| p.1).collect();
    let min_x = xs.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_y = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);

    if max_x - min_x <= 0.0 || max_y - min_y <= 0.0 {
        return None;
    }

    // 检查所有点是否都在矩形边界上 (允许极小误差)
    let eps = 1e-4;
    for (x, y) in &coords {
        let on_left_or_right = (x - min_x).abs() < eps || (x - max_x).abs() < eps;
        let on_top_or_bottom = (y - min_y).abs() < eps || (y - max_y).abs() < eps;
        if !(on_left_or_right && on_top_or_bottom) {
            return None;
        }
    }

    // 检查是否至少有 4 个不同的角点 (或近似角点)
    let mut corners = 0;
    for (x, y) in &coords {
        if ((x - min_x).abs() < eps || (x - max_x).abs() < eps)
            && ((y - min_y).abs() < eps || (y - max_y).abs() < eps)
        {
            corners += 1;
        }
    }
    if corners < 2 {
        return None;
    }

    Some((min_x, min_y, max_x - min_x, max_y - min_y))
}

/// 解码 PNG 为 RGBA 像素数据 (用于印章渲染)
///
/// ## 为什么必须做反滤波
///
/// PNG 每一行行首都带一个 filter 字节（0=None / 1=Sub / 2=Up / 3=Average / 4=Paeth），
/// 编码器会按行自适应选择能压得最小的那个。旧实现直接 `skip filter byte` 当 None 处理，
/// 于是只要某行用了 Sub/Up/Average/Paeth，解出来的像素就是"相对差值"而不是真实颜色 ——
/// 表现为印章画出来只剩零散红点、大部分透明（真实场景：浏览器 canvas 导出的 PNG
/// 几乎每一行都不是 filter 0）。
///
/// 这里按 PNG 规范（RFC 2083 §6）逐行重建：
///   - 前置行 prev、当前行 cur 都是**未滤波**的字节流
///   - 每个字节按 filter 类型反推原值后再写入 cur
///
/// `pub(crate)` 是为了让 `seal.rs` 嵌入印章时复用同一份实现 ——
/// 那边曾经有一份不做反滤波的简化版，导致印章嵌进 PDF 后变成实心红块。
pub(crate) fn decode_png_to_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 8 || &data[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }

    let mut pos = 8;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut idat_data: Vec<u8> = Vec::new();

    while pos + 8 <= data.len() {
        let length = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let chunk_type = &data[pos + 4..pos + 8];
        let chunk_data_start = pos + 8;

        if chunk_data_start + length > data.len() {
            break;
        }

        match chunk_type {
            b"IHDR" => {
                let d = &data[chunk_data_start..];
                if d.len() < 13 {
                    return None;
                }
                width = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
                height = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
                bit_depth = d[8];
                color_type = d[9];
                interlace = d[12];
            }
            b"IDAT" => {
                idat_data.extend_from_slice(&data[chunk_data_start..chunk_data_start + length]);
            }
            b"IEND" => break,
            _ => {}
        }

        pos = chunk_data_start + length + 4; // skip CRC
    }

    if width == 0 || height == 0 || idat_data.is_empty() || bit_depth != 8 {
        return None;
    }

    // 解压 IDAT
    use flate2::read::ZlibDecoder;
    use std::io::Read;
    let mut decoder = ZlibDecoder::new(&idat_data[..]);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).ok()?;

    let bytes_per_pixel = match color_type {
        2 => 3, // RGB
        6 => 4, // RGBA
        0 => 1, // Grayscale
        4 => 2, // Grayscale + Alpha
        _ => return None,
    };

    // 暂不支持隔行扫描（Adam7）。浏览器 canvas 导出的 PNG 一定是 non-interlaced，
    // 这里保险起见直接拒绝，避免画出错位的图。
    if interlace != 0 {
        return None;
    }

    let w = width as usize;
    let h = height as usize;
    let stride = w * bytes_per_pixel;
    let need = h * (stride + 1);
    if raw.len() < need {
        return None;
    }

    // 逐行反滤波：cur / prev 都是未滤波字节流
    let mut cur = vec![0u8; stride];
    let mut prev = vec![0u8; stride];
    let mut rgba = Vec::with_capacity(w * h * 4);
    let bpp = bytes_per_pixel;

    for y in 0..h {
        let row_off = y * (stride + 1);
        let filter = raw[row_off];
        let src = &raw[row_off + 1..row_off + 1 + stride];
        cur.copy_from_slice(src);

        match filter {
            0 => { /* None：原样 */ }
            1 => {
                // Sub：左邻
                for i in bpp..stride {
                    cur[i] = cur[i].wrapping_add(cur[i - bpp]);
                }
            }
            2 => {
                // Up：上邻
                for i in 0..stride {
                    cur[i] = cur[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                // Average：(左 + 上) / 2
                for i in 0..stride {
                    let left = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                    let up = prev[i] as u16;
                    cur[i] = cur[i].wrapping_add(((left + up) / 2) as u8);
                }
            }
            4 => {
                // Paeth：取左/上/左上中最接近 (左+上-左上) 的那个
                for i in 0..stride {
                    let a = if i >= bpp { cur[i - bpp] as i16 } else { 0 };
                    let b = prev[i] as i16;
                    let c = if i >= bpp { prev[i - bpp] as i16 } else { 0 };
                    let p = a + b - c;
                    let pa = (p - a).abs();
                    let pb = (p - b).abs();
                    let pc = (p - c).abs();
                    let pred = if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c };
                    cur[i] = cur[i].wrapping_add(pred as u8);
                }
            }
            _ => return None,
        }

        // 行数据 → RGBA
        for x in 0..w {
            let o = x * bpp;
            match color_type {
                2 => rgba.extend_from_slice(&[cur[o], cur[o + 1], cur[o + 2], 255]),
                6 => rgba.extend_from_slice(&[cur[o], cur[o + 1], cur[o + 2], cur[o + 3]]),
                0 => {
                    let g = cur[o];
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
                4 => {
                    let g = cur[o];
                    rgba.extend_from_slice(&[g, g, g, cur[o + 1]]);
                }
                _ => return None,
            }
        }

        prev.copy_from_slice(&cur);
    }

    Some((width, height, rgba))
}
