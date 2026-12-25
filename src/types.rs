//! 数据类型定义 — 与现有 WASM 引擎 API 保持兼容

use serde::{Deserialize, Serialize};

/// 签署模式
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SignMode {
    #[serde(rename = "cloud")]
    Cloud,
    #[serde(rename = "ukey")]
    Ukey,
    #[serde(rename = "mobile")]
    Mobile,
}

impl Default for SignMode {
    fn default() -> Self { SignMode::Cloud }
}

/// 证书算法
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Algorithm {
    #[serde(rename = "rsa")]
    Rsa,
    #[serde(rename = "sm2")]
    Sm2,
}

impl Default for Algorithm {
    fn default() -> Self { Algorithm::Sm2 }
}

/// 文档类型
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum DocType {
    #[serde(rename = "pdf")]
    Pdf,
    #[serde(rename = "ofd")]
    Ofd,
}

/// 签章类型
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SealMode {
    #[serde(rename = "place")]
    Place,
    #[serde(rename = "keyword")]
    Keyword,
    #[serde(rename = "seam")]
    Seam,
    #[serde(rename = "draw")]
    Draw,
}

/// 印章数据对象 — 对应 Vue 中的 wish.seals[] 结构
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealInfo {
    pub origin: String,          // "cloud" / "ukey" / "mobile"
    #[serde(rename = "sealId")]
    pub seal_id: String,
    #[serde(rename = "sealName")]
    pub seal_name: String,
    pub width: f64,               // mm
    pub height: f64,              // mm
    pub seal_type: Option<i32>,
    #[serde(rename = "sealImage")]
    pub seal_image: String,       // base64 印章图像
    #[serde(rename = "signCertSn")]
    pub sign_cert_sn: Option<String>,
    #[serde(rename = "signData")]
    pub sign_data: Option<String>, // 印章结构体数据
    #[serde(rename = "signCert")]
    pub sign_cert: Option<String>, // 签名证书公钥 (base64)
    #[serde(rename = "sealStartTime")]
    pub seal_start_time: Option<String>,
    #[serde(rename = "sealEndTime")]
    pub seal_end_time: Option<String>,
    /// 签名者名称（如 "张三"）
    #[serde(rename = "signerName")]
    pub signer_name: Option<String>,
    /// 签名时间
    #[serde(rename = "signTime")]
    pub sign_time: Option<String>,
    /// 签名方法（如 "Adobe.PPKMS / adbe.pkcs7.sha1"）
    #[serde(rename = "signMethod")]
    pub sign_method: Option<String>,
    /// 签章证书颁发者
    #[serde(rename = "certIssuer")]
    pub cert_issuer: Option<String>,
    /// 签章证书主题 DN
    #[serde(rename = "certSubject")]
    pub cert_subject: Option<String>,
    /// 签章证书起始时间
    #[serde(rename = "certStartTime")]
    pub cert_start_time: Option<String>,
    /// 签章证书终止时间
    #[serde(rename = "certEndTime")]
    pub cert_end_time: Option<String>,
    /// 签章证书算法标识
    #[serde(rename = "certAlgorithm")]
    pub cert_algorithm: Option<String>,
    /// 签章证书数据 (base64)
    #[serde(rename = "certData")]
    pub cert_data: Option<String>,
}

/// 搜索命中矩形（页面坐标系：PDF 点 / OFD mm，原点左上角）
#[derive(Clone, Debug, Default)]
pub struct SearchMatchRect {
    pub page_index: u32,
    /// 逻辑命中序号：同一处命中可能由多个矩形（跨文本段）组成，它们共享同一 hit。
    /// "下一个/上一个"按 hit 移动，渲染时同一 hit 的所有矩形一起高亮。
    pub hit: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// 文档状态
#[derive(Debug, Clone)]
pub struct DocState {
    pub file_id: String,
    pub file_name: String,
    pub file_size_kb: u64,
    pub page_count: u32,
    pub current_page: u32,
    pub doc_type: DocType,
    pub is_opened: bool,
    pub seal_count: u32,
    pub signed_count: u32,
    /// RAW 文档字节数据 (预处理后, 用于渲染/保存)
    pub raw_data: Vec<u8>,
    /// 原始文档字节（字体嵌入预处理前；**仅供文本搜索使用**，避免解析内嵌字体后的超大 PDF。
    /// 验签一律用 `raw_data`，不得用这里的旧快照）
    pub original_data: Vec<u8>,
    /// 印章列表 (已落章的)
    pub seals: Vec<PlacedSeal>,
    /// 文档属性 key-value
    pub properties: std::collections::HashMap<String, String>,
    /// 撤销栈 (印章增删操作)
    pub undo_stack: Vec<SealOp>,
    /// 重做栈
    pub redo_stack: Vec<SealOp>,
    /// 当前选中的印章 id (None 表示无选中); 由渲染层据此在 canvas 上绘制选中框
    pub selected_seal: Option<usize>,
    /// 当前搜索词
    pub search_query: String,
    /// 搜索命中矩形列表（按页面顺序）
    pub search_matches: Vec<SearchMatchRect>,
    /// 当前高亮的命中索引（导航用）
    pub search_current: Option<usize>,
    /// 是否标记全部命中（"全部标记"）
    pub search_show_all: bool,
    /// 逻辑命中总数（search_matches 是矩形列表，可能一个命中对应多个矩形）
    pub search_hit_count: usize,
    /// 各页物理尺寸 (宽, 高)，单位 pt/px。加载时按原始文档缓存，
    /// 供命中测试、落章夹取等使用（避免重复解析、并兼容 MediaBox 继承/间接引用）。
    pub page_sizes: Vec<(f64, f64)>,
    /// 文档**自带**的签章数量（加载时解析得出，非本次会话新落的章）。
    ///
    /// 大于 0 说明这是一份已被签署过的文件，前端据此进入只读态并禁止再次签署，
    /// 引擎侧 `add_seal` 也会据此拒绝落章（防绕过）。
    pub builtin_seal_count: u32,
}

impl Default for DocState {
    fn default() -> Self {
        Self {
            file_id: String::new(),
            file_name: String::new(),
            file_size_kb: 0,
            page_count: 0,
            current_page: 0,
            doc_type: DocType::Pdf,
            is_opened: false,
            seal_count: 0,
            signed_count: 0,
            raw_data: Vec::new(),
            original_data: Vec::new(),
            seals: Vec::new(),
            properties: std::collections::HashMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selected_seal: None,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_current: None,
            search_show_all: false,
            search_hit_count: 0,
            page_sizes: Vec::new(),
            builtin_seal_count: 0,
        }
    }
}

/// 已落章的印章记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacedSeal {
    pub id: usize,
    pub page_index: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub seal_info: SealInfo,
    pub signature: Option<Vec<u8>>,   // 签名值
    pub signed: bool,
    /// 原始签名 ByteRange（4 个整数），仅用于验签，不序列化
    #[serde(skip)]
    pub byte_range: Option<Vec<i64>>,
    /// 原始 PKCS#7 签名数据（/Contents），仅用于验签，不序列化
    #[serde(skip)]
    pub pkcs7: Option<Vec<u8>>,
}

/// 撤销/重做操作记录
#[derive(Debug, Clone)]
pub enum SealOp {
    /// 添加印章 (索引, 印章快照)
    Add(usize, PlacedSeal),
    /// 删除印章 (索引, 印章快照)
    Delete(usize, PlacedSeal),
}

/// UKey 设备信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UkeyInfo {
    pub status: i32,
    pub errmsg: Option<String>,
    pub retstr: Option<Vec<String>>,
}

/// UKey 印章列表
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UkeySealList {
    #[serde(rename = "DevList")]
    pub dev_list: Vec<UkeyDevice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UkeyDevice {
    #[serde(rename = "DevID")]
    pub dev_id: String,
    #[serde(rename = "SealList")]
    pub seal_list: Vec<UkeySeal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UkeySeal {
    #[serde(rename = "SealID")]
    pub seal_id: String,
    #[serde(rename = "SealName")]
    pub seal_name: String,
}

/// 签名配置
#[derive(Debug, Clone)]
pub struct SignConfig {
    pub algorithm: Algorithm,
    pub is_sm2_seal: bool,
    pub sign_mode: SignMode,
    pub file_format: DocType,
    pub sm2_mode: bool,
}

impl Default for SignConfig {
    fn default() -> Self {
        Self {
            algorithm: Algorithm::Sm2,
            is_sm2_seal: false,
            sign_mode: SignMode::Cloud,
            file_format: DocType::Pdf,
            sm2_mode: false,
        }
    }
}

/// 签章结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignResult {
    pub success: bool,
    pub seal_index: usize,
    pub signature: Option<String>,  // base64
    pub cert: Option<String>,        // base64
    pub cert_sn: Option<String>,
    pub error: Option<String>,
}

/// 引擎全局配置
#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub sign_config: SignConfig,
    pub seal_mode: i32,          // 1 = 外部签名模式
    pub force_type: i32,         // 签章格式类型: 7=P7, 8=国办
    pub single_mode: bool,
}
