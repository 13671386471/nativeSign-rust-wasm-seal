# rust-wasm-seal 功能实现状态对照表

> 项目：`dianju-wasm-seal`（点聚版式文档签章引擎 · Rust WASM 重构版）
> 对比对象：原 C++/Qt WASM 签章引擎（`front-new/dianju-ui-admin`，即 `dianjureader.wasm`，见 `docs/wasm-seal-engine/`）
> **本轮核对日期：2026-12-09，依据 `src/*.rs` 全量重读（13549 行 / 20 模块 / 98 个 `#[wasm_bindgen]` 导出）**
>
> **一句话结论**：主干（渲染 + 落章 + 国密算法 + SES/PKCS#7 结构 + 验签信任链）已是**真实实现**；此前的交互与 IO 缺口（搜索、大纲、撤销重做、文件对话框、HTTP 回传、云签、UKey）**已全部补齐真实通道**。当前唯一硬缺口是**默认证书/私钥仍是测试数据**，以及 **SM2 签名值本身尚未做验签**——签名产物结构合法，但默认配置下只能自验、不能取信第三方。

---

## 一、总览矩阵

图例：✅ 真实实现 ｜ ⚠️ 部分实现或有前提 ｜ ❌ 未实现/占位

| 能力域 | 状态 | 关键证据 | 说明 |
|---|---|---|---|
| PDF 渲染（位图） | ✅ | `render.rs:284` `render_all_pdf_pages` | 经 `pdfium-render` 0.9.2 出图，叠加印章图层 |
| OFD 渲染（矢量） | ✅ 近似 | `render.rs:563` `render_all_ofd_pages` | Canvas2D 绘制文本/路径(含 SVG 圆弧)/图片/注释 |
| 中文字体渲染 | ✅ | `font_embed.rs`（唯一路径）+ `font_provider.rs`（字节仓库） | 未内嵌 CJK 字体由 font_embed **真正嵌入 PDF 本体**；已内嵌字体一律交还 PDFium 原生渲染。原 JS 字体提供器已删除（见二·九） |
| PDF 页数解析 | ✅ | `engine.rs:85` | 主路径 `lopdf::get_pages()`，文本扫描仅作回退 |
| PDF 页面尺寸 | ✅ | `engine.rs:143`/`191`，`engine.rs:597` | `lopdf` 读 MediaBox，横向页不再写死 |
| OFD 解析 | ✅ | `ofd_parser.rs:162` | ZIP + XML 真实解析 Text/Path/Image/注释/公共资源 |
| 已有签章与签名域解析 | ✅ | `engine.rs:277` + `x509-parser` | 抽 Rect/字段名/`/V`，并从 PKCS#7 解出证书 DN/序列号/有效期 |
| 文本搜索 | ✅ | `engine.rs:814` `search_text`，`render.rs:45` | PDF 用 lopdf 抽取 + PDFium 命中矩形；OFD 遍历文本对象 |
| 查找弹框与命中导航 | ✅ | `search_ui.rs:49`，`lib.rs:923` | 弹框、全部标记、上一个/下一个、高亮框均由 Rust 构建 |
| 文档大纲/书签 | ✅ | `engine.rs:769`，`ofd_parser.rs:1233` | PDF 走 `lopdf::get_toc()` 遍历 `/Outlines`；OFD 解析 `Outline.xml` |
| 撤销/重做 | ⚠️ | `engine.rs:1095-1144`，`lib.rs:1215-1239` | `SealOp` 命令栈，**仅记录落章/删章**，不含位置拖拽 |
| 文件对话框 | ✅ | `lib.rs:835` `show_dialog` | `HtmlInputElement(type=file)` + Blob 下载 |
| HTTP 上传回传 | ✅ | `lib.rs:1128` `http_post` | `fetch` + `FormData` multipart，含当前文档作为文件字段 |
| 后台文件通道 | ❌ | `lib.rs:1068-1087` | `open_file_back`/`save_to_back`/`close_file_back`/`get_file_info` 仍返回固定值 |
| SM3 | ✅ | `crypto.rs:44` | `libsm` 标准实现（GM/T 0004 向量通过） |
| SM2 签名/验签 | ⚠️ | `crypto.rs:164`/`187` | 算法真实；**默认密钥每次加载随机生成**，可经 `set_sign_cert` 注入真实密钥 |
| SM4-CBC | ✅ | `crypto.rs:216`/`238` | 真实分组密码，PKCS#7 填充 |
| RSA 签名 | ⚠️ | `crypto.rs:262` | **已是真实 PKCS#1 v1.5 + SHA256**（`rsa` crate）；默认用内置测试私钥 |
| SHA256/SHA1/MD5 | ✅ | `crypto.rs:57`/`75` | 全部真实 |
| DER 编码器 | ✅ | `der.rs` | 自研 SEQUENCE/SET/INTEGER/OID/BIT STRING/UTCTime 等，符合 X.690 |
| SES 结构（GM/T 0031） | ✅ | `ses.rs:335`/`390`/`452` | `SES_Seal`/`TBS_Sign`/`SES_Signature` 真实 DER 编码并真调 `sm2_sign`/`rsa_sign` |
| PKCS#7 SignedData | ✅ | `pkcs7.rs:244`/`312` | 含 contentType/messageDigest/signingTime，对 AuthAttrs 真签名 |
| PDF 签章嵌入 | ✅ | `seal.rs:141` + `seal.rs:561` | 图片 XObject + 外观 Form + Widget + AcroForm；两遍迭代算 ByteRange |
| OFD 签章嵌入 | ✅ | `ofd_sign.rs:58` | 重写 ZIP，写 `Sign_N.xml`/`Seal.esl`/`SignedValue.dat`，注入 `Signs` |
| 验签（CMS/RSA） | ✅ | `pdf_verify.rs:327`→`452` | 摘要 + `signedAttrs` messageDigest + RSA PKCS#1v1.5 + 证书有效期 + 信任链 |
| 验签（国密自定义容器） | ⚠️ | `pdf_verify.rs:471` | 仅校验 SM3 摘要一致性 + 证书/信任状态提取，**不验 SM2 签名值** |
| 信任锚与证书链 | ✅ | `trust.rs:117`/`244`/`310`，`build.rs` | 编译期嵌 `certs/trust/*`，运行期 `AddTrustAnchor` 存 localStorage |
| 签章右键菜单 | ✅ | `seal_menu.rs:121`，`lib.rs:431` | 菜单 DOM 由 Rust 构建 |
| 签章验证弹框 | ✅ | `seal_menu.rs:228`，`engine.rs:1031` | 校验结果分级：有效/失败/无法判定 |
| 签章属性弹框 | ✅ | `seal_menu.rs:418` | 名称/编号/类型/页码/证书 DN/有效期/算法/物理尺寸 |
| 落章定位 | ✅ | `seal.rs:48` | 鼠标点击点为印章中心，边界夹取，支持横向页 |
| 印章命中与选中红框 | ✅ | `engine.rs:664`/`693`，`lib.rs:402` | 命中测试、选中态、红框渲染 |
| 删除印章 | ✅ | `engine.rs:1066`，`lib.rs:498` | — |
| 云签服务 | ✅ 通道 | `lib.rs:1603`→`sign.rs:337` `cloud_sign_http` | 真实 `fetch` POST JSON，需先 `set_cloud_sign_url`；旧 `sign.rs:288` 假路径已无调用方 |
| UKey 硬件代理 | ⚠️ | `ukey.rs:82`/`122`/`215` | 真实 WebSocket 建连与请求响应；**未连接时回退 MOCK** |
| 签名时间注入 | ✅ | `lib.rs:1588`→`ses.rs:145` | JS 传 epoch 毫秒，`Date` 拆 UTC 分量；未注入才回退固定值 |
| 证书/私钥注入 | ✅ 入口 | `lib.rs:1578`→`ses.rs:110` | `set_sign_cert(alg, cert_b64, key_b64)` 覆盖默认 MOCK |
| 骑缝章 | ❌ | `seal.rs:55` | `AUTO_ADD:` 直接返回错误 |
| 关键字自动落章 | ❌ | `seal.rs:55` | 提示"需先搜索关键字位置" |
| 手机盾/移动签名 | ❌ | `types.rs` `SignMode::Mobile` | 仅枚举，无实现 |
| TSA 时间戳 / LTV / PAdES | ❌ | — | 未实现 |
| DCS 格式转换后端 | ❌ | — | 无配置与调用 |
| `set_js_env` | ❌ | `render.rs:1153` | 空函数（保留兼容） |

---

## 二、本轮修正的旧结论

上一版文档（2026-07 基线）有 10 条结论已被后续提交推翻，此处逐条更正，避免再按旧文档排期：

| # | 旧结论 | 当前事实 | 更正依据 |
|---|---|---|---|
| 1 | RSA 签名是假实现，只把摘要塞进 256 字节 | **真实 RSA PKCS#1 v1.5 + SHA256**，可被 OpenSSL/x509-parser 验签 | `crypto.rs:262` |
| 2 | `search_text` 返回 `"0"`，未实现 | 已实现全文检索 + 分页命中 + 命中矩形 | `engine.rs:814`、`render.rs:45` |
| 3 | `show_dialog` 返回 `None`，未实现 | 已实现文件选择 + Blob 下载保存 | `lib.rs:835` |
| 4 | `http_*` 全部 FIXME，无实现 | 已实现 `fetch` + `FormData` multipart 上传 | `lib.rs:1128` |
| 5 | 撤销/重做返回 0，未实现 | 已实现 `SealOp` 命令栈（落章/删章） | `engine.rs:1095` |
| 6 | `get_next_note` 返回 `None`，未实现 | 已用 `lopdf::get_toc()` 与 `Outline.xml` 双实现 | `engine.rs:769` |
| 7 | 云签直接返回 `MOCK_SN_*`，没发请求 | 已实现真实 `fetch`（`cloud_sign_http`），旧假路径无调用方 | `sign.rs:337`、`lib.rs:1603` |
| 8 | UKey 全模块假数据，无建连 | 已实现真实 WebSocket 请求/响应，仅在未连接时回退 MOCK | `ukey.rs:82`/`122`/`215` |
| 9 | 签名时间永远硬编码 `2026-07-10` | 已支持 JS 注入 epoch 毫秒，硬编码仅作离线回退 | `ses.rs:145`/`554` |
| 10 | PDF 页数靠文本扫描，脆弱 | 主路径已改 `lopdf::get_pages()`，扫描降为回退 | `engine.rs:85` |

---

## 二·五、本轮修复：打开慢与渲染失真（2026-12-10）

**现象**：打开一份 42KB、1 页、6 个字体全部内嵌的 PDF（`0901c3fa...pdf`）比原 C++/Qt 引擎慢很多，且渲染结果与原引擎不一致。

**根因**：字体预处理的"准入判断"缺失——`is_font_embedded()` 写了但从未被调用，导致**每个 PDF 都被无差别替换字体**，既拖慢打开、又改变字形。

| 缺陷 | 根因 | 修复 |
|---|---|---|
| 打开慢（主因） | 已内嵌字体仍走全套预处理：lopdf 解析 → 提取 7.6MB CFF → 全页内容流重写 → 保存，42KB 被撑到约 8MB | `font_embed.rs` 门控：`is_font_embedded && fontfile_stream_ok` → `continue`，不进入替换 |
| 打开慢（放大） | `build_embedded_font` 在"是否需替换"判定**之前**无条件执行 | 移到 `to_replace` 非空之后，惰性构建 |
| 字形整体改变 | SimHei/SimSun 被整体换成 NotoSansSC-Regular | 门控后已内嵌字体不再替换（根治） |
| 粗体消失 | 3 个 `,Bold` 字体全被映射为 Regular，代码无 Bold 分支 | `detect_font_weight()`：按字体名 + `OS/2.fsSelection` 判定，分设权重 700 / `ForceBold`，常规与粗体各建一个模板 |
| 文字变宽/右移 | 只设 `DW 1000`，无 `/W` 数组；原文空格实际宽 500 | `build_cid_width_array()`：读 `charset → CID→GID → hmtx` 得真实宽度，仅收录 ≠1000 的 669 个 CID（35 段，约 2.8KB） |
| 缺字成豆腐块 | ToUnicode 有空洞时 `remap_string` 写 `unwrap_or(0)` → CID 0 | ① 用内嵌 TrueType cmap 补齐 ToUnicode 空洞；② 查不到时保留原码而非写 0 |
| 渲染冗余 | `as_rgba_bytes()` 调用两次，其中一次对整幅位图做逐像素统计 | 单次转换 + 统计降为 `#[cfg(debug_assertions)]` |

**关键认知**：`ToUnicode` 只影响文本提取/复制，**不影响字形渲染**；字形渲染依赖 `CIDToGIDMap + 内嵌轮廓`。因此"ToUnicode 有空洞"不构成替换字体的理由。

**未实施（有据）**：`TJ` 数组的 kerning 重算。经核查该样本内容流无任何 `TJ` 数组，也无 `Tc/Tw/Tz` 字距操作符，缺少可验证样本时改动属投机，可能给其他文档引入回归。

---

## 二·六、二次修复：门控判据不一致 + 加载路径重复解析（2026-12-10 续）

**现象**：上一轮修复后，打开仍慢（约 3.0s，原生引擎几乎瞬时），「因本人个人原因…」整段仍被加粗加黑，「申请人 / 日期」比福昕 PDF 编辑器偏左约 13%。

**根因（两处，均为"看起来已修好、实际没生效"）**：

### 缺陷 1：门控与名单收集用了不同的判据（致命）

同一个"字体是否已内嵌"的判定，在两个地方实现了两遍：

| 位置 | 当时调用 | 是否跟进 `DescendantFonts` | 结果 |
|---|---|---|---|
| 替换门控（Pass 1） | `fontfile_stream_ok()` | **否** | Type0 字体判为"未内嵌" → 被替换 |
| 名单收集（供 JS） | `fontfile_stream_ok_expand()` | 是 | 6/6 正确跳过 |

该样本 6 个字体**全部是 Type0 / CIDFontType2**，`FontFile2` 位于 `DescendantFonts → DescendantFont → FontDescriptor` 之下。于是：

- JS 侧收到的名单是完整的 6/6，日志显示"字体已内嵌，保留原样不替换"；
- 但 Rust 侧门控用非 `_expand` 版本，把其中 2 个判为未内嵌而**照样替换**；
- 42,779 字节的 PDF 被撑到 **16,933,106 字节（16MB）**，并引入 8MB CFF 流；
- 字形从宋体变黑体 + 原文 `2 Tr` 描边 → "粗上加粗"；字宽变化 → 整行左移。

**修复**：抽出唯一判据，三处共用，禁止各自实现：

```rust
pub fn font_is_embedded_and_renderable(doc: &Document, dict: &Dictionary) -> bool {
    is_font_embedded(doc, dict) && fontfile_stream_ok_expand(doc, dict)
}
```

### 缺陷 2：加载路径重复解析 + 渲染两遍

| 缺陷 | 根因 | 修复 |
|---|---|---|
| 一次打开解析 4 遍 PDF | `load_file` 串行调用 `parse_existing_signatures` / `preprocess_pdf_for_cjk` / `compute_pdf_page_sizes` / `doc.load_file`，各自 `lopdf::load_mem` | 只解析一次，产出页数/签章/页面尺寸，再把 `Document` 所有权交给字体模块复用（`load_file_with_page_count` / `preprocess_pdf_for_cjk_with_doc` / `embed_cjk_fonts_with_doc`） |
| 全量渲染两遍 | `LoadFile` 内按默认 FitWidth 渲染一次，前端紧接着 `SetPageMode(1,100)` 切到 Original 又渲染一次 | ① `set_page_mode` 返回"配置是否真变化"，未变化则跳过；② 前端改为**先** `SetPageMode` **再** `LoadFile`（文档未打开时只更新配置） |
| 字体扫描 2.2s | 已内嵌字体仍做 `detect_encoding` + ToUnicode 解析 + `parse_truetype_gid_to_unicode`（每次生成 65535 条映射） | 门控命中后立即 `continue`，不做任何映射推导——已内嵌字体不重写内容流，映射永远用不到 |
| 渲染前克隆整份文档 | `refresh_render` 里 `engine.doc.state.clone()`，`DocState` 含整份 `raw_data` | 改为借用 `&engine.doc.state` |
| PDFium 加载再拷一份 | `load_pdf_from_byte_vec(doc_state.raw_data.clone())` | 改 `load_pdf_from_byte_slice(&doc_state.raw_data)` |
| `uni2cid` 每次重建 | 30890 条映射每次 `embed_cjk_fonts` 都重建 | `OnceLock` 进程内缓存；且延后到"确有字体需替换"时才构建 |

**量化结果**（同一份 42,779 字节、1 页、6 字体全内嵌的样本）：

| 指标 | 修复前 | 修复后 |
|---|---|---|
| 加载耗时 | 3,013 ms | **142 ms** |
| 处理后文档大小 | 16,933,106 字节 | **42,779 字节**（原样） |
| 被替换的字体 | 2 个（Type0） | **0 个** |
| 字体扫描阶段 | ~2,200 ms | **~20 ms** |
| 「申请人」起点 | 22.86% | **35.63%**（福昕 35.82%，偏差 1.1px） |
| 「日期」起点 | 51.29% | **65.04%**（福昕 65.11%，偏差 0.4px） |

**关键认知**：
1. 同一语义的判定**绝不能在多处各写一遍**——两处实现细微不同，就会出现"日志说已跳过、实际仍被替换"的鬼影。
2. 门控要**尽早 `continue`**。判完"不需要处理"却继续做昂贵的映射推导，是纯浪费：本样本光 cmap 反查就占 2.2 秒。

**验证方式**：新增 `test/browser-check.mjs`、`test/perf-probe.mjs`（基于系统 Chrome 的 CDP 直驱，零依赖），实测引擎内部加载耗时、字体名单、canvas 数量与截图，并用像素测量核对「申请人 / 日期」横向位置。

---

## 二·七、三次改造：首屏惰性渲染（2026-12-10 续二）

### 动机

前两轮把单页文档从 3s 降到 130ms 量级，但**页数一多，耗时仍与页数成正比**：`render_all_pdf_pages` 打开文档时就把每一页都渲染成位图（每页一次 PDFium 光栅化 + 一次 `putImageData`，595×841 约 2MB/页）。100 页文档光位图就 200MB 级，首屏还要等全部画完。

改为：**打开时只预排版（算尺寸、建占位 canvas 撑滚动高度），只为可视区附近的页真正画位图**；滚动时按需补画。

### 实现

| 位置 | 内容 |
|---|---|
| `render.rs` 常量 | `LAZY_MARGIN_PX = 420`（视口上下各预渲染余量）、`LAZY_MAX_PER_BATCH = 3`（单批上限）、`PLACEHOLDER_BG` |
| `render.rs` 字段 | `layout: Vec<PageLayout>`（每页尺寸）、`painted: HashSet<u32>`（已画页号），`refresh` 时清空 |
| `render_all_pdf_pages` | 算全部页版面 → `drop(document)` → 建全部占位 canvas → 调 `render_visible_pdf_pages` |
| `render_visible_pdf_pages` | 求视口范围 → 筛出"与视口相交且未画"的页 → 按到视口中心距离排序 → 截断到 3 页 → 交给 `paint_pdf_page_batch` |
| `paint_pdf_page_batch` | 一次 `load_pdf_from_byte_slice` 承载本批全部页，逐页渲染写入占位 canvas，成功后记入 `painted` |
| `lib.rs` | 新增 `#[wasm_bindgen] render_visible_pages() -> u32` |
| `js/ofd_plugin.js` | 新增 `RenderVisiblePages()` 并导出 |
| `index.html` | `requestLazyRender()`：`requestAnimationFrame` 节流 + `__lazyPending` 互斥，挂在 `scroll` 与 `scrollToPage` 上 |

### 踩坑：视口算成了整篇文档（两次）

首屏画出来的是**第 7-12 页**而不是第 0-1 页。两次都错在"怎么算视口"。

**第一次**：`lazy_view_range` 对 `#screen` 读 `scrollTop`。但 `#screen` 不是滚动容器（`overflow: visible`），`scrollTop` 恒为 0，而它的 `clientHeight` 等于内容总高 16972 → 视口 = 整篇文档 → 按"到视口中心最近"排出来就是中间那几页。

**第二次**：改成沿祖先链找 `scrollHeight > clientHeight` 的元素，选中了 `.doc-body`（正确）。但**依然错**：本函数在 `render_all_pdf_pages` 里紧跟 20 次 `appendChild` 之后调用，此刻 canvas 刚挂上 DOM、**浏览器还没重排**，`.doc-body` 的 `scrollHeight` 仍等于 `clientHeight`（都是 800），被判为"不可滚动"跳过，又一路退到 `#screen` → 同样的错。

**最终方案**：不再猜"谁在滚动"，改用 `getBoundingClientRect()` 量**容器内容顶边在视口中的 y 坐标**。该调用强制同步布局，不受重排时序影响；无论 `scrollTop` 落在哪一层，结果都正确。同时沿祖先链用各元素的 `rect.top/bottom` 收紧可视区（`.doc-body` 高 800、窗口高 1000 时，真正可见的只有中间 800）。

另加**兜底**：若算出视口高度超过文档总高 60%，说明上面某步仍失真，此时只画"前 1.5 页"，绝不通篇渲染——宁可少画（滚动会补），不可白画（正是要避免的开销）。

> 附带修好一个隐藏 bug：`Cargo.toml` 的 `web-sys` 缺 `DomRect` 特性，`get_bounding_client_rect` 编译不过。已补。

### 量化结果

20 页样本（`out/multi20.pdf`，48,671 字节）：

| 指标 | 改造前（全量渲染） | 改造后（惰性） |
|---|---|---|
| 加载耗时 | 与页数线性增长 | **172~294 ms**（与页数基本无关） |
| 首屏绘制页数 | 20 / 20 | **2 / 20**（第 0、1 页） |
| 滚动到第 15 页 | — | 补画 3 页（13、14、15） |
| 逐页滚过全部 | — | **20 / 20 全部画满，无漏画** |
| 滚动条两端 | 可达 | 可达（`atBottom=16172=max`、`atTop=0`） |
| 控制台/页面错误 | — | 无 |

单页真实文档（42,779 字节）回归：**126 ms**（改造前 142 ms），无退化。

**验证脚本**：`test/lazy-render.mjs`（首屏页数 + 滚动补画 + 滚动条）、`test/lazy-fullwalk.mjs`（逐页滚过 20 页验证无漏画）、`test/probe-scroller.mjs`（诊断祖先链各元素 `scrollHeight/clientHeight`）。

**关键认知**：**"视口"不是能从 `scrollTop` 反推出来的量**。滚动容器可能不是你以为的那个元素；即使找对了，DOM 刚变更、重排未发生时读到的尺寸也是旧的。`getBoundingClientRect()` 是唯一能强制同步布局、直接给出"屏幕坐标"的接口，涉及可视区计算时应当优先用它。

---

## 二·八、四次优化：真实 68 页文档性能剖析（2026-12-10 续三）

样本：`自测试文档.pdf` — 5.54 MB、**68 页**、34 个全内嵌 Type0 字体、146 个图片对象、3 枚已有签章。

### 逐阶段耗时（页面内 `performance.now`）

| 阶段 | 耗时 | 归属 |
|---|---|---|
| fetch 取二进制 | 32~50 ms | 页面/网络，与引擎无关 |
| `SetPageMode` | 2~3 ms | 文档未打开，只写配置 |
| **`LoadFile`** | **~600 ms** | 见下细分 |
| 等两帧到首屏合成 | 100~160 ms | 浏览器合成 |

`LoadFile` 内部：

| 子阶段 | 耗时 | 可否省 |
|---|---|---|
| lopdf 解析 + 签章扫描 + 字体门控 | ~250 ms | 部分（与 PDFium 重复解析） |
| 恢复 3 枚已有签章（逐枚解析 PKCS#7） | ~130 ms | 可省（懒解析） |
| **PDFium 载入文档** | 130~220 ms | 难省（首次建页树/字体资源） |
| 计算 68 页版面 | 31~59 ms（**原 263 ms**） | 已优化 |
| 创建 68 个占位 canvas | 2~5 ms | 已最优 |
| 渲染首屏 2 页（每页约 55 ms） | ~110 ms | 必须付 |

### 本轮的优化

**1. `pages.get(i)` → `pages.page_size(i)`：版面计算 263 ms → 31 ms**

`pages.get()` 走 `FPDF_LoadPage`，为读一个宽高，把整页内容流、资源、字体全部解析。`page_size()` 走 `FPDF_GetPageSizeByIndexF`，只读页对象 `/MediaBox`，不加载页面。68 页省下约 230 ms。

**2. 同一份 PDF 不再被 PDFium 加载两次：省 94~160 ms**

原流程是「加载文档 → 算完版面 `drop(document)` → 绘制时又 `load_pdf_from_byte_slice` 一遍」。改为把 `&PdfDocument` 一路传下去复用（新增 `render_visible_pdf_pages_with` / `paint_pdf_page_batch_with`）。

**3. 占位 canvas 改用 1×1 后备缓冲（内存 129.8 MB → 2KB，但无性能收益）**

68 个 595×841 canvas 的后备位图 `68 × 595 × 841 × 4 = 129.8 MB`。CSS 尺寸决定布局、`canvas.width/height` 决定位图内存，两者本可分离。改为占位期 1×1、绘制时才扩容。

实测**打开耗时无改善**，说明浏览器没因这批占位位图产生实质开销。改动保留（省内存、无害），但不计入性能收益。

> 这条值得记：**先量化再下结论**。130MB 看起来必然是瓶颈，实测却不是。

### 结论：还能优化什么

当前 ~600 ms 里约 **350 ms 是必须付的**（lopdf 全文解析、PDFium 首次载入、首屏位图渲染）。剩余可压缩空间：

1. **两份解析器重复解析**（~250ms + ~130ms）：`load_file` 用 lopdf 解析全文扫签章，PDFium 又独立解析一遍。理想是只保留一份——签章信息可以交给 PDFium 的注释/签名 API，或把 lopdf 解析推迟到真正需要签章信息时。
2. **恢复已有签章 130 ms**：每枚签章要在一片 16384 字节的 `/Contents` 里试多个偏移提取证书。可改为懒解析（只在打开签章面板/验签时解析），或缓存解析结果。
3. **首屏 2 页 110 ms**：受 `LAZY_MARGIN_PX = 420` 影响会连第 1 页一起画。若把余量收到 0，首屏只画 1 页约省 55ms，代价是略微下滚就露白。

---

## 二·九、架构收敛：删除 JS 端字体提供器（2026-12-10 续四）

### 缘起

项目定位是**功能基座**，会被多个上层项目复用。分工原则：

- **JS 层**：只做任务编排、数据传递、事件触发。
- **Rust 层**：所有功能实现，含文档渲染、版式计算、字体处理、命中测试、绘制、UI/DOM。

按此标准审查，`index.html` 里的**跨模块中文字体提供器**属于明确违规：它包含字体替换判定（哪些字体该顶替、哪些必须交还 PDFium）、7 个 `FPDF_SYSFONTINFO` 回调实现、OTF 表提取、以及往 PDFium 函数表打补丁的引擎内部机制操作，共 **326 行**。

更糟的是 Rust 侧已有一份完整实现（`font_provider.rs` 的 `ChineseFontProvider`），但因跨模块调用会 trap 而从未启用——**两套实现、Rust 那套是死代码**。

### 先验证可行性

不直接删，先证明「删掉不影响渲染」。构造 `out/cjk-noembed.pdf`（1271 字节）：Type0/CIDFontType0 + `/Encoding /UniGB-UCS2-H` + **无任何 FontFile**，页面含浅灰矩形（证明内容流生效）与 5 行中文——这是老式中文排版软件导出的典型形态。生成器 `test/make_cjk_noembed.py`。

然后做对照实验：一份原页面，另一份把 `installChineseFontProvider()` 首行插 `return` 彻底废掉，取两侧所有已绘制 canvas 的像素指纹（FNV-1a）逐页比对。

| 样本 | font_embed 行为 | 启用侧深色像素 | 禁用侧深色像素 | 指纹 |
|---|---|---|---|---|
| 未内嵌字体样本 | 1,271 → **8,444,326 字节**（真嵌入） | 9,168 | 9,168 | **完全一致** |
| 单页真实文档（全内嵌） | 无需替换，原样返回 | 21,244 | 21,244 | **完全一致** |
| 68 页真实文档（全内嵌） | 无需替换，原样返回 | 69,803 | 69,803 | **完全一致** |

结论：JS 提供器对最终画面**零贡献**，`font_embed` 单独足够。

### 实际改动

| 文件 | 改动 |
|---|---|
| `index.html` | 删除 247–605 行（字体提供器全部实现 + 调试面板 + 已内嵌名单 Set），换成 16 行说明；删除 `#fontDebug` DOM；字体加载段去掉 `__fontRegistryNames` / `__customFontName` / `installChineseFontProvider()` 调用，仅保留 `register_font()` |
| `src/render.rs` | 更新 `get_pdfium()` 里过时的注释（原称"字体提供器由 JS 端安装"） |
| `src/font_provider.rs` | 删除 `ChineseFontProvider` 及其 `PdfiumCustomFontProvider` 实现、`charset_to_str`/`weight_to_str`（共约 140 行死代码），去掉 `pdfium_render` 导入；模块定位改为「字体字节仓库」 |

**净删除约 500 行**，新增 0 行业务逻辑。`index.html` 1364 → 1012 行；`font_provider.rs` 268 → 131 行。

### 回归结果

| 项目 | 结果 |
|---|---|
| 未内嵌字体样本 | 深色像素 9,168、86 行文本，与删除前**完全一致** |
| 单页真实文档 | 152 ms，10 个已内嵌字体名单正常，无错误 |
| 68 页文档惰性渲染 | 68/68 逐页滚过全部画满，无漏画 |
| 68 页文档耗时 | 662~749 ms（删除前 643~854 ms），无退化 |
| 控制台/页面错误 | 无 |

### 已知边界

`font_embed` 对 `IdentityCid` 编码且**无法从 ToUnicode/cmap 推导 Unicode** 的字体是 `continue` 跳过的（`font_embed.rs:1884`）。这类文档若字体未内嵌，会渲染空白。

判断：没有 ToUnicode 又没有内嵌轮廓的中文 PDF，任何阅读器都无法正确显示，实际业务中出现概率极低。若将来确实遇到，正确方向是**在 Rust 内**用 `Closure::wrap` 把回调转成 JS 函数、再经 PDFium 模块的 `addFunction` 注册（pdfium-render 的 `patch_pdfium_function_table` 是 `pub(crate)`，外部不可达），而不是退回 JS——那属于另一轮工作。

**验证脚本**：`test/make_cjk_noembed.py`（构造未内嵌样本）、`test/route-c-verify.mjs`（禁用提供器后检查内容流/文字是否渲染）、`test/route-c-diff.mjs`（两侧像素指纹对比）。

---

## 二·十、五次修复：特定 PDF 整页渲染纯白（2026-12-10 续五）

### 现象

用户报告 `D:/工作文档/高度不一致文件.pdf`（470,913 字节 / 11 页）在本项目中**整页纯白**，连图片都不显示；但同一文件在 Chrome 内置 PDF 阅读器（内核即 PDFium）里 11 页全部正常。其余 29 份测试文档均无此问题。

### 定位过程

1. **先排除文档本身** —— Chrome 内置 PDFium 渲染正常，说明文档合法、PDFium 支持。
2. **导出预处理后的字节对比**（新增 `test/dump-embed.mjs`）—— 发现 11 页的内容流对象（obj 2/42/56/70/84/98/112/126/140/154/169）全部从 **3.9KB~39KB 缩水成 2 字节 `q `**。内容流被清空，图像 `/Im1 Do` 与文字 `Tj`/`TJ` 连同 `Q` 一起消失 → 纯白。
3. **解剖内容流字节** —— 解压 obj 2（45,958 字节）后统计出 **3,819 个 `0x00`(NUL)**，全部位于 `( )` 字符串之外的操作符分隔位置。样例：

   ```
   q \x00 1  0  0  -1  0  841.889 cm \x00q \x00 1  0  0  1  22.677  25.511 cm ...
   ```

   这是生成器用 NUL 做内存对齐填充的典型产物。
4. **定位到 lopdf** —— `lopdf-0.34.0/src/nom_parser.rs:462`：

   ```rust
   fn content_space(input: &[u8]) -> NomResult<()> {
       map(take_while(|c| b" \t\r\n".contains(&c)), |_| ())(input)
   }
   ```

   PDF 规范 7.2.3 的空白字符共 6 个：`NUL(0x00)` `HT(0x09)` `LF(0x0A)` `FF(0x0C)` `CR(0x0D)` `SP(0x20)`。lopdf **漏了 NUL 与 FF**。
5. **为什么没报错** —— `Content::decode` 走 `strip_nom`，它只取 `r.ok()` 而**不检查剩余输入**；上层 `many0` 遇解析失败即停止。于是"解析失败"被静默降级成"只解析出前半截操作列表"。
6. **逐字节模拟验证** —— 按 lopdf 的解析逻辑复现，恰好解析出 **1 个操作 `q`**，与真实产物完全一致；把 NUL 换成空格后能完整读出。证明截断发生在解析环节。
7. **影响面扫描** —— `D:/工作文档/` 下 30 份 PDF 的页面内容流中，只有这份的 11 页全部含 NUL（共 10,369 处），其余 29 份均为 0。与"其他文件都能打开、只有这个不行"完全吻合。

### 三处修复（`src/font_embed.rs`）

**① `normalize_content_whitespace()` —— 根本修复**

在 `Content::decode` 之前把内容流中"作为分隔符的" `0x00` / `0x0C` 归一为空格。状态机只改**字符串与十六进制串之外**的字节：

- `( )` 字面量内是文字内容，改动会破坏文档 → 需处理 `\` 转义与嵌套括号，原样保留
- `<...>` 十六进制串内是二进制数据 → 原样保留
- `<<...>>` 字典（BDC/DP 的属性参数）内部的 NUL 仍是分隔符 → 归一化

对正常文档是无副作用的空操作（29 份样本 NUL 数均为 0）。

**② 解析完整性校验 —— 防复发兜底**

`Content::decode` 失败时该页内容流原样保留（不再 `?` 抛错中断整个文档）；解析成功也再做一次判据：**编码后字节数不足原始内容流 50%** 时判定解析不可信，同样原样保留该页。正常重写只会让字节数增加（1 字节字符码 → 2 字节 CID），缩水到一半以下必然意味着解析吞掉了大量内容。宁可这一页字体不替换，也不能把页面画成白板。

**③ `is_cjk_font()` 收紧 + Type1 硬门控 —— 修符号字体误判**

原 `is_cjk_font` 用两字母子串 `"gb"` / `"sc"` / `"tc"` / `"jp"` / `"kr"` 匹配，而 **`ZapfDingbats`** 的 "zapfDin**gb**ats" 含 `gb`，被误判为 CJK。日志里 `src=ZapfDingbats` 就是这个误判的直接证据。后果是一个**单字节编码的 Type1 标准 14 号符号字体**被替换成双字节 CID 字体，`remap_string` 按 WinAnsi 逐字节展开成 2 字节 CID，字形与字宽全面错位。

两处改动：

- 两字母语言标记改为**词边界匹配**（由字符串首尾 / `-` `,` `_` `.` ` ` `+` 分隔），`SimSun-GB` / `STSong,SC` 仍命中，`ZapfDingbats` 不再命中；另补 `yahei` / `dengxian` 等明确字体名词
- **非 `Subtype = Type0` 的字体一律不替换**。需要内嵌汉字的情形必然是双字节 Type0/CID 字体；Type1 / TrueType 单字节简单字体（含标准 14 号：Helvetica、Times-Roman、ZapfDingbats、Symbol）由 PDFium 内置度量与字形直接渲染，替换只会有害

### 回归结果

| 样本 | 页数 | 修复前 | 修复后 |
|---|---|---|---|
| `高度不一致文件.pdf` | 11 | **全白**，内容流被清成 `q ` | ✅ 正常显示；470,913 → 470,913 字节（无需替换，原样返回） |
| 同上 · 逐页全走查 | 11 | — | ✅ 11/11 全部画满，无漏画 |
| `自测试文档.pdf` | 68 | 754 ms | 784 ms，首屏 2 页，无退化 |
| `国网湖北…两单.pdf` | 68 | 633 ms | 643 ms，首屏 2 页，无退化 |
| `0901c3fa….pdf` | 1 | 162 ms | 192 ms，无退化 |
| `融资租赁合同.pdf` | 9 | — | 471 ms，首屏 2 页 |
| `htwj横竖版.pdf` | 15 | — | 157 ms，首屏 2 页 |
| `横竖文件20页.pdf` | 20 | — | 191 ms，首屏 2 页 |
| 未内嵌中文字体样本（`out/cjk-noembed2.pdf`） | 1 | — | ✅ 1,271 → 8,444,326 字节，中文清晰显示 |

`ZapfDingbats` 不再触发 `build_embedded_font`；无控制台/页面错误。

### 踩坑记录

`out/cjk-noembed.pdf` 这份旧样本会报 `嵌入失败: A required object was not found`。用 `git stash` 回退到改动前重新编译验证 —— **旧代码同样失败**，说明是样本文件本身已被早前的实验污染（不是本次改动的退化）。用 `test/make_cjk_noembed.py` 重新生成 `out/cjk-noembed2.pdf`（1271 字节）即恢复正常。**结论：回归测试样本必须是可重新生成的，不要复用被实验污染过的产物。**

### 验证脚本

`test/dump-embed.mjs`（导出 font_embed 预处理后的字节）、`test/dump-raw.mjs`（不注册字体，验证原样返回）、`test/pdfium-viewer.mjs`（Chrome 内置 PDFium 渲染原文件作对照）、`test/lazy-fullwalk.mjs`（逐页滚动验证无漏画）。

---

## 二·十一、六次修复：OFD 文档渲染纯白（惰性渲染遗留回归，2026-12-10 续六）

### 现象

`D:/工作文档/贷款还款通知书-批发.ofd`（1 页，A4）在本项目中**整页纯白**。同目录下 `sample.ofd`（3 页）正常。

### 定位过程

1. **先排除文档本身** —— 包内结构完整：3 个 OTF 字体（`font_1/2/3.otf`，SimHei ×1 + SimSun ×2）全部内嵌，1 张 png 水印，`Content.xml` 46,527 字节含 66 个 `TextObject` + 89 个 `PathObject`。内容流的 `TextObject` 带 `Stroke="true"` 与 `<ofd:StrokeColor Value="0 0 0"/>`（无 `FillColor`），这是 OFD 文字"只描边或描边+填充"的正常写法。
2. **抓渲染日志** —— 解析与绘制**全部走完**，无任何报错：

   ```
   [parse_ofd] page[0] id=1 objects=155 annotations=1 physical_box=210x297
   [render] page[0] text=66 path=89 img=0 physical=209.6x297.0
   [render] rendering page[0] canvas=594x842 base_scale=2.835 zoom=1.00
   [render_text #0] font=sans-serif size=5.63mm→16.0px ctm=[1,0,0,1,73.8,33.9] text="贷"
   [render_text #0] draw text="贷" at (0.00,5.63)
   ...
   [render] page[0] rendered 155 objects + 1 annotations
   ```

   但检查 canvas 实际像素：**`{"page":"0","painted":false,"w":1,"h":1}`** —— 后备缓冲是 **1×1**，而不是日志里说的 594×842。
3. **定位到回归点** —— `create_page_canvas()` 在"三次改造（惰性渲染）"时被改成**有意只给 1×1 后备缓冲**（省内存，68 页文档曾因此省下 129.8MB）。PDF 路径在 `put_image_data` 之前会先扩容（`render_page_to_canvas` 里的 `canvas.set_width(bmp_w)`），但 **OFD 路径是矢量直接绘制、没有 `put_image_data` 这一步**，`render_ofd_canvas` 里直接 `let w = canvas.width()` 拿到的就是占位的 1×1。于是 155 个对象全部画在 1×1 位图上，超出部分被 Canvas 裁掉 → 页面全白。

   即：**惰性渲染改造只同步了 PDF 路径，漏了 OFD 路径。**

### 修复（`src/render.rs`，一处）

`render_ofd_canvas()` 增加 `target_w` / `target_h` 两个参数，在取 `get_context("2d")` 之前先把后备缓冲扩到真实尺寸：

```rust
if canvas.width() != target_w as u32 || canvas.height() != target_h as u32 {
    canvas.set_width(target_w as u32);
    canvas.set_height(target_h as u32);
}
```

调用点（`render_ofd_pages` 内）由 `create_page_canvas(page.index, pw, ph, page_count)` 之后传入同一个 `pw` / `ph`，与 PDF 路径保持一致的尺寸来源。

### 回归结果

| 样本 | 修复前 | 修复后 |
|---|---|---|
| `贷款还款通知书-批发.ofd` | canvas **1×1**，`painted:false`，纯白 | ✅ canvas 594×842，`painted:true`，标题/表格/落款全部正常 |
| `sample.ofd`（3 页） | 正常 | ✅ 3/3 页全部 `painted:true` |
| `高度不一致文件.pdf`（11 页） | — | ✅ 295 ms，首屏 2 页 |
| `自测试文档.pdf`（68 页） | — | ✅ 797 ms，首屏 2 页 |

`测试.ofd` 报 `ZIP 解压失败: invalid Zip archive` —— 该文件实为 **0 字节空文件**，报错合理，非缺陷。

### 教训

**同一条渲染链路上的多条分支（PDF / OFD），涉及"画布尺寸"这类不变式时，必须放在共用入口或每一条分支都显式处理。** 惰性渲染把"canvas 后备缓冲 = 1×1 占位"变成了一条隐含前提，PDF 分支补了扩容、OFD 分支没补，静态类型检查发现不了，日志也一切正常（因为绘制确实执行了，只是画到了看不见的 1×1 位图上）。

判断渲染是否真的成功，**不能只看"渲染流程跑完 + 无报错"，必须读 canvas 的实际像素**。这也是 `canvas 总数 / 首屏已绘制` 这类断言（读 `getImageData` 判 `painted`）存在的意义 —— 本次正是它一眼暴露了 `w:1,h:1`。

---

## 二·十二、七次修复：OFD 落章位置偏移且印章缩小（2026-12-10 续七）

### 现象

同一枚印章（120×120 px）在 PDF 上落章正常；在 OFD 上落章出现两个问题：

1. **印章明显变小**（约为正常尺寸的 42%）
2. **位置偏上偏左**：点击"经办人："后面的位置，印章却盖到了"经办人"文字上面

### 根因：坐标系与缩放系数都用错了

`render_seal_ofd()` 由 `render_ofd_canvas()` 在 `ctx.restore()` **之后**调用，此时变换矩阵已恢复为单位矩阵，**1 个绘图单位 = 1 个 canvas 像素**。但代码沿用了"矢量对象在 `ctx.scale(scale)` 内绘制"的语境，写出了三行错算：

```rust
// 修复前
let sx = (seal.x / physical_box.w) * physical_box.w;   // ① 数学恒等，等于没做
let sy = (seal.y / physical_box.h) * physical_box.h;   // ① 同上
let sw = seal.width * self.config.zoom / scale;        // ② 多除了 mm→px 系数
let sh = seal.height * self.config.zoom / scale;       // ② 同上
```

| 问题 | 后果 |
|---|---|
| ① `(x / w) * w` 自乘自除同一个数 | 数学恒等，纯属误导，什么换算也没做 |
| ② `sw = width * zoom / scale`，`scale` 是 mm→px 系数 **2.8346** | 印章 120px → **42.3px**，缩小 2.83 倍 |
| ③ `cx = sx + sw / 2`，`sw` 缩小后圆心随之偏移 | 圆心向左上各偏 **(120 − 42.3) / 2 ≈ 38.8px** → "点经办人后面，章盖到经办人上面" |
| ④ 直接用 `seal.x` 而不随缩放换算 | zoom ≠ 1 时印章位置比例会变（120 → 42 之外的另一层错误） |

`seal.x/y/width/height` 的单位是 **px @72dpi**（`add_seal` 用 `page_sizes` 换算，OFD 的 `page_sizes` = `physical_box.mm × 2.83464567`，与 PDF 点坐标同一量纲），且**始终对应 zoom = 1.0 的基准尺寸**。

### 修复（`src/render.rs`，两处）

按 PDF 路径（`render_seal` 里 `seal.x * bmp_w / pdf_page_w`）的同一套逻辑换算 —— 用 **canvas 实际像素 / 页面基准像素** 得到当前倍率：

```rust
const MM_TO_PX: f64 = 2.83464567;
let base_w = (physical_box.w * MM_TO_PX).max(1.0);
let base_h = (physical_box.h * MM_TO_PX).max(1.0);
let kx = canvas_w / base_w;   // 等价于 PDF 路径的 bmp_w / pdf_page_w
let ky = canvas_h / base_h;

let sx = seal.x * kx;
let sy = seal.y * ky;
let sw = seal.width * kx;
let sh = seal.height * ky;
```

函数签名由 `(physical_box, scale)` 改为 `(physical_box, canvas_w, canvas_h)`；选中框（`draw_selection_rect`）原先复制了同一份错误公式，一并改为同一套换算。

### 量化验证

新增 `test/measure-ofd-seal.mjs`：给定点击点的相对位置落章，读回 `seal` 数据，再从 canvas 像素里用红色阈值（`R>150 && R−G>50 && R−B>50`）扫出红圈包围盒，与点击点比对。搜索窗口以 `seal` 中心为基准 ±80px，避开文档自带的红字（"何永进"）。

| 场景 | 期望 | 修复前 | 修复后 |
|---|---|---|---|
| 点击"经办人："后面 `(420, 570)` | 中心 (420, 570)，尺寸 120×120 | 42.3×42.3，圆心偏 (-38.8, -38.8) | ✅ 中心 (419.5, 569.5)，**尺寸 120×120**，偏差 (-0.5, -0.5) |
| `sample.ofd` 点击 (50%, 50%) | 中心 (297.6, 420.9) | — | ✅ 尺寸 121×121，偏差 (-0.5, -0.5) |
| 缩放稳定性 | 印章锚定同一页面位置 | zoom≠1 时比例漂移 | ✅ zoom = 0.5 / 1 / 1.5 / 2 下位置恒为页面 60.61% |
| `0901c3fa….pdf`（PDF 回归） | 正常 | — | ✅ 292 ms，1 页正常 |

偏差恒为 0.5px 源于像素中心与整数坐标的取整关系，非缺陷。

### 教训

**"这块代码在 `ctx.save()` 里面"是一个必须逐行确认的前提，不能靠印象继承。** 印章绘制在 `ctx.restore()` 之后、位于像素坐标系，而它上面的矢量对象在 `scale` 内绘制；两段代码相邻，坐标系却不同。错算还叠了两层：`(x/w)*w` 的恒等式掩盖了"这里本该有换算"的事实，`/ scale` 又多除了一次系数 —— 两个错误互相掩护，直到用像素测量比对才暴露。

**凡是"落章位置与尺寸"，都要用像素包围盒量出来验证，不能只看代码是否"看起来合理"。**

---

## 三、当前真正待办（按对"可被信任"的影响排序）

### P0 — 签名可被第三方验证
1. **替换默认证书与私钥**：`ses.rs` 的 `cert_der()`/`privkey_der()` 仍指向 `mock_data/*.der`；SM2 默认密钥由 `crypto.rs` 首次调用随机生成（`OnceLock`），每次刷新页面都变，验证必然失败。生产必须调 `set_sign_cert` 注入真实 CA 证书 + 私钥（或改为不持私钥、全部走云签/UKey）。
2. **补 SM2 签名值验签**：`pdf_verify.rs:452` 的 `signature_checked` 仅对 SHA1/SHA256-RSA 置 true，遇 SM2/ECDSA 直接标"未校验"；`verify_gm`（`:471`）也只做 SM3 摘要比对。缺的是"证书 SPKI → SM2 公钥 → 验签 signedAttrs"这一段接线，`crypto::sm2_verify` 已具备能力。
3. **`get_ses_info` 返回值失真**：`lib.rs:1631` 附近的 `certSubject`/`certIssuer`/`certSN` 仍硬编码 `get_mock_cert_*`，即使注入真实证书也不反映。应改为从注入证书或所落章的 PKCS#7 中解析。

### P1 — 功能完整性
4. **骑缝章**：`seal.rs:55` 目前 `AUTO_ADD:` 直接报错，跨页分割未实现。
5. **关键字自动落章**：需接 `search_compute` 的命中矩形，按命中位置批量落章。
6. **撤销范围扩展**：现仅覆盖落章/删章，位置拖拽与属性修改不入栈。
7. **后台文件通道**：`lib.rs:1068-1087` 四个函数仍是固定返回，若前端用"格式转换"链路需补。

### P2 — 保真与合规
8. **OFD 渲染保真**：仍用 CSS 字体栈而非 OFD 内嵌字体，缺字距/微调/图层/模板。
9. **TSA / LTV / PAdES**：长期有效性未做，`der.rs` 基元已够，缺 RFC 3161 `TimeStampToken` 与服务端端点。
10. **手机盾**：`SignMode::Mobile` 仅枚举。
11. **DCS 转换**：建议后端化，WASM 只做客户端调用。

---

## 四、与原 C++/Qt 引擎的能力落差（更新后）

| 维度 | 原 C++/Qt 引擎 | Rust 重构版 |
|---|---|---|
| 体积 | 31 MB（Qt + Emscripten） | **2.44 MB**（约 7.9%） |
| 渲染 | Qt 内置，PDF+OFD 高保真 | PDFium（PDF 真）+ Canvas2D（OFD 近似） |
| 字体 | 内嵌 + 在线字体列表 + 平台提供器 | CID 自动嵌入 + PDFium 提供器（中文已解决）；已内嵌字体走原样透传 |
| 签章信任 | 真实 CA/云证书 + 真实私钥 | 结构真实，**默认证书/密钥仍是测试数据** |
| 签名来源 | 云签 / UKey / 手机盾 | 云签 ✅、UKey ⚠️（未接硬件回退 MOCK）、手机盾 ❌ |
| 验签 | 完整（含国密签名值） | CMS/RSA ✅，国密签名值 ❌（仅摘要） |
| 搜索/大纲/撤销 | 支持 | 搜索 ✅、大纲 ✅、撤销 ⚠️（限落章删章） |
| 格式转换 | 接 DCS 服务端 | 无 |
| API 兼容 | `OFD_Plugin` 原始定义 | 98 个同名导出，`js/ofd_plugin.js` 桥接 |

**判断**：作为"本地签署"前端引擎，主干已经替代了原引擎的核心路径，体积优势显著。**但"签名必须被外部信任"这条线，仍卡在默认证书与 SM2 验签两个点上**——属于配置与一段算法接线的工作量，不是架构问题。
