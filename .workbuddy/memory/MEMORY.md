# rust-wasm-seal 项目笔记

点聚版式文档签章引擎 Rust WASM 重构版，PDF / OFD 双格式。
`lib.rs` → `engine.rs` / `render.rs` / `seal.rs` / `sign.rs` / `ofd_sign.rs` /
`ofd_seals.rs` / `ofd_verify.rs` / `pkcs7.rs` / `ses.rs`

> 踩坑过程与验证数据见当日日志。本文只留改代码前的硬约束。

## 构建
```bash
wasm-pack build --target web    --out-dir pkg      --out-name dianju_wasm_seal
wasm-pack build --target nodejs --out-dir pkg_node
```
- 全量 ~7min，增量 ~1min；静态服务 `python -m http.server 8123 --bind 127.0.0.1`
- 改 `.rs` 必须重建 pkg
- ⚠️ **本机原生 Rust 测试不可用**（缺 dlltool / link.exe 撞 coreutils）→ 一律 `--target nodejs`

## WASM 初始化顺序（不可调换）
`pdfium-ready` → 加载 pkg js → `initialize_pdfium_render(...)`（`local_wasm_module`
必须是 **wasm-bindgen 模块对象**）→ 注册中文字体 → `warmup_crypto()`（**先于**
`init_application()`）→ `init_application()`

## 中文渲染 / PDFium（少量要点，细节见日志）
1. Rust 预嵌入 `preprocess_pdf_for_cjk()`（CID 字体换 NotoSansSC）+ JS
   `installChineseFontProvider()` 装 `FPDF_SYSFONTINFO` 回调，两者都要
2. 必须 `set_plain_content()` 去掉原 `/Filter`；ToUnicode 去重按 `unicode_priority()`
   （统一汉字 0 < 兼容 1 < 字根 2 < Kangxi 3）
- WebAssembly.Table：`.length` 是**属性**，`.get/.set/.grow` 才是方法
- ⚠️ **`ccall` 调未导出函数会永久毒化 PDFium**：`abort()` 后 load/render 全失败、
  try/catch 救不回。该构建只导出 `_FPDF_SetSystemFontInfo`、**不导出 Get**

## 国密（SM2/SM3/SM4）
**SM2 用 RustCrypto `sm2 = "0.13"`**，已弃 libsm（`g_table()` 8192 次点乘 wasm 实测
**8483ms** = 「首次落章卡 8 秒」根因）。libsm 仅留 SM3/SM4；RSA 仍假实现。
- `to_bytes()` 是 64B 裸 r‖s，对外契约 **DER SEQUENCE{r,s}**
- 必须 `RandomizedSigner::try_sign_with_rng(&mut OsRng, data)`；distid `"1234567812345678"`

### ⚠️ SM2 两条铁律（血泪）
1. **`sm2_sign(数据)` 内部自带 `SM3(Z_A||数据)`，绝不能传摘要。** 外层再 `sm3_hash()`
   → 双层哈希 → 第三方必验不过。RSA PKCS#1 v1.5 相反（必须传摘要），不可同构处理。
   **曾埋双重哈希，自家 sm2_verify 同样双层故自验总过。**
2. **验签必须用外部工具（OpenSSL），不能自证** —— 自证会被同一 bug 双向抵消。
   PKCS#7 算签名时 signedAttrs tag 从 0xA0 换 0x31（RFC 5652 §5.4）。
3. `set_sign_cert` 私钥是 PKCS#8 需走位取 32 字节；公钥由私钥推导，**不要存证书当公钥**。
- **⚠️ `mock_data/mock_ec_cert.der` 是 P-256 + ecdsa-with-SHA256，不是 SM2！**
  而 SignerInfo 声明 SM2-with-SM3 → 算法与证书不匹配，验签必失败。

## PDF 签名增量更新（**不要改回 `Document::save_to()`**）
1. `new_document` 只有新对象；Catalog/AcroForm/页/`/Annots` 仍在 `prev_documents`，
   读写前必须先 clone 进新版本，否则报 `Catalog获取失败`
2. `/ByteRange` **不能事后 splice 回填** → **多轮重建**，2 轮收敛
3. `signed` 唯一语义是「已写进 raw_data 字节」。构建 PKCS#7 时**不能**置位
4. 搜对象要 `is_obj_boundary()` + `search_from` 双保险（`"100 0 obj"` 误命中 `"1100 0 obj"`）
5. `SIGNATURE_CONTENTS_SIZE` = **12288**（6KB）。实测 PDF 1570B / OFD 2738B

## ✅ 每枚章一次嵌入（α 方案，不要再改）
`index.html` 全文**只有一处** `EmbedSignatures()`（在 `window.SelectPoint` 内）：
每点左键 → 落 1 枚 → 立刻单独嵌入 = **n 枚章 n 个增量版本**，`%%EOF` 严格 +1。

**教训：不要用自造脚本产物推断产品行为。** 验证走真实入口（派发真 click 到 `#screen`）。
判断签名有效性必须重算摘要比对 PKCS#7 `messageDigest`（`30 2f | 06 09 <OID> | 31 22 | 04 20 <32B>`）。

## ✅ OFD 保存
ZIP 内写 `Doc_0/Signs/Sign_N/{Signature.xml, Seal.esl, SignedValue.dat}`。
**必须支持两种布局**：扁平 `Pages/Page_1.xml`（sample.ofd）vs 目录
`Pages/Page_1/Content.xml`（loan.ofd）。**唯一可靠做法读 `Document.xml` 的
`<Page ID BaseLoc>`**，绝不拼 `Page_{i}/Content.xml`。

已修坑：① `OFD.xml` 命名空间须跟随原文件 ② `PageRef` 填**真实 PageID**（1 起）
③ 页摘要路径错时不能静默写空串 ④ ZIP 漏写：用「写入前键集合」差集，
`file_names.contains()` 判空永远为真 ⑤ `pt→mm` 用 `25.4/72.0`
⑥ 前端用 `p.GetDocType()`（`S.docType` 不存在）
- ⚠️ 解析端 **`Event::Empty` vs `Event::Start`**：自闭合元素报 `Empty`，只写 Start
  会**静默读不到**，表现章堆 (0,0)
- `Seal.esl` 图片是本引擎写的 **DER 里嵌裸 PNG**，不是 XML base64 →
  `extract_embedded_image()` 按魔数切（`89 50 4E 47`…`IEND`+4CRC）

## OFD 画章
**两条画章路径必须共用** `RenderEngine::draw_seal_image(...)`：`render_seal_ofd()` 曾不读
`seal_image`，只画红圈+名+绿勾 → 「OFD 落章不是所选印章」。
`putImageData` 不做 alpha 混合、`drawImage` 才做。
**同一功能两份实现必偏；一条异常时先看另一条能否共用。**

## 连续落章 + 守卫
- `select_point()` 挂**常驻** click 监听（不 once），结束靠 `contextmenu`；退出时
  **两路都清**；**Esc 只在 `index.html` 一处处理**
- 嵌入失败/被拒才 `cancelPick()`，成功保持 `selecting = true`
- **已嵌入 → 禁撤销/删除**：判据收窄为「只判目标这一枚」
- **🔒 幽灵章（A+C 已修）**：`AddSeal` 成功→章已画出→`EmbedSignatures()` 抛错→catch
  只 toast 不回滚→`signed` 停 false→守卫全放行。C（源头）`validate_seal_image()` 在
  `SetCurrentSealInfo` 之前调；A（兜底）`rollback_unembedded_seals()` + 清空 undo/redo 双栈

## 已签文档只读态
- 唯一判据 `DocState.builtin_seal_count`；`Boundary` 单位 **mm**，`MM_TO_PT=2.834645669291338`
- 四层拦截：`btnSign.disabled` → `openSealModal()` → `confirmSeal()` → `AddSeal` 返回 **-2**
- 菜单高度按项数动态算：单项 40px + 分隔线 1px（两项 81、三项 121~122）
- **单向 disable 必须有对应 enable 且纳入统一 sync**，否则换文档状态泄漏

## 两条像素级教训（只断言几何抓不到）
- **印章变实心红矩形+绿勾**：`parse_png_to_rgb` 不做反滤波且丢 alpha（浏览器导出的 PNG
  实测 240 行全 filter=2）；解码失败静默兜底纯红图。修复：只留一份 `decode_png_to_rgba`、
  有透明写 `/SMask`、失败 **return Err 禁止纯色兜底**。
  **静默兜底比直接报错危险得多；不要维护两份同功能解析器**
- **多页页间距**：`#screen::before` 取所有页并集画"一整张白纸"把缝隙涂白 → 多页加
  `pages-multi` 类禁用伪元素 + 每页独立 `box-shadow`。**必须断言缝隙像素颜色**；
  定位缝隙用 `getBoundingClientRect()`，**不要用 `offsetTop + scrollTop`**（实测偏 97px）

## OFD 印章第三方可见性（双体系）
`<StampAnnot>` 按表69 **只描述位置、无图片字段**；可见外观必须由
`Pages/Page_N/Annotation.xml` 的 `Type="Stamp"` 注释 + `<Appearance><ImageObject>` 提供。
只写 StampAnnot 时自家能显示（`ofd_seals.rs` 私有约定），福昕一律看不到。
实现见 `ofd_sign.rs` 3g/3h/3i/3j + `render.rs::annot_already_renders()`。
四点必须同时对：① `CTM="w 0 0 h 0 0"`（单位方框映射，不是 w/iw）② ResourceID 与
DocumentRes ID 同一次分配 ③ 解析器处理 `Event::Empty` ④ `CommonData` 挂 DocumentRes
引用 + 补 MaxUnitID

## ⚠️ OFD 签名值必须是裸 SES，不能是 PKCS#7
`GM/T 0099-2020` 7.2.2：`Type="Seal"` 时 `SignedValue.dat` **必须**遵循 `GB/T 38540`，
即 `SES_Signature`（GM/T 0031 V4），**不能**是 PKCS#7 `ContentInfo`。福昕按 SES 解，
包了 PKCS#7 → 解不出 → 无「管理数字签名」。
- `SES_Header@id` 是字面量 **`"ES"`**，版本号一律 **4**，时间 `GeneralizedTime`(14位+Z)
- 证书在 `SESeal` 层与 `SES_Signature` 层各一份且**字节必须相同**
- `propertyInfo` 必须指向本签名的 `Signature.xml`
- **`SESeal` 内含 SM2 签名，随机 k 不同 → 签两次字节不同。** `Seal.esl` 与
  `TBS_Sign.eseal` 必须复用同一份字节 → `SesParams.eseal_der_cache`
- 描述文件固定名是 **`Signature.xml`**，不是 `Sign_N.xml`
- **DER INTEGER 必须最小编码**（X.690 8.3.2）：SM2 r/s 定长 32B 高位为 0 会产生冗余
  前导零。**OpenSSL 严格拒绝，Rust 侧吞零照过 → 典型「自己全绿、第三方全红」**
- **验第三方产物必须用 `sm2_verify_with_pubkey`**，从产物内嵌证书抠 65B SEC1 点
- 交叉验收：OpenSSL 签→Rust 验、Rust 签→OpenSSL 验，互验都过 ⇒ 问题只在序列化

## `lib.rs` 里 OFD 不预生成签名值
`save_to` / `embed_signatures` 曾在 OFD 分支调 `build_mock_pkcs7` 塞进 `seal.signature`
—— **死代码**：`embed_seals_to_ofd` 从不读该字段。危害是白跑一次 SM2 签名，且给后来者
「OFD 签名是 PKCS#7」的错误暗示。现已**只有 PDF 才预生成 detached PKCS#7**。

## OFD 验签（`ofd_verify.rs`）
`verify_seal_at` 必须按 `doc_type` 分流，OFD 走 `verify_ofd_signature`。
- **必须用 `raw_data`（签署后字节）**，不能用 `original_data`（那是 PDF ByteRange 用的
  "预处理前快照"，用它读到签署前的包、压根没有 `Sign_N`）
- 模型：「解 ZIP → 逐文件算 SM3 → 比 `References/CheckValue` → 用内嵌证书验 `TBS_Sign`」

## ⚠️ OFD 多枚章
1. **`update_ofd_xml` 情形 A 曾有致命 off-by-one**：`<Signatures>` 自带 `>`，
   `op+tok.len()` 后再 `find('>')` 越过内容找到结束标签的 `>` → `find("</Signatures>")`
   恒 None → 第二枚章必报「无法定位 DocRoot」。已改为只找该开标签自己的终点
2. **签名编号不能 `enumerate()` 从 0 数**：「落一枚嵌一次」每次独立调用 → 永远 `Sign_0/`
   覆盖前一枚。必须扫已有 `Signs/Sign_<n>/` 取 max+1 作 `base_idx`
3. **`sign_entries` 必须先装载已有 `Signatures.xml`**，否则重写会抹掉历史条目
4. **`MaxSignId` 按数值取最大**，不能取列表末位
5. **`Signature.xml` 根节点必须有 `ID`** == `Signatures.xml` 的 `Signature@ID`
   （GM/T 0099 表B.1）。缺失 → 福昕直接忽略该签名
6. **签名时间/有效期不能硬编码**：`current_time_tuple` 要 `js_sys::Date::now()` 兜底；
   证书有效期必须从证书 DER 读
7. **命名空间必须统一到 `http://www.ofdspec.org/2016`**，且要**早于任何摘要计算**。
   `sample.ofd` 用私有 `ns.ofd.cn/ofd` → `<Signatures>` 继承私有命名空间 → 福昕找不到
   签名入口。**章外观走宽松本地名匹配，签名入口严格按命名空间**
8. **命名空间不可用裸字符串替换**：`http://www.ofdspec.org` 是 `.../2016/` 的前缀，
   会级联成 `20162016/...`。只改写 `xmlns` 属性**值区间**，一次成型不回扫
9. **`doc_xml_hash` 必须在所有改写 Document.xml 的步骤之后算**（3h/3i/3j 都会改它）
10. **增量签署固有语义**：后续落章必然改 `Document.xml`(MaxUnitID)、`DocumentRes.xml`、
    `Pages/Page_N/Annotation.xml`，所以**前面签名必然失效**。与 PDF 增量签名同理，但
    多枚章场景下首章永远报「已修改」违反用户预期 → 须靠预声明 MaxUnitID + 排除必追加
    文件根治（见待办）

## 待办 / 已知缺口
- ~~【进行中】OFD 多枚章「首章永远无效」~~ **已修（2026-12-24）**：
  ① `MaxUnitID` 改为「一次性预留 + 够用就不动」(`MAX_UNIT_ID_RESERVE=1000`)，
  ID 起点改用 `scan_used_ids()` 扫真实 ID（**不能用 `MaxUnitID` 当起点**，
  那是上界，预留额度会被当成已用）
  ② `References` 排除 `Annotations.xml` / `Pages/**/Annotation.xml` /
  `DocumentRes.xml` 三类「必被追加」文件（`is_always_appended_by_later_seals`）。
  `Res/Seal_*.png` **不排除**（文件名带自己序号，后续落章只新增别的文件）。
  实测：两枚章都✓有效，多章回归 F2 历史失效 3 条 → **0 条**
- **封口签名**（保存时追加）：`Type` 合法取值已查证 —— `GB/T 33190-2016` 表66
  只有 `Seal`（安全签章）/ `Sign`（纯数字签名），封口用 **`Sign`**。连带要修：
  `parse_one_sign` 无 `StampAnnot` 仍返回 `Some` → 会画幽灵章；`verify_ofd_seal_at`
  用 `dirs[seal_idx]` 序号对齐 → 需改按 `StampAnnot@ID` 匹配
- **重叠章命中顺序反了**：`compute_seal_hit` 正序遍历先命中即返回，绘制却是后画的
  在上面 → 重叠区点「上面」那枚实际命中下面那枚（`diag-overlap-hit.mjs` 实测）
- `pdf_verify.rs` 补 SM2 验签分支（P1-2，同样处理 distid/Z）
- 证书仍是 Mock 自签；`esID` 已改 `DianJu`
- 左侧工具轨去「打开文件」+ 移到 Rust 层（待拍板）；黄色警告条文字居中（待确认）
- 默认缩放「适应宽度」：声称完成但**实际未落盘**，`zoomMode` 仍为 `'page'`
- `test/verify-gm.mjs`、`verify-sun-verify.mjs` 缺 fixture 长期失效
- `DocumentEngine::save_to` 仍是空实现 `Ok("1")`
- **等用户人工验证**：`.tmp/for-foxit-one-seal.ofd` 在福昕是否出现「管理数字签名」
- `tools/verify_ofd_sign_xml.py` 只适用单签名产物
- 诊断脚本：`test/diag-two-seal-verify.mjs`（两章分别验证）、
  `test/diag-overlap-hit.mjs`（重叠命中顺序）
