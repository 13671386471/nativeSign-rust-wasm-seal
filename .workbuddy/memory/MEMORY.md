# rust-wasm-seal 项目笔记

点聚版式文档签章引擎 Rust WASM 重构版，PDF / OFD 双格式。
`lib.rs` → `engine.rs` / `render.rs` / `seal.rs` / `sign.rs` / `font_embed.rs` /
`ofd_sign.rs` / `ofd_seals.rs` / `pkcs7.rs` / `ses.rs`

> 踩坑过程与验证数据见 `.workbuddy/memory/` 当日日志。本文只留改代码前的硬约束。

## 构建
```bash
wasm-pack build --target web    --out-dir pkg      --out-name dianju_wasm_seal  # 浏览器
wasm-pack build --target nodejs --out-dir pkg_node                            # node 验证
```
- `C:/Program Files/nodejs/wasm-pack` v0.15.0；全量 ~7min，增量 ~1min
- Node `.../binaries/node/22.23.4-6/node`；Python `.../binaries/python/3.13.12/python.exe`
- 静态服务 `python -m http.server 8123 --bind 127.0.0.1`；改 `.rs` 必须重建 pkg
- ⚠️ **本机原生 Rust 测试不可用**（缺 dlltool / link.exe 撞 coreutils）→ 一律 `--target nodejs`

## WASM 初始化顺序（不可调换）
`pdfium.js` 等 `pdfium-ready` → 加载 `pkg/dianju_wasm_seal.js` →
`initialize_pdfium_render(...)`（`local_wasm_module` 必须是 **wasm-bindgen 模块对象**，
含 `read_block_from_callback_wasm`）→ 注册中文字体 → `warmup_crypto()`（**必须先于**
`init_application()`）→ `init_application()`

## 中文渲染
1. **Rust 预嵌入**：`load_file` 前 `preprocess_pdf_for_cjk()`，未嵌入 CID 字体
   （FangSong/STSong，Identity-H）换成内嵌 NotoSansSC 并改写内容流字符码
2. **JS 字体提供器**：`installChineseFontProvider()` 装 `FPDF_SYSFONTINFO` 回调

- 必须 `set_plain_content()` 去掉原 `/Filter`，否则未压缩内容被当压缩解压
- ToUnicode 去重按 `unicode_priority()`：统一汉字 0 < 兼容 1 < 字根补充 2 < Kangxi 3，
  否则保留 U+2F00（⼀）而非 U+4E00（一）；二者可能同 CID
- Uni→NotoSansSC CID 来自 `fonts/uni2cid.bin`（`scripts/gen_uni2cid.py`）
- 解析加 `MAX_ENTRIES=500_000`、每 range `steps<200_000`，防 OOM panic

**PDFium 真坑**
- WebAssembly.Table：`.length` 是**属性**，`.get/.set/.grow` 才是方法
- `cbMapFont` 形参顺序须与 `fpdf_sysfontinfo.h` 一致
- 函数表 `mod.wasmExports.__indirect_function_table`；装回调用 `Module.addFunction(fn, sig)`
- ⚠️ **`ccall` 调未导出函数会永久毒化 PDFium**：`abort()` 置 `ABORT=true` + reject readyPromise，
  之后 load/render 全失败且 try/catch 救不回。该构建只导出 `_FPDF_SetSystemFontInfo`、**不导出 Get**

## 国密
**SM2 用 RustCrypto `sm2 = "0.13"`**（`arithmetic`,`dsa`），已弃用 libsm —— `g_table()` 8192 次点乘
wasm 实测 **8483ms**（「首次落章卡 8 秒」根因）。libsm **仅留 SM3 / SM4**；RSA 仍假实现。
- `to_bytes()` 是 **64B 裸 r‖s**，对外契约 **DER SEQUENCE{r,s}**（`crypto.rs` 负责转换）
- `Signer::try_sign` 走 RFC6979 确定性 k 不合 GM/T 0003-2012 →
  必须 `RandomizedSigner::try_sign_with_rng(&mut OsRng, data)`
- `rand_core = "0.6"` 必须单列；distid `"1234567812345678"`

## PDF 签名增量更新（硬约束，**不要改回 `Document::save_to()`**）
1. `new_document` 只有新对象；Catalog / AcroForm / 页 / `/Annots` 仍在 `prev_documents`，
   读写前必须先 clone 进新版本，否则报 `Catalog获取失败`
2. `/ByteRange` **不能事后 splice 回填**（改长度而 xref 偏移已算死）→ **多轮重建**，2 轮收敛
3. `signed` 唯一语义是「已写进 raw_data 字节」。构建 PKCS#7 时**不能**置位，否则嵌入函数按
   `!signed` 挑章会一枚不剩；嵌入成功后才统一置位
4. 搜对象要 `is_obj_boundary()` + `search_from` 双保险（`"100 0 obj"` 会误命中 `"1100 0 obj"`）
5. `SIGNATURE_CONTENTS_SIZE` = **4096 hex = 2KB**。Mock 下 SM2 1568B、RSA 1569B；
   接真 CA/TSA 会超限（超限明确报错并给出应改值）

## ✅ 每枚章一次嵌入（α 方案，已核实，不要再改）
`index.html` 全文**只有一处** `EmbedSignatures()`（行 2307，在 `window.SelectPoint` 内）：
每点左键 → 落 1 枚 → 立刻单独嵌入 = **n 枚章 n 个增量版本**，`%%EOF` 严格 +1。

**教训：不要用自造脚本产物推断产品行为。** 验证走真实入口（派发真 click 到 `#screen`）。
数增量版本数 `%%EOF`；判断签名有效性必须重算摘要比对 PKCS#7 `messageDigest`
（真实结构 `30 2f | 06 09 <OID> | 31 22 | 04 20 <32B>`，OID 后**直接是 SET(0x31)**）。

## ✅ OFD 保存
ZIP 内写 `Doc_0/Signs/Sign_N/{Sign_N.xml, Seal.esl, SignedValue.dat}`。
**必须支持两种布局**：扁平 `Pages/Page_1.xml`（sample.ofd）vs 目录 `Pages/Page_1/Content.xml`
（loan.ofd）。**唯一可靠做法读 `Document.xml` 的 `<Page ID BaseLoc>`**，绝不拼 `Page_{i}/Content.xml`。

已修的坑：① `OFD.xml` 命名空间须跟随原文件（默认命名空间文件插 `<ofd:Signs>` → `unbound prefix`
非法 XML）② `PageRef` 填**真实 PageID**（1 起）不是数组下标 ③ 页摘要路径错时 `.unwrap_or_default()`
静默写空串 → 必须明确报错 ④ ZIP 漏写：`file_names.contains()`（原始条目列表）判空永远为真 →
用「写入前键集合」差集 ⑤ FileRef 相对化 `../../Document.xml` ⑥ `pt→mm` 用 `25.4/72.0`
⑦ 前端用 `p.GetDocType()`（`S.docType` 不存在）
- ⚠️ 解析端 **`Event::Empty` vs `Event::Start`**：`<ofd:Boundary x=".." y=".."/>` 自闭合 →
  quick_xml 报 `Event::Empty`。只写 Start 会**静默读不到**，表现章堆 (0,0)。必须双匹配
- `Seal.esl` 图片是本引擎写的 **DER 里嵌裸 PNG**，不是 XML `<SealImage>` base64 →
  `extract_embedded_image()` 按魔数切 PNG（`89 50 4E 47`…`IEND`+4CRC）/ JPEG

## OFD 画章
**两条画章路径必须共用** `RenderEngine::draw_seal_image(...)`：`render_seal_ofd()` 曾完全不读
`seal_image`，只画红圈+名+绿勾 → 「OFD 落章不是所选印章」。
- `putImageData` 不做 alpha 混合、`drawImage` 才做（印章 PNG 89.3% 像素 alpha=0）
- **同一功能两份实现必偏；一条路径异常时先看另一条能否共用**
- **重开已签 OFD 章本来就能显示**（原「#8 待办」实测不成立），`verify-ofd-reopen-render.mjs` 17/17

## 连续落章 + 守卫
- `select_point()` 挂**常驻** click 监听（不 once），结束靠 `contextmenu`；退出时
  **两路都清**；**Esc 只在 `index.html` 一处处理**，Rust 侧不挂 keydown
- 嵌入失败/被拒才 `cancelPick()`，成功保持 `selecting = true`
- **已嵌入 → 禁撤销/删除**：判据**从 `any(|s| s.signed)` 收窄为「只判目标这一枚」**
- **🔒 幽灵章（已按 A+C 修）**：`AddSeal` 成功 → 章已画出 → `EmbedSignatures()` 抛错 → catch 只
  toast **不回滚** → `signed` 停 false → 前端与引擎守卫**全放行**。C（源头）`validate_seal_image()`
  在 `SetCurrentSealInfo` 之前调用；A（兜底）`rollback_unembedded_seals()` + 清空 undo/redo 双栈

## 已签文档只读态
- 唯一判据 `DocState.builtin_seal_count`（只统计文件原有）；`Boundary` 单位 **mm**，
  `MM_TO_PT=2.834645669291338`
- 四层拦截：`btnSign.disabled` → `openSealModal()` → `confirmSeal()` → `AddSeal` 返回 **-2**
- **菜单高度按项数动态算**：单项 40px + 分隔线 1px（两项 81、三项 121~122）
- **单向 disable 必须有对应 enable 且纳入统一 sync**，否则换文档状态泄漏

## 两条像素级教训（只断言几何抓不到）
- **印章变实心红矩形+绿勾**：`parse_png_to_rgb` **不做反滤波**且**丢 alpha**（浏览器 canvas 导出
  的 PNG 实测 240 行全为 filter=2）；解码失败静默兜底纯红图。修复：只留一份 `decode_png_to_rgba`、
  有透明写 `/SMask`、解码失败 **return Err 禁止纯色兜底**。
  **静默兜底比直接报错危险得多；不要维护两份同功能解析器**
- **多页页间距**：`#screen::before` 取所有页并集画"一整张白纸"把缝隙涂白 → 多页加 `pages-multi`
  类禁用伪元素 + 每页独立 `box-shadow`。**必须断言缝隙像素颜色**；定位缝隙用
  `getBoundingClientRect()`，**不要用 `offsetTop + scrollTop`**（实测偏 97px）

## ⚠️ OFD 签名值必须是裸 SES，不能是 PKCS#7（2026-12-23 根因）
`GM/T 0099-2020` 7.2.2：`Type="Seal"` 时 `SignedValue.dat` **必须**遵循
`GB/T 38540-2020`，即 `SES_Signature`（GM/T 0031 V4），**不能**是 PKCS#7 `ContentInfo`。
福昕按 SES 解 `SignedValue.dat`，包了 PKCS#7 → 解不出来 → 左侧没有「管理数字签名」菜单。
- `SES_Header@id` 是字面量 **`"ES"`**，版本号一律 **4**，时间一律 `GeneralizedTime`(14位+Z)
- 证书在 `SESeal` 层与 `SES_Signature` 层各一份且**字节必须相同**
- `propertyInfo` 必须指向本签名的 `Signature.xml`
- **`SESeal` 内含 SM2 签名，每次随机 k 不同 → 同一份 esealInfo 签两次字节不同。**
  `Seal.esl` 与 `TBS_Sign.eseal` 必须复用同一份字节 → `SesParams.eseal_der_cache`
- 描述文件固定名是 **`Signature.xml`**（GB/T 33190 表1），不是 `Sign_N.xml`
- **DER INTEGER 必须最小编码**（X.690 8.3.2）：SM2 的 r/s 定长 32B，高位为 0 会产生
  `02 20 00 13 f1…` 冗余前导零。**OpenSSL 严格拒绝，Rust 侧 `sm2_sig_der_to_raw` 吞零照过
  → 典型「自己全绿、第三方全红」**。`der::integer_bytes` 已加剥零循环
- **验第三方产物必须用 `sm2_verify_with_pubkey`**，从产物内嵌证书抠 65B SEC1 点；
  `sm2_verify` 用内存当前密钥对，验别人签的必然 false
- 交叉验收法：OpenSSL 签→Rust 验、Rust 签→OpenSSL 验，两边互验都过 ⇒ 问题只在序列化

## ⚠️ `lib.rs` 里 OFD 不预生成签名值（2026-12-23 清理）
`save_to` / `embed_signatures` 曾在 `match doc_type` 的 OFD 分支调
`pkcs7::build_mock_pkcs7(ses_sig_der)` 塞进 `seal.signature` —— **那是死代码**：
`ofd_sign::embed_seals_to_ofd` 全文从不读 `seal.signature`，只吃 `seal_info` + 落章坐标，
自己在 ZIP 里建 `Signs/Sign_N/` 并重返一遍。危害是白跑一次 SM2 签名，且给后来者
留下「OFD 签名是 PKCS#7」的错误暗示。现已改成**只有 PDF 才预生成 detached PKCS#7**。

## OFD 验签（`ofd_verify.rs`）
`verify_seal_at` 必须按 `doc_type` 分流，OFD 走 `ofd_verify::verify_ofd_signature`。
- **必须用 `raw_data`（签署后字节），不能用 `original_data`**。后者是为 PDF 的
  ByteRange 准备的"预处理前快照"，用它读到签署前的包、压根没有 `Sign_N` 目录
- OFD 没有 ByteRange，模型是「解 ZIP → 逐文件算 SM3 → 比 `References/CheckValue` → 用内嵌证书验 `TBS_Sign`」

## ⚠️ OFD 多枚章（2026-12-23 第二轮）
1. **`update_ofd_xml` 情形 A 曾有致命 off-by-one**：`<Signatures>` 自带 `>`，
   `op+tok.len()` 后再 `find('>')` 会越过内容找到结束标签的 `>`，
   于是 `find("</Signatures>")` 恒 None → 第二枚章必报「无法定位 DocRoot」。
   现已改为 `ofd_xml[op..].find('>')` 只找该开标签自己的终点。
2. **签名编号不能 `enumerate()` 从 0 数**：「落一枚嵌一次」每次都是独立调用，
   `seals` 只含一枚新章 → 永远是 `Sign_0/`，把前一枚签名的目录整个覆盖。
   必须扫包里已有 `Signs/Sign_<n>/` 取 max+1 作为 `base_idx`。
3. **`sign_entries` 必须先装载已有 `Signatures.xml`**，否则重写列表会把历史条目抹掉。
4. **`MaxSignId` 按 `s<数字>` 数值取最大**，不能取列表末位。
5. **增量签署固有语义**：后续落章会改写 `Document.xml`(Annotations引用/MaxUnitID)、
   `DocumentRes.xml`(新章图片)、`Pages/Page_N/Annotation.xml`(Stamp注释)，
   所以**前面签名的 CheckValue 必然失效**，任何验签器都会判「签名后被修改」。
   这不是 bug（与 PDF 增量签名同理）。测试断言须区分「最后一份」与「历史」。
6. **`Signature.xml` 根节点必须有 `ID`**，且 == `Signatures.xml` 的 `Signature@ID`
   （GM/T 0099 表B.1）。缺失 → 福昕比对不上 → 直接忽略该签名。
7. **签名时间/有效期不能硬编码**：`current_time_tuple` 要有 `js_sys::Date::now()`
   兜底（`set_current_time` 前端曾从未调用）；证书有效期必须 `parse_cert_validity`
   从证书 DER 读，否则 SES 声明与内嵌证书自相矛盾。
8. **命名空间必须统一到 `http://www.ofdspec.org/2016`**，且 `normalize_namespace`
   要**早于任何摘要计算**（步骤 1b/1c）。`sample.ofd` 用私有 `ns.ofd.cn/ofd`，
   不带前缀的 `<Signatures>` 会继承私有命名空间 → 福昕按标准找不到签名入口
   → 章可见但「管理数字签名」不出现。**章外观走宽松本地名匹配，签名入口是
   严格按命名空间找的** —— 这是"只修 A 批次无效"的原因。
9. **命名空间不可用裸字符串替换**：`http://www.ofdspec.org` 是
   `.../2016/` 的前缀，顺序不当会级联成 `20162016/20162016/2016`。
   只改写 `xmlns` / `xmlns:xxx` 属性的**值区间**，一次成型、不回扫。

## 待办 / 已知缺口
- ~~`esID` / `Provider@Company` 去掉 `Mock` 字样~~（2026-12-23 完成，esID 改为 `DianJu`）
- `pdf_verify.rs` 补 SM2 验签分支（P1-2，记得同样处理 distid/Z 值）
- 证书仍是 Mock 自签，接 CA/UKey 时才替换
- 左侧工具轨去「打开文件」+ 移到 Rust 层（待拍板）
- 黄色警告条文字居中（待确认）
- 默认缩放「适应宽度」：声称完成但**实际未落盘**，`zoomMode` 仍为 `'page'`
- `test/verify-gm.mjs`、`verify-sun-verify.mjs` 缺 fixture 长期失效
- `DocumentEngine::save_to` 仍是空实现 `Ok("1")`
- **等用户人工验证**：`.tmp/for-foxit-one-seal.ofd` 在福昕是否出现「管理数字签名」。
  若仍不识别，需用户提供一份福昕成功签过名的 OFD 样本做逐字节对照
  （仓库内两个 `.ofd` 都未签名，无法作参照）
- `tools/verify_ofd_sign_xml.py` 只适用单签名产物，多签名会把历史失效摘要判成不一致

## OFD 印章第三方可见性（2026-12-23 修复）
**双体系**：`Signs/Sign_N/Sign_N.xml` 的 `<StampAnnot>` 按 GB/T 33190-2016 表69
**只描述位置，无任何图片字段**；可见外观必须由 `Pages/Page_N/Annotation.xml` 的
`Type="Stamp"` 注释 + `<Appearance><ImageObject>` 提供。只写 StampAnnot 时自家能显示
（`ofd_seals.rs` 私有约定手动画图），福昕等第三方一律看不到。
实现见 `ofd_sign.rs` 的 3g/3h/3i/3j 四步 + `render.rs` 的 `annot_already_renders()`。
四个必须同时对的点：① `CTM="w 0 0 h 0 0"`（单位方框映射，不是 w/iw）；
② ResourceID 与 DocumentRes ID 必须同一次分配；③ **解析器要处理 `Event::Empty`
（自闭合 ImageObject）**；④ Document.xml 的 `<CommonData>` 要挂 DocumentRes 引用 + 补 MaxUnitID。

## PKCS#7 签名尺寸与 OFD 签名自洽（2026-12-23）
- `SIGNATURE_CONTENTS_SIZE` = **12288**（6KB）。4096(2KB) 是按旧假签名定的，换成 libsm 真
  SM2 DER 签名后 PDF 路径 pkcs7 达 2738B 超限 → 落章报「签名值过大」回滚。
  实测 PDF 路径 1570B / OFD 路径 2738B。接入真实 CA 证书链(4~6KB)也够，带时间戳需再上调。
- **`doc_xml_hash` 必须在所有改写 Document.xml 的步骤之后算**。3h(挂DocumentRes)/
  3i(挂Annotations)/3j(补MaxUnitID) 都会改它。已重构成「循环收集 SignMeta → 3k 统一定稿生成」。
  早先在循环前算，导致 CheckValue 与最终文件完全不同（实测 VOM1OvZ vs OKffPIrea）。
- **⚠️ `mock_data/mock_ec_cert.der` 是 P-256 曲线 + ecdsa-with-SHA256，不是 SM2！**
  而 SignerInfo 声明 SM2-with-SM3 → 算法与证书根本不匹配，验签必然失败。
  这是「第三方无法识别电子签名」的**根本原因**，不是简单的「证书不受信任」。
  接入真实 SM2 证书走 `set_sign_cert(alg, cert_b64, key_b64)`（lib.rs 已导出），
  证书要求：SM2 曲线 + SM3WithSM2 + 私钥 PKCS#8 DER + 可导出。

## ⚠️ SM2 签名的两条铁律（2026-12-23 血泪）
1. **`sm2_sign(数据)` 内部自带 `SM3(Z_A||数据)`，绝不能传摘要进去。**
   `crypto::sm2_sign` 走 RustCrypto `SigningKey::try_sign_with_rng` → `hash_msg()`
   = `SM3(Z_A||msg)`。若外层再 `sm3_hash()` 一次 → 双层哈希 → 第三方必验不过。
   对比：RSA PKCS#1 v1.5 才是「必须传摘要」，两者语义相反，不可同构处理。
   **曾因此在 pkcs7.rs 埋了双重哈希，自家 sm2_verify 同样双层所以自验总过，掩盖了问题。**
2. **验签必须用外部工具（OpenSSL），不能用我方 sm2_verify 自证。**
   自证会被同一个 bug 双向抵消。工具：`tools/verify_pkcs7_sm2.py`（含 DER 走位 + tag 修正）。
   PKCS#7 里 signedAttrs 算签名时 tag 要从 0xA0 换成 0x31（RFC 5652 §5.4）。
3. **`set_sign_cert` 的私钥是 PKCS#8，需走位取 32 字节**（`SEQUENCE{version,algid,OCTET STRING{SEQUENCE{version,OCTET STRING{32}}}}`）。
   公钥一律由私钥推导（`pubkey_from_seckey`），不要存证书当公钥 —— 曾把整张 X.509
   塞进 65 字节 pubkey 字段，`VerifyingKey::from_sec1_bytes()` 必失败。
