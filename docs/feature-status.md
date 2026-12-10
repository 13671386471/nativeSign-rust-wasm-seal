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
| 中文字体渲染 | ✅ | `font_provider.rs` + `font_embed.rs` + `lib.rs:1286` | PDFium 字体提供器 + CID 字体自动嵌入双保险 |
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
| 字体 | 内嵌 + 在线字体列表 + 平台提供器 | CID 自动嵌入 + PDFium 提供器（中文已解决） |
| 签章信任 | 真实 CA/云证书 + 真实私钥 | 结构真实，**默认证书/密钥仍是测试数据** |
| 签名来源 | 云签 / UKey / 手机盾 | 云签 ✅、UKey ⚠️（未接硬件回退 MOCK）、手机盾 ❌ |
| 验签 | 完整（含国密签名值） | CMS/RSA ✅，国密签名值 ❌（仅摘要） |
| 搜索/大纲/撤销 | 支持 | 搜索 ✅、大纲 ✅、撤销 ⚠️（限落章删章） |
| 格式转换 | 接 DCS 服务端 | 无 |
| API 兼容 | `OFD_Plugin` 原始定义 | 98 个同名导出，`js/ofd_plugin.js` 桥接 |

**判断**：作为"本地签署"前端引擎，主干已经替代了原引擎的核心路径，体积优势显著。**但"签名必须被外部信任"这条线，仍卡在默认证书与 SM2 验签两个点上**——属于配置与一段算法接线的工作量，不是架构问题。
