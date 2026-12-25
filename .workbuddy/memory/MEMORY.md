# rust-wasm-seal 项目笔记

版式文档签章引擎（Rust WASM），PDF / OFD 双格式。**本文只留硬约束**，踩坑过程与
验证数字见当日日志，按节名去搜。
「幽灵章」旧有三义：㊀ 幽灵章=AddSeal 成功但嵌入失败的脏状态 · ㊁ **印章跟手**=落章预览
（原「幽灵章」，已改名）· ㊂ 缺 `Type` 被误读成落章而凭空画的章。

## 构建
`wasm-pack build --target web --out-dir pkg --out-name dianju_wasm_seal`（改 `.rs` 必重建）。
**本机原生 Rust 测试不可用**（缺 dlltool）→ 一律 wasm 实测。
初始化顺序不可调换：`pdfium-ready` → 加载 pkg js → `initialize_pdfium_render()`（
`local_wasm_module` 必须是 wasm-bindgen 模块对象）→ 注册字体 → `warmup_crypto()`（**先于**
`init_application()`）。⚠️ `ccall` 调未导出函数会**永久毒化 PDFium**。
`WebAssembly.Table.length` 是属性，`.get/.set/.grow` 才是方法。

## 中文渲染
`preprocess_pdf_for_cjk()` 预嵌入 NotoSansSC 改内容流 **＋** JS 端
`installChineseFontProvider()` 装 `FPDF_SYSFONTINFO` 回调，**两条路都要**。
必须 `set_plain_content()` 去 `/Filter`；ToUnicode 去重按 `unicode_priority()`。

## 国密
SM2 用 RustCrypto `sm2 = "0.13"`，已弃 libsm（`g_table()` 8192 次点乘 wasm 8483ms =
「首次落章卡 8 秒」根因），libsm 仅留 SM3/SM4。`to_bytes()` 是 64B 裸 r‖s，对外契约
**DER SEQUENCE{r,s}**；必须 `RandomizedSigner::try_sign_with_rng`；distid `1234567812345678`。
⚠️ **`sm2_sign` 自带 `SM3(Z_A‖数据)`，绝不能传摘要**；`mock_ec_cert.der` 是 **P-256 不是 SM2**；
**验签必须 OpenSSL，不能自证**。

## PDF 增量签名（不要改回 `Document::save_to()`）
1. `new_document` 只有新对象，Catalog/AcroForm/页/`/Annots` 仍在 `prev_documents`，**读写前
   必须先 clone 进新版本**，否则报 `Catalog获取失败`
2. `/ByteRange` 不能事后 splice 回填 → **多轮重建**，2 轮收敛
3. `signed` 唯一语义是「已写进 raw_data 字节」，构建 PKCS#7 时不能置位
4. 搜对象要 `is_obj_boundary()` + `search_from` 双保险（`"100 0 obj"` 误命中 `"1100 0 obj"`）
5. `SIGNATURE_CONTENTS_SIZE` = **12288（6KB）**

## ✅ 每枚章一次嵌入（α 方案，不要再改）
`index.html` 全文**只有一处** `EmbedSignatures()`（`Window.SelectPoint` 内）：每点左键 → 落
1 枚 → 立刻单独嵌入 = n 枚章 n 个增量版本，`%%EOF` 严格 +1。**不要用自造脚本产物推断产品
行为**，验证走真实入口（真 click 到 `#screen`）。

## ✅ PDF DocMDP 封口 + 尾部追加检测（2026-12-25 已实现）
第一签写认证签名（`/Reference /DocMDP` + **必须同时登记 `Catalog /Perms`**，只写前者
Acrobat 不认），第二签起不写（ISO 要求唯一）。P 默认 **2**（`1` 会让第二个人的章一落就把
第一签判失效）→ 归档件用 `SetDocMdpPerm(1)` 覆盖。
`coverage()` 用**区间并集**而非 max_end（能发现中间挖洞）；`count_revisions()` 数 `%%EOF`。
- ⚠️ **文档级事实不能挂在「当前点开哪一枚」上**：原 `eof_uncovered` 要求
  `is_last_signature` → 点开前面的章时追加完全看不见。主结论改用 `doc_verdict` 四档：
  `appended_denied`/`revision_mismatch`/`appended` → 红；`appended_allowed` → **橙**
  （P≥2 可能授权，但绝不给绿勾）。旧字段只在 `doc_verdict` 为空时兜底
- ⚠️ **改字节伪造 P=1 测不到 DocMDP 路径**：会先破坏第一签摘要 → 在「签名无效」处截获。
  必须用 `SetDocMdpPerm(1)` 合法签出再追加。**旧断言会把 bug 固化成期望**（`coverseof`
  B1 曾断言「非末签不误报」，那正是漏判）
- 验证：`verify-pdf-docmdp.mjs` 26/26（旁证 `coverseof` 21/21、`seal-embed` 16/16）

## ✅ PDF 签署流程基线（`/Info /DianjuBaseline`，2026-12-25 已实现）
解决「两方签完 → 第三方在**别的平台正规盖一枚合规章**」：**所有结构性判据都拦不住**
（合法追加让签名数与 `%%EOF` 同步 +1，`unsigned` 恒 0，`covers_to_eof` 仍 true）。
`src/pdf_baseline.rs`：字段含 `sig_count`/`field_names`/`signer_fps`/`signer_cns`/
`last_sig_sm3`/`created`/`revisions`；签署人身份 = `trust::parse_cert().sha256`。
新 verdict **`post_baseline_sign`** 排最前。UI 文案**必须区分「不是篡改是越权」**
- ⚠️ **写基线自身会在尾部留未覆盖字节**（+403B）→ 不豁免则每份文件立刻假报
  `appended_allowed`。豁免须同时满足 `baseline 存在 && check().ok && unsigned==0`
- ⚠️ **`unsigned` 必须扣 `baseline_incr`**，且 **P=1 判据改为「有增量即违规」**
  （原 `!covers_to_eof && P==1` 漏掉合法追加）。**这三处必须一起改**
- ⚠️ **基线存 `/Info` = 攻击者也能改**。能防「加章不动基线」，**不能防**「加章后删基线
  键」→ 真要抗篡改存服务端/TSA（「锚点存同目录等于没存」的 PDF 翻版）。`compute()` 与
  存储层已分离
- 接口：引擎版 `Set/Get/VerifyAgainst/ClearPdfBaseline`；字节级（不依赖引擎，服务端批量审计）
  `pdf_baseline_compute/write/check` + `pdf_analyze`。验证 `verify-pdf-baseline.mjs` 30/30

## OFD 保存
`Doc_0/Signs/Sign_N/{Signature.xml, Seal.esl, SignedValue.dat}`。
- **两种布局**（扁平 `Pages/Page_1.xml` vs 目录 `Page_1/Content.xml`）→ **只能读
  `Document.xml` 的 `<Page ID BaseLoc>`**，绝不拼 `Page_{i}/Content.xml`
- ⚠️ `Event::Empty` vs `Start`：自闭合元素报 `Empty`，只匹配 Start 会**静默读不到**（章堆 (0,0)）
- ⚠️ ZIP 漏写不能用 `contains()`（判空恒真）→ 用「写入前键集合」差集
- `Seal.esl` 图片是 DER 里嵌裸 PNG，按魔数切（`89 50 4E 47`…IEND+4CRC）
- OFD 分支**不要预生成 PKCS#7**（`ofd_sign` 从不读，只白跑一次 SM2）

## ⚠️ OFD 签名值必须是裸 SES，不能是 PKCS#7
`GM/T 0099` 7.2.2：`Type="Seal"` 时 `SignedValue.dat` **必须**是 `SES_Signature`
（GM/T 0031 V4）。包 PKCS#7 → 福昕左侧无「管理数字签名」。
- `SES_Header@id` 字面量 **`"ES"`**，版本 **4**，时间 `GeneralizedTime`；证书在 `SESeal` 与
  `SES_Signature` 两层各一份且**字节必须相同**；描述文件名固定 **`Signature.xml`**
- **`SESeal` 含 SM2 签名，随机 k 不同 → 签两次字节不同** → `Seal.esl` 与 `TBS_Sign.eseal`
  必须复用同一份（`SesParams.eseal_der_cache`）
- **DER INTEGER 必须最小编码**（X.690 8.3.2）：r/s 定长 32B 高位为 0 留冗余前导零。
  **OpenSSL 严格拒绝、Rust 吞零照过 → 典型「自己全绿、第三方全红」**

## ⚠️ OFD 多枚章
1. `update_ofd_xml` 的 off-by-one：`<Signatures>` 自带 `>`，再 `find('>')` 会越过内容找到结束
   标签 → 报「无法定位 DocRoot」。须 `ofd_xml[op..]`
2. 签名编号**不能 `enumerate()` 从 0 数**（每次独立调用 → 永远 `Sign_0/` 覆盖前一枚）→ 扫已有
   `Signs/Sign_<n>/` 取 max+1；`sign_entries` 必须先装载已有 `Signatures.xml`
3. `Signature.xml` 根 `ID` 必须 == `Signatures@ID`（表B.1）；时间/有效期不能硬编码
4. **命名空间统一到 `http://www.ofdspec.org/2016`**，且**早于任何摘要计算**。私有 ns 会让
   `<Signatures>` 继承 → 章可见但无签名入口。**外观走本地名匹配，签名入口严格按命名空间**。
   不可裸替换（会级联成 `20162016/…`），只改 `xmlns` 属性值区间
5. ID 起点用 `scan_used_ids()` 扫真实 ID（**不能拿 `MaxUnitID` 当起点**，那是上界）
6. **增量签署固有语义**：后续落章改写 `Document.xml`/`DocumentRes.xml`/`Annotation.xml`，
   前面签名的 CheckValue 必然失效。不是 bug，断言须区分「最后一份」与「历史」

## OFD 印章第三方可见性（双体系）
`<StampAnnot>`**只描述位置、无图片字段**；外观必须由 `Pages/Page_N/Annotation.xml` 的
`Type="Stamp"` 注释 + `<Appearance><ImageObject>` 提供，否则自家能显示、福昕看不到（3g~3j）。
四点同时对：① `CTM="w 0 0 h 0 0"`（**不是 w/iw**）② ResourceID 与 DocumentRes ID 同次分配
③ 解析器处理 `Event::Empty` ④ `<CommonData>` 挂 DocumentRes 引用 + 补 `MaxUnitID`

## ⚠️ OFD 封口签名（`Type="Sign"`）
保存时追加一条全包签名。**封口无法自证存在**：删 `Sign_2/` + `Signatures.xml` 一行后剩余落章
签名**实测全部自洽** → 必须两层（`check_closure` + `SAVE_ANCHOR`）。
- 封口**必须无 `StampAnnot`/`<ofd:Seal>`/`Seal.esl`**，否则解析端当落章 → ㊂；
  `parse_one_sign` 返 `ParsedSign::{Seal,NonVisual,Broken}`，无 `StampAnnot` 返 `NonVisual`
- `References` **覆盖全包**，排除 `Signs/**` 与 `OFD.xml`；**必须在落章嵌入之后**执行
- 验签**必须用 `raw_data`**，不能用 `original_data`（里面压根没有 `Sign_N`）。
  **`closure_failed` 必须压过「本章签名有效」的绿勾**
- ⚠️ 锚点**存同目录等于没存** → 前端只 console + 挂 `window.__lastOfdAnchor`

## 三条渲染硬约束
- **OFD 两条画章路径必须共用 `RenderEngine::draw_seal_image()`**（`render_seal_ofd()` 曾不读
  `seal_image` 只画红圈+名+绿勾）；`putImageData` **不做** alpha 混合，`drawImage` 才做
- **印章变实心红矩形+绿勾**：PNG 解析**不做反滤波**且**丢 alpha**、失败静默兜底纯红图 →
  只留一份 `decode_png_to_rgba`、有透明写 `/SMask`、失败 **return Err**。
  **静默兜底比直接报错危险得多；不要维护两份同功能解析器**
- **多页页间距**：`#screen::before` 画「一整张白纸」把缝隙涂白 → 多页加 `pages-multi` 禁伪
  元素 + 每页独立 `box-shadow`。**必须断言缝隙像素颜色**；定位用 `getBoundingClientRect()`，
  **不要用 `offsetTop + scrollTop`**（实测偏 97px）

## 落章交互（连续落章 / 守卫 / 只读态）
- `select_point()` 挂**常驻** click（不 once），结束靠 `contextmenu`；退出**两路都清**；
  **Esc 只在 `index.html` 一处处理**；嵌入失败/被拒才 `cancelPick()`，成功保持 `selecting`
- **已嵌入 → 禁撤销/删除**：判据收窄为「只判目标这一枚」
- **🔒 幽灵章㊀（A+C 已修）**：`AddSeal` 成功 → 章已画出 → `EmbedSignatures()` 抛错 → catch
  只 toast **不回滚** → `signed` 停 false → 前后端守卫**全放行**。C `validate_seal_image()` 在
  `SetCurrentSealInfo` 前调；A `rollback_unembedded_seals()` + 清 undo/redo 双栈
- 只读态判据 `DocState.builtin_seal_count`；`Boundary` 单位 **mm**（`MM_TO_PT=2.834645669`）。
  四层拦截：`btnSign.disabled` → `openSealModal()` → `confirmSeal()` → `AddSeal` 返 **-2**。
  **单向 disable 必须有对应 enable 且纳入 sync**

## 印章跟手（㊁，2026-12-25，原「幽灵章」）
`select_point()` 的 eval 建 `<img id="sealFollow" class="seal-follow">`，`opacity:.7` 跟鼠标。
**逻辑全在 Rust**，前端只 8 行 CSS。
- 放 Rust **不为性能**（WASM 改 DOM 同样走 eval，与纯 JS 同速），为**防偏**：`SEAL_W/H` 单一
  来源、夹取规则同源、生命周期绑死 `select_point`/`exit_select_point`
- `seal.rs` 模块级 `SEAL_W/H`（**120.0 pt**）+ `compute_seal_rect()`。JS 侧内联同一套
  clamp，参数全由 Rust 注入；用 `__SEAL_W__` 占位符 `.replace()`，**不用 `format!`**
- ⚠️ **`elementFromPoint` 命中不到 canvas**（命中 `#emptyState`/`.page-flag` → 章不显示，加
  `closest()` 兜底治不好）→ 改用 canvas 的 `offsetLeft/Top/Width/Height` **纯数学命中**：
  布局缓存值，**读它不触发强制布局**（`getBoundingClientRect` 会，68 页下会拖成幻灯片）
- mousemove 走 rAF 合并 + `translate3d`；`resize` 置空缓存；`confirmSeal()`/`cancelPick()`
  一行未改，清理全在 `exit_select_point`
- ⚠️ 顺带修：`__wasm_current_page` 在落章模式下被 `if (S.selecting) return` 跳过同步 → 章落到
  第 1 页左上角；改为命中 canvas 时写回真实页码
- 验证：`verify-seal-follow.mjs` 28/28；`diag-follow-match.mjs` 预览 vs 真实落章 **≤0.5px**
  —— **这条是功能成立的唯一硬指标**

## ✅ PDF 验签算法分派（2026-12-25 已修）
⚠️ **曾误记「SM2 分支未实现」——那是错的**，SM2 早就通了。真问题是**分派维度**：
原按**摘要**选验签器（SHA1/SHA256→RSA，SM3→SM2），导致 **EC(P-256)+SHA256 被送进
`verify_rsa`** → 解析失败 → 报「签名无效」（实为不支持 ECDSA，**方向性误判**）。
- 改 `enum SigAlg {Rsa,Sm2,Ecdsa,Unknown}` + `classify_sig_alg()`，**按
  `signatureAlgorithm` 分派**；不认识的一律 `signature_checked=false`（→「未知」而非
  「无效」）
- `sm2_point_from_spki()` **必须校验曲线 OID == sm2p256v1**：SM2 与 P-256 点长度相同
  （都 65B），只看长度会让 P-256 公钥静默去验 SM2 签名
- `extract_content()` 补 `o1 == 0` + `b1 <= a2`（防"文件头没人签"）；**但绝不要求
  `o2+l2 == len`** —— 它验的可能是非末签
- 验证：`verify-pdf-sm2.mjs` **18/18**（关键：断言「篡改后必报无效」，证明算法真在算）

## 保存入口（2026-12-25，下拉已删）
**格式由文档类型自动决定，不给用户选。** `#btnSave` 单击 → `saveCurrent()` →
`detectDocFmt(p)`（`GetDocType()` 唯一判据，失败按后缀兜底）。按钮文案由
`syncSaveButtonLabel()` 写成「保存 PDF」/「保存 OFD」。
- ⚠️ **删下拉前有个真 bug 被它掩盖**：`btnSave` 回调硬编码 `saveAs('pdf')`，OFD 文档点
  保存必撞格式守卫报错，用户只能绕去下拉。下拉是「绕过 bug 的补丁」，不是多余功能
- ⚠️ 格式判据**只有一个出口**（`detectDocFmt`）：保存动作与按钮文案都用它。各处自算一遍
  就会出现「按钮写 PDF、存下去是 OFD」。文案只改**文本节点**，`innerHTML` 会重建 `<svg>`

## 待办 / 已知缺口
- **ECDSA（P-256 等）无实现**：`SigAlg::Ecdsa` 只置 `signature_checked=false`，
  报「暂不支持」。若客户有 ECDSA 证书需求，需加 `p256` + `ecdsa` 依赖
- **重叠章命中顺序反了**：`compute_seal_hit` 正序先命中即返回，绘制却后画在上（未修）
- 证书仍 Mock 自签；「适应宽度」未落盘（`zoomMode` 仍 `'page'`）；`save_to` 仍空实现
- 待人工验证：`.tmp/for-foxit-one-seal.ofd` 在福昕是否出现「管理数字签名」
