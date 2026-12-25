//! PDF 签署流程基线（「流程已完成」的锚点）
//!
//! # 这个模块解决什么问题
//!
//! `pdf_verify::analyze()` 能回答两件事：签名本身的密码学有效性、以及
//! 「文件尾部有没有没被签的字节」。但它**回答不了**下面这个真实场景：
//!
//! ```text
//! 签署方1 盖章 → 签署方2 盖章 → 流程结束
//!     ↓ 第三方拿到文件，去另一个签署平台「正规地」再盖一枚合规的章
//!     ↓ 证书是真的、验签通过、覆盖到文件尾、修订数与签名数自洽
//! analyze() 给出 clean（绿色「签名有效」）
//! ```
//!
//! 这不是 `analyze()` 算错了 —— 那个文件在结构上确实「干净」。缺的是
//! **业务约定**：这份合同在流程落幕时应该有 2 枚章，之后不该再有。
//!
//! 所以需要把「流程完成」这个事实**固化下来**，变成可比的基线。
//!
//! # 基线存哪里（本次选择：PDF 自定义元数据）
//!
//! 写进 `/Info` 字典的自定义键 `DianjuBaseline`（JSON 字符串，base64 外的
//! 纯文本，便于用任何工具肉眼核对）。为什么选这里：
//!
//! - `/Info` 是增量更新可以只改一个对象的**轻量**位置，不必重写页面
//! - 所有 PDF 阅读器都忽略未知键，兼容性零风险
//! - 用 `lopdf` 精确 clone + 原地改，不破坏既有签名的 `ByteRange`
//!
//! ## ⚠️ 这个方案的安全边界（必须让业务方知道）
//!
//! **基线存在文件里 = 攻击者也能改。** `/Info` 的自定义键没有任何密码学
//! 保护，删掉或改写它只需几十字节。所以本方案能做到的是：
//!
//! | 攻击者行为 | 能否发现 |
//! |---|---|
//! | 第三方在别的平台正常加章，**不动基线** | ✅ 能（这是最常见的情况） |
//! | 第三方加章后**顺手删掉/改写基线键** | ❌ 不能 |
//!
//! 第二行正是「锚点存同目录等于没存」在 PDF 侧的翻版。真要抗篡改，基线必须
//! 存到签署方都信任的第三方（服务端 / TSA / 链），或者由基线自身带签名。
//! 本模块把 `Baseline::compute()` 与存储层分开，就是为了将来换存储时只动
//! `write_into_pdf` / `read_from_pdf` 两个函数。
//!
//! 为了让「删掉基线」本身也能被发现，额外做了一件事：基线里记下
//! `sig_count` 与**最后一签 `/Contents` 的 SM3**。当文档里有 N 枚签名、
//! 但完全没有基线键时，`analyze()` 会给出 `baseline_missing_hint`
//! （不是硬判定，只是提示「这份文件本该有基线但没有了」），避免静默按
//! 「历史文件」放过。

use crate::pdf_verify::{self, PdfSigRecord};

/// `/Info` 里存放基线的键名
pub const INFO_KEY: &[u8] = b"DianjuBaseline";

/// 签署流程完成时的快照
#[derive(Clone, Debug, Default)]
pub struct PdfBaseline {
    /// 流程完成时文件里的签名条数
    pub sig_count: usize,
    /// 每条签名的字段名（`/T`），按出现顺序；用于定位「多了哪一枚」
    pub field_names: Vec<String>,
    /// 每条签名签署证书的 SHA256 指纹（小写 hex）；取不到时为空串
    pub signer_fps: Vec<String>,
    /// 每条签名签署人 CN（便于人读，不参与判定）
    pub signer_cns: Vec<String>,
    /// 最后一签 `/Contents` 的 SM3（hex）—— 用来锚定「流程定格在哪一版」
    pub last_sig_sm3: String,
    /// 记录时间（`YYYY/MM/DD HH:MM:SS` UTC）
    pub created: String,
    /// 记录时的文档修订版本数（`%%EOF` 次数）
    pub revisions: usize,
}

impl PdfBaseline {
    /// 从当前 PDF 字节算出基线
    ///
    /// 走的是 `pdf_verify::collect_pdf_signatures`，与验签同一条解析路径，
    /// 保证「基线数出来的签名」和「验签数出来的签名」口径一致 —— 两边
    /// 各用一套收集逻辑是最容易埋下「数量永远对不上」的坑。
    pub fn compute(pdf: &[u8]) -> Self {
        let sigs = pdf_verify::collect_pdf_signatures(pdf);
        Self::from_records(pdf, &sigs)
    }

    fn from_records(pdf: &[u8], sigs: &[PdfSigRecord]) -> Self {
        let mut b = PdfBaseline {
            sig_count: sigs.len(),
            revisions: pdf_verify::count_revisions(pdf),
            created: pdf_verify::now_utc_string(),
            ..Default::default()
        };
        for s in sigs {
            b.field_names.push(s.field_name.clone());
            let (fp, cn) = signer_of(s);
            b.signer_fps.push(fp);
            b.signer_cns.push(cn);
        }
        if let Some(last) = sigs.last() {
            b.last_sig_sm3 = hex(&crate::crypto::sm3_hash(&last.contents));
        }
        b
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({
            "sig_count": self.sig_count,
            "field_names": self.field_names,
            "signer_fps": self.signer_fps,
            "signer_cns": self.signer_cns,
            "last_sig_sm3": self.last_sig_sm3,
            "created": self.created,
            "revisions": self.revisions,
        })
        .to_string()
    }

    pub fn from_json(s: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let strs = |k: &str| -> Vec<String> {
            v.get(k)
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .map(|e| e.as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(PdfBaseline {
            sig_count: v.get("sig_count")?.as_u64()? as usize,
            field_names: strs("field_names"),
            signer_fps: strs("signer_fps"),
            signer_cns: strs("signer_cns"),
            last_sig_sm3: v
                .get("last_sig_sm3")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            created: v
                .get("created")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            revisions: v.get("revisions").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
        })
    }
}

/// 基线比对结果
#[derive(Clone, Debug, Default)]
pub struct BaselineCheck {
    /// 是否完全一致（签名条数与每条签名的身份都对得上）
    pub ok: bool,
    /// 基线里记录的条数
    pub expected: usize,
    /// 当前文件里的条数
    pub actual: usize,
    /// 基线之后**新增**的签名（下标从基线条数开始），元素是
    /// `(字段名, 签名人 CN, 证书指纹)`
    pub added: Vec<(String, String, String)>,
    /// 基线里的签名在当前位置找不到（被删/被改），元素是下标
    pub missing: Vec<usize>,
    /// 「定格那一版」是否还在 —— 基线最后一签的 `/Contents` SM3 是否仍能在
    /// 当前文件里找到。找不到说明**连原来那几枚章都被动了**。
    pub anchor_intact: bool,
    /// 人可读的说明
    pub notes: Vec<String>,
}

impl BaselineCheck {
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "ok": self.ok,
            "expected": self.expected,
            "actual": self.actual,
            "added": self.added.iter().map(|(f, cn, fp)| serde_json::json!({
                "field": f, "cn": cn, "cert_sha256": fp
            })).collect::<Vec<_>>(),
            "missing": self.missing,
            "anchor_intact": self.anchor_intact,
            "notes": self.notes,
        })
        .to_string()
    }
}

/// 用基线核对当前 PDF 字节
///
/// # 判定口径
///
/// 比较的是**签名集合**，不是字节。所以：
///
/// - 第三方合法追加 1 枚章 → `actual > expected`，`added` 非空 → **判为异常**
/// - 文件被别的工具另存（字节变了但签名没变）→ `ok`，只在 `anchor_intact`
///   上可能存疑 → **不误判**
///
/// 这个取舍很重要：如果拿 `last_sig_sm3` 当硬失败条件，任何阅读器「另存」
/// 都会让基线失效，误报率会高到没法用。所以它只用来判断「原来那几枚章动没动」，
/// 而且**只查存在性，不查位置** —— 合法追加会让旧签名对象编号不变但字节偏移
/// 不变（增量更新只追加），所以存在性检测是稳的。
pub fn check(baseline: &PdfBaseline, pdf: &[u8]) -> BaselineCheck {
    let sigs = pdf_verify::collect_pdf_signatures(pdf);
    let mut out = BaselineCheck {
        expected: baseline.sig_count,
        actual: sigs.len(),
        ..Default::default()
    };

    // 1) 逐条比对签名身份（按位置对齐，位置错开说明结构被重排）
    let n = baseline.sig_count.min(sigs.len());
    for i in 0..n {
        let (fp, _cn) = signer_of(&sigs[i]);
        let want = baseline.signer_fps.get(i).cloned().unwrap_or_default();
        // 基线里指纹为空表示当初就没取到证书（如国密自定义容器），
        // 此时退回用字段名比对，不能因此判 "missing"。
        let same = if want.is_empty() {
            baseline.field_names.get(i).map(|f| *f == sigs[i].field_name).unwrap_or(true)
        } else {
            fp == want
        };
        if !same {
            out.missing.push(i);
        }
    }

    // 2) 多出来的签名
    if sigs.len() > baseline.sig_count {
        for s in sigs.iter().skip(baseline.sig_count) {
            let (fp, cn) = signer_of(s);
            out.added.push((s.field_name.clone(), cn, fp));
        }
    }

    // 3) 锚定那一版还在不在
    out.anchor_intact = if baseline.last_sig_sm3.is_empty() {
        // 基线没记锚点（空文档 / 取不到内容）→ 不做断言，按通过处理
        true
    } else {
        sigs.iter()
            .any(|s| hex(&crate::crypto::sm3_hash(&s.contents)) == baseline.last_sig_sm3)
    };

    out.ok = out.added.is_empty() && out.missing.is_empty() && out.anchor_intact;

    if !out.added.is_empty() {
        let names: Vec<String> = out
            .added
            .iter()
            .map(|(f, cn, _)| {
                if cn.is_empty() {
                    if f.is_empty() { "未命名签章".to_string() } else { f.clone() }
                } else {
                    cn.clone()
                }
            })
            .collect();
        out.notes.push(format!(
            "签署流程完成后又被追加了 {} 枚签章：{}。",
            out.added.len(),
            names.join("、")
        ));
    }
    if !out.missing.is_empty() {
        out.notes.push(format!(
            "基线里的 {} 条签名在当前文件中找不到（可能被替换或移除）。",
            out.missing.len()
        ));
    }
    if !out.anchor_intact {
        out.notes.push(
            "基线定格的那一版签名内容已不在文件中 —— 原有签章本身可能被改动。".to_string(),
        );
    }
    out
}

/// 从一条签名记录里取「签署人证书指纹 + CN」
///
/// 解析失败一律返回空串，**不报错**：基线是辅助判据，不能让一个畸形证书
/// 把整个流程卡死。空指纹在 `check()` 里会退化成按字段名比对。
fn signer_of(s: &PdfSigRecord) -> (String, String) {
    let certs = crate::pdf_verify::certs_of_contents(&s.contents);
    match certs.first() {
        Some(der) => match crate::trust::parse_cert(der) {
            Some(ci) => (ci.sha256.to_lowercase(), ci.cn),
            None => (String::new(), String::new()),
        },
        None => (String::new(), String::new()),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

// ───────────────────────── 读写 PDF /Info ─────────────────────────

/// 从 PDF 字节的 `/Info` 里读基线
///
/// 找不到键、JSON 损坏、`/Info` 缺失，一律返回 `None` —— 调用方据此
/// 走「无基线」分支，不能因为解析失败就报文档有问题。
pub fn read_from_pdf(pdf: &[u8]) -> Option<PdfBaseline> {
    let doc = lopdf::Document::load_mem(pdf).ok()?;
    let info = doc.trailer.get(b"Info").ok()?;
    let info = match info {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    let dict = info.as_dict().ok()?;
    let raw = dict.get(INFO_KEY).ok()?;
    let raw = match raw {
        lopdf::Object::String(b, _) => b.clone(),
        _ => return None,
    };
    PdfBaseline::from_json(std::str::from_utf8(&raw).ok()?)
}

/// 把基线写进 PDF 的 `/Info`，返回新的文件字节
///
/// # 为什么用增量更新而不是重写
///
/// 重写（`Document::save_to`）会重排对象、重建 xref，既有签名的
/// `ByteRange` 立刻失效 —— 一写就把文件写坏。增量更新只追加一个
/// `/Info` 新版本 + 一个 `%%EOF`，旧字节一个不动，所以：
///
/// - 既有签名的摘要与签名值全部保持有效
/// - 文件修订数 +1（这正是「写入基线」这一动作留下的痕迹）
///
/// # 与 `analyze()` 的对账
///
/// 因为写入基线本身会 +1 个修订版本，`analyze()` 里的
/// `unsigned = revisions − sig_count − 1` 会算出 1，从而误判
/// `revision_mismatch`。所以 `analyze()` 必须先扣掉「基线那一次增量」。
/// 这就是为什么两处必须一起改，只改一处必然互相打架。
pub fn write_into_pdf(pdf: &[u8], baseline: &PdfBaseline) -> Result<Vec<u8>, String> {
    // `/Info` 可能是间接引用（常见），也可能是内联字典（少见）。
    // 引用信息必须从**原始字节**解析出的 trailer 里取：进入增量模式后
    // `new_document.trailer` 已经不带旧 trailer 的条目了。
    let src = lopdf::Document::load_mem(pdf).map_err(|e| format!("PDF解析失败: {}", e))?;
    let info_ref = src.trailer.get(b"Info").ok().and_then(|o| match o {
        lopdf::Object::Reference(id) => Some(*id),
        _ => None,
    });
    let mut inc = lopdf::IncrementalDocument::create_from(pdf.to_vec(), src);

    let json = baseline.to_json();
    let payload = lopdf::Object::String(json.into_bytes(), lopdf::StringFormat::Literal);

    match info_ref {
        Some(id) => {
            inc.opt_clone_object_to_new_document(id)
                .map_err(|e| format!("Info复制到新版本失败: {}", e))?;
            let obj = inc
                .new_document
                .get_object_mut(id)
                .map_err(|e| format!("Info获取失败: {}", e))?;
            let dict = obj.as_dict_mut().map_err(|e| format!("Info非字典: {}", e))?;
            dict.set(INFO_KEY.to_vec(), payload);
        }
        None => {
            // 没有 /Info：新建一个，并挂到 trailer
            let mut d = lopdf::Dictionary::new();
            d.set(INFO_KEY.to_vec(), payload);
            let new_id = inc.new_document.add_object(lopdf::Object::Dictionary(d));
            inc.new_document
                .trailer
                .set("Info", lopdf::Object::Reference(new_id));
        }
    }

    let mut out = Vec::new();
    inc.save_to(&mut out)
        .map_err(|e| format!("写入基线失败: {}", e))?;
    Ok(out)
}

/// 删掉 `/Info` 里的基线键（用于「重新开启流程」）
pub fn clear_in_pdf(pdf: &[u8]) -> Result<Vec<u8>, String> {
    let src = lopdf::Document::load_mem(pdf).map_err(|e| format!("PDF解析失败: {}", e))?;
    let info_ref = src.trailer.get(b"Info").ok().and_then(|o| match o {
        lopdf::Object::Reference(id) => Some(*id),
        _ => None,
    });
    let Some(id) = info_ref else {
        return Ok(pdf.to_vec());
    };
    let mut inc = lopdf::IncrementalDocument::create_from(pdf.to_vec(), src);
    inc.opt_clone_object_to_new_document(id)
        .map_err(|e| format!("Info复制到新版本失败: {}", e))?;
    let obj = inc
        .new_document
        .get_object_mut(id)
        .map_err(|e| format!("Info获取失败: {}", e))?;
    let dict = obj.as_dict_mut().map_err(|e| format!("Info非字典: {}", e))?;
    dict.remove(INFO_KEY);
    let mut out = Vec::new();
    inc.save_to(&mut out)
        .map_err(|e| format!("清除基线失败: {}", e))?;
    Ok(out)
}
