/**
 * ofd_plugin.js — JS 桥接层 (兼容原 OFD_Plugin API)
 *
 * 将 Rust WASM 引擎暴露的 API 包装为与原 OFD_Plugin 兼容的接口，
 * 使现有 Vue 组件无需修改即可使用重构后的 WASM 引擎。
 *
 * 使用方法：
 *   在 HTML 中先引入 WASM 产物，再引入此文件：
 *   <script type="module">
 *     import init, { init_application, load_file, ... } from './pkg/dianju_wasm_seal.js';
 *     await init();
 *     window.OFD_Plugin = createOFDPlugin();
 *   </script>
 */

/**
 * 创建 OFD_Plugin 兼容对象
 */
function createOFDPlugin(wasmModule) {
  const mod = wasmModule;

  // ============================================================
  // 引擎初始化
  // ============================================================

  /**
   * 初始化应用程序
   * @param {string} spinnerId - 加载指示器元素 ID
   * @param {string} screenId - 画布容器元素 ID
   * @param {string} statusId - 状态显示元素 ID
   */
  function _InitApplication(spinnerId, screenId, statusId) {
    return mod.init_application(spinnerId, screenId, statusId);
  }

  /**
   * 注册初始化完成回调
   * @param {Function} callback
   */
  function _IniCtrlReadytCallback(callback) {
    mod.ini_ctrl_ready_callback(callback);
  }

  /**
   * 销毁引擎实例
   */
  async function _DestroyApplication() {
    return mod.destroy_application();
  }

  // ============================================================
  // 事件监听
  // ============================================================

  /**
   * 注册事件监听器
   * @param {string} eventName - 事件名 (tool_selectpoint, pageindex)
   * @param {string} jsFuncName - JS 全局函数名
   * @param {boolean} async - 是否异步
   */
  function registListener(eventName, jsFuncName, async) {
    return mod.regist_listener(eventName, jsFuncName, async);
  }

  // ============================================================
  // 文档操作
  // ============================================================

  /**
   * 加载文件
   * 支持多种调用方式:
   *   1. LoadFile(file)            — 传入浏览器 File 对象
   *   2. LoadFile(data, fileName)  — 传入已读取的 Uint8Array + 文件名
   */
  async function LoadFile(fileOrData, fileName) {
    let data;
    let name;

    if (fileName !== undefined && typeof fileName === 'string' && fileName.length > 0) {
      // 调用方式 2: LoadFile(data, fileName)
      data = fileOrData instanceof Uint8Array ? fileOrData : new Uint8Array(fileOrData);
      name = fileName;
    } else if (fileOrData instanceof ArrayBuffer) {
      // 调用方式 1: LoadFile(arrayBuffer)
      data = new Uint8Array(fileOrData);
      name = 'document.pdf';
    } else if (fileOrData instanceof Uint8Array) {
      // 调用方式 1: LoadFile(uint8Array)
      data = fileOrData;
      name = 'document.pdf';
    } else if (fileOrData && fileOrData.arrayBuffer) {
      // 调用方式 1: LoadFile(File对象)
      name = fileOrData.name || 'document.pdf';
      const buf = await fileOrData.arrayBuffer();
      data = new Uint8Array(buf);
    } else {
      throw new Error('LoadFile: 不支持的文件类型');
    }

    console.log('[LoadFile] fileName=' + name + ' dataLen=' + data.length);
    return mod.load_file(data, name);
  }

  async function IsOpened() {
    return mod.is_opened();
  }

  async function GetPageCount() {
    return mod.get_page_count();
  }

  async function GetPageWidth(pageIndex) {
    return mod.get_page_width(pageIndex);
  }

  async function GetPageHeight(pageIndex) {
    return mod.get_page_height(pageIndex);
  }

  async function GetDocType() {
    return mod.get_doc_type();
  }

  async function GetCurrFileSize() {
    return mod.get_curr_file_size();
  }

  async function getFileMd5Value(param) {
    return mod.get_file_md5_value(param);
  }

  async function getDocProperty(key) {
    return mod.get_doc_property(key);
  }

  async function SetDocProperty(key, value) {
    return mod.set_doc_property(key, value);
  }

  async function SaveTo(fileName, format, flags) {
    return mod.save_to(fileName, format, flags);
  }

  /**
   * 取最近一次保存产生的锚点（JSON 字符串）
   *
   * ## 业务侧必须做的事
   *
   * 保存 OFD 后立刻取这份锚点，**存到文档之外**（数据库 / 邮件 / 时间戳
   * 服务）。它是唯一能发现「封口签名被整条剥离」的手段 —— 签名无法自证
   * 存在过，只有外部记录能。
   *
   * 返回形如：
   * ```json
   * {"version":1,"sign_set_sm3":"…","package_sm3":"…","max_sign_id":"s2",
   *  "sign_count":3,"closure_count":1,"closure_id":"s2","created_at":"…"}
   * ```
   * 未保存过 OFD 时返回 `{"error":"…"}`。
   */
  function GetSaveAnchor() {
    return mod.get_save_anchor();
  }

  /**
   * 用外部锚点校验当前文档
   * @param {string} anchorJson - 签发时 GetSaveAnchor() 的原文
   * @returns {{ok:boolean, mismatches:string[], note:string, actual:object}}
   */
  function VerifyAgainstAnchor(anchorJson) {
    try {
      return JSON.parse(mod.verify_against_anchor(anchorJson));
    } catch (e) {
      return { ok: false, mismatches: ['parse'], note: '锚点结果解析失败: ' + e };
    }
  }

  /**
   * 只查「有没有封口签名」（轻量，不验 SM2）
   * @returns {{applicable:boolean, present?:boolean, id?:string,
   *            total_signatures?:number, closure_sign_count?:number, note?:string}}
   */
  function GetClosureStatus() {
    try {
      return JSON.parse(mod.get_closure_status());
    } catch (e) {
      return { applicable: false, note: '封口状态读取失败: ' + e };
    }
  }

  // ============================================================
  // SES 签章 API (新增)
  // ============================================================

  function SetCurrentSealInfo(sealName, sealImageBase64, signerName, algorithm) {
    return mod.set_current_seal_info(sealName, sealImageBase64, signerName, algorithm);
  }

  async function GetDocumentData() {
    return mod.get_document_data();
  }

  function SetSignConfig(algorithm, isSm2Seal, signMode, fileFormat) {
    return mod.set_sign_config(algorithm, isSm2Seal, signMode, fileFormat);
  }

  /**
   * 设置第一枚章写入的 DocMDP 认证签名权限级别。
   *   0 / 未传 → 恢复默认 2（允许填表单与继续签名，适配多方连续落章）
   *   1        → 归档件，禁止任何后续修改
   *   2 / 3    → 允许填表单加签（3 再加批注）
   */
  function SetDocMdpPerm(perm) {
    return mod.set_doc_mdp_perm(perm);
  }

  /** 读取当前生效的 DocMDP 权限级别 */
  function GetDocMdpPerm() {
    return mod.get_doc_mdp_perm();
  }

  async function EmbedSignatures() {
    return mod.embed_signatures();
  }

  /** 回滚所有未嵌入的章（嵌入失败时用），返回被回滚的章数 */
  function RollbackUnembeddedSeals() {
    return mod.rollback_unembedded_seals();
  }

  /**
   * 落章前预校验印章图片（base64 PNG）。
   * 解码不过会抛异常 —— 调用方据此拒绝落章，避免产生"界面上有、文件里没有"的幽灵章。
   */
  function ValidateSealImage(sealImageBase64) {
    return mod.validate_seal_image(sealImageBase64);
  }

  /** 预热加密模块（SM2 密钥/预计算表），应在引擎初始化早期调用一次 */
  function WarmupCrypto() {
    return mod.warmup_crypto();
  }

  async function GetSesInfo() {
    return mod.get_ses_info();
  }

  function BuildSesSeal(sealName, sealImageBase64, algorithm) {
    return mod.build_ses_seal(sealName, sealImageBase64, algorithm);
  }

  async function CloseDoc(flags) {
    return mod.close_doc(flags);
  }

  async function getSignaturesCount(sealType) {
    return mod.get_signatures_count(sealType);
  }

  async function GetSealInfoJson() {
    return mod.get_seal_info_json();
  }

  /**
   * 签章命中测试（同步）
   * @param {number} page - 页码（从0开始）
   * @param {number} canvasW - canvas CSS 显示宽度
   * @param {number} canvasH - canvas CSS 显示高度
   * @param {number} x - 点击 x 坐标（相对 canvas 左上角，CSS 像素）
   * @param {number} y - 点击 y 坐标（相对 canvas 左上角，CSS 像素）
   * @returns {string|null} 命中签章 JSON（含 css_x/css_y/css_w/css_h），未命中返回 null
   */
  function HitTestSeal(page, canvasW, canvasH, x, y) {
    return mod.hit_test_seal(page, canvasW, canvasH, x, y);
  }

  /**
   * 选中命中的签章（引擎内命中测试 + 设置选中态 + 重绘，选中框由渲染层画进 canvas）
   * @returns {string|null} 命中签章 JSON，未命中返回 null
   */
  function SelectSealAt(page, canvasW, canvasH, x, y) {
    return mod.select_seal_at(page, canvasW, canvasH, x, y);
  }

  /** 清除签章选中并重绘 */
  function ClearSealSelection() {
    return mod.clear_seal_selection();
  }

  /** 右键签章：引擎命中/选中并在 Rust 层弹出"验证/属性"菜单，命中返回 true */
  function ShowSealContextMenu(page, canvasW, canvasH, x, y, clientX, clientY) {
    return mod.show_seal_context_menu(page, canvasW, canvasH, x, y, clientX, clientY);
  }

  /** 隐藏签章右键菜单 */
  function HideSealContextMenu() {
    return mod.hide_seal_context_menu();
  }

  /** 添加信任锚（Base64 DER 或 PEM；支持 CA 根或指定叶子证书） */
  function AddTrustAnchor(b64OrPem) {
    return mod.add_trust_anchor(b64OrPem);
  }

  /** 清空信任锚 */
  function ClearTrustAnchors() {
    return mod.clear_trust_anchors();
  }

  /** 列出信任锚（JSON） */
  function ListTrustAnchors() {
    return mod.list_trust_anchors();
  }

  async function GetNextNote(nodeType, index, param) {
    return mod.get_next_note(nodeType, index, param);
  }

  async function DeleteNote(noteId) {
    return mod.delete_note(noteId);
  }

  // 按印章 id 删除（右键菜单「删除印章」用过，下标会错位时更可靠）
  async function DeleteSealById(id) {
    return mod.delete_seal_by_id(id);
  }

  // 文档自带的签章数量（>0 表示已签文件，只读）
  function GetBuiltinSealCount() {
    return mod.get_builtin_seal_count();
  }

  // ============================================================
  // 印章操作
  // ============================================================

  async function GetCreateSeal(imageData, sealType, code, name, company, width, height) {
    return mod.get_create_seal(imageData, sealType, code, name, company, width, height);
  }

  async function AddSeal(cPages, reserved, mode) {
    return mod.add_seal(cPages, reserved, mode);
  }

  /**
   * 设置落章光标
   * @param {string} sealImage - base64 印章图像
   */
  async function SelectPoint(sealImage) {
    return mod.select_point(sealImage);
  }

  function CloseSelectPoint() {
    return mod.exit_select_point();
  }

  async function GetCurrentPage() {
    return mod.get_current_page();
  }

  async function getLastSeal() {
    return mod.get_last_seal();
  }

  // ============================================================
  // 签名操作
  // ============================================================

  async function GetSignSHAData() {
    return mod.get_sign_sha_data();
  }

  async function GetValueEx(key, lType, reserved1, reserved2, reserved3) {
    return mod.get_value_ex(key, lType, reserved1, reserved2, reserved3);
  }

  async function SetValueEx(key, lType, reserved, signdata) {
    return mod.set_value_ex(key, lType, reserved, signdata);
  }

  async function GetReValue() {
    return mod.get_re_value();
  }

  async function GetErrorString(code) {
    return mod.get_error_string(code);
  }

  async function reploadDocData(action) {
    return mod.repload_doc_data(action);
  }

  // ============================================================
  // 全局配置
  // ============================================================

  async function SetValue(key, value) {
    return mod.set_value(key, value);
  }

  async function GetValue(key) {
    return mod.get_value(key);
  }

  async function SetSealMode(mode) {
    return mod.set_seal_mode(mode);
  }

  async function setSingleMode(enabled) {
    return mod.set_single_mode(enabled);
  }

  // ============================================================
  // UKey 操作
  // ============================================================

  async function GetUkeyInfo(param) {
    return mod.get_ukey_info(param);
  }

  async function VerifyPin(pinCode) {
    return mod.verify_pin(pinCode);
  }

  async function GetSealListJson() {
    return mod.get_seal_list_json();
  }

  async function GetSealImage(devId, sealId) {
    return mod.get_seal_image(devId, sealId);
  }

  async function GetSealData(devId, sealId) {
    return mod.get_seal_data(devId, sealId);
  }

  async function SignData(data, pinCode) {
    return mod.sign_data(data, pinCode);
  }

  // ============================================================
  // 渲染与交互
  // ============================================================

  async function SetPageMode(mode, param) {
    return mod.set_page_mode(mode, param);
  }

  /**
   * 惰性渲染：补画当前可视区附近的页面。
   *
   * 打开文档时只为可视页渲染位图，其余页只留占位 canvas 撑出滚动高度。
   * 滚动 / 翻页 / 缩放后由前端调用本函数补画。
   * 返回本次实际渲染的页数（0 = 可视区已画完）。
   */
  async function RenderVisiblePages() {
    if (typeof mod.render_visible_pages !== 'function') return 0;
    return mod.render_visible_pages();
  }

  async function SetCurrPage(page) {
    return mod.set_curr_page(page);
  }

  async function GetCurrAction() {
    return mod.get_curr_action();
  }

  async function SetCurrAction(action) {
    return mod.set_curr_action(action);
  }

  async function performClick(action) {
    return mod.perform_click(action);
  }

  async function ShowDialog(mode, title, defaultPath, filter) {
    return mod.show_dialog(mode, title, defaultPath, filter);
  }

  function ClosePopupMenu() {
    return mod.close_popup_menu();
  }

  async function SearchText(text, flags, options) {
    return mod.search_text(text, flags, options);
  }

  /** 打开"查找"弹框（弹框/输入框/全部标记/上一个/下一个 均由 Rust 层实现） */
  function ShowSearchDialog() {
    return mod.show_search_dialog();
  }

  function SetJSEnv(env) {
    return mod.set_js_env(env);
  }

  function SetShowToolBar(show) {
    return mod.set_show_tool_bar(show);
  }

  function SetShowDefMenu(show) {
    return mod.set_show_def_menu(show);
  }

  // ============================================================
  // 后台文件操作
  // ============================================================

  async function openFile_Back(filePath, readOnly) {
    return mod.open_file_back(filePath, readOnly);
  }

  async function saveTo_Back(fileHandle, fileName, options) {
    return mod.save_to_back(fileHandle, fileName, options);
  }

  async function closeFile_Back(fileHandle, save) {
    return mod.close_file_back(fileHandle, save);
  }

  async function getFileInfo(fileHandle, infoType) {
    return mod.get_file_info(fileHandle, infoType);
  }

  // ============================================================
  // HTTP 上传
  // ============================================================

  function HttpInit() {
    return mod.http_init();
  }

  function HttpAddPostString(key, value) {
    return mod.http_add_post_string(key, value);
  }

  function HttpAddPostCurrFile(fieldName) {
    return mod.http_add_post_curr_file(fieldName);
  }

  async function HttpPost(url) {
    return mod.http_post(url);
  }

  // ============================================================
  // 撤销/重做
  // ============================================================

  async function CanUndo() {
    return mod.can_undo();
  }

  async function Undo() {
    return mod.undo();
  }

  async function CanRedo() {
    return mod.can_redo();
  }

  async function Redo() {
    return mod.redo();
  }

  // ============================================================
  // 工具函数
  // ============================================================

  function version() {
    return mod.version();
  }

  // ============================================================
  // 返回 OFD_Plugin 兼容对象
  // ============================================================

  return {
    // 初始化
    _InitApplication,
    _IniCtrlReadytCallback,
    _DestroyApplication,

    // 事件
    registListener,

    // 文档
    LoadFile,
    IsOpened,
    GetPageCount,
    GetPageWidth,
    GetPageHeight,
    GetDocType,
    GetCurrFileSize,
    getFileMd5Value,
    getDocProperty,
    SetDocProperty,
    SaveTo,
    GetSaveAnchor,
    VerifyAgainstAnchor,
    GetClosureStatus,
    CloseDoc,
    getSignaturesCount,
    GetSealInfoJson,
    HitTestSeal,
    SelectSealAt,
    ClearSealSelection,
    ShowSealContextMenu,
    HideSealContextMenu,
    AddTrustAnchor,
    ClearTrustAnchors,
    ListTrustAnchors,
    GetNextNote,
    DeleteNote,
    DeleteSealById,
    GetBuiltinSealCount,

    // 印章
    GetCreateSeal,
    AddSeal,
    SelectPoint,
    CloseSelectPoint,
    getLastSeal,

    // 签名
    GetSignSHAData,
    GetValueEx,
    SetValueEx,
    GetReValue,
    GetErrorString,
    reploadDocData,

    // 配置
    SetValue,
    GetValue,
    SetSealMode,
    setSingleMode,

    // UKey
    GetUkeyInfo,
    VerifyPin,
    GetSealListJson,
    GetSealImage,
    GetSealData,
    SignData,

    // 渲染
    SetPageMode,
    RenderVisiblePages,
    SetCurrPage,
    GetCurrentPage,
    GetCurrAction,
    SetCurrAction,
    performClick,
    ShowDialog,
    ClosePopupMenu,
    SearchText,
    ShowSearchDialog,
    SetJSEnv,
    SetShowToolBar,
    SetShowDefMenu,

    // 后台文件
    openFile_Back,
    saveTo_Back,
    closeFile_Back,
    getFileInfo,

    // HTTP
    HttpInit,
    HttpAddPostString,
    HttpAddPostCurrFile,
    HttpPost,

    // 撤销/重做
    CanUndo,
    Undo,
    CanRedo,
    Redo,

    // 工具
    version,

    // SES 签章 (新增)
    SetCurrentSealInfo,
    GetDocumentData,
    SetSignConfig,
    SetDocMdpPerm,
    GetDocMdpPerm,
    EmbedSignatures,
    RollbackUnembeddedSeals,
    ValidateSealImage,
    WarmupCrypto,
    GetSesInfo,
    BuildSesSeal,
  };
}

// ES module 导出 (import 方式)
export { createOFDPlugin };

// 兼容非 module 场景
if (typeof window !== 'undefined') {
  window.createOFDPlugin = createOFDPlugin;
}
