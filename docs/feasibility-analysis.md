# 剩余功能的 Rust/WASM 实现可行性分析

> **文档定位更新（2026-12-09）**：本文原为"未实现功能"清单。经本轮源码全量核对，原清单 16 项中已有 9 项落地为真实实现（见 `docs/feature-status.md` §二）。本文现只分析**仍未落地**的部分，并保留已落地项的结论作为记录。
>
> 结论先行：**从 Rust 语言与 WASM 生态角度，剩余项没有任何实现阻塞点。** 卡点只有两类：
> 1. **外部信任/集成基础设施**（真实 CA 私钥托管、UKey 本机代理协议、TSA / DCS 服务端）——与语言无关；
> 2. **工程量**（OFD 高保真渲染、完整 PDF↔OFD 转换、骑缝章与关键字落章）——不是不可行，是大。
>
> 依据：`Cargo.toml` 已启用 `WebSocket`/`Request`/`Response`/`HtmlInputElement`/`Blob`/`Url` 等 `web-sys` 特性，`wasm-bindgen-futures` 就位；`rsa`、`libsm`、`lopdf`、`pdfium-render`、`quick-xml`、`zip`、`x509-parser` 均已引入并实际使用。

---

## 一、WASM 环境的真实约束（环境级限制，非 Rust 问题）

| 约束 | 说明 | 对本项目的影响 | 是否阻塞 |
|---|---|---|---|
| 无系统资源 | WASM 内无文件系统、无原始 TCP、不能起本地进程 | 硬件/文件交互必须走浏览器 API（WebSocket 到 localhost 代理、File/Blob、fetch） | 否（已全部走通） |
| WebCrypto 不支持国密 | `SubtleCrypto` 只有 RSA/ECDSA/AES，**没有 SM2/SM3/SM4** | 国密必须留在 Rust（`libsm` 已实现）——这正是选 Rust 的理由 | 否（已规避） |
| 只能异步 | 不能阻塞主线程，网络/文件必须 async | 已用 `wasm-bindgen-futures`，`load_file`/`save_to`/`http_post`/`cloud_sign` 均为 async | 否（已落地） |
| 体积敏感 | 加依赖会增大 wasm | 已用 `opt-level="s"` + `lto` + `codegen-units=1`，当前产物 2.44 MB | 否（可控） |
| `ccall` 未导出函数会毒化运行时 | Emscripten `getCFunc` 找不到函数即 `abort()`，`ABORT` 置位后整页 PDFium 永久失效 | 调用 PDFium 前必须 `typeof mod['_FPDF_Xxx'] === 'function'` 守卫 | 已踩坑并修复 |

---

## 二、已落地项（原清单更正）

以下原为"MOCK/未实现"，现已是真实代码路径，**不再需要可行性分析**：

| 原编号 | 功能 | 现状 | 证据 |
|---|---|---|---|
| 2.2 | 云签服务 | ✅ 真实 `fetch` POST JSON | `sign.rs:337` `cloud_sign_http`，`lib.rs:1603` |
| 2.3 | UKey 硬件代理 | ⚠️ 真实 WebSocket，未连接回退 MOCK | `ukey.rs:82`/`122`/`215` |
| 2.5 | RSA 真签名 | ✅ `rsa` crate PKCS#1 v1.5 + SHA256 | `crypto.rs:262` |
| 2.6 | 文本搜索 | ✅ PDF + OFD 双实现，含命中矩形 | `engine.rs:814`、`render.rs:45` |
| 2.7 | 文件对话框 | ✅ `HtmlInputElement` + Blob 下载 | `lib.rs:835` |
| 2.8 | HTTP 上传 | ✅ `fetch` + `FormData` multipart | `lib.rs:1128` |
| 2.9 | 撤销/重做 | ⚠️ `SealOp` 命令栈（仅落章/删章） | `engine.rs:1095` |
| 2.11 | 大纲/书签 | ✅ `lopdf::get_toc()` + `Outline.xml` | `engine.rs:769`、`ofd_parser.rs:1233` |
| 2.14 | PDF 页数扫描 | ✅ 主路径改 `lopdf::get_pages()` | `engine.rs:85` |
| 2.16 | 签名时间硬编码 | ✅ JS 注入 epoch 毫秒 | `lib.rs:1588`、`ses.rs:145` |

**同时新增的、原清单未列的能力**：验签体系（`pdf_verify.rs` 摘要 + RSA + 证书有效期）、信任锚与证书链（`trust.rs` + `build.rs` 编译期嵌入）、签章右键菜单与验证/属性弹框（`seal_menu.rs`，DOM 全部由 Rust 构建）、查找弹框（`search_ui.rs`）、命中测试与选中红框（`engine.rs:664`）。

---

## 三、仍未落地项的可行性

### 3.1 真实证书与私钥注入（原 §2.1，现转为配置工作）
- **现状**：`ses.rs` 的 `cert_der()`/`privkey_der()` 仍指向 `mock_data/*.der`；SM2 默认密钥在 `crypto.rs` 首次调用时随机生成（`OnceLock`），每次刷新页面都变。
- **已具备的注入入口**：`ses.rs:110` `set_sign_cert(alg, cert_b64, key_b64)` 会把证书/私钥写入 `CERT_OVERRIDE`/`KEY_OVERRIDE`，且 SM2 会同步 `crypto::set_sm2_keypair`。`cert_der_resolved`/`privkey_der_resolved` 优先取注入值。
- **Rust 阻塞点**：**无。** 纯配置替换。
- **可行性：极高（已具备入口，只差真实素材）。**
- **真正的 gate（非 Rust）**：私钥"存在哪、谁授权"。三选一：① 私钥永在后端/云签服务（WASM 只拿签名结果，最推荐）；② 私钥在 UKey/HSM（走 §3.2）；③ 私钥注入 WASM（仅离线/内网场景可接受）。

### 3.2 SM2 签名值验签（P0，当前最大缺口）
- **现状**：`pdf_verify.rs:340-345` 中 `signature_checked` 仅对 `OID_SHA1`/`OID_SHA256` 置 true，遇 SM2/ECDSA 直接标"未校验"并写入 `error`；`verify_gm`（`:471`）也只做 SM3 摘要比对，`signature_checked = false`。
- **Rust 阻塞点**：**无。** `crypto::sm2_verify`（`crypto.rs:187`）已用 `libsm` 实现并通过自测；只缺"从证书 SPKI 提取 SM2 公钥 → 对 `signedAttrs`（或内容）验签 → 回填 `signature_ok`"这段接线。
- **可行性：高。** 约 50–80 行，主要在 `verify_standard` 里加一条 SM3 分支，并在 `verify_gm` 里定位签名值字段。

### 3.3 骑缝章（跨页分割）
- **现状**：`seal.rs:55` 遇 `AUTO_ADD:` 前缀直接 `Err("关键字自动落章需先搜索关键字位置")`；`types.rs` 有 `SealMode::Seam` 枚举但无实现。
- **Rust 阻塞点**：**无。** 思路明确：按页数把印章图像按页切分（每页取 1/N 竖条），逐页 `add_seal` 落在页边同一 y 处，落章用现有 `embed_seals_to_pdf`/`embed_seals_to_ofd` 即可。
- **工程量点**：切图需要图像裁剪。当前 `render.rs` 用 Canvas 处理图像，可复用 `CanvasRenderingContext2d` 做裁剪；或引入纯 Rust 的 `image` crate（WASM 兼容）直接切字节。
- **可行性：高。**

### 3.4 关键字自动落章
- **现状**：同 `seal.rs:55`，未实现。
- **Rust 阻塞点**：**无。** `engine.rs:900` `search_compute` 已能算出命中矩形（PDF 走 PDFium 精确矩形，OFD 按文本项位置估算），把结果喂给 `add_seal` 即可。
- **可行性：高。** 纯组装现有能力。

### 3.5 撤销范围扩展
- **现状**：`SealOp` 只有 `Add`/`Delete` 两种。
- **Rust 阻塞点**：**无。** 加 `Move`/`Modify` 变体即可，命令栈结构已就绪。
- **可行性：高。**

### 3.6 后台文件通道 `open_file_back` 等（原 §2.10）
- **现状**：`lib.rs:1068-1087` 四个函数返回固定值（`1`/`0`）。
- **Rust 阻塞点**：**取决于语义。** 若指"浏览器内虚拟句柄 + 内存文档"，用 `thread_local` 存文档表即可，无阻塞；若指"对接服务端文件服务/IndexedDB 持久化"，属后端或存储能力。
- **可行性：中（纯本地高）。**
- **外部依赖**：如果前端"格式转换"链路要用，需明确接口契约。

### 3.7 手机盾 / 移动签名（原 §2.4）
- **现状**：仅 `types.rs` 的 `SignMode::Mobile` 枚举。
- **Rust 阻塞点**：**无。** 本质是"生成二维码 + 轮询后端签名状态"，与云签同类。
- **可行性：高（客户端）。**
- **外部依赖**：移动签名后端编排服务。

### 3.8 TSA 时间戳 / LTV / PAdES（原 §2.13）
- **现状**：未实现。签名时间已可注入真实值，但无 TSA token。
- **Rust 阻塞点**：**无。** `der.rs` 已有 SEQUENCE/SET/OID/OCTET STRING/UTCTime 等基元，可编码 RFC 3161 `TimeStampToken`；TSA 请求用 `fetch`；签名值验签可复用 `rsa` crate。
- **可行性：中高。** 比基础签名复杂，基元齐备。
- **外部依赖**：TSA 服务端端点。

### 3.9 OFD 渲染保真度（原 §2.15）
- **现状**：`render.rs:563` 用 CSS 字体栈（`sans-serif` 等）而非 OFD 内嵌字体，缺字距/微调/图层/模板。
- **Rust 阻塞点**：**无。** 可选 `fontdue`/`ab_glyph` 光栅化 + `ttf-parser` 解析 + `putImageData` 绘制；OFD ZIP 内字体已被 `ofd_parser` 收集。
- **可行性：中高（工程量）。** 单字形绘制不难，难在精确排版与 OFD 度量对齐。
- **外部依赖**：无（纯前端）。

### 3.10 DCS 格式转换（原 §2.12）
- **现状**：无配置、无调用。
- **Rust 阻塞点**：**客户端无。** WASM 侧只是发请求拿转换后文件。
- **可行性：客户端高 / 完整转换器工程量极大。**
- **建议**：转换服务放后端（独立微服务），WASM 只做客户端调用，不要在浏览器里重写转换器。

---

## 四、汇总表（仅列仍未落地项）

| # | 功能 | Rust 阻塞点 | 可行性 | 主要外部依赖 / 工作量 |
|---|---|---|---|---|
| 1 | 真实证书/私钥注入 | 无（入口已有） | 极高 | CA 证书素材 + 私钥托管策略 |
| 2 | **SM2 签名值验签** | 无 | 高 | 50–80 行接线，`sm2_verify` 已就绪 |
| 3 | 骑缝章 | 无 | 高 | 图像切分 + 逐页落章 |
| 4 | 关键字自动落章 | 无 | 高 | 复用 `search_compute` 命中矩形 |
| 5 | 撤销范围扩展 | 无 | 高 | 加 `Move`/`Modify` 命令变体 |
| 6 | 后台文件通道 | 视语义 | 中（纯本地高） | 后端契约 或 内存句柄表 |
| 7 | 手机盾 | 无 | 高（客户端） | 移动签名后端 |
| 8 | TSA/LTV/PAdES | 无 | 中高 | TSA 服务端 |
| 9 | OFD 渲染保真 | 无 | 中高（工程量） | fontdue/ab_glyph 等 |
| 10 | DCS 格式转换 | 客户端无 | 客户端高/转换器极大 | 建议后端化 |

---

## 五、最终判断

**1. 阻塞点结论**：**Rust/WASM 层面仍然零阻塞。** 剩余 10 项里 5 项"可行性=高/极高"且几乎无新依赖；另 5 项也都能写，只是受"外部服务/本机代理"或"工程量"制约。

**2. 真正的硬门槛只有一处**：**SM2 签名值验签 + 真实证书替换**。这两件不做，产物就是"结构合法但不可被第三方信任"的演示章；做完，签章链路才算闭环。二者都是小工作量（配置 + 约百行算法接线），不是架构问题。

**3. 建议落地顺序**：
- **先做 §3.1 + §3.2（P0）**——一次性把"签名可被验真"打通，这是所有对外场景的前提。
- **再补 §3.3 + §3.4**——骑缝章与关键字落章，业务体验缺口最明显。
- **然后 §3.5 + §3.6**——撤销完整度与后台通道。
- **最后按需 §3.7–§3.10**——移动签名、TSA、OFD 保真、DCS 转换。

**4. 选型已被验证**：国密（`libsm`）、PDF（`lopdf`/`pdfium-render`）、OFD（`quick-xml`/`zip`）、X.509（`x509-parser`）、DER（自研 `der.rs`）、RSA（`rsa` crate）全部成熟纯 Rust 库且已实际使用；WebCrypto 缺国密反而是 Rust 必须扛起、且已扛住的部分。
