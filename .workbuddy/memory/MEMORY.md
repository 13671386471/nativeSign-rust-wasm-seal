# rust-wasm-seal 项目笔记

## 项目概述
- 点聚版式文档签章引擎的 Rust WASM 重构版，支持 PDF / OFD
- pdfium-render 0.9.2（PDFium 7763 API）+ paulocoutinhox/pdfium-lib 7902
- 架构：`lib.rs`（wasm 导出）→ `engine.rs`（文档引擎）/ `render.rs`（渲染）/ `seal.rs`（印章）/ `sign.rs`（签名）/ `font_embed.rs`（字体嵌入）/ `seal_menu.rs`（右键菜单）
- lopdf 0.34 行为：`need_separator()` 对 String/Array/Name/Dictionary 返回 false，字典键值输出无空格

## 构建与工具链（2026-12-21 实测，以此为准）
```bash
wasm-pack build --target web --out-dir pkg --out-name dianju_wasm_seal
# 或 --target nodejs --out-dir pkg_node（跑 node 侧验证用）
```
- `C:/Program Files/nodejs/wasm-pack` **v0.15.0 可用**；全量首编 ~7 min，增量 ~1~1.5 min
- 旧记录「wasm-pack 不可用 / 只能 cargo check」**已失效**
- Node：`.../binaries/node/versions/22.23.4-6/node`
- Python：`.../binaries/python/versions/3.13.12/python.exe`（已装 pypdf）
- 测试静态服务：`python -m http.server 8123 --bind 127.0.0.1`，脚本打 `http://127.0.0.1:8123/index.html`
- 改 `.rs` 后必须重建 pkg 才在浏览器生效；只改 `index.html` 刷新即可

## WASM 初始化链路（index.html）
1. 加载 `pdfium.js` → PDFiumModule，等 `pdfium-ready`
2. 加载 `pkg/dianju_wasm_seal.js`
3. `initialize_pdfium_render(pdfiumModule, localModule, debug)`
   - `pdfium_wasm_module` = `window.__pdfiumModule`
   - `local_wasm_module` = wasm-bindgen 模块对象，**必须是它**（要含 `read_block_from_callback_wasm` 等回调）
4. 注册中文字体 → `init_application()`

## 中文渲染（两条互补路径）
1. **Rust 侧预嵌入**：`load_file` 前调 `preprocess_pdf_for_cjk()`，把未嵌入 CID 字体
   （FangSong/STSong，Identity-H）替换为内嵌 NotoSansSC 并改写内容流字符码
2. **JS 侧字体提供器**：`installChineseFontProvider()` 给 PDFium 装 `FPDF_SYSFONTINFO`
   回调，兜住运行期缺失字体

踩过的坑（均为真坑，别重犯）：
- WebAssembly.Table：`.length` 是**属性**，只有 `.get/.set/.grow` 是方法
- `cbMapFont` 形参顺序须与 `fpdf_sysfontinfo.h` 一致：
  `(pThis, weight, italic, charset, pitch_family, face, bExact)`
- 函数表路径 `mod.wasmExports.__indirect_function_table`；装回调优先用 `Module.addFunction(fn, sig)`
- ⚠️ **`ccall` 调用未导出函数会永久毒化整个 PDFium 运行时**：`abort()` 会置 `ABORT=true`
  并 reject readyPromise，之后所有 load/render 都失败且 try/catch 救不回来。
  该构建只导出 `_FPDF_SetSystemFontInfo`，**不导出 Get**。做探测前先
  `typeof mod['_FPDF_xxx'] === 'function'` 守卫。

## font_embed 关键要点
- 字符码→Unicode：Identity-H 优先用内嵌 TrueType cmap，否则用源 ToUnicode；
  Unicode2Byte 字符码即 Unicode；WinAnsi 走 cp1252
- Uni→NotoSansSC CID 来自预生成 `fonts/uni2cid.bin`（fonttools 生成，避免 GID/CID 歧义），
  脚本 `scripts/gen_uni2cid.py`
- 必须 `set_plain_content()` 去掉原 `/Filter`，否则未压缩内容会被当压缩解压
- ToUnicode 去重须按 `unicode_priority()`：标准统一汉字 0 < 兼容 1 < 字根补充 2 < Kangxi 3，
  否则会保留 U+2F00（⼀）而非 U+4E00（一），文本提取出错码点
- 解析加 `MAX_ENTRIES=500_000`、每 range `steps<200_000` 上限，防 Wingdings 类 OOM panic
- 实测 `test_labor_contract.pdf`：96KB → 8.9MB，389 个去重 CJK 完全一致，0 个 U+FFFD

## 国密算法（2026-07-14，libsm 真实现）
- SM3 用 libsm；SM2 签名/验签用 `SigCtx`（首次调用随机生成密钥对缓存 `OnceLock`，
  输出 DER，70-72B，GM/T 0003-2012）；SM4 用 `libsm::sm4::{Cipher, Mode::Cbc}` + PKCS#7
- RSA 仍是假实现（非国密，仅兼容）
- 导出：`sm3_hash / sm2_sign / sm2_verify / get_sm2_pubkey / sm4_encrypt / sm4_decrypt`

## 已签文档只读态（2026-12-14）
文档自带签章 = 成品文件 → 照常渲染但禁止再落章，顶部常驻不可关黄色警告条。
- 唯一判据 `DocState.builtin_seal_count`（只统计文件原有，不含本次新落）
- `src/ofd_seals.rs` 三层兜底解析 OFD 签章；`Boundary` 单位 **mm**，`MM_TO_PT = 2.834645669291338`
- 四层拦截：`btnSign.disabled` → `openSealModal()` → `confirmSeal()` → 引擎 `AddSeal` 返回 **-2**
- 教训：**单向 disable 必须有对应 enable 且纳入统一 sync**，否则换文档状态泄漏
- 验证 `test/verify-signed-readonly.mjs` 66/66

## 自带签章禁删章（2026-12-21）
`builtin_seal_count > 0` → 右键菜单不生成「删除印章」；引擎侧 `delete_note` /
`delete_seal_by_id` / `undo` 三道校验同时拒绝（三者都是 wasm 导出，控制台能绕过 UI）。
- `PlacedSeal` 无逐章「是否自带」标志，用文档级判据语义足够（自带章时 `add_seal` 即返回 -2）
- **菜单高度必须按项数动态算**：单项实测 **40px** + 分隔线 1px（两项 81、三项 121~122），
  硬编码会让贴底钳制偏移
- 验证 `test/verify-seal-menu-readonly.mjs` 23/23

## 多页页间距（2026-12-21）
根因：`#screen::before` 取所有页并集包围盒画"一整张白纸"（68 页实测高 57724px），把缝隙涂白。
修复：多页给 `#screen` 加 `pages-multi` → 伪元素 `display:none` + 每页 canvas 独立
`box-shadow` + `margin-bottom:16px !important`；`PAGE_GAP` 8→16（`src/render.rs`）。
**教训**：只断言几何抓不到这类 bug（offsetTop/margin-bottom 全程正确），必须断言缝隙**像素颜色**
（灰 236,239,244 vs 白 255,255,255）；定位缝隙用 `getBoundingClientRect()`，
**不要用 `offsetTop + scrollTop`**（长文档重排扰动，实测偏 97px）。

## PDF 签名方式：增量更新（2026-12-22 已落地）
`seal.rs` 用 `IncrementalDocument::create_from()` + `opt_clone_object_to_new_document()`，
旧字节原样保留、新对象追加、trailer 带 `/Prev`。**不要改回 `Document::save_to()`** ——
全量重写会让前一方签名的 ByteRange 失效，文档只能签一次。

四条硬约束（都是实测踩出来的，改这段代码前必读）：
1. 增量模式下 `new_document` 只有新对象；Catalog / AcroForm / 页 / `/Annots` 数组
   仍在 `prev_documents`，读写前必须先 clone 进新版本，否则报
   `Catalog获取失败: A required object was not found`。
2. `/ByteRange` **不能事后 splice 回填** —— 会改变文件长度，而 xref 偏移是生成时算死的，
   整张表错位后产物连 lopdf 都读不回来（`Invalid file trailer`）。正确做法是
   **多轮重建**：拿上一轮测到的 ByteRange 当构建输入重新生成整个版本，2 轮收敛。
3. `signed` 的唯一语义是「已写进 raw_data 字节」。构建 PKCS#7 时**不能**置位，
   否则嵌入函数按 `!signed` 挑章会一枚不剩（静默丢失）。嵌入成功后才统一置位。
4. 搜对象要 `is_obj_boundary()` + `search_from` 双保险：`"100 0 obj"` 会子串误命中
   `"1100 0 obj"`，且旧版本里可能已有同号对象/旧 `/Sig`。

`/Contents` 占位容量 `SIGNATURE_CONTENTS_SIZE`（src/seal.rs，唯一调节点）现为 **4096 hex = 2KB**。
依据：Mock 证书下 SM2 用 1568B、RSA 用 1569B。单章增量 17.7KB → 5.4KB。
⚠️ 接入真实 CA 证书链或 TSA 时间戳后会超限（超限明确报错、报错文案直接给出应改成的值），
届时把这个常量上调即可，改回 16384 可恢复余量。

验证脚本 `test/verify-incremental-sign.mjs`（21 项）：核心断言是「产物以原字节为前缀」
与「第一枚签名域 `/Contents` 一字未变」。

## 印章图像透明（2026-12-23 修复，务必别再犯）
**症状**：印章变实心红矩形 + 绿勾。
- 根因 A：`seal.rs` 曾有 `parse_png_to_rgb` **不做 PNG 反滤波**（直接 `raw_pos += 1` 跳
  filter 字节），且**丢弃 alpha**（预乘白底）。浏览器 canvas 导出的印章 PNG 实测
  **240 行全为 filter=2 (Up)**，跳过反滤波必然解出垃圾像素。
- 根因 B：解码失败时静默兜底 `vec![220,40,40]` 的 **1×1 纯红图**，被外观流
  `120 0 0 120 0 0 cm` 拉伸 → 整块实心红。触发：**JPEG**（最常见）、调色板 PNG、
  16bit、隔行 PNG。
- 根因 C：`render.rs::render_seal` 解码失败走回退分支画「红圈 + 名称 + `signed` 时绿勾」
  → 这就是绿勾来源，与红块叠加。
- 修复：① `render.rs::decode_png_to_rgba` 提为 `pub(crate)` 复用（**只保留一份解析器**）
  ② `seal.rs::build_image_xobject` 改用它，`ImageData` 加 `alpha` 字段，有透明时写
  **`/SMask`**（DeviceGray）③ 解码失败 **return Err** 明确报错，**禁止纯色兜底**
  ④ `index.html::previewSealImage` 统一过 canvas 重编码成标准 PNG（JPEG 入口即转）。
- 实测：89.3% alpha=0、2255 半透明边缘像素、红色占比 7.5%（原为实心块）。
- 验证 `test/verify-seal-image-transparency.mjs` 10/10。
- **教训：静默兜底比直接报错危险得多**；**不要维护两份同功能解析器**。

## 连续落章 + 落章即嵌入（方案 A，2026-12-23）
- **连续落章**：`select_point()`（src/lib.rs）挂**常驻** click 监听，不 once、不点完就 `ExitSelectPoint`；
  结束靠 `contextmenu`。`exit_select_point()` 必须把 click + contextmenu **两路都清**，
  只清 click 会让右键监听残留 → 下次一按右键就误退出。
- **Esc 只在 `index.html` 一处处理**（全局 keydown 里 `if (S.selecting) cancelPick()`）；
  Rust 侧**不要**再挂 keydown，否则两处同时触发。
- **落章即嵌入**：`window.SelectPoint` 落章成功后立即 `p.EmbedSignatures()`；成功保持
  `S.selecting = true`（才能连续点），只有失败/被拒才 `cancelPick()`。
- **已嵌入 → 禁撤销/删除**：`undo()` / `delete_note()` / `delete_seal_by_id()` 三处判据
  **已从 `any(|s| s.signed)` 收窄为「只判目标这一枚」**（见下方「幽灵章」章节）——
  原先的 `any()` 会让一枚失败章锁死全部操作。**不能**写成「有章就禁」，
  `verify-undo-redo.mjs` 测的是未嵌入章的可撤销性，写成「有章」会 39 项全崩。
  `seal_menu.rs` 的 `deletable` 仍用 `any()`（右键菜单整体隐藏，语义正确）。
- 原因：`undo`/`delete` 只做 `seals.remove(i)`、**完全不碰 `raw_data`**，而签名已成字节一部分。
  允许的话会出现「UI 没有、导出 PDF 有」，并作废该签名的 ByteRange。
- **保存菜单已删「仅嵌入签名」**（`data-act="embed"` + `msep` + `embedOnly()` +
  `setEmbedSignatureMenu()`），但 `lib.rs::embed_signatures` 导出**保留**。
- 实测单章增量 **≈5.9KB**、`%%EOF` 每次严格 +1（证明每次点击都在增量嵌入）。
- 验证 `test/verify-continuous-seal.mjs` 44/44。

## ⚡ 首次落章卡 8 秒 = libsm g_table 预计算（2026-12-23 已彻底修复）
**根因（唯一）**：`crypto::ensure_sm2_keypair()` 首调 → libsm `EccCtx::g_mul()` 首次访问
`lazy_static! TABLE` → `g_table()` 构建 **32×256 = 8192 次 256 位点乘**（ecc.rs:35），wasm 实测 **8483ms**。
`SelectPoint` 里 `await EmbedSignatures()` 同步阻塞主线程，`refreshSeals()` 排在后面 → 印章画不出来。

**排除项**：loadDocument 197ms、`build_pdf_version` 三轮重建共 22ms、AddSeal 含重渲染 69ms、
SM3 0.06ms/次、libsm 稳态点乘 0.01ms。8.7 秒全在 `fill_pkcs7_signatures()` 之后的签名构建里。

**修复（两层，都已落地）**
1. **预热** `lib.rs::warmup_crypto()` → 在 `index.html` 里**必须于 `init_application` 之前**调用
   （遮罩还在时做，否则用户看到"点了没反应"）。失败只 warn 不阻塞。
2. **换 crate（治本）**：SM2 从 libsm 换成 RustCrypto **`sm2 = "0.13"`**
   （features `arithmetic`, `dsa`；另需 `rand_core = "0.6"`，elliptic-curve 0.13 用的是 0.6，
   与项目的 rand 0.8 **不是同一版本线**）。首次 9.5ms vs libsm 8483ms = **897 倍**。
   落地后预热 **13224ms → 5~6ms**，首次落章+嵌入稳定 100~170ms。
   libsm 仅保留给 **SM3 / SM4**。

**⚠️ 换 SM2 库的两个必查点**
- **签名格式**：`sm2::dsa::Signature::to_bytes()` 是 **64 字节裸 r||s**，而项目对外契约是 **DER**
  `SEQUENCE{r,s}`（原 libsm `der_encode()` 格式）。`crypto.rs` 已加
  `sm2_sig_raw_to_der()` / `sm2_sig_der_to_raw()` 手写双向转码，调用方零改动。
  **忘转 = 验签端静默失败**。
- **k 必须随机**：`signature::Signer::try_sign` 走 **RFC6979 确定性 k**，实测同一消息签三次
  结果完全相同 → **不符合 GM/T 0003-2012**，多轮会签还会泄漏可关联性。
  必须用 **`RandomizedSigner::try_sign_with_rng(&mut OsRng, data)`**。
- distid 必须保持 `"1234567812345678"`（与 libsm 默认一致）。
- 验证：`tools/verify_sm2_swap.cjs` 14/14（含 DER 结构、往返验签、篡改拒绝、随机性、性能）；
  `test/verify-warmup-e2e.mjs` 4/4。

## 🔒 「幽灵章」：嵌入失败导致守卫全线失效（2026-12-23 已按 A+C 修复）
**根因链**：`AddSeal` 成功 → 章进内存且 UI 已画出 → `EmbedSignatures()` 抛错 →
`SelectPoint` 的 catch 只 toast **不回滚** → `signed` 停在 false → 前端 `hasEmbeddedSeal()`
与引擎 undo/delete 守卫（判据都是 `signed`）**全部放行** → 界面有、文件没有、还能撤销删除。

**方案 C（源头拦截）**：`seal.rs::validate_seal_image()` + `lib.rs` 同名 wasm 导出 +
`index.html::confirmSeal()` 在 `SetCurrentSealInfo` 之前调用。报错文案与嵌入路径
**共用 `seal_image_decode_error()`**，两阶段判断不会分歧。

**方案 A（事后兜底）**：`engine.rs::rollback_unembedded_seals()` =
`retain(|s| s.signed)` + `selected_seal=None` + **清空 undo/redo 双栈**
（不清的话重做会把幽灵章插回来）。`lib.rs` 同名导出，`SelectPoint` 的 catch 里调用。

**守卫收窄（关键）**：`delete_note` / `delete_seal_by_id` 只判**目标这一枚**；
`undo()` 看**栈顶操作实际动到的那枚**（`Add(i,_)` 查 `seals[i]`，`Delete(_,seal)` 查 `seal`）。
前端 `hasEmbeddedSeal()` **故意保留 `some()`**（按钮灰掉比"点了才被拒"体验好）——
不会错位是因为失败即回滚，稳态下不存在「既有已嵌入章、又有未嵌入章」。
- 验证：`test/verify-embed-guard.mjs` 17/17。

## ⚠️ 本机原生 Rust 测试完全不可用
- GNU 工具链：`cargo test` → `error calling dlltool 'dlltool.exe': program not found`
- MSVC：`link.exe` 被解析成 GNU coreutils 的 `link`，报 `extra operand`，且缺 VS C++ build tools
- **验证一律走 `wasm-pack build --target nodejs --out-dir pkg_node` + Node 脚本**
- spike 绕开 wasm-bindgen 的办法：裸 `#[no_mangle] extern "C"` + Node `WebAssembly.instantiate`，
  用 Proxy 兜住 `__wbindgen_placeholder__` 占位 import

## 待办 / 已知缺口
- 证书仍是 Mock 自签（`mock_data/mock_ec_key.der`），接 CA/UKey 时才替换
- OFD 导出仍是占位，前端 `saveAs('ofd')` 已显式拦截
- 左侧工具轨去「打开文件」+ 移到 Rust 层（方案已给，待用户拍板）
- 黄色警告条文字居中（方案已给，待确认）
- 默认缩放「适应宽度」：上轮声称已完成但**实际未落盘**，`index.html` 仍是旧的
  「适应页面 + 差异<8% 保持 100%」逻辑，`zoomMode` 仍为 `'page'`，待补做
- `test/verify-gm.mjs`（缺 `_probe_gm.pdf`）与 `test/verify-sun-verify.mjs`
  （缺 `_probe_sun.pdf`）长期失效，**全仓库没有任何脚本生成这两个 fixture**
