# rust-wasm-seal 项目笔记

点聚版式文档签章引擎（Rust WASM），PDF / OFD 双格式。
`engine.rs` `render.rs` `seal.rs` `sign.rs` `ofd_sign.rs` `ofd_seals.rs` `ofd_verify.rs`
`pdf_verify.rs` `ses.rs` `pkcs7.rs` `crypto.rs`

> 踩坑过程见当日日志；本文只留改代码前的硬约束。

## 构建 / 初始化（顺序不可调换）
`wasm-pack build --target web --out-dir pkg --out-name dianju_wasm_seal`（验证用
`--target nodejs --out-dir pkg_node`）。全量 ~7min，增量 ~1min；改 `.rs` 必须重建 pkg。
静态服务 `python -m http.server 8123 --bind 127.0.0.1`。
- ⚠️ **本机原生 Rust 测试不可用**（缺 dlltool）→ 一律 `--target nodejs` / wasm 实测
- 初始化：`pdfium-ready` → 加载 pkg js → `initialize_pdfium_render()`（`local_wasm_module`
  必须是 **wasm-bindgen 模块对象**）→ 注册中文字体 → `warmup_crypto()`（**先于**
  `init_application()`）

## 中文渲染 / PDFium
Rust 端 `preprocess_pdf_for_cjk()` 预嵌入 NotoSansSC 并改内容流字符码 + JS 端
`installChineseFontProvider()` 装 `FPDF_SYSFONTINFO` 回调（**两条路都要**）。
- `set_plain_content()` 去 `/Filter`；ToUnicode 去重按 `unicode_priority()`（U+2F00 与
  U+4E00 可同 CID）
- WebAssembly.Table 的 `.length` 是**属性**，`.get/.set/.grow` 才是方法
- ⚠️ **`ccall` 调未导出函数会永久毒化 PDFium**（只导出 `_FPDF_SetSystemFontInfo`）

## 国密（SM2/SM3/SM4）
**SM2 用 RustCrypto `sm2 = "0.13"`**，已弃 libsm（`g_table()` 8192 次点乘 wasm 实测
**8483ms** = 「首次落章卡 8 秒」根因）。libsm 仅留 SM3/SM4；RSA 仍假实现。
- `to_bytes()` 是 64B 裸 r‖s，对外契约 **DER SEQUENCE{r,s}**（`crypto.rs` 转）
- 必须 `RandomizedSigner::try_sign_with_rng(&mut OsRng, data)`；distid `"1234567812345678"`
- ⚠️ **`mock_data/mock_ec_cert.der` 是 P-256 + ecdsa-with-SHA256，不是 SM2！**
- **`sm2_sign(数据)` 内部自带 `SM3(Z_A||数据)`，绝不能传摘要**（RSA PKCS#1 v1.5 相反）
- **验签必须用外部工具（OpenSSL）不能自证**（自证被同一 bug 双向抵消）；PKCS#7 算签名
  时 signedAttrs tag 从 0xA0 换 0x31（RFC 5652 §5.4）

## PDF 签名增量更新（**不要改回 `Document::save_to()`**）
1. `new_document` 只有新对象；Catalog/AcroForm/页/`/Annots` 仍在 `prev_documents`，
   **读写前必须先 clone 进新版本**，否则报 `Catalog获取失败`
2. `/ByteRange` **不能事后 splice 回填** → **多轮重建**，2 轮收敛
3. `signed` 唯一语义是「已写进 raw_data 字节」；构建 PKCS#7 时**不能**置位（否则嵌入按
   `!signed` 挑章会一枚不剩）
4. 搜对象要 `is_obj_boundary()`+`search_from` 双保险（`"100 0 obj"` 误命中 `"1100 …"`）
5. `SIGNATURE_CONTENTS_SIZE` = **12288**（6KB）；实测 PDF 1570B / OFD 2738B

## ✅ 每枚章一次嵌入（α 方案，不要再改）
`index.html` 全文**只有一处** `EmbedSignatures()`（`Window.SelectPoint` 内）：每点左键 →
落 1 枚 → 立刻单独嵌入 = **n 枚章 n 个增量版本**，`%%EOF` 严格 +1。
- **教训：不要用自造脚本产物推断产品行为**，验证走真实入口（真 click 到 `#screen`）；
  判有效须重算摘要比 PKCS#7 `messageDigest`（OID 后**直接是 SET(0x31)**）

## ⚠️ PDF 验签缺口（2026-12-25 核实，尚未修）
`pdf_verify.rs` 只做 4 项：ByteRange 摘要 / messageDigest / RSA 验签 / 证书有效期。
**无任何文档级判断** → 别人拿我方产物追加盖章，我方验签**静默报「有效」**。
- `extract_content()` 只查 `o1+l1<=len && o2+l2<=len`（边界内），
  **不查 `o2+l2 == pdf.len()`** → 尾部追加视而不见
- `VerifyOutcome` 无 `signature_count` / `covers_to_eof` / `trailing_len` / `doc_mdp_perm`
- `engine.rs:1120` 传 `seal.byte_range` + `seal.pkcs7`，单签名视角，无全量 `data` 上下文
- 全库搜 `DocMDP` / `/Perms` **0 命中** → 落章时没写认证签名，PDF 侧根本没有「封口」
- 要补参照 OFD 的 `check_closure` 三件套：`sig_count` / `br[2]+br[3]==len` / DocMDP `/P 1`

## OFD 保存
写 `Doc_0/Signs/Sign_N/{Signature.xml, Seal.esl, SignedValue.dat}`。**两种布局都要支持**：
扁平 `Pages/Page_1.xml`（sample.ofd）vs 目录 `Pages/Page_1/Content.xml`（loan.ofd）。
**唯一可靠做法读 `Document.xml` 的 `<Page ID BaseLoc>`**，绝不拼 `Page_{i}/Content.xml`。
- ① `OFD.xml` 命名空间跟随原文件 ② `PageRef` 填**真实 PageID**（1 起）③ 页摘要路径错时
  不能静默写空串 ④ ZIP 漏写用「写入前键集合」差集（`contains()` 恒真）⑤ `pt→mm` 用
  `25.4/72.0` ⑥ 前端用 `p.GetDocType()`
- ⚠️ **`Event::Empty` vs `Event::Start`**：自闭合元素报 `Empty`，只匹配 Start 会
  **静默读不到**（表现章堆 (0,0)），必须双匹配
- `Seal.esl` 图片是 **DER 里嵌裸 PNG** → 按魔数切（`89 50 4E 47`…IEND）
- OFD 分支**不要预生成 PKCS#7**（无人读）；只有 PDF 才预生成

## 连续落章 + 守卫 + 只读态
- `select_point()` 挂**常驻** click 监听（不 once），结束靠 `contextmenu`；退出两路都清；
  **Esc 只在 `index.html` 处理**；嵌入失败/被拒才 `cancelPick()`
- **已嵌入 → 禁撤销/删除**：判据收窄为「只判目标这一枚」
- **🔒 幽灵章（A+C 已修）**：`AddSeal` 成功→章已画出→`EmbedSignatures()` 抛错→catch 只
  toast 不回滚→`signed` 停 false→守卫全放行。C（源头）`validate_seal_image()` 在
  `SetCurrentSealInfo` 前调；A（兜底）`rollback_unembedded_seals()` + 清双栈
- 只读态判据 `DocState.builtin_seal_count`；`Boundary` 单位 **mm**（`MM_TO_PT=2.8346…`）。
  四层拦截：`btnSign.disabled`→`openSealModal()`→`confirmSeal()`→`AddSeal` 返 **-2**；
  **单向 disable 必须有对应 enable 且纳入 sync**

## 三条渲染硬约束
- **OFD 两条画章路径必须共用 `RenderEngine::draw_seal_image(...)`**（`render_seal_ofd()` 曾
  不读 `seal_image` 只画红圈+名+绿勾）；`putImageData` 不做 alpha 混合，`drawImage` 才做
- **印章变实心红矩形+绿勾**：PNG 解析**不做反滤波**且**丢 alpha**、失败静默兜底纯红图 →
  只留一份 `decode_png_to_rgba`、有透明写 `/SMask`、失败 **return Err**
- **多页页间距**：`#screen::before` 画「一整张白纸」把缝隙涂白 → 多页加 `pages-multi` 禁
  伪元素 + 每页独立 `box-shadow`。**断言缝隙像素**；定位用 `getBoundingClientRect()`

## OFD 印章第三方可见性（双体系）
`<StampAnnot>`（表69）**只描述位置、无图片字段**；外观必须由
`Pages/Page_N/Annotation.xml` 的 `Type="Stamp"` 注释 + `<Appearance><ImageObject>` 提供，
否则自家能显示、福昕看不到。见 `ofd_sign.rs` 3g~3j。四点同时对：
① `CTM="w 0 0 h 0 0"`（不是 w/iw）② ResourceID 与 DocumentRes ID 同次分配
③ 解析器处理 `Event::Empty` ④ `<CommonData>` 挂 DocumentRes 引用 + 补 MaxUnitID

## ⚠️ OFD 签名值必须是裸 SES，不能是 PKCS#7
`GM/T 0099-2020` 7.2.2：`Type="Seal"` 时 `SignedValue.dat` **必须**是 `SES_Signature`
（`GB/T 38540-2020` / GM/T 0031 V4），不能是 PKCS#7（否则福昕左侧不出现「管理数字签名」）。
- `SES_Header@id` 是字面量 **`"ES"`**，版本 **4**，时间 `GeneralizedTime`(14位+Z)
- 证书在 `SESeal` 层与 `SES_Signature` 层各一份且**字节必须相同**；`propertyInfo` 指向本
  签名的 **`Signature.xml`**（GB/T 33190 表1 固定名），不是 `Sign_N.xml`
- **`SESeal` 含 SM2 签名，随机 k 不同 → 签两次字节不同** → `Seal.esl` 与 `TBS_Sign.eseal`
  必须复用同一份字节（`SesParams.eseal_der_cache`）
- **DER INTEGER 必须最小编码**（X.690 8.3.2）：r/s 定长 32B 高位为 0 会留冗余前导零。
  **OpenSSL 严格拒绝、Rust 侧吞零照过 → 典型「自己全绿、第三方全红」**
- **验第三方产物必须用 `sm2_verify_with_pubkey`**（内嵌证书抠 65B SEC1 点）

## ⚠️ OFD 多枚章
1. **`update_ofd_xml` 曾有致命 off-by-one**：`<Signatures>` 自带 `>`，`op+tok.len()` 后再
   `find('>')` 会越过内容找到结束标签 → 必报「无法定位 DocRoot」。已改 `ofd_xml[op..]`
2. **签名编号不能 `enumerate()` 从 0 数**（每次独立调用永远 `Sign_0/` 覆盖前一枚）→ 扫已有
   `Signs/Sign_<n>/` 取 max+1；**`sign_entries` 必须先装载已有 `Signatures.xml`**；
   **`MaxSignId` 按 `s<数字>` 数值取最大**，不能取列表末位
3. **`Signature.xml` 根节点 `ID`** 必须 == `Signatures.xml` 的 `Signature@ID`
   （GM/T 0099 表B.1）。缺失 → 福昕直接忽略该签名
4. **签名时间/有效期不能硬编码**：`current_time_tuple` 要 `js_sys::Date::now()` 兜底
5. **命名空间统一到 `http://www.ofdspec.org/2016`**，且**早于任何摘要计算**。私有 ns
   会让 `<Signatures>` 继承 → 福昕找不到入口 → 章可见但「管理数字签名」不出现。
   **外观走宽松本地名匹配，签名入口严格按命名空间**。不可裸替换（会级联成
   `20162016/…`），只改 `xmlns` 属性**值区间**
6. **`doc_xml_hash` 必须在所有改写 Document.xml 的步骤之后算**
7. **首章无效已根治**：`MaxUnitID` 用「一次性预留 1000 + 够用不动」，ID 起点用
   `scan_used_ids()` 扫真实 ID（**不能拿 `MaxUnitID` 当起点**，那是上界）

## ✅ OFD 封口签名 + 双层防线（2026-12-24/25）
落章签名按 18.1 排除三类必追加文件，代价是「挪章」查不出。保存是最后改动点 → 追加一条
**`Type="Sign"`** 全包签名。**但封口无法自证存在**：删掉 `Sign_2/` + `Signatures.xml` 一行
后，剩余落章签名**实测全部自洽** → 防线必须两层。
验签**必须用 `raw_data`（签署后字节）**，不能用 `original_data`（PDF ByteRange 的"预处理
前快照"，里面压根没有 `Sign_N`）。

**写封口**
- `Type` 只有 `Seal`/`Sign`（表66）；**必须无 `StampAnnot`/`<ofd:Seal>`/`Seal.esl`**，
  否则解析端读成章 → **幽灵章**，源头+解析端两层都要守
- `parse_signatures_list` **必须读回 `Type`**；`parse_one_sign` 返
  `ParsedSign::{Seal,NonVisual,Broken}`，**无 `StampAnnot` 返 `NonVisual`**；
  `verify_ofd_seal_at` 用 `list_visual_sign_dirs` 而非 `list_sign_dirs`
- `References` **覆盖全包**（含落章排除的三类），排除 `Signs/**` 与 `OFD.xml`；
  **必须在落章嵌入之后**执行；失败**必须向上抛错**不能静默

**层 1 验证端检查末位**（`check_closure`）
- 判据用 **`MaxSignId` 指向那条**，不是「列表末位」
- `OfdVerifyOutcome` 加 8 字段；`verify_ofd_signature` 拆 `verify_one` 防递归，再对封口
  目录**补跑一次完整验签**
- **只提示不判失效**（标准未要求必须有封口，判失效会误伤历史产物）
- **`closure_failed` 必须压过「本章签名有效」的绿勾** → 降级为红色**「文档已被修改」**

**层 2 外部锚定**
- 三指纹：`sign_set_sm3`（按 ID 排序拼 `id\ttype\tbaseloc\n`）、`package_sm3`（整包 ZIP）、
  `max_sign_id`/`sign_count`
- `seal_ofd_on_save_with_anchor` 一步返回字节+锚点；**锚点须在 `pack_zip` 之后算**
- `save_to` 契约是 `"1"` 不能改 → 锚点走 `SAVE_ANCHOR` thread_local，配
  `get_save_anchor()`/`verify_against_anchor(json)`/`get_closure_status()`
- ⚠️ `package_sm3` 对合法重存极敏感（改 ZIP 时间戳就变），只答「是不是我签的那份」
- ⚠️ **锚点可信度取决于存放位置**，存同目录等于没存 → 前端只 console + 挂
  `window.__lastOfdAnchor`，**不自动下载 json**
- 验证：`verify-ofd-closure-sign.mjs` **37/37**、`-detect.mjs` **8/8**

## 待办 / 已知缺口
- **PDF 追加检测缺失**（见上「PDF 验签缺口」节，优先级最高）
- `pdf_verify.rs` 补 SM2 验签分支（P1-2）：`verify_rsa()` 只有 `OID_SHA1`/`OID_SHA256`
  两个分支，`OID_SM3` 已定义但落 `else { false }` **静默返回 false**
- **重叠章命中顺序反了**：`compute_seal_hit` 正序先命中即返回，绘制却后画在上 → 重叠区
  点「上面」那枚命中下面那枚（`diag-overlap-hit.mjs` 实测，未修）
- 证书仍 Mock 自签；默认缩放「适应宽度」实际未落盘（`zoomMode` 仍 `'page'`）；
  `DocumentEngine::save_to` 仍空实现
