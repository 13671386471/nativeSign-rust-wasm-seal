# 点聚版式文档签章引擎 · Rust WASM 重构版

用 Rust + WebAssembly 重写点聚原 C++/Qt 版式文档签章引擎（原 `dianjureader.wasm` 31 MB）。
浏览器本地完成 PDF / OFD 的**渲染、落章、数字签名、验签**，产物 **2.44 MB**（约原体积 7.9%），
对外暴露 **98 个** 与 `OFD_Plugin` 同名的 API，Vue 业务方理论上零改动替换。

> 详细能力清单与证据行号见 [`docs/feature-status.md`](docs/feature-status.md)；
> 剩余项可行性见 [`docs/feasibility-analysis.md`](docs/feasibility-analysis.md)。

## 快速开始

```bash
http-server -p 8080          # 在根目录启动, 浏览器访问 index.html
```

## 构建

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-pack

# Web 端
wasm-pack build --target web --out-dir pkg --release

# Node 端 (用于自动化验证真实 wasm 产物)
wasm-pack build --target nodejs --out-dir pkg_node
```

产物：`pkg/dianju_wasm_seal_bg.wasm`（WASM 二进制）、`pkg/dianju_wasm_seal.js`（JS 胶水）。

集成方式：把原 Vue 组件 `public/wasm/` 里的文件换成新产物，经 `js/ofd_plugin.js` 桥接层保持 API 兼容，`wasmSeal/index.vue` 无需修改。

## 目录结构

```
rust-wasm-seal/
├── src/
│   ├── lib.rs              # WASM 入口 — 98 个 wasm-bindgen 导出
│   ├── types.rs            # 数据类型 (SealInfo, DocState, SignConfig...)
│   ├── engine.rs           # 文档引擎 — 加载/页数/尺寸/大纲/搜索/命中/撤销
│   ├── render.rs           # 渲染引擎 — PDFium 位图 + Canvas2D 矢量
│   ├── seal.rs             # 印章引擎 — 落章定位/PDF 嵌章/ByteRange
│   ├── sign.rs             # 签名引擎 — 云签 HTTP/SHA 数据/键值通道
│   ├── ukey.rs             # UKey — WebSocket 代理通信
│   ├── crypto.rs           # SM2/SM3/SM4 (libsm) + RSA (rsa crate) + SHA/MD5
│   ├── ses.rs              # SES 电子签章结构 (GM/T 0031-2014)
│   ├── pkcs7.rs            # PKCS#7 / CMS SignedData
│   ├── der.rs              # 自研 ASN.1 DER 编码器
│   ├── pdf_verify.rs       # 验签 — CMS/RSA + 国密容器
│   ├── trust.rs            # 信任锚与证书链校验
│   ├── ofd_parser.rs       # OFD 解析 (ZIP + XML)
│   ├── ofd_sign.rs         # OFD 签章嵌入 (GB/T 33190-2016)
│   ├── font_embed.rs       # PDF 中文字体自动嵌入 (CID 替换 + ToUnicode 重写)
│   ├── font_provider.rs    # 中文字体字节注册表(供 font_embed 取用)
│   ├── seal_menu.rs        # 印章右键菜单 + 验证/属性弹框 (DOM 由 Rust 构建)
│   ├── search_ui.rs        # 查找弹框
│   ├── utils.rs            # base64 / 下载 / JSON 工具
│   └── mock_seal_png.rs    # 模拟印章图像
├── js/ofd_plugin.js        # JS 桥接层 (兼容原 OFD_Plugin API)
├── certs/trust/            # 信任锚证书 (构建期自动嵌入 wasm)
├── fonts/                  # NotoSansSC + uni2cid.bin 映射表
├── mock_data/              # 测试证书/密钥/印章图像
├── pkg/ · pkg_node/        # 构建产物
└── scripts/ · tools/ · test/  # 字体分析 / Node 验证 / CDP 端到端测试
```

## API 分类

| 分类 | 关键 API |
|---|---|
| 引擎生命周期 | `init_application` / `destroy_application` / `ini_ctrl_ready_callback` / `version` |
| 事件 | `regist_listener` |
| 文档操作 | `load_file` / `save_to` / `close_doc` / `get_page_count` / `get_page_width`/`_height` / `get_doc_type` / `get_doc_property` / `set_doc_property` / `get_document_data` / `get_file_md5_value` |
| 大纲/搜索 | `get_next_note` / `search_text` / `show_search_dialog` |
| 印章操作 | `get_create_seal` / `add_seal` / `select_point` / `exit_select_point` / `get_last_seal` / `hit_test_seal` / `select_seal_at` / `clear_seal_selection` / `delete_note` |
| 印章右键 | `show_seal_context_menu` / `hide_seal_context_menu` / `close_popup_menu` |
| 签名操作 | `get_sign_sha_data` / `get_value_ex` / `set_value_ex` / `get_re_value` / `get_error_string` / `repload_doc_data` / `embed_signatures` |
| 结构构造 | `build_ses_seal` / `build_ses_signature` / `build_pkcs7_signature` / `get_ses_info` |
| 信任锚 | `add_trust_anchor` / `clear_trust_anchors` / `list_trust_anchors` |
| 配置 | `set_value` / `get_value` / `set_sign_config` / `set_current_seal_info` / `set_sign_cert` / `set_current_time` / `set_cloud_sign_url` / `set_seal_mode` / `set_single_mode` |
| 国密原语 | `sm3_hash` / `sm2_sign` / `sm2_verify` / `get_sm2_pubkey` / `sm4_encrypt` / `sm4_decrypt` |
| 云签 | `cloud_sign` |
| UKey | `set_ukey_ws_url` / `open_ukey_ws` / `close_ukey_ws` / `get_ukey_info` / `verify_pin` / `get_seal_list_json` / `get_seal_image` / `get_seal_data` / `sign_data` |
| 渲染 | `set_page_mode` / `set_curr_page` / `get_current_page` / `perform_click` / `set_js_env` / `set_show_tool_bar` / `set_show_def_menu` / `get_curr_action` / `set_curr_action` |
| 文件对话框 | `show_dialog` |
| HTTP | `http_init` / `http_add_post_string` / `http_add_post_curr_file` / `http_post` |
| 撤销/重做 | `can_undo` / `undo` / `can_redo` / `redo` |
| 后台文件 | `open_file_back` / `save_to_back` / `close_file_back` / `get_file_info` |

## 密码学说明

| 算法 | 实现 | 状态 |
|---|---|---|
| SM2 | `libsm`（sm2p256v1 椭圆曲线） | 算法真实；默认密钥每次加载随机生成，可经 `set_sign_cert` 注入 |
| SM3 | `libsm` | 真实，通过 GM/T 0004-2012 测试向量 |
| SM4 | `libsm`（CBC + PKCS#7） | 真实 |
| RSA | `rsa` crate（PKCS#1 v1.5 + SHA256） | 真实算法；默认用内置测试私钥 |
| SHA256 / SHA1 / MD5 | `sha2` / `sha1` / `md-5` | 真实 |

## 生产上线前必须处理

```js
// 1. 注入真实证书与私钥 (X.509 DER + PKCS#8 私钥, 均为 base64)
OFD_Plugin.SetSignCert('sm2', certB64, keyB64);

// 2. 注入真实签名时间 (epoch 毫秒), 否则回退固定值
OFD_Plugin.SetCurrentTime(Date.now());

// 3. 配置云签服务地址 (私钥永不出后端, 推荐路径)
OFD_Plugin.SetCloudSignUrl('/api/local/sign/sealSign');

// 4. 导入信任锚 (CA 根证书或需固定信任的叶子证书, base64 DER 或 PEM)
OFD_Plugin.AddTrustAnchor(pemOrB64);
```

> ⚠️ **当前默认配置下，签名产物结构合法但无法被第三方 CA 验真**：
> 默认证书/私钥来自 `mock_data/`，且 SM2 签名值本身尚未做验签（见 `docs/feature-status.md` §三 P0）。

## 国密算法速查

| 算法 | 类型 | 核心作用 | 通俗理解 |
|---|---|---|---|
| SM2 | 非对称 | 数字签名、身份认证、密钥交换 | 数字世界的"身份证"与"印章" |
| SM3 | 杂凑 | 为数据生成唯一"数字指纹"，做完整性校验 | 数据的"防伪指纹" |
| SM4 | 对称 | 大批量数据快速加解密 | 数据的"保险柜" |

## 与"线上流程签署"的区别

| 维度 | 本地签署 (本引擎) | 可信签 |
|---|---|---|
| 文档处理 | 浏览器本地（WASM 渲染） | 服务端 |
| 签署流程 | 单人即时签 | 多方流转签署 |
| 文件上传 | 不离开浏览器 | 上传到服务器 |
| 适用场景 | 即开即签 | 合同发起 → 多方签署 → 归档 |

## 已知坑位（避免重复踩）

| 坑 | 现象 | 处理 |
|---|---|---|
| `ccall` 未导出函数 | 调 `FPDF_GetSystemFontInfo` 触发 `abort()`，`ABORT` 置位后整页 PDFium 永久失效 | 只用 `typeof mod['_FPDF_Xxx'] === 'function'` 守卫后再调用已导出函数 |
| `WebAssembly.Table.length` | 是 number 属性，不是方法 | 不加括号；`get/set/grow` 才是方法 |
| PDFium 字体回调签名 | 形参顺序错会导致字体不生效 | 必须与 `fpdf_sysfontinfo.h` 一致：`(pThis, weight, italic, charset, pitch_family, face, bExact)` |
| `local_wasm_module` 传错 | pdfium-render 的文件读写回调失效，PDF 无法加载 | 传 wasm-bindgen 导出模块，不是 PDFium Emscripten 模块 |
| lopdf 0.34 输出 | 字典键值无空格（`/Contents<...>`） | ByteRange 偏移计算需按实际输出长度算，勿假设空格 |
| ToUnicode 去重 | 同一 CID 对应 Kangxi 字根与标准汉字时，文本提取拿到 ⼀ 而非 一 | 按 Unicode 优先级排序去重（标准 CJK 统一汉字优先） |
| 字体替换的准入 | 无门控时对**已内嵌**字体也做替换：42KB PDF 被撑到 8MB（打开变慢）、字形/字重/字宽全变（渲染失真） | 替换前必须走**唯一判据** `font_is_embedded_and_renderable()`；已内嵌一律跳过，因为 `ToUnicode` 只影响文本提取，不影响字形渲染 |
| 门控判据起分歧 | 日志显示"字体已内嵌，保留原样不替换"，实际仍被替换，42KB 被撑到 **16MB** | 同一语义的判定禁止多处各写一遍。Type0 的 `FontFile2` 藏在 `DescendantFonts → DescendantFont → FontDescriptor` 下，只查字体字典本身（`fontfile_stream_ok`）会漏判；门控与名单收集必须共用 `fontfile_stream_ok_expand` |
| 门控命中后未早退 | 已内嵌字体仍做 ToUnicode 解析 + `parse_truetype_gid_to_unicode`（每次生成 65535 条映射），单页 6 字体白耗 2.2 秒 | 判完"不需要处理"必须立刻 `continue`。已内嵌字体不重写内容流，映射推导永远用不到 |
| 加载路径重复解析 | 打开一次 PDF 解析 4 遍（签章/字体/页面尺寸/加载），单页文档多花数百毫秒 | 只解析一次 `lopdf::Document`，把页数传给 `load_file_with_page_count`、把 `Document` 所有权交给 `preprocess_pdf_for_cjk_with_doc` 复用 |
| 全量渲染跑两遍 | `LoadFile` 按默认 FitWidth 渲染一次，前端随后 `SetPageMode(1,100)` 又渲染一次，打开耗时翻倍 | ① `set_page_mode` 返回配置是否真变化，未变则跳过；② 前端先 `SetPageMode` 再 `LoadFile`（文档未打开时只更新配置） |
| `DW 1000` 缺 `/W` | 所有字形按 1000 算宽，空格/标点等 500 宽字符变宽，文字整体右移 | 必须从 `charset → CID→GID → hmtx` 生成 `/W`；注意 NotoSansSC 的 **CID ≠ GID**（gid=372 后分叉），不能直接拿 CID 当 hmtx 下标 |
| 跨 wasm 模块的字体回调 | 用 `set_custom_font_provider()` 注册字体提供器时，PDFium 字体映射一触发就 wasm trap → panic | PDFium 跑在独立 wasm 模块，`call_indirect` 只能调**自己函数表里**的函数，拿不到 Rust 模块的指针。不要再走这条路：中文字体改由 `font_embed` **直接嵌进 PDF 本体**（见二·九）。曾有一段 326 行的 JS 版提供器绕过此问题，经逐像素验证对画面零贡献后已删除 |
| 视口算成整篇文档 | 惰性渲染首屏画的是**第 7-12 页**而非第 0 页（100 页文档会挑中间那几页） | ① 滚动容器不一定是 canvas 容器（`#screen` 是 `overflow:visible`，`scrollTop` 恒 0 而 `clientHeight` 等于内容总高）；② 更隐蔽的是**重排未发生**：紧跟 `appendChild` 之后读 `scrollHeight` 还是旧值（等于 `clientHeight`），"可滚动"判定失败继续向上退。正解是用 `getBoundingClientRect()` 量容器顶边屏幕坐标（强制同步布局），彻底绕开"谁在滚动" |
| `web-sys` 缺 `DomRect` | `get_bounding_client_rect` 编译报 `no method named ...`，即使已开 `HtmlElement` | `Cargo.toml` 的 `web-sys` features 必须显式加 `"DomRect"`；另注意 `dyn_into` 会**消费** `Element`，后续再用需 `clone()` |
| lopdf 内容流的 NUL 空白 | 某份 PDF 整页**纯白**（连图片都没有），同一文件在 Chrome 内置 PDFium 里正常 | PDF 规范 7.2.3 的空白字符有 6 个（`NUL`/`HT`/`LF`/`FF`/`CR`/`SP`），经生成器可能用 NUL 填充对齐；而 `lopdf 0.34` 的 `content_space()` 只认 `" \t\r\n"`，漏掉 **NUL 与 FF**。更隐蔽的是 `strip_nom` 只取 `r.ok()` 不检查剩余输入、上层 `many0` 失败即停 → **解析失败被静默降级成半截操作列表**，`Content::decode` 仍返回 `Ok`。实测 45,958 字节内容流只解析出 1 个操作 `q`，重写保存后整页只剩 2 字节。修法：`Content::decode` 前先 `normalize_content_whitespace()` 把字符串/十六进制串之外的 NUL・FF 归一为空格，并加"编码后字节数缩水超 50% 即判定不可信、该页原样保留"的兜底 |
| 字体名两字母子串误判 | 符号字体 `ZapfDingbats` 被当成 CJK 字体替换成双字节 CID 字体 → 符号变豆腐块、空格变宽 | `is_cjk_font()` 原用 `contains("gb")` / `"sc"` / `"tc"` / `"jp"` / `"kr"`，而 "zapfDin**gb**ats" 含 `gb`。两字母语言标记必须做**词边界匹配**（`SimSun-GB` 命中、`ZapfDingbats` 不命中）；并且**非 `Subtype = Type0` 的字体一律不替换** —— 标准 14 号 Type1 字体由 PDFium 内置度量直接渲染，替换只会有害 |
| wasm-pack Windows | 偶发 "failed to create temp dir" | 不要覆盖 `TEMP` 环境变量，直接重试 |
| 回归样本被污染 | 旧样本 `out/cjk-noembed.pdf` 报 `嵌入失败: A required object was not found`，误以为新改动退化 | `git stash` 回退重编译后**旧代码同样失败**，说明样本本身被早前实验写坏。样本必须可用脚本重新生成（`test/make_cjk_noembed.py`），不要复用被污染过的产物 |
| 惰性渲染漏了 OFD 分支 | OFD 文档整页纯白，但日志显示 155 个对象全部"绘制成功"、无任何报错 | `create_page_canvas()` 有意只给 **1×1** 后备缓冲（省内存）。PDF 分支在 `put_image_data` 前会 `set_width/set_height` 扩容，**OFD 分支是矢量直接绘制、没有 `put_image_data`**，`render_ofd_canvas` 里 `canvas.width()` 拿到的就是 1×1 → 对象全画在 1×1 位图上被裁掉。修法：`render_ofd_canvas` 增加 `target_w/target_h` 参数，进 `get_context` 前先扩容。**教训：画布尺寸这类不变式要在每条分支都显式处理；判断渲染成功必须读 canvas 实际像素（`getImageData`），不能只看"流程跑完 + 无报错"** |
| 落章坐标系错位（OFD） | 同一印章在 PDF 上正常，在 OFD 上**缩小到 42%** 且**偏上偏左约 39px**（点"经办人"后面却盖到"经办人"上面） | `render_seal_ofd` 在 `ctx.restore()` **之后**调用，此时是**纯像素坐标系**（1 单位 = 1px），但代码按"矢量对象在 `scale` 内绘制"的语境写了 `sw = width * zoom / scale`，多除了 mm→px 系数 **2.8346**；又因 `cx = sx + sw/2`，`sw` 缩小导致圆心再偏 `(120−42.3)/2 ≈ 38.8px`。另 `(seal.x / pb.w) * pb.w` 是**数学恒等**，什么也没做还误导阅读。修法：照 PDF 路径的 `bmp_w / pdf_page_w` 用 `canvas_w / (pb.w * 2.83464567)` 求倍率。**教训：`ctx.save()` 的作用域要逐行确认，不能靠印象继承；落章位置必须用像素包围盒实测** |
