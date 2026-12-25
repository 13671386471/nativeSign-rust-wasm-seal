//! OFD 签章嵌入 (GB/T 33190-2016)
//!
//! 在 OFD 文档 (ZIP 包) 中添加签章:
//!
//! ```text
//! OFD.zip
//! ├── OFD.xml                          ← 更新: 添加 Signs 引用
//! ├── Doc_0/
//! │   ├── Document.xml                 ← 计算摘要引用
//! │   ├── DocumentRes.xml              ← 新增: 注册印章图片资源 (MultiMedia)
//! │   ├── Res/Seal_N.png               ← 新增: 印章图片字节
//! │   ├── Pages/Page_1/Content.xml     ← 计算摘要引用
//! │   ├── Pages/Page_1/Annotation.xml  ← 新增: Type="Stamp" 印章外观注释
//! │   ├── Annotations.xml              ← 更新: 注册页注释文件
//! │   └── Signs/
//! │       └── Sign_0/
//! │           ├── Sign_0.xml           ← 新增: 签章描述 XML
//! │           ├── Seal.esl             ← 新增: SES_Seal DER 编码
//! │           └── SignedValue.dat      ← 新增: PKCS#7 签名值
//! ```
//!
//! ## ⚠️ 印章的「视觉呈现」与「签名保护」是两套独立体系
//!
//! 这是本模块最容易搞错的地方，务必读完再改。
//!
//! GB/T 33190-2016 第 18 章把签章拆成两个体系：
//!
//! | 体系 | 载体 | 作用 |
//! |---|---|---|
//! | 签名体系 | `Signs/Sign_N/Sign_N.xml` 的 `<StampAnnot>` | **只描述位置**（PageRef + Boundary），供验签程序定位 |
//! | 文档体系 | `Pages/Page_N/Annotation.xml` 的 `Type="Stamp"` 注释 | **真正的可见外观**，提供印章图片 |
//!
//! 标准 表69 里 `<StampAnnot>` 的属性只有 `PageRef / ID / Boundary / Clip` —— **没有任何图片字段**。
//! 它是个「指针」，告诉验签程序「这枚签名的外观在这一页的这块区域」。
//! 而印章图片本身要么由阅读器从 `Seal.esl`（SES 电子印章结构）解出，
//! 要么由页面的 `Type="Stamp"` 注释通过 `<Appearance><ImageObject>` 提供。
//!
//! 早先的实现只写了 `<StampAnnot>`，没有写页面注释，
//! **自家引擎能显示是因为 `ofd_seals.rs` 按私有约定读了 `StampAnnot` 并手动画图**，
//! 但福昕等第三方阅读器严格按标准解析：`Seal.esl` 解不出图（我们写的是 mock SES），
//! 页面又没有 `Stamp` 注释，于是**什么都不画** —— 用户报的「下载后用福昕打开没有印章」就是这个。
//!
//! 修复思路：**补写标准的 `Type="Stamp"` 页面注释**，图片走 `DocumentRes.xml` 的
//! `MultiMedia` 资源注册。注释属于文档体系，与签名体系独立，任何合规阅读器都必须渲染。
//!
//! Sign_N.xml 结构 —— **严格按 GB/T 33190-2016 第 18 章**（2026-12-23 16:20 重写）
//!
//! ```xml
//! <ofd:Signature xmlns:ofd="http://www.ofdspec.org/2016">
//!   <ofd:SignedInfo>
//!     <ofd:Provider ProviderName="..." Version="1.0"/>
//!     <ofd:SignatureMethod>1.2.156.10197.1.501</ofd:SignatureMethod>
//!     <ofd:SignatureDateTime>20261223162000</ofd:SignatureDateTime>
//!     <ofd:References CheckMethod="1.2.156.10197.1.401">
//!       <ofd:Reference FileRef="/Doc_0/Document.xml">
//!         <ofd:CheckValue>base64(sm3)</ofd:CheckValue>
//!       </ofd:Reference>
//!     </ofd:References>
//!     <ofd:StampAnnot ID="1003" PageRef="1" Boundary="94.06 141.99 42.33 42.33"/>
//!     <ofd:Seal>
//!       <ofd:BaseLoc>/Doc_0/Signs/Sign_0/Seal.esl</ofd:BaseLoc>
//!     </ofd:Seal>
//!   </ofd:SignedInfo>
//!   <ofd:SignedValue>/Doc_0/Signs/Sign_0/SignedValue.dat</ofd:SignedValue>
//! </ofd:Signature>
//! ```
//!
//! ## 与旧实现的差异（这些都是第三方阅读器认不出签名的直接原因）
//!
//! | 项 | 旧实现（错） | 标准 |
//! |---|---|---|
//! | 根节点 | `<ofd:Signatures>` 包 `<ofd:Signature>` | **单签名文件根就是 `<ofd:Signature>`** |
//! | 中间层 | 多一层 `<ofd:SignedData>` | 无此节点，`SignedInfo` 直接挂在 `Signature` 下 |
//! | 摘要节点名 | `SignedInfo` 被改名成 `SignedData` | 必须叫 `SignedInfo` |
//! | SignatureMethod | 属性 `Algorithm="OID"` | **元素文本** `>OID<` |
//! | SignatureDateTime | `2026-07-10T16:30:00+08:00` | `20261223162000`（14 位无分隔）|
//! | References | 无 `CheckMethod` | **必须有** `CheckMethod="1.2.156.10197.1.401"` |
//! | 摘要子节点 | `<ofd:Ref ID Type FileRef>` | **`<ofd:Reference FileRef>`**，无 ID/Type |
//! | FileRef 路径 | `../../Document.xml` 相对路径 | **包内绝对** `/Doc_0/Document.xml` |
//! | StampAnnot | 子元素 `<ofd:PageRef PageRef>` + `<ofd:Boundary x y w h>` | **属性** `PageRef="1"` `Boundary="x y w h"` |
//! | StampAnnot@ID | `stamp-000`（自造串）| **必须等于页面注释的 `Annot@ID`**（纯数字）|
//! | Seal 位置 | `<ofd:Seal><ofd:SealObj BaseLoc>` | **`<ofd:Seal><ofd:BaseLoc>`** |
//! | Seal 层级 | 在 `Signature` 下、`SignedData` 外 | **在 `SignedInfo` 内** |
//! | SignedValue | 属性 `FileRef="..."` | **元素文本** `>path<` |
//!
//! 福昕按 XSD 解析时找不到 `SignedInfo` 就直接判定「无签名」，
//! 连签章都不显示 —— 这正是用户报的「OFD 签完福昕识别不到电子签名」。
//!
//! 另外必须有 **`<Doc_0/Signs/Signatures.xml>`** 签名列表文件，
//! 且 `OFD.xml` 的 `DocBody` 下要写 `<ofd:Signatures>Doc_0/Signs/Signatures.xml</ofd:Signatures>`
//! —— 不是旧实现的 `<Signs><SignID>`（标准表3 里 DocBody 的子元素没有 `Signs`）。

use crate::types::*;
use crate::ses;
// pkcs7 已不再使用（SignedValue.dat 改为裸 SES_Signature，见 3k-2）
use crate::crypto;
use std::io::{Read, Write};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

/// OFD XML 命名空间
const OFD_NS: &str = "http://www.ofdspec.org/2016";

/// SM3 摘要算法 OID（`References@CheckMethod` 用）
const OID_SM3: &str = "1.2.156.10197.1.401";

/// 确保 `OFD.xml` 的根元素带 `DocType="OFD"`
///
/// `GB/T 33190-2016` 7.4 表3：`OFD` 根元素的属性是
/// `Version`（必选）、`DocType`（**必选**，取值 `OFD`）。
///
/// 原 `sample.ofd` 只写了 `Version="1.1"`，没有 `DocType`。虽然多数阅读器
/// 容忍，但严格实现会因此不把它认作标准 OFD 存档，进而影响后续签名识别。
///
/// 返回 `Some(new_xml)` 表示有修改；`None` 表示本来就是对的（或无根元素）。
fn ensure_doc_type(ofd_xml: &str) -> Option<String> {
    // 定位根元素开标签 `<OFD ...>` / `<ofd:OFD ...>`
    let (open_pos, name_len) = ["<ofd:OFD", "<OFD"]
        .iter()
        .filter_map(|t| ofd_xml.find(t).map(|p| (p, t.len())))
        .min_by_key(|(p, _)| *p)?;

    let after_name = open_pos + name_len;
    // 找这个开标签的 '>'
    let gt = ofd_xml[after_name..].find('>')? + after_name;
    let tag_body = &ofd_xml[open_pos..gt];

    // 已经有 DocType 就不动（可能是 `DocType="OFD"` 或别的值）
    if tag_body.contains("DocType") {
        return None;
    }

    // 插到 `Version="..."` 之后，保持属性顺序与标准示例一致
    // （`<ofd:OFD xmlns:ofd="..." DocType="OFD" Version="1.1">`）
    let insert_at = if let Some(vpos) = tag_body.find("Version=") {
        // 跳到 Version 属性值的结束引号之后
        let quote = tag_body.as_bytes().get(vpos + 8).copied().unwrap_or(b'"') as char;
        match tag_body[vpos + 9..].find(quote) {
            Some(q) => open_pos + vpos + 9 + q + 1,
            None => gt,
        }
    } else {
        // 没有 Version（畸形）就贴在标签名后
        after_name
    };

    let mut out = String::with_capacity(ofd_xml.len() + 16);
    out.push_str(&ofd_xml[..insert_at]);
    out.push_str(" DocType=\"OFD\"");
    out.push_str(&ofd_xml[insert_at..]);
    Some(out)
}

/// 把包内所有 XML 的命名空间统一成 `GB/T 33190` 规定的
/// `http://www.ofdspec.org/2016`
///
/// ## 为什么必须做（这是「福昕不认签名」的最终根因）
///
/// `sample.ofd` 的根元素写的是：
/// ```xml
/// <OFD xmlns="http://ns.ofd.cn/ofd" Version="1.1">
/// ```
/// 这是某些国产工具用的私有命名空间。于是 `OFD.xml` 里我们插入的
/// `<Signatures>Doc_0/Signs/Signatures.xml</Signatures>` —— 它没有前缀、
/// 继承根元素的默认命名空间 —— 实际展开后是：
///
/// ```text
/// {http://ns.ofd.cn/ofd}Signatures      ← 私有命名空间
/// ```
///
/// 而 `GB/T 33190` 7.4 规定 `DocBody/Signatures` 属于
/// `{http://www.ofdspec.org/2016}Signatures`。福昕按标准去找，**找不到**
/// 这个节点，就认为整份文档没有签名入口 → 左侧不出现「管理数字签名」。
///
/// 我们自己的 `Signatures.xml` / `Signature.xml` 写的是标准命名空间，
/// 但入口点（`OFD.xml` 的 `Signatures`）落在私有命名空间上，两者对不上。
/// 这解释了为什么「章能看到、签名却认不出」：章的外观走
/// `Page/@BaseLoc`+`Annotation.xml`，福昕那边同样宽松匹配；而签名入口
/// 是严格按命名空间找的。
///
/// ## 为什么放在最前面、且只改 XML 声明部分
///
/// 命名空间声明是 `xmlns="..."` / `xmlns:ofd="..."` 这类属性，只出现在
/// 根元素上。直接做字符串替换即可，不需要重建 XML 树。
///
/// ⚠️ **必须在计算任何摘要之前执行** —— 摘要是对文件字节算的，改完命名
/// 空间再算才与最终产物一致。本函数在 `embed_seals_to_ofd` 一开始（读完
/// ZIP、解析 Document.xml 之前）就调用。
///
/// 我们自己的解析器全部用 `local_name()`（忽略前缀与命名空间）匹配元素，
/// 所以改名后解析行为不变。
fn normalize_namespace(files: &mut std::collections::HashMap<String, Vec<u8>>) {
    for (name, content) in files.iter_mut() {
        if !name.to_lowercase().ends_with(".xml") {
            continue;
        }
        let text = match std::str::from_utf8(content) {
            Ok(t) => t,
            // 不是合法 UTF-8 就先不动（OFD 的 XML 规范要求 UTF-8，
            // 真遇到异常文件宁可保持原样也不破坏字节）
            Err(_) => continue,
        };
        if let Some(fixed) = rewrite_xmlns_values(text) {
            *content = fixed.into_bytes();
        }
    }
}

/// 把所有 `xmlns="..."` / `xmlns:xxx="..."` 的值改写成标准命名空间
///
/// ## 为什么按「属性值」改写，而不是按「整个字符串」替换
///
/// 最初实现是拿一串候选旧命名空间做 `str::replace`。这有两个坑：
///
/// 1. **替换顺序敏感**：`"http://www.ofdspec.org"` 是
///    `"http://www.ofdspec.org/2016/"` 的前缀，先替换短的会把长的
///    改写成 `http://www.ofdspec.org/2016`，而它又是另一个候选 ——
///    再替换一次就叠成 `...20162016`（实测确实炸出
///    `http://www.ofdspec.org/20162016/20162016/20162016/2016`）。
/// 2. **可能误伤正文**：文档内容里若出现同样字符串会被一起改掉。
///
/// 按属性值改写则完全避开这两个问题：只认 `xmlns` 开头的属性名，
/// 值不是目标值才替换，且一次成型、不会二次命中。
///
/// 返回 `Some(new)` 表示有改动，`None` 表示本来就符合（无需写回）。
fn rewrite_xmlns_values(xml: &str) -> Option<String> {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    let mut changed = false;

    loop {
        // 找下一个 `xmlns` 出现处（属性名必须以 `xmlns` 开头，后接 `=` 或 `:`）
        let idx = match rest.find("xmlns") {
            Some(i) => i,
            None => {
                out.push_str(rest);
                break;
            }
        };
        // 前面必须是空白或 `<`，避免命中 `data-xmlnsfoo` 之类
        let prev_ok = idx == 0
            || rest[..idx]
                .chars()
                .next_back()
                .map(|c| c.is_whitespace() || c == '<')
                .unwrap_or(false);
        if !prev_ok {
            out.push_str(&rest[..idx + 5]);
            rest = &rest[idx + 5..];
            continue;
        }

        // 属性名：xmlns 或 xmlns:prefix
        let after = &rest[idx + 5..];
        let attr_name_end = if let Some(colon_rest) = after.strip_prefix(':') {
            // xmlns:prefix=  —— prefix 到 '=' 为止
            5 + 1 + colon_rest.find('=').unwrap_or(0)
        } else {
            5
        };
        // 必须是 `=`
        let eq_pos = match rest[idx + attr_name_end..].find('=') {
            Some(p) if rest[idx + attr_name_end + p..].trim_start().starts_with('=') => {
                idx + attr_name_end + p
            }
            _ => {
                out.push_str(&rest[..idx + 5]);
                rest = &rest[idx + 5..];
                continue;
            }
        };
        // 跳过 `=` 后空白，取引号与值
        let vstart_rel = rest[eq_pos + 1..]
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(0);
        let vstart = eq_pos + 1 + vstart_rel;
        let quote = match rest[vstart..].chars().next() {
            Some(q @ ('"' | '\'')) => q,
            _ => {
                out.push_str(&rest[..idx + 5]);
                rest = &rest[idx + 5..];
                continue;
            }
        };
        let vbody_start = vstart + 1;
        let vend = match rest[vbody_start..].find(quote) {
            Some(p) => vbody_start + p,
            None => {
                out.push_str(&rest[..idx + 5]);
                rest = &rest[idx + 5..];
                continue;
            }
        };
        let value = &rest[vbody_start..vend];

        // 只改「非标准值」，且只改看起来像命名空间 URI 的（含 ':' 且含 '/'）
        let looks_like_ns = value.contains('/') && !value.contains(' ');
        if value != OFD_NS && looks_like_ns {
            out.push_str(&rest[..vbody_start]);
            out.push_str(OFD_NS);
            rest = &rest[vend..];
            changed = true;
        } else {
            out.push_str(&rest[..vbody_start]);
            rest = &rest[vbody_start..];
        }
    }

    if changed { Some(out) } else { None }
}

/// 解包 OFD（ZIP）到「路径 → 字节」映射
///
/// 返回 `(files, file_names)`：`file_names` 是**原始条目顺序**，
/// 重新打包时按它写，保证产物条目顺序与原文件一致（便于比对与调试）。
///
/// ⚠️ 只保留原始顺序，**不要**用来判断「哪些是新条目」—— 那是写入前
/// 键集合的差集活儿（见 `pack_zip`）。
fn unzip_to_map(
    data: &[u8],
) -> Result<(std::collections::HashMap<String, Vec<u8>>, Vec<String>), String> {
    let cursor = std::io::Cursor::new(data.to_vec());
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| format!("OFD ZIP解析失败: {}", e))?;

    let mut files: std::collections::HashMap<String, Vec<u8>> =
        std::collections::HashMap::new();
    let mut file_names: Vec<String> = Vec::new();

    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| format!("读取ZIP条目失败: {}", e))?;
        let name = file.name().to_string();
        let mut content = Vec::new();
        file.read_to_end(&mut content).map_err(|e| format!("读取文件内容失败: {}", e))?;
        file_names.push(name.clone());
        files.insert(name, content);
    }
    Ok((files, file_names))
}

/// 把「路径 → 字节」映射重新打包成 OFD（ZIP）
///
/// ## 新条目判定必须用「写入前键集合」的差集
///
/// 不能用 `file_names.contains()` —— 那是**原始**条目列表，新加的签章文件
/// 永远不在里面。历史 Bug：判空逻辑反了，新写的 `Sign_N/*` 全部漏进 ZIP，
/// 包里文件都生成了却一个都没落盘，验签时「找不到签名」。
fn pack_zip(
    files: &std::collections::HashMap<String, Vec<u8>>,
    file_names: &[String],
) -> Result<Vec<u8>, String> {
    let original_names: std::collections::HashSet<String> =
        file_names.iter().cloned().collect();
    let mut new_names: Vec<String> = files
        .keys()
        .filter(|k| !original_names.contains(*k))
        .cloned()
        .collect();
    new_names.sort(); // 输出顺序稳定，便于比对与调试

    let mut output = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut output));
        let options = zip::write::FileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        // 写入所有原有文件（保持原始顺序，内容按 files 里的最新值 = 可能已被改写）
        for name in file_names {
            if let Some(content) = files.get(name) {
                writer.start_file(name.as_str(), options).map_err(|e| format!("ZIP写入失败: {}", e))?;
                writer.write_all(content).map_err(|e| format!("ZIP写入失败: {}", e))?;
            }
        }

        // 写入新增的签章文件
        for name in &new_names {
            if let Some(content) = files.get(name) {
                writer.start_file(name.as_str(), options).map_err(|e| format!("ZIP写入失败: {}", e))?;
                writer.write_all(content).map_err(|e| format!("ZIP写入失败: {}", e))?;
            }
        }

        writer.finish().map_err(|e| format!("ZIP打包失败: {}", e))?;
    }

    Ok(output)
}

/// 下一个可用的 `Sign_N` 编号（`N` = 包内已有最大编号 + 1）
///
/// ## 为什么不能从 0 数
///
/// 本项目「落一枚章嵌一次」，每次嵌入都是**独立调用**。若用
/// `seals.iter().enumerate()` 的下标当编号，永远从 0 开始 → 第二枚章又写
/// `Sign_0/`，把第一枚的签名目录整个覆盖。现象是页面上明明 3 枚章，
/// 包里只有 1 个签名目录、`Signatures.xml` 只登记 1 条。
fn next_sign_index(
    files: &std::collections::HashMap<String, Vec<u8>>,
    doc_root: &str,
) -> usize {
    let prefix = format!("{}/Signs/Sign_", doc_root);
    let mut max_n: Option<usize> = None;
    for name in files.keys() {
        if let Some(rest) = name.strip_prefix(&prefix) {
            // rest 形如 `0/Signature.xml` 或 `0/Seal.esl`
            let n_str = rest.split('/').next().unwrap_or("");
            if let Ok(n) = n_str.parse::<usize>() {
                max_n = Some(match max_n {
                    Some(m) => m.max(n),
                    None => n,
                });
            }
        }
    }
    max_n.map(|n| n + 1).unwrap_or(0)
}

/// 嵌入签章到 OFD 文档
pub fn embed_seals_to_ofd(data: &[u8], seals: &[PlacedSeal]) -> Result<Vec<u8>, String> {
    if seals.is_empty() {
        return Ok(data.to_vec());
    }

    // 1. 读取 ZIP 中的现有文件
    let (mut files, file_names) = unzip_to_map(data)?;

    // 1b. 【时序关键】把包内所有 XML 的命名空间统一成标准值
    //
    // 必须在这里做 —— 早于任何摘要计算、早于任何改写。
    // 理由见 `normalize_namespace` 的文档注释：`sample.ofd` 用私有命名空间
    // `http://ns.ofd.cn/ofd`，导致我们插入的 `<Signatures>` 入口落在私有
    // 命名空间里，福昕按标准 `{http://www.ofdspec.org/2016}Signatures` 找不到。
    normalize_namespace(&mut files);

    // 1c. 补 `OFD.xml@DocType="OFD"`
    //
    // `GB/T 33190` 7.4 表3：`OFD@DocType` 是**必选**属性，取值 `OFD`，
    // 表明此文件符合 OFD 存档规范。原 `sample.ofd` 缺失该属性，
    // 严格实现的阅读器可能据此不把它当标准 OFD 处理。
    if let Some(ofd_bytes) = files.get("OFD.xml").cloned() {
        let ofd_xml = String::from_utf8_lossy(&ofd_bytes).to_string();
        if let Some(fixed) = ensure_doc_type(&ofd_xml) {
            files.insert("OFD.xml".to_string(), fixed.into_bytes());
        }
    }

    // 2. 查找文档根路径 (通常 Doc_0/)
    let doc_root = find_doc_root(&files)?;

    // 2b. 解析 Document.xml 拿到**真实的**页列表 (page_id, BaseLoc)
    //
    // ⚠️ 绝对不能按 `Pages/Page_{i}/Content.xml` 拼路径：
    // OFD 有两种常见布局，且同一份文件里还可能混用：
    //   · 目录式：Pages/Page_1/Content.xml   （loan.ofd）
    //   · 扁平式：Pages/Page_1.xml           （sample.ofd）
    // 而且 Page 的 ID 从 1 开始，与我们内部 0-based 的 page_index 不同。
    // 唯一可靠的做法是读 Document.xml 的 <Page ID BaseLoc> 映射。
    let doc_xml_path = format!("{}/Document.xml", doc_root);
    let doc_xml_data = files.get(&doc_xml_path)
        .ok_or_else(|| format!("未找到 {}", doc_xml_path))?
        .clone();
    // ⚠️ 这里**不能**立即算 doc_xml_hash：后面 3h/3i/3j 还会改写 Document.xml
    // （挂 DocumentRes / Annotations 引用、补 MaxUnitID），摘要必须等定稿后再算。
    // 早先在改写前算，导致 Sign_N.xml 里的 <CheckValue> 是改写前的摘要，
    // 与最终文件对不上 —— 实测确实完全不同，任何验签程序第一步就失败。
    // 见 3k 步骤。
    let doc_pages = parse_document_pages(&doc_xml_data);
    if doc_pages.is_empty() {
        return Err(format!("{} 中未解析到任何 <Page> 节点", doc_xml_path));
    }

    // 3. 对每枚印章, 创建签章结构 + 页面可见注释
    //
    // 这里要做**两件互相独立**的事，缺一不可：
    //   (a) 签名体系：写 Signs/Sign_N/{Sign_N.xml, Seal.esl, SignedValue.dat}
    //   (b) 文档体系：写 Pages/Page_N/Annotation.xml 的 Type="Stamp" 注释 + DocumentRes 图片资源
    // 只做 (a) 时自家引擎能显示（读 StampAnnot 私有约定），但第三方阅读器看不到章。
    // 详见模块头注释「印章的『视觉呈现』与『签名保护』是两套独立体系」。
    // 签名列表条目：(sign_id, 包内绝对路径)，供最后生成 Signs/Signatures.xml 用
    //
    // ⚠️ **必须先装载包内已有条目**，不能从空列表重建。
    //
    // 因为本项目「落一枚章嵌一次」，`Signatures.xml` 在每次嵌入时都会被
    // 重新生成；若这里从 `Vec::new()` 起，第二次签署就会把第一次登记的
    // 签名从列表里抹掉 —— 包里 `Sign_0/` 的文件还在，但列表里没它，
    // 阅读器枚举签名时看不到，等于白签。已由 `verify-ofd-multi-seal.mjs` 守住。
    let existing_list_path = format!("{}/Signs/Signatures.xml", doc_root);
    let mut sign_entries: Vec<SignListEntry> = files
        .get(&existing_list_path)
        .map(|bytes| parse_signatures_list(&String::from_utf8_lossy(bytes)))
        .unwrap_or_default();

    // 页注释累积器的 key 是页 Annotation 文件路径，value 是待追加的 <Annot> 片段。
    // 多枚章可能落在同一页上，必须先聚合再一次性写回，否则后写的会覆盖先写的。
    let mut page_annot_appends: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    // 每页注释文件是否需要"从零创建"（原文件没有这一页的注释文件）
    let mut page_annot_need_create: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 新注册的图片资源：(res_file_name, bytes, MultiMedia ID)
    // ID 必须与注释里 ImageObject@ResourceID 用同一个值，所以在这里一次分配、两处共用。
    let mut new_res_files: Vec<(String, Vec<u8>, u32)> = Vec::new();

    // 下一个可用的资源 ID / 对象 ID。
    // OFD 的 ID 在 Document.xml 的 <MaxUnitID> 之下全局唯一，注释与内容共享同一个 ID 空间。
    //
    // ## 起点必须取「实际已用 ID 的最大值 + 1」，不能取 `MaxUnitID` + 1
    //
    // 本引擎会把 `MaxUnitID` **一次性预留**很大（见 `MAX_UNIT_ID_RESERVE`）。若拿它
    // 当起点，预留出来的空间会被当成已用，ID 一路虚涨且每次签署都不同 —— 直接把
    // `Document.xml` 变成一个每次都变的文件，等于自毁 `References` 保护。
    //
    // 扫描真实 ID 后，起点就是确定的：同一个包无论嵌几次，起点都相同。
    let max_used_id = scan_used_ids(&files);
    let mut next_id = max_used_id + 1;

    // `MaxUnitID` 的目标值 —— **必须保证同一个包多次签署时结果不变**。
    //
    // 判定逻辑：
    //   · 已声明的上界 ≥ 本次所需（`max_used + 3×章数`）→ **原样用已声明值，不动文件**
    //   · 不够 → 一次性跳到 `所需 + 预留额度`
    //
    // 之所以要「够用就不动」，是因为 `Document.xml` 在每枚章的 `References` 里：
    // 只要它变一次，前面所有签名的 `CheckValue` 就全部作废。
    // 也**不能**每次都在已声明值上再叠一次预留 —— 那样上界会永远单调增长，
    // 等于每次都改文件。
    let declared_max_id = read_max_unit_id(&doc_xml_data).unwrap_or(0);
    let needed_max = max_used_id.saturating_add(IDS_PER_SEAL * seals.len() as u32);
    let max_unit_target = if declared_max_id >= needed_max {
        declared_max_id
    } else {
        needed_max.saturating_add(MAX_UNIT_ID_RESERVE)
    };

    // 每枚章待生成签名的元数据：签名在 3k 统一生成（因为要等 Document.xml 定稿）
    struct SignMeta<'a> {
        idx: usize,
        seal: &'a PlacedSeal,
        sign_dir: String,
        page_xml_path: String,
        page_id: u32,
        page_hash: Vec<u8>,
        ses_params: ses::SesParams,
        /// 页面注释的 `Annot@ID`，用作 `StampAnnot@ID`（标准表69 要求两者一致）
        stamp_annot_id: Option<u32>,
    }
    let mut sign_metas: Vec<SignMeta> = Vec::with_capacity(seals.len());

    // ## 签名编号必须**续接包内已有的 Sign_N**，不能从 0 重新数
    //
    // 早期用 `seals.iter().enumerate()` 的下标当编号。问题在于：本项目是
    // 「落一枚章就立刻嵌一次」，每次 `embed_seals_to_ofd` 都是**独立调用**，
    // 传入的 `seals` 只含**这一枚**新章 —— `enumerate()` 永远从 0 开始，
    // 于是第二枚章又写 `Sign_0/`，把第一枚章的签名目录整个覆盖掉。
    //
    // 现象：页面上明明落了 3 枚章（可见外观都在），但包里只有
    // `Sign_0/` 一个签名目录、`Signatures.xml` 只登记 1 条 ——
    // 其余两枚是**没有密码学签名保护的裸外观**，严格验签器只认 1 条。
    // 已由 `test/verify-ofd-multi-seal.mjs` 断言守住。
    //
    // 正确做法：扫一遍包里所有 `{doc_root}/Signs/Sign_<n>/` 目录，
    // 取最大 n + 1 作为本次起始编号。
    let base_idx = next_sign_index(&files, &doc_root);

    for (offset, seal) in seals.iter().enumerate() {
        let idx = base_idx + offset;
        let sign_id = format!("Sign_{}", idx);
        let sign_dir = format!("{}/Signs/{}", doc_root, sign_id);

        // 3a. 按 0-based page_index 定位页：取不到就用第 0 页，绝不拼死路径
        let (page_id, page_base_loc) = doc_pages
            .get(seal.page_index as usize)
            .or_else(|| doc_pages.first())
            .cloned()
            .ok_or_else(|| "页列表为空".to_string())?;
        let page_xml_path = join_path(&doc_root, &page_base_loc);
        let page_xml_data = files.get(&page_xml_path).ok_or_else(|| {
            format!(
                "未找到页文件 {}（Document.xml 声明 BaseLoc=\"{}\"，doc_root=\"{}\"）",
                page_xml_path, page_base_loc, doc_root
            )
        })?;
        let page_xml_hash = crypto::sm3_hash(page_xml_data);

        // 3c. 构建 SES 参数
        let algorithm = ses::SealAlgorithm::Sm2;
        let mut ses_params = ses::ses_params_from_seal_info(&seal.seal_info, algorithm);

        // 3d. 构建 Seal.esl (SESeal DER 编码)
        //
        // ⚠️ 这里算出来的 DER **必须**原样复用到 `TBS_Sign.eseal` 里。
        // 早期实现让 `build_tbs_sign()` 内部再调一次 `build_mock_ses_seal()`，
        // 而每次调用都会用**新的随机 k** 重算 `SESeal.signData` ——
        // 于是「包内的 Seal.esl」与「SignedValue 里内嵌的 eseal」是两份
        // 字节不同的结构（实测 11073 vs 11072 字节，签名值 r/s 完全不同）。
        // 这直接导致验签方按 eseal 内的公钥/结构去比对时前后不一致。
        let seal_esl_der = ses::build_mock_ses_seal(&ses_params);
        // 回填缓存：`build_tbs_sign()` 会原样复用这一段，不再重算
        ses_params.eseal_der_cache = Some(seal_esl_der.clone());
        files.insert(format!("{}/Seal.esl", sign_dir), seal_esl_der);

        // 3e/3f. Sign_N.xml 与 SignedValue.dat 延后到 3k 生成 ——
        // 它们内嵌 Document.xml 的 <CheckValue>，必须等 Document.xml 定稿。

        // 3g. 【关键】写页面可见外观：Type="Stamp" 注释
        //
        // 没有这一步，第三方阅读器打开就是「没有印章」—— <StampAnnot> 只是位置描述，
        // 不含图片。图片必须以资源 + ImageObject 的形式挂在页面注释上。
        //
        // 同时把注释 ID 记进 SignMeta：标准表69 要求 StampAnnot@ID
        // **就是**被引用注释的 ID，两者必须一致，否则阅读器关联不上外观。
        let mut stamp_annot_id: Option<u32> = None;
        if let Some((png, iw, ih)) = seal_png_bytes(seal) {
            let res_name = format!("Res/Seal_{}.png", idx);

            let media_id = next_id;
            next_id += 1;
            let obj_id = next_id;
            next_id += 1;
            let annot_id = next_id;
            next_id += 1;

            // 记下 ID，稍后注册资源时原样使用（不能重新编号，否则与 ResourceID 脱节）
            new_res_files.push((res_name.clone(), png, media_id));
            stamp_annot_id = Some(annot_id);

            let annot_xml = build_stamp_annot_xml(
                annot_id, obj_id, media_id, iw, ih, seal,
            );

            // 该页的 Annotation 文件路径：与 Content.xml 同目录，名为 Annotation.xml
            let annot_path = page_annotation_path(&page_xml_path, &page_base_loc, &doc_root);
            page_annot_appends.entry(annot_path.clone())
                .or_default()
                .push(annot_xml);
            if !files.contains_key(&annot_path) {
                page_annot_need_create.insert(annot_path);
            }
        }

        sign_metas.push(SignMeta {
            idx,
            seal,
            sign_dir,
            page_xml_path,
            page_id,
            page_hash: page_xml_hash,
            ses_params,
            stamp_annot_id,
        });
    }

    // 3h. 注册图片资源到 DocumentRes.xml
    //
    // OFD 的 ImageObject 通过 ResourceID 引用资源，资源必须在 DocumentRes（或 PublicRes）
    // 的 <MultiMedias> 里注册，否则阅读器找不到图片文件。
    // 返回新分配的基础 ID 偏移信息，供 ensure_document_res 使用。
    if !new_res_files.is_empty() {
        register_image_resources(&mut files, &doc_root, &new_res_files)?;
    }

    // 3i. 把累积的 Stamp 注释写进各页 Annotation.xml
    if !page_annot_appends.is_empty() {
        write_page_annotations(
            &mut files,
            &doc_root,
            &page_annot_appends,
            &page_annot_need_create,
        )?;
    }

    // 3j. 确保 Document.xml 的 <MaxUnitID> 覆盖本次用到的 ID
    //
    // ## 【时序关键】这里必须写「预留后的固定目标值」`max_unit_target`，
    // 不能写 `next_id`
    //
    // 写 `next_id` 会让 `MaxUnitID` 精确等于本次用量 —— 下一枚章再多用 3 个 ID，
    // 上界就要跟着涨，`Document.xml` 于是**每落一枚章都变**。而它在每枚章的
    // `References` 里，一变就把前面所有签名作废（用户看到「先盖的章验证失败」）。
    //
    // 写固定的 `max_unit_target` 后，同一次会话内多次落章不再改动本文件：
    // 首次把 162 → 1162，之后恒为 1162。
    {
        let doc_path = format!("{}/Document.xml", doc_root);
        if let Some(doc_bytes) = files.get(&doc_path).cloned() {
            let doc = String::from_utf8_lossy(&doc_bytes).to_string();
            if let Some(updated) = ensure_max_unit_id(&doc, max_unit_target) {
                files.insert(doc_path, updated.into_bytes());
            }
        }
    }

    // 3k. 【关键】所有改写 Document.xml 的步骤都已完成，现在才计算它的摘要并生成签名
    //
    // 早先 doc_xml_hash 在 3a 之前就算好了，而 3h（挂 DocumentRes 引用）、
    // 3i（挂 Annotations 引用）、3j（补 MaxUnitID）都会改写 Document.xml，
    // 于是 <CheckValue> 记录的是改写前的摘要 → 与最终文件不符 → 验签必失败。
    // 实测：声明 VOM1OvZ... / 实际 OKffPIrea... 完全不同。
    let doc_xml_final = files.get(&doc_xml_path)
        .ok_or_else(|| format!("未找到 {}", doc_xml_path))?
        .clone();
    let doc_xml_hash = crypto::sm3_hash(&doc_xml_final);

    for meta in &sign_metas {
        // 标准（GB/T 33190 表1）规定 `Sign_N/` 下的描述文件固定名 **Signature.xml**，
        // 不是 `Sign_N.xml`。虽然 `Signatures.xml@BaseLoc` 会指明真实路径、
        // 理论上以 BaseLoc 为准，但严格实现会按标准名硬找 —— 名字不对就当作没有。
        let sign_file_name = "Signature.xml";
        let sign_file_path = format!("{}/{}", meta.sign_dir, sign_file_name);

        // 3k-0. 【时序关键】把 `TBS_Sign@propertyInfo` 定成签名描述文件的包内绝对路径
        //
        // `propertyInfo` 的语义是「指向签名属性文件的包内路径」，
        // 本项目就是本签名目录下的 `Signature.xml`。
        // **必须在构建 SES 之前赋值** —— 它会被编进 `TBS_Sign`，
        // 而 `TBS_Sign` 又是被 SM2 签名的原文，事后改就签错了。
        let mut ses_params = meta.ses_params.clone();
        ses_params.property_info = format!("/{}", sign_file_path);

        // 3k-1. 构建 Signature.xml（内嵌 doc/page 的 CheckValue）
        //
        // `stamp_annot_id` 必须与页面注释的 Annot@ID 一致（标准表69）。
        // 取不到注释 ID（比如印章图片解析失败、没写注释）时退回 0 ——
        // 宁可 ID 对不上，也不能因此整份签署失败。
        let annot_id = meta.stamp_annot_id.unwrap_or(0);

        // 收集「除 Document.xml + 本页 Content.xml 之外」还需保护的文件。
        //
        // 章的外观实际落在三处：页 `Annotation.xml`（Stamp 注释 + ImageObject）、
        // `DocumentRes.xml`（图片资源注册）、`Res/Seal_N.png`（图片本体）。
        // 不签它们 → 换图/挪章在摘要层面查不出来。
        let extra_refs = collect_extra_refs(&files, &doc_root, &meta.page_xml_path);

        // 签名标识：**一处生成、两处使用**。
        //
        // `GM/T 0099` 表 B.1 要求 `Signatures.xml` 的 `Signature@ID` 与本条
        // 描述文件（Signature.xml）根节点的 `ID` **一致**。若两处各算一次
        // （或其中一处漏写），福昕按列表遍历时比对不上 → 判定该签名无效 →
        // 直接忽略，表现为「左侧没有『管理数字签名』」。
        // 因此这里先算好，`build_sign_xml` 与 `sign_entries` 共用同一个值。
        let sign_id = format!("s{}", meta.idx);

        let sign_xml = build_sign_xml(
            &doc_root,
            &meta.sign_dir,
            &sign_id,
            SIGN_TYPE_SEAL,
            &doc_xml_hash,
            Some((&meta.page_xml_path, &meta.page_hash)),
            &extra_refs,
            Some(StampSpec {
                seal: meta.seal,
                page_id: meta.page_id,
                annot_id,
            }),
            &ses_params,
        );
        let sign_xml_bytes = sign_xml.as_bytes();

        // 3k-2. 构建 SignedValue.dat
        //
        // ## 必须写 **裸 SES_Signature**，不能再包 PKCS#7
        //
        // `GM/T 0099-2020` 7.2.2：签名类型为电子签章（`Type="Seal"`）时，
        // 签名值数据应遵循 GB/T 38540-2020，也就是 `SES_Signature` 结构。
        //
        // 旧实现把它包成 PKCS#7 ContentInfo（`1.2.840.113549.1.7.2`），
        // 福昕按 SES 解析 → 结构不匹配 → 判「签名数据无效」→ 丢弃整个签名，
        // 左侧连「管理数字签名」入口都不出现。
        let ses_sig_der = ses::build_mock_ses_signature(&ses_params, sign_xml_bytes);
        files.insert(format!("{}/SignedValue.dat", meta.sign_dir), ses_sig_der);

        // 3k-3. 保存 Signature.xml
        files.insert(sign_file_path.clone(), sign_xml_bytes.to_vec());

        // 记录签名条目，供生成 Signatures.xml 用。
        // 注意 `sign_id` 必须与上面写进 `Signature.xml@ID` 的**完全相同**。
        sign_entries.push(SignListEntry {
            id: sign_id.clone(),
            sign_type: SIGN_TYPE_SEAL.to_string(),
            base_loc: format!("/{}", sign_file_path),
        });
    }

    // 3l. 写签名列表文件 `Signs/Signatures.xml`（GB/T 33190-2016 第 18.1 章）
    //
    // 这是**必需的**：没有它，`OFD.xml` 的 `<Signatures>` 指向空，
    // 阅读器不知道包内有哪些签名 —— 福昕就是靠它枚举签名的。
    //
    // 位置：`{doc_root}/Signs/Signatures.xml`（与 Sign_N 目录同级）
    let signatures_list_path = format!("{}/Signs/Signatures.xml", doc_root);
    let signatures_list_xml = build_signatures_list_xml(&sign_entries);
    files.insert(signatures_list_path.clone(), signatures_list_xml.into_bytes());

    // 4. 更新 OFD.xml：在 DocBody 内写入 <Signatures> 指向签名列表
    //
    // ⚠️ 这里必须**跟随原文件的命名空间写法**。OFD 有两种常见根元素形态：
    //   · 默认命名空间：<OFD xmlns="http://ns.ofd.cn/ofd">   （sample.ofd）
    //   · 前缀命名空间：<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016">（loan.ofd）
    // 原代码无条件插入 `<ofd:Signs>`，在默认命名空间的文件里 `ofd` 前缀**未声明**，
    // 产物直接是非法 XML（`unbound prefix`），外部阅读器一律拒绝解析。
    //
    // 另外标准表3 里 DocBody 的子元素是 DocInfo/DocRoot/Versions/**Signatures**，
    // 没有 `Signs` —— 旧实现写的是 `<Signs><SignID>`，结构完全不对。
    let ofd_xml_path = "OFD.xml";
    if let Some(ofd_xml_data) = files.get(ofd_xml_path).cloned() {
        let ofd_xml = String::from_utf8_lossy(&ofd_xml_data).to_string();
        let entry_path = format!("/{}", signatures_list_path);
        let updated_ofd_xml = update_ofd_xml(&ofd_xml, &entry_path)
            .ok_or_else(|| "无法在 OFD.xml 中定位 <DocBody>/<DocRoot> 以插入 <Signatures>".to_string())?;
        files.insert(ofd_xml_path.to_string(), updated_ofd_xml.into_bytes());
    }

    // 5. 重新打包 ZIP
    let output = pack_zip(&files, &file_names)?;

    Ok(output)
}

/// 保存时给 OFD 追加一条**封口签名**（`Type="Sign"`，无视觉外观）
///
/// # 为什么需要封口
///
/// 落章时为了「允许后续继续加签」，`References` 刻意**排除**了三类文件
/// （`Annotations.xml` / `Pages/**/Annotation.xml` / `DocumentRes.xml`，
/// 见 `is_always_appended_by_later_seals`）。这是 `GB/T 33190-2016` 18.1 授权的做法，
/// 代价是「把章挪个位置」这类篡改查不出来。
///
/// 封口签名就是补上这个缺口：保存时对**全包**做一次签名，此时文档不会再变，
/// 所以可以放心把这些文件全签进去。效果是：
///
/// | | 落章签名（`Seal`） | 封口签名（`Sign`） |
/// |---|---|---|
/// | 保护范围 | 排除「后续必追加」的三类 | **全包**（除签名自身产物） |
/// | 视觉外观 | 有 `StampAnnot` + `Seal.esl` | 无 |
/// | 加签之后 | 仍可继续落章 | 理论上不应再有内容变更 |
///
/// # 与落章签名的顺序约束
///
/// 必须在 `embed_seals_to_ofd` **之后**调用 —— 它要签的是落章完成后的最终字节。
/// 反过来先封口再落章，封口签名立刻失效。
///
/// # 参数
/// - `data`: 已完成全部落章的 OFD 字节
/// - `algorithm`: 签名算法（与落章保持一致，否则验签方拿到的证书对不上）
pub fn seal_ofd_on_save(data: &[u8], algorithm: ses::SealAlgorithm) -> Result<Vec<u8>, String> {
    seal_ofd_on_save_with_anchor(data, algorithm).map(|(bytes, _anchor)| bytes)
}

/// `seal_ofd_on_save` 的完整版：封口并**同时导出锚点**
///
/// # 为什么要一起返回
///
/// 锚点（`ofd_verify::OfdAnchor`）必须描述**封口之后**的那份字节。
/// 若让调用方在 `seal_ofd_on_save` 返回后自己再算一遍，它得把整个 ZIP
/// 重新解一次；更危险的是**时间窗**：万一中间有人把 `raw_data` 换了，
/// 算出来的锚点就对不上真正保存出去的文件。一步返回能保证二者严格同源。
///
/// # 关于锚点的可信度
///
/// 锚点只是「一份描述」。它有用与否**完全取决于它被存到哪里** ——
/// 存在同一个目录里等于没存。调用方必须把它递到业务侧不易被同时改写的
/// 位置（数据库 / 邮件 / 时间戳服务）。
pub fn seal_ofd_on_save_with_anchor(
    data: &[u8],
    algorithm: ses::SealAlgorithm,
) -> Result<(Vec<u8>, crate::ofd_verify::OfdAnchor), String> {
    let (mut files, file_names) = unzip_to_map(data)?;
    let doc_root = find_doc_root(&files)?;
    let doc_xml_path = format!("{}/Document.xml", doc_root);
    if !files.contains_key(&doc_xml_path) {
        return Err(format!("未找到 {}", doc_xml_path));
    }

    // 1. 分配签名目录编号 —— 必须续接已有 `Sign_N`，不能从 0 数（同落章）
    let idx = next_sign_index(&files, &doc_root);
    let sign_dir = format!("{}/Signs/Sign_{}", doc_root, idx);
    let sign_file_path = format!("{}/Signature.xml", sign_dir);

    // 2. 装载签名列表（**必须**带上历史条目，含 `Type`；
    //    重写时把 `Type` 硬编码成 `Seal` 会把落章签名与封口签名搞混）
    let list_path = format!("{}/Signs/Signatures.xml", doc_root);
    let mut sign_entries: Vec<SignListEntry> = files
        .get(&list_path)
        .map(|b| parse_signatures_list(&String::from_utf8_lossy(b)))
        .unwrap_or_default();

    // 3. `Type="Sign"` **不需要** `Seal.esl` —— 表66 里 `Sign` 是纯数字签名，
    //    没有印章数据结构。早期误以为「所有签名都要一张图」，导致封口时也写
    //    一份 `Seal.esl`，`ofd_seals.rs` 便把它读成一枚章（幽灵章来源之一）。

    // 4. SES 参数：封口签名同样要有证书（`SES_Signature` 必带 certificate 字段）。
    //    证书/有效期统一从算法解析，**不能**沿用某一枚章的 seal_info ——
    //    封口是文档级操作，不该挂在某个具体印章上。
    let cert_der = ses::cert_der_resolved(algorithm);
    let (cert_valid_start, cert_valid_end) = ses::cert_validity_of(&cert_der)
        .unwrap_or(((2025, 1, 1, 0, 0, 0), (2030, 12, 31, 23, 59, 59)));
    let mut ses_params = ses::SesParams {
        algorithm,
        seal_name: "文档封口签名".to_string(),
        cert_der,
        sign_time: ses::current_time_tuple(),
        cert_valid_start,
        cert_valid_end,
        seal_valid_start: cert_valid_start,
        seal_valid_end: cert_valid_end,
        property_info: format!("/{}", sign_file_path),
        // 封口签名**没有** eseal —— 表66 的 `Sign` 不含印章数据结构。
        // 留空即让 `build_tbs_sign` 现场构建一个（`SES_Signature` 结构要求该字段存在），
        // 但因为没有 `Seal.esl` 与之对应，它只起占位作用。
        eseal_der_cache: None,
        ..Default::default()
    };
    ses_params.property_info = format!("/{}", sign_file_path);

    // 5. 收集保护范围：**全包**（除签名产物与 OFD.xml）
    //
    // 与落章签名不同，这里**不排除** `Annotations.xml` / 页 `Annotation.xml` /
    // `DocumentRes.xml` —— 保存之后文档不再变，正是补上这些缺口的时候。
    //
    // 排除项：
    //   · `Signs/**`：签名自身产物（含本次要写的这几个），自签无意义且循环依赖
    //   · `OFD.xml`：它的 `<Signatures>` 入口要等签名列表写完后才更新，先签后写
    //     自相矛盾
    let doc_xml_bytes = files[&doc_xml_path].clone();
    let doc_xml_hash = crypto::sm3_hash(&doc_xml_bytes);

    let mut extra_refs: Vec<(String, Vec<u8>)> = Vec::new();
    for (path, data) in files.iter() {
        if path == &doc_xml_path {
            continue; // 单独作为第一条 Reference
        }
        if path.contains("/Signs/") || path.starts_with("Signs/") {
            continue;
        }
        if path == "OFD.xml" {
            continue;
        }
        extra_refs.push((format!("/{}", path), crypto::sm3_hash(data)));
    }
    extra_refs.sort_by(|a, b| a.0.cmp(&b.0));

    // 6. 构建 `Signature.xml`
    let sign_id = format!("s{}", idx);
    let sign_xml = build_sign_xml(
        &doc_root,
        &sign_dir,
        &sign_id,
        SIGN_TYPE_SIGN,
        &doc_xml_hash,
        None, // 封口不单独签某一页：页内容已在 extra_refs 里
        &extra_refs,
        None, // 无视觉外观
        &ses_params,
    );
    let sign_xml_bytes = sign_xml.as_bytes().to_vec();

    // 7. 构建 `SignedValue.dat` —— 与落章同一套：裸 `SES_Signature`，
    //    被签内容是 `Signature.xml` 本身（验签方要重算 `SM3(Signature.xml)`
    //    比对 `TBS_Sign.dataHash`）
    let ses_sig_der = ses::build_mock_ses_signature(&ses_params, &sign_xml_bytes);
    files.insert(format!("{}/SignedValue.dat", sign_dir), ses_sig_der);
    files.insert(sign_file_path.clone(), sign_xml_bytes);

    // 8. 更新签名列表
    sign_entries.push(SignListEntry {
        id: sign_id,
        sign_type: SIGN_TYPE_SIGN.to_string(),
        base_loc: format!("/{}", sign_file_path),
    });
    files.insert(list_path.clone(), build_signatures_list_xml(&sign_entries).into_bytes());

    // 9. 更新 `OFD.xml` 的 `<Signatures>` 入口（幂等：已存在则改写文本）
    if let Some(ofd_xml_data) = files.get("OFD.xml").cloned() {
        let ofd_xml = String::from_utf8_lossy(&ofd_xml_data).to_string();
        let entry_path = format!("/{}", list_path);
        let updated = update_ofd_xml(&ofd_xml, &entry_path).ok_or_else(|| {
            "无法在 OFD.xml 中定位 <DocBody>/<DocRoot> 以插入 <Signatures>".to_string()
        })?;
        files.insert("OFD.xml".to_string(), updated.into_bytes());
    }

    // 10. 打包，并**用打包后的最终字节**计算锚点
    //
    // 顺序不能反：锚点里的 `package_sm3` 是整包 ZIP 的摘要，必须在
    // `pack_zip` 之后算。若在打包前算，得到的是内存里的「文件集合」状态，
    // 与真正落盘的字节（含 ZIP 头、压缩方式、条目顺序）必然不同 ——
    // 那种锚点永远比对不上。
    let output = pack_zip(&files, &file_names)?;

    // 用**打完包后重新解开的**内容算锚点，保证与外部审计时「拿这份字节
    // 重新解包再算」得到完全一致的结果。
    let anchor = match crate::ofd_verify::unzip_package(&output) {
        Ok(verified_files) => crate::ofd_verify::anchor_from_files(&verified_files, &output),
        Err(e) => {
            // 锚点算不出来不该让保存失败 —— 文件本身是好的。但要明确告知，
            // 否则业务侧会以为「保存成功且已锚定」，实际手里没有可比对的锚点。
            let mut a = crate::ofd_verify::OfdAnchor {
                version: 1,
                error: format!("封口已完成，但锚点计算失败（无法重新解包）: {}", e),
                ..Default::default()
            };
            a.package_sm3 = crate::crypto::sm3_hash_hex(&output);
            a
        }
    };

    Ok((output, anchor))
}

/// 解析 Document.xml 里的 `<Page ID BaseLoc>` 列表（按文档顺序）
///
/// 返回 `(page_id, base_loc)`，`base_loc` 是相对 `doc_root` 的路径，
/// 可能是 `Pages/Page_1.xml`（扁平）或 `Pages/Page_1/Content.xml`（目录）。
fn parse_document_pages(doc_xml: &[u8]) -> Vec<(u32, String)> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let xml = String::from_utf8_lossy(doc_xml);
    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut pages: Vec<(u32, String)> = Vec::new();

    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if local_name(e.name().as_ref()) == "Page" {
                    let id = attr(e, "ID").and_then(|s| s.trim().parse::<u32>().ok());
                    let loc = attr(e, "BaseLoc");
                    if let (Some(id), Some(loc)) = (id, loc) {
                        if !loc.trim().is_empty() {
                            pages.push((id, loc.trim().to_string()));
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    pages
}

/// 拼接 `doc_root` 与 `BaseLoc`，兼容前导 `/`（表示包内绝对路径）
fn join_path(doc_root: &str, base_loc: &str) -> String {
    if base_loc.starts_with('/') {
        base_loc[1..].to_string()
    } else if doc_root.is_empty() {
        base_loc.to_string()
    } else {
        format!("{}/{}", doc_root, base_loc)
    }
}

/// 取元素去掉命名空间前缀后的本地名（`ofd:Page` → `Page`）
fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    match s.rfind(':') {
        Some(pos) => s[pos + 1..].to_string(),
        None => s.to_string(),
    }
}

/// 读元素属性（按本地名匹配，不区分命名空间前缀）
fn attr(e: &quick_xml::events::BytesStart, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if local_name(a.key.as_ref()) == key {
            return Some(String::from_utf8_lossy(&a.value).to_string());
        }
    }
    None
}

/// 查找 OFD 文档根路径 (如 "Doc_0")
fn find_doc_root(files: &std::collections::HashMap<String, Vec<u8>>) -> Result<String, String> {
    // 优先从 OFD.xml 解析 DocRoot
    if let Some(ofd_xml_data) = files.get("OFD.xml") {
        let ofd_xml = String::from_utf8_lossy(ofd_xml_data);
        // 查找 <DocRoot>Doc_0/Document.xml</DocRoot>
        if let Some(start) = ofd_xml.find("<ofd:DocRoot>") {
            let content_start = start + "<ofd:DocRoot>".len();
            if let Some(end) = ofd_xml[content_start..].find("</ofd:DocRoot>") {
                let doc_root_path = &ofd_xml[content_start..content_start + end];
                // 提取 Doc_0 部分
                if let Some(slash_pos) = doc_root_path.find('/') {
                    return Ok(doc_root_path[..slash_pos].to_string());
                }
                return Ok(doc_root_path.to_string());
            }
        }
        // 也尝试不带命名空间前缀
        if let Some(start) = ofd_xml.find("<DocRoot>") {
            let content_start = start + "<DocRoot>".len();
            if let Some(end) = ofd_xml[content_start..].find("</DocRoot>") {
                let doc_root_path = &ofd_xml[content_start..content_start + end];
                if let Some(slash_pos) = doc_root_path.find('/') {
                    return Ok(doc_root_path[..slash_pos].to_string());
                }
                return Ok(doc_root_path.to_string());
            }
        }
    }

    // 回退: 查找 Doc_N/Document.xml
    for name in files.keys() {
        if name.ends_with("/Document.xml") && name.contains("Doc_") {
            if let Some(slash_pos) = name.find('/') {
                return Ok(name[..slash_pos].to_string());
            }
        }
    }

    Err("未找到OFD文档根路径".to_string())
}

/// 取出印章的 PNG 字节和原始像素尺寸
///
/// `seal.seal_info.seal_image` 是 **base64 编码的 PNG**（前端 `previewSealImage`
/// 统一重编码过，可能是 data URL 前缀形式）。返回 `(png_bytes, width_px, height_px)`。
///
/// 尺寸用于生成 `<ImageObject>` 的 `Boundary` / `CTM` —— OFD 里图片是按
/// 「把图放进 Boundary 指定的矩形」来画的，`CTM` 里的缩放必须与像素尺寸匹配，
/// 否则印章会被压扁或拉伸。
fn seal_png_bytes(seal: &PlacedSeal) -> Option<(Vec<u8>, u32, u32)> {
    let raw = seal.seal_info.seal_image.trim();
    if raw.is_empty() {
        return None;
    }
    // 兼容 data URL 前缀：`data:image/png;base64,xxxx`
    let b64 = match raw.find("base64,") {
        Some(pos) => &raw[pos + "base64,".len()..],
        None => raw,
    };
    let png = BASE64.decode(b64.trim()).ok()?;
    // 复用唯一的 PNG 解析器（render::decode_png_to_rgba），只取尺寸
    let (w, h, _rgba) = crate::render::decode_png_to_rgba(&png)?;
    Some((png, w, h))
}

/// 每次签署至少消耗的 ID 个数（图片资源 + 外观对象 + 注释各一个）
const IDS_PER_SEAL: u32 = 3;

/// `MaxUnitID` 一次性预留的 ID 额度
///
/// ## 为什么必须预留
///
/// `MaxUnitID` 是「文档内已用 ID 的上界」。若每落一枚章都按实际用量把上界抬高 3，
/// 那么 **`Document.xml` 每落一枚章都会变** —— 而 `Document.xml` 在每枚章的
/// `References` 保护列表里。后果是：第 1 枚章签完后，第 2 枚章把 `Document.xml`
/// 的 `MaxUnitID` 一改，第 1 枚章的 `CheckValue` 立刻作废，任何验签器都判
/// 「签名后文档已被修改」。用户看到的就是「先盖的章永远验证失败」。
///
/// 预留一次之后，后续落章只在额度内耗尽，`Document.xml` 不再变动。
/// 1000 按每枚 3 个 ID 算够 333 枚章；耗尽后会再预留一次。
const MAX_UNIT_ID_RESERVE: u32 = 1000;

/// 扫描包内**实际已被占用**的最大数字 ID
///
/// `MaxUnitID` 只在 `Document.xml` 里声明一个上界，而且可能被本引擎预留成远大于
/// 实际用量的值。若直接拿它当「下一个可用 ID」的起点，预留出来的空间会被当成
/// 已用，ID 一路虚涨。因此必须**扫真正的 ID**：
///
/// - 扫所有 `.xml`（含各页 `Content.xml`、`Annotation.xml`、`DocumentRes.xml`）
/// - 匹配 `ID="123"` / `ID='123'`，覆盖 `ID` 与 `ResourceID` 两种属性
///   （后者也占同一个 ID 空间）
/// - 解析不出数字的（如签名 ID `s0`、图层 ID `L1`）自动跳过
fn scan_used_ids(files: &std::collections::HashMap<String, Vec<u8>>) -> u32 {
    let mut max_id = 0u32;
    for (name, data) in files.iter() {
        if !name.to_lowercase().ends_with(".xml") {
            continue;
        }
        let Ok(xml) = std::str::from_utf8(data) else {
            continue;
        };
        for pat in ["ID=\"", "ID='"] {
            let quote = match pat.as_bytes().last() {
                Some(q) => *q as char,
                None => continue,
            };
            let mut pos = 0usize;
            while let Some(p) = xml[pos..].find(pat) {
                let start = pos + p + pat.len();
                let rest = &xml[start..];
                let end = rest.find(quote).unwrap_or(0);
                if end > 0 {
                    if let Ok(n) = rest[..end].trim().parse::<u32>() {
                        max_id = max_id.max(n);
                    }
                }
                pos = start + end.max(1);
            }
        }
    }
    max_id
}

/// 从 `Document.xml` 读 `<MaxUnitID>`
///
/// OFD 规定文档内所有对象 ID 共享一个 ID 空间，`<MaxUnitID>` 是已用的最大值。
/// 写新对象（图片资源、注释、外观对象）时必须从它往后取号，否则与正文对象撞号，
/// 阅读器可能只渲染其中一个。
fn read_max_unit_id(doc_xml: &[u8]) -> Option<u32> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let xml = String::from_utf8_lossy(doc_xml);
    let mut r = Reader::from_str(&xml);
    r.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut in_max = false;

    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                if local_name(e.name().as_ref()) == "MaxUnitID" {
                    in_max = true;
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_max {
                    return e.unescape().unwrap_or_default().trim().parse::<u32>().ok();
                }
            }
            Ok(Event::End(ref e)) => {
                if local_name(e.name().as_ref()) == "MaxUnitID" {
                    in_max = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    None
}

/// 推出某页的 Annotation 文件在包内的路径
///
/// OFD 两种布局下注释文件的位置规律：
///   · 目录式：页内容 `Pages/Page_1/Content.xml` → 注释 `Pages/Page_1/Annotation.xml`
///   · 扁平式：页内容 `Pages/Page_1.xml`        → 注释 `Pages/Page_1/Annotation.xml`
///
/// 注意扁平式不能简单地把 `.xml` 换成 `/Annotation.xml`（那会得到 `Pages/Page_1/Annotation.xml`，
/// 其实也对），但目录式必须放在 `Content.xml` 同级。统一规则：
/// 取页文件的**目录部分**，拼 `Annotation.xml`。
fn page_annotation_path(page_xml_path: &str, page_base_loc: &str, doc_root: &str) -> String {
    // 目录式：.../Page_1/Content.xml → 父目录 .../Page_1
    // 扁平式：.../Page_1.xml        → 父目录 .../Pages
    // 扁平式若直接用父目录会与所有页共用同一个 Annotation.xml，仍然可用
    // （PageAnnot 是按页独立的，Annotations.xml 会做 PageID → FileLoc 映射），
    // 但为了页面之间互不干扰，扁平式改为 `Page_1/Annotation.xml`（专属子目录）。
    let is_flat = !page_base_loc.to_lowercase().ends_with("/content.xml");
    if is_flat {
        // .../Pages/Page_1.xml → .../Pages/Page_1/Annotation.xml
        let stem = page_xml_path
            .rsplit_once('/')
            .map(|(dir, file)| {
                let base = file.trim_end_matches(".xml").trim_end_matches(".XML");
                format!("{}/{}/Annotation.xml", dir, base)
            })
            .unwrap_or_else(|| format!("{}/Annotation.xml", page_xml_path));
        let _ = doc_root;
        stem
    } else {
        let dir = page_xml_path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        format!("{}/Annotation.xml", dir)
    }
}

/// 收集「除 Document.xml + 本页 Content.xml 之外」还需纳入签名保护的文件
///
/// ## 为什么必须扩大保护范围（P0-4c）
///
/// OFD 的验签模型是「**逐个文件算摘要，与 `References/CheckValue` 比对**」
/// （见 `GB/T 33190-2016` 18.2）。`References` 里没列的文件，
/// **完全不受签名保护** —— 改了也不影响验签结果。
///
/// 章的外观实际依赖三类文件：
///
/// | 文件 | 作用 | 不签的后果 |
/// |---|---|---|
/// | `Doc_0/Annotations.xml` | 页注释入口（PageID → FileLoc） | 被改指向别的注释文件，章消失 |
/// | `Doc_0/Pages/Page_N/Annotation.xml` | Stamp 注释 + ImageObject | **换图/挪章查不出来** |
/// | `Doc_0/DocumentRes.xml` | 图片资源注册（MultiMedias） | 换 ResourceID 指向别的图 |
/// | `Doc_0/Res/Seal_N.png` | 印章图片本体 | **直接换掉图片内容** |
/// | `Doc_0/PublicRes.xml` | 字体等公共资源 | 改动影响版面 |
///
/// 只签 `Document.xml` + 单页 `Content.xml` 时，攻击者可以随手改
/// `Page_1/Annotation.xml` 把章挪到任意位置，摘要校验照样通过。
///
/// # 参数
/// - `files`: 当前包内全部文件（已含本轮新写入的注释/资源）
/// - `doc_root`: 文档根目录名（如 `Doc_0`）
/// - `page_xml_path`: 本签名对应的页内容文件路径（**已由调用方单独签，这里跳过**）
///
/// # 返回
/// `(包内绝对路径, SM3 摘要)` 列表，顺序稳定（按路径排序）以便输出可复现。
fn collect_extra_refs(
    files: &std::collections::HashMap<String, Vec<u8>>,
    doc_root: &str,
    page_xml_path: &str,
) -> Vec<(String, Vec<u8>)> {
    // 已由主流程单独签的文件，以及签名自身产物（自签无意义、且会循环依赖）
    let skip: std::collections::HashSet<String> = [
        format!("{}/Document.xml", doc_root),
        page_xml_path.to_string(),
    ]
    .into_iter()
    .collect();

    let mut refs: Vec<(String, Vec<u8>)> = Vec::new();

    for (path, data) in files.iter() {
        if skip.contains(path) {
            continue;
        }
        // 【关键】后续落章**必然追加**的结构文件，不进保护范围。
        // 详见 `is_always_appended_by_later_seals` —— 不排除它们，
        // 第 2 枚章一落，第 1 枚章的摘要立刻作废（用户看到「先盖的章验证失败」）。
        if is_always_appended_by_later_seals(doc_root, path) {
            continue;
        }
        // 签名目录（Sign_N/*）不进摘要：`SignedValue.dat` 是签名值本身，
        // `Signature.xml` 正在构建中，`Seal.esl` 的公钥证书已随 SES 内嵌。
        // 把它们列进 References 会形成自引用，且标准也只要求保护文档内容。
        if path.contains("/Signs/") || path.starts_with("Signs/") {
            continue;
        }
        // 包外结构文件不进摘要：`OFD.xml` 的 `<Signatures>` 是在签名**之后**才写入的，
        // 签它会导致「先签后写」自相矛盾；标准也把 OFD.xml 排除在保护外。
        if path == "OFD.xml" {
            continue;
        }

        refs.push((format!("/{}", path), crypto::sm3_hash(data)));
    }

    // 顺序稳定，便于复现与比对
    refs.sort_by(|a, b| a.0.cmp(&b.0));
    refs
}

/// 后续落章**必然追加**内容的结构文件 —— 不进任何一枚章的保护列表
///
/// ## 为什么必须排除（「先盖的章永远验证失败」的根因）
///
/// 本项目是「落一枚章嵌一次」。盖第 2 枚章时，必然要追加这三类内容：
///
/// | 文件 | 为什么必被追加 |
/// |---|---|
/// | `Annotations.xml` | 页注释入口，新落章要补 `PageID → FileLoc` 映射 |
/// | `Pages/Page_N/Annotation.xml` | 每枚章都追加一条 `Type="Stamp"` 注释 |
/// | `DocumentRes.xml` | 每枚章都要注册一张新图片资源 |
///
/// 若把它们签进 `References`，第 2 枚章一落，第 1 枚章的 SM3 立刻不符，
/// 任何合规验签器都判「签名后文档已被修改」（`GB/T 33476.3` 7.2 验章流程）。
/// 实测：`Sign_0` 11 项里恰有这 3 项不符，`Sign_1` 12 项全对。
///
/// ## 标准依据
///
/// `GB/T 33190-2016` 18.1 明确：**「当允许下次继续添加签名时，该文件不会被包含到
/// 本次签名的保护文件列表（References）中」**。会签场景就是要让这些「后续必然追加」
/// 的文件脱离保护范围 —— 这是标准授权的做法，不是偷工减料。
///
/// **代价（必须知情）**：这几项不签之后，「把章挪到别处」这类篡改无法靠摘要查出。
/// 要兼顾需双层签名（首章不封口 + 末章封口全包），属后续增强。
fn is_always_appended_by_later_seals(doc_root: &str, path: &str) -> bool {
    if path == format!("{}/Annotations.xml", doc_root) {
        return true;
    }
    // 各页的注释文件：`{doc_root}/Pages/**/Annotation.xml`
    if path.starts_with(&format!("{}/Pages/", doc_root)) && path.ends_with("/Annotation.xml") {
        return true;
    }
    if path == format!("{}/DocumentRes.xml", doc_root) {
        return true;
    }
    false
}

/// 生成一个 `<Annot Type="Stamp">` 片段
///
/// 结构参照 GB/T 33190-2016 第 15 章（注释）+ 表51（Appearance）：
/// ```xml
/// <ofd:Annot ID=".." Type="Stamp" Creator=".." LastModTime="..">
///   <ofd:Appearance Boundary="x y w h">
///     <ofd:ImageObject ID=".." ResourceID=".." Boundary="0 0 w h" CTM="w 0 0 h 0 0"/>
///   </ofd:Appearance>
/// </ofd:Annot>
/// ```
///
/// 坐标单位是 **mm**，`Appearance@Boundary` 是注释在页面上的位置，
/// 内部 `ImageObject@Boundary` 是相对该位置的局部坐标（从 0 0 起）。
///
/// ## CTM 的正确写法：`[w 0 0 h 0 0]`，不是 `[w/iw 0 0 h/ih 0 0]`
///
/// OFD 里 `ImageObject` 的语义是「**把整张图铺满 CTM 变换后的单位方框**」，
/// 而不是「1 个图像像素 = 1 个用户单位」。证据是真实文件的写法
/// （`loan.ofd` 的水印注释）：
/// ```xml
/// <ofd:ImageObject ResourceID="161" Boundary="0 0 19.05 8.46"
///                  CTM="19.05 0 0 8.46 0 0"/>
/// ```
/// 图片本身是 161.png，像素尺寸远大于 19.05 —— 但 CTM 直接写目标的毫米尺寸，
/// 说明阅读器是把「单位方框 (0,0)-(1,1)」映射到 (0,0)-(w,h)，再把图片拉伸填满。
///
/// 我方 `render_ofd_image` 也正是这个语义：有 CTM 时执行
/// `ctx.transform(ctm)` 后 `drawImage(tmp, 0, 0, 1, 1)`。所以这里必须写 `w h`，
/// 写成 `w/iw` 只会画出 `w/iw` 毫米大的一小块（印章小到看不见）。
fn build_stamp_annot_xml(
    annot_id: u32,
    obj_id: u32,
    media_id: u32,
    _img_w_px: u32,
    _img_h_px: u32,
    seal: &PlacedSeal,
) -> String {
    const PT_TO_MM: f64 = 25.4 / 72.0;

    // 印章在页面上的位置与尺寸（pt → mm）
    let x = seal.x * PT_TO_MM;
    let y = seal.y * PT_TO_MM;
    let w = seal.width * PT_TO_MM;
    let h = seal.height * PT_TO_MM;

    let creator = xml_escape(
        seal.seal_info.signer_name.clone()
            .unwrap_or_else(|| seal.seal_info.seal_name.clone())
            .as_str(),
    );

    format!(
        concat!(
            "<ofd:Annot ID=\"{annot_id}\" Type=\"Stamp\" Creator=\"{creator}\">",
            "<ofd:Appearance Boundary=\"{bx:.3} {by:.3} {bw:.3} {bh:.3}\">",
            "<ofd:ImageObject ID=\"{obj_id}\" ResourceID=\"{media_id}\" ",
            "Boundary=\"0 0 {bw:.3} {bh:.3}\" CTM=\"{bw:.4} 0 0 {bh:.4} 0 0\"/>",
            "</ofd:Appearance>",
            "</ofd:Annot>"
        ),
        annot_id = annot_id,
        creator = creator,
        bx = x, by = y, bw = w, bh = h,
        obj_id = obj_id,
        media_id = media_id,
    )
}

/// XML 属性值转义（只处理会破坏属性引号的最小集合）
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// 把印章图片注册进 `DocumentRes.xml` 的 `<MultiMedias>`
///
/// 新建 `{doc_root}/Res/Seal_N.png`，并在文档资源索引里追加
/// `<MultiMedia ID=".." Type="Image" Format="png"><MediaFile>Seal_N.png</MediaFile></MultiMedia>`。
///
/// 若文档没有 `DocumentRes.xml`，则新建一个并在 `Document.xml` 里挂上引用 ——
/// 缺少 `<DocumentRes>` 指向时，`ImageObject@ResourceID` 无处可查，图片不会被渲染。
///
/// ⚠️ `res_files` 里的第三个元素是**调用方已经分配好的 MultiMedia ID**，
/// 必须原样使用。早先这里用 `first_id + i` 重新编号，与实际写进
/// `ImageObject@ResourceID` 的值脱节（实测注释里是 1001、资源表里是 1004），
/// 阅读器按 ResourceID 查不到图片 → 印章不显示。
fn register_image_resources(
    files: &mut std::collections::HashMap<String, Vec<u8>>,
    doc_root: &str,
    res_files: &[(String, Vec<u8>, u32)],
) -> Result<(), String> {
    // 1. 先把图片字节写进包内
    for (rel_name, bytes, _id) in res_files {
        // rel_name 形如 "Res/Seal_0.png"，落到 {doc_root}/Res/Seal_0.png
        let full = format!("{}/{}", doc_root, rel_name);
        files.insert(full, bytes.clone());
    }

    // 2. 更新或新建 DocumentRes.xml
    let res_xml_path = format!("{}/DocumentRes.xml", doc_root);
    // ID 必须与注释里 ImageObject@ResourceID 完全一致，直接用调用方分配的号
    let mut media_entries = String::new();
    for (rel_name, _bytes, id) in res_files.iter() {
        // rel_name = "Res/Seal_0.png" → 只取文件名，因为 BaseLoc="Res" 已经是目录
        let fname = rel_name.rsplit('/').next().unwrap_or(rel_name);
        media_entries.push_str(&format!(
            "<ofd:MultiMedia ID=\"{}\" Type=\"Image\" Format=\"png\">\
<ofd:MediaFile>{}</ofd:MediaFile></ofd:MultiMedia>",
            id, fname
        ));
    }

    match files.get(&res_xml_path).cloned() {
        Some(existing) => {
            let xml = String::from_utf8_lossy(&existing).to_string();
            let (open, close) = namespace_tags(&xml, "MultiMedias");
            let updated = if xml.contains("<ofd:MultiMedias") || xml.contains("<MultiMedias") {
                // 已有 MultiMedias：把新条目插到结束标签前
                match xml.find(&close) {
                    Some(pos) => {
                        let mut s = String::with_capacity(xml.len() + media_entries.len());
                        s.push_str(&xml[..pos]);
                        s.push_str(&media_entries);
                        s.push_str(&xml[pos..]);
                        s
                    }
                    None => return Err("DocumentRes.xml 中 <MultiMedias> 未闭合".to_string()),
                }
            } else {
                // 没有 MultiMedias：整个插到 </Res> 前
                match xml.rfind("</ofd:Res>").or_else(|| xml.rfind("</Res>")) {
                    Some(pos) => {
                        let mut s = String::with_capacity(xml.len() + media_entries.len() + 32);
                        s.push_str(&xml[..pos]);
                        s.push_str(&open);
                        s.push_str(&media_entries);
                        s.push_str(&close);
                        s.push_str(&xml[pos..]);
                        s
                    }
                    None => return Err("DocumentRes.xml 中找不到 <Res> 结束标签".to_string()),
                }
            };
            files.insert(res_xml_path, updated.into_bytes());
        }
        None => {
            // 没有 DocumentRes.xml：新建，并在 Document.xml 里挂引用
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<ofd:Res xmlns:ofd=\"{ns}\" BaseLoc=\"Res\">\
<ofd:MultiMedias>{entries}</ofd:MultiMedias></ofd:Res>",
                ns = OFD_NS,
                entries = media_entries
            );
            files.insert(res_xml_path.clone(), xml.into_bytes());

            // ⚠️ 必须在 Document.xml 的 <CommonData> 里挂 <DocumentRes> 引用。
            // 只有资源文件、没有引用时，标准阅读器根本不知道它存在
            // （我方解析器是按默认路径 DocumentRes.xml 兜底找的，所以自家能显示，
            //  第三方一律看不到图 —— 这正是"福昕打开没有印章"的另一半原因）。
            let doc_path = format!("{}/Document.xml", doc_root);
            if let Some(doc_bytes) = files.get(&doc_path).cloned() {
                let doc = String::from_utf8_lossy(&doc_bytes).to_string();
                if !doc.contains("DocumentRes") {
                    if let Some(updated) = insert_into_common_data(&doc, "DocumentRes", "DocumentRes.xml") {
                        files.insert(doc_path, updated.into_bytes());
                    }
                }
            }
        }
    }

    Ok(())
}

/// 把 `<X>value</X>` 插进 `Document.xml` 的 `<CommonData>` 里
///
/// `DocumentRes` 按 GB/T 33190-2016 属于 `<CommonData>` 下的节点（与 `<PageArea>` 同级）。
/// 同时处理两种命名空间写法，并保证 `<CommonData>` 缺失时先补出来。
fn insert_into_common_data(doc: &str, tag: &str, value: &str) -> Option<String> {
    let (open, close) = namespace_tags(doc, tag);
    let elem = format!("{}{}{}", open, value, close);

    // 已有 <CommonData>：插到它的结束标签前
    for end_tag in ["</ofd:CommonData>", "</CommonData>"] {
        if let Some(pos) = doc.rfind(end_tag) {
            let mut s = String::with_capacity(doc.len() + elem.len());
            s.push_str(&doc[..pos]);
            s.push_str(&elem);
            s.push_str(&doc[pos..]);
            return Some(s);
        }
    }

    // 没有 <CommonData>：先造一个，插到 </Document> 前
    let (cd_open, cd_close) = namespace_tags(doc, "CommonData");
    let block = format!("{}{}{}", cd_open, elem, cd_close);
    for end_tag in ["</ofd:Document>", "</Document>"] {
        if let Some(pos) = doc.rfind(end_tag) {
            let mut s = String::with_capacity(doc.len() + block.len());
            s.push_str(&doc[..pos]);
            s.push_str(&block);
            s.push_str(&doc[pos..]);
            return Some(s);
        }
    }
    None
}

/// 确保 `Document.xml` 的 `<CommonData>` 里有 `<MaxUnitID>`，且不小于实际用到的最大值
///
/// OFD 的 ID 空间全局唯一，`<MaxUnitID>` 是已用最大值。原文件可能根本没有这个节点
/// （`sample.ofd` 就没有），补写之后第三方阅读器才知道 ID 的上界。
fn ensure_max_unit_id(doc: &str, needed_max: u32) -> Option<String> {
    if let Some(pos) = doc.find("<ofd:MaxUnitID>").or_else(|| doc.find("<MaxUnitID>")) {
        // 已存在：取出原值，只有比 needed_max 小时才改写
        let start = pos;
        let tag_end = doc[start..].find('>')? + start + 1;
        let val_end = doc[tag_end..].find('<')? + tag_end;
        let cur: u32 = doc[tag_end..val_end].trim().parse().unwrap_or(0);
        if cur >= needed_max {
            return None;
        }
        let mut s = String::with_capacity(doc.len() + 8);
        s.push_str(&doc[..tag_end]);
        s.push_str(&needed_max.to_string());
        s.push_str(&doc[val_end..]);
        return Some(s);
    }
    // 不存在：往 <CommonData> 里补一个
    insert_into_common_data(doc, "MaxUnitID", &needed_max.to_string())
}

/// 按原文件的命名空间写法，返回一对开/闭标签
///
/// 同 `update_ofd_xml` 的考虑：OFD 有两种根元素形态，
///   · 前缀式：`<ofd:OFD xmlns:ofd="...">`  → 用 `<ofd:X>` / `</ofd:X>`
///   · 默认式：`<OFD xmlns="...">`          → 用 `<X>` / `</X>`
/// 混用会产出 `unbound prefix` 的非法 XML。
fn namespace_tags(xml: &str, tag: &str) -> (String, String) {
    let use_prefix = xml.contains("<ofd:Res") || xml.contains("<ofd:Document") || xml.contains("<ofd:OFD");
    if use_prefix {
        (format!("<ofd:{}>", tag), format!("</ofd:{}>", tag))
    } else {
        (format!("<{}>", tag), format!("</{}>", tag))
    }
}

/// 把累积的 `Type="Stamp"` 注释写入各页的 Annotation.xml
///
/// 三种情形：
///   1. 页已有 Annotation.xml → 把 `<Annot>` 片段插到 `</PageAnnot>` 前
///   2. 页没有 Annotation.xml → 新建
///   3. 无论新建还是已有，都要确保 `Annotations.xml` 里有 `PageID → FileLoc` 映射，
///      否则阅读器根本不知道这一页有注释文件
fn write_page_annotations(
    files: &mut std::collections::HashMap<String, Vec<u8>>,
    doc_root: &str,
    appends: &std::collections::HashMap<String, Vec<String>>,
    need_create: &std::collections::HashSet<String>,
) -> Result<(), String> {
    // 页 Annotation 路径 → 该页的 PageID（从 Document.xml 反查）
    let doc_xml_path = format!("{}/Document.xml", doc_root);
    let doc_xml = files.get(&doc_xml_path)
        .ok_or_else(|| format!("未找到 {}", doc_xml_path))?
        .clone();
    let doc_pages = parse_document_pages(&doc_xml);

    // Annotation.xml 路径 → PageID
    let mut path_to_page_id: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for (pid, base_loc) in &doc_pages {
        let p = join_path(doc_root, base_loc);
        let annot = page_annotation_path(&p, base_loc, doc_root);
        path_to_page_id.insert(annot, *pid);
    }

    let mut new_page_locs: Vec<(u32, String)> = Vec::new();

    for (annot_path, fragments) in appends {
        let body = fragments.join("");
        let xml = if need_create.contains(annot_path) {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<ofd:PageAnnot xmlns:ofd=\"{ns}\">{body}</ofd:PageAnnot>",
                ns = OFD_NS,
                body = body
            )
        } else {
            let existing = files.get(annot_path)
                .map(|b| String::from_utf8_lossy(b).to_string())
                .unwrap_or_default();
            match existing.rfind("</ofd:PageAnnot>").or_else(|| existing.rfind("</PageAnnot>")) {
                Some(pos) => {
                    let mut s = String::with_capacity(existing.len() + body.len());
                    s.push_str(&existing[..pos]);
                    s.push_str(&body);
                    s.push_str(&existing[pos..]);
                    s
                }
                None => return Err(format!("{} 中找不到 </PageAnnot>", annot_path)),
            }
        };
        files.insert(annot_path.clone(), xml.into_bytes());

        if let Some(pid) = path_to_page_id.get(annot_path) {
            // FileLoc 相对 doc_root，形如 "Pages/Page_1/Annotation.xml"
            let loc = annot_path
                .strip_prefix(&format!("{}/", doc_root))
                .unwrap_or(annot_path)
                .to_string();
            new_page_locs.push((*pid, loc));
        }
    }

    // 更新 Annotations.xml（文档级注释索引）
    if !new_page_locs.is_empty() {
        let annot_idx_path = format!("{}/Annotations.xml", doc_root);
        let entry_xml: String = new_page_locs.iter()
            .map(|(pid, loc)| format!(
                "<ofd:Page PageID=\"{}\"><ofd:FileLoc>{}</ofd:FileLoc></ofd:Page>",
                pid, loc
            ))
            .collect();

        match files.get(&annot_idx_path).cloned() {
            Some(existing) => {
                let xml = String::from_utf8_lossy(&existing).to_string();
                // 跳过已注册过同一 PageID 的条目，避免重复
                let mut to_add = String::new();
                for (pid, loc) in &new_page_locs {
                    let marker = format!("PageID=\"{}\"", pid);
                    if xml.contains(&marker) {
                        continue;
                    }
                    to_add.push_str(&format!(
                        "<ofd:Page PageID=\"{}\"><ofd:FileLoc>{}</ofd:FileLoc></ofd:Page>",
                        pid, loc
                    ));
                }
                if !to_add.is_empty() {
                    match xml.rfind("</ofd:Annotations>").or_else(|| xml.rfind("</Annotations>")) {
                        Some(pos) => {
                            let mut s = String::with_capacity(xml.len() + to_add.len());
                            s.push_str(&xml[..pos]);
                            s.push_str(&to_add);
                            s.push_str(&xml[pos..]);
                            files.insert(annot_idx_path, s.into_bytes());
                        }
                        None => return Err("Annotations.xml 中找不到 </Annotations>".to_string()),
                    }
                }
            }
            None => {
                let xml = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<ofd:Annotations xmlns:ofd=\"{ns}\">{entries}</ofd:Annotations>",
                    ns = OFD_NS,
                    entries = entry_xml
                );
                files.insert(annot_idx_path, xml.into_bytes());

                // Document.xml 必须指向 Annotations.xml，否则索引文件形同不存在
                let mut doc = String::from_utf8_lossy(&doc_xml).to_string();
                if !doc.contains("<Annotations") {
                    if let Some(pos) = doc.rfind("</ofd:Document>").or_else(|| doc.rfind("</Document>")) {
                        let (open, close) = namespace_tags(&doc, "Annotations");
                        let tag = format!("{}{}{}", open, "Annotations.xml", close);
                        doc.insert_str(pos, &tag);
                        files.insert(doc_xml_path, doc.into_bytes());
                    }
                }
            }
        }
    }

    Ok(())
}

/// 签名类型 —— `GB/T 33190-2016` 表66 的 `Type` 属性只允许两个取值
///
/// | 值 | 含义 | 本引擎用途 |
/// |---|---|---|
/// | `Seal` | 安全签章（带印章外观，`SignedValue.dat` 必须是 SES） | 用户落章 |
/// | `Sign` | 纯数字签名（无外观） | 保存时封口 |
///
/// 表66 原文：「`Type` 安全标识类型，可选，默认为 `Seal`。`Seal` 表示安全签章，
/// `Sign` 表示纯数字签名」。**没有第三种**，写别的值严格阅读器直接忽略这条签名。
pub const SIGN_TYPE_SEAL: &str = "Seal";
/// 纯数字签名（无视觉外观），保存封口用
pub const SIGN_TYPE_SIGN: &str = "Sign";

/// 签名列表条目（`Signs/Signatures.xml` 里的一行）
///
/// 早先这里是裸元组 `(id, base_loc)`，`Type="Seal"` 在生成时硬编码 ——
/// 加了封口签名（`Type="Sign"`）之后必须把类型带上，否则封口签名会被
/// 登记成「签章」，福昕按 `Seal` 去要求它有 `Seal.esl` 与 `StampAnnot`，
/// 找不到就判该签名无效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignListEntry {
    /// 签名标识，如 `s0`
    pub id: String,
    /// `Seal` / `Sign`（见表66）
    pub sign_type: String,
    /// 描述文件的包内绝对路径，如 `/Doc_0/Signs/Sign_0/Signature.xml`
    pub base_loc: String,
}

/// 视觉外观规格 —— 只有 `Type="Seal"` 的签名才有
struct StampSpec<'a> {
    /// 落章坐标（pt），写进 `StampAnnot@Boundary` 前会转 mm
    seal: &'a PlacedSeal,
    /// 页的 `ID`（OFD 从 1 开始），写进 `StampAnnot@PageRef`
    page_id: u32,
    /// 页面注释的 `Annot@ID`，写进 `StampAnnot@ID`（标准表69 要求两者一致）
    annot_id: u32,
}

/// 构建签名描述文件（`Sign_N/Signature.xml`）—— GB/T 33190-2016 第 18.2 章
///
/// `Signature.xml` 的根节点是 **`<ofd:Signature>`**（单数），不是 `<ofd:Signatures>`。
/// 后者是 `Signatures.xml`（签名列表）的根节点，两者是不同文件。
///
/// # 一条函数覆盖两种签名
///
/// 签章（`Seal`）与封口（`Sign`）的差异只有两处：
/// ① 有无 `<StampAnnot>` + `<ofd:Seal>` 这段视觉外观；
/// ② `References` 里有没有单独的页内容文件（封口签的是全包，页文件在 `extra_refs` 里）。
///
/// 两个签名共用同一份骨架 —— **不要为了「封口看着简单」另写一个拼 XML 的函数**，
/// 那样任何一处结构调整（比如给 `SignedInfo` 加字段）都会只改一半。
///
/// # 参数
/// - `sign_id`: 签名标识，如 `s0`。**必须与 `Signatures.xml` 里
///   `<Signature ID="...">` 的值完全相同** —— `GM/T 0099-2020` 表 B.1
///   明确要求「`ID` 应与指向文件中根节点标识一致」。福昕按列表遍历签名时，
///   会拿列表里的 `ID` 去比对描述文件根节点的 `ID`，对不上就判定这条签名
///   记录无效、直接忽略 —— 表现就是「左侧连『管理数字签名』入口都不出现」。
/// - `sign_type`: `Seal` / `Sign`（表66）
/// - `doc_xml_hash`: `Document.xml` 定稿后的 SM3。**必须在所有改写步骤之后算**
/// - `page_ref`: 本签名单独签的页内容文件 `(相对路径, SM3)`。
///   落章时传 `Some`；封口时传 `None`（页文件走 `extra_refs` 全量覆盖）
/// - `stamp`: 视觉外观。封口传 `None`
fn build_sign_xml(
    doc_root: &str,
    sign_dir: &str,
    sign_id: &str,
    sign_type: &str,
    doc_xml_hash: &[u8],
    page_ref: Option<(&str, &[u8])>,
    extra_refs: &[(String, Vec<u8>)],
    stamp: Option<StampSpec>,
    ses_params: &ses::SesParams,
) -> String {
    let doc_xml_hash_b64 = BASE64.encode(doc_xml_hash);

    // 签名时间格式：标准表67 示例是 `20240229124528`（14 位，无分隔无时区）。
    // 旧实现写 `2026-07-10T16:30:00+08:00`（ISO 8601 带时区），
    // 部分阅读器按 xsd:string 直接比较/解析会失配。
    let sign_time = format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        ses_params.sign_time.0, ses_params.sign_time.1, ses_params.sign_time.2,
        ses_params.sign_time.3, ses_params.sign_time.4, ses_params.sign_time.5
    );

    // ## FileRef 必须用**包内绝对路径**（以 `/` 开头）
    //
    // 标准表68 明确写「指向包内的文件，使用绝对路径」，示例也是 `/Doc_0/Document.xml`。
    // 旧实现写 `../../Document.xml` 相对路径 —— 多数阅读器容忍，但严格实现会拒。
    let signed_value_path = format!("/{}/SignedValue.dat", sign_dir);
    let seal_esl_path = format!("/{}/Seal.esl", sign_dir);

    let signature_method = ses_params.algorithm.signature_oid();

    // ## 逐条 Reference
    //
    // 只签 `Document.xml` + 单页 `Content.xml` 是**不够的**：章的外观挂在页
    // `Annotation.xml` 上、图片挂在 `DocumentRes.xml`，这些都不在被签范围内，
    // 意味着「把章挪到别处 / 换张图」这类篡改在摘要层面查不出来。
    //
    // `GB/T 33190` 允许一个 `<References>` 下写任意多个 `<Reference>`，
    // 每个一条 `FileRef + CheckValue`。这里把「影响外观与结构」的文件全列进去。
    let mut refs_xml = format!(
        "      <ofd:Reference FileRef=\"/{}/Document.xml\">\n        <ofd:CheckValue>{}</ofd:CheckValue>\n      </ofd:Reference>\n",
        doc_root, doc_xml_hash_b64
    );
    if let Some((path, hash)) = page_ref {
        refs_xml.push_str(&format!(
            "      <ofd:Reference FileRef=\"/{}\">\n        <ofd:CheckValue>{}</ofd:CheckValue>\n      </ofd:Reference>\n",
            path.trim_start_matches('/'),
            BASE64.encode(hash)
        ));
    }
    for (path, hash) in extra_refs {
        refs_xml.push_str(&format!(
            "      <ofd:Reference FileRef=\"{}\">\n        <ofd:CheckValue>{}</ofd:CheckValue>\n      </ofd:Reference>\n",
            path,
            BASE64.encode(hash)
        ));
    }

    // ## StampAnnot 的 PageRef / Boundary / ID 都是**属性**，不是子元素
    //
    // 标准表69：`<StampAnnot ID PageRef Boundary Clip>`。
    // 旧实现写成 `<ofd:PageRef PageRef="1"/>` + `<ofd:Boundary x y w h/>` 两个子元素，
    // 完全不是标准结构 —— 阅读器读 `StampAnnot@PageRef` 取到空，外观直接丢失。
    //
    // Boundary 是 ST_Box = "x y w h"，空格分隔四个数。
    //
    // 精度必须与页面注释的 `Appearance@Boundary` **一致**（那边是 `.3`）。
    // 同一个框在两处写出 `94.06` 和 `94.065`，严格实现会判定
    // 「签名声明的落章区域 ≠ 实际外观区域」，进而认为外观被篡改。
    let visual_xml = match stamp {
        Some(s) => {
            // 坐标转换: pt → mm
            //
            // ⚠️ 1pt = 25.4/72 mm = 0.352777...，不能用 0.3528 近似 —— 在 200pt 尺度上差
            // 0.05mm，累计到整页会明显偏移。用 25.4/72 精确值。
            const PT_TO_MM: f64 = 25.4 / 72.0;
            let x_mm = s.seal.x * PT_TO_MM;
            let y_mm = s.seal.y * PT_TO_MM;
            let w_mm = s.seal.width * PT_TO_MM;
            let h_mm = s.seal.height * PT_TO_MM;
            format!(
                r#"    <ofd:StampAnnot ID="{annot_id}" PageRef="{page}" Boundary="{x:.3} {y:.3} {w:.3} {h:.3}"/>
    <ofd:Seal>
      <ofd:BaseLoc>{seal_path}</ofd:BaseLoc>
    </ofd:Seal>
"#,
                annot_id = s.annot_id,
                page = s.page_id,
                x = x_mm, y = y_mm, w = w_mm, h = h_mm,
                seal_path = seal_esl_path,
            )
        }
        // 封口签名（`Type="Sign"`）**不得**出现 StampAnnot / Seal ——
        // 标准表66 里 `Sign` 的定义就是「纯数字签名」，不含印章外观。
        // 早期加封口时忘了这一点，`ofd_seals.rs` 便把封口签名也当成一枚章读出来，
        // 坐标取默认 (0,0,42,42)，页面上凭空多出一枚左上角的幽灵章。
        None => String::new(),
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Signature xmlns:ofd="{ns}" ID="{id}" Type="{stype}">
  <ofd:SignedInfo>
    <ofd:Provider ProviderName="DianJu WASM Seal Engine" Company="DianJu" Version="1.0"/>
    <ofd:SignatureMethod>{method}</ofd:SignatureMethod>
    <ofd:SignatureDateTime>{time}</ofd:SignatureDateTime>
    <ofd:References CheckMethod="{check}">
{refs}    </ofd:References>
{visual}  </ofd:SignedInfo>
  <ofd:SignedValue>{sv_path}</ofd:SignedValue>
</ofd:Signature>
"#,
        ns = OFD_NS,
        id = sign_id,
        stype = sign_type,
        method = signature_method,
        time = sign_time,
        check = OID_SM3,
        refs = refs_xml,
        visual = visual_xml,
        sv_path = signed_value_path,
    )
}

/// 从已有的 `Signs/Signatures.xml` 里解析出签名条目列表
///
/// ## 为什么需要它
///
/// `Signatures.xml` 是「整个文档只有一份」的签名列表。本项目是「落一枚章
/// 立即嵌一次」，每次嵌入都会**重写**这个文件。如果写的时候只包含本次新增
/// 的签名，之前登记过的条目就会丢失 —— 包里 `Sign_N/` 文件都还在，但列表
/// 里没它们，阅读器枚举时就看不到，那些章等于没有密码学签名保护。
///
/// 所以每次生成列表前，必须先把已有条目读进来，再追加本次新增的。
///
/// ## 必须连 `Type` 一起读回
///
/// 早先这里只取 `(ID, BaseLoc)`，重写时 `Type="Seal"` 硬编码 ——
/// 一旦包里有 `Type="Sign"` 的封口签名，重写后它的类型就被改成 `Seal`。
/// 福昕按 `Seal` 去要求它必须有 `Seal.esl` 与 `StampAnnot`，找不到判为无效。
///
/// 解析刻意写得宽松：只按 `<Signature ... />` 的属性抓取，不依赖命名空间
/// 前缀（`ofd:Signature` 和 `Signature` 都认）。
fn parse_signatures_list(xml: &str) -> Vec<SignListEntry> {
    let mut out: Vec<SignListEntry> = Vec::new();
    let mut pos = 0usize;

    while let Some(lt_rel) = xml[pos..].find('<') {
        let lt = pos + lt_rel;
        // 快速跳过注释与结束标签
        if xml[lt..].starts_with("<!--") {
            match xml[lt..].find("-->") {
                Some(e) => { pos = lt + e + 3; continue; }
                None => break,
            }
        }
        let gt = match xml[lt..].find('>') {
            Some(g) => lt + g,
            None => break,
        };
        let tag_text = &xml[lt + 1..gt];
        // 只看开标签且本地名为 Signature（排除 Signatures / SignatureMethod 等）
        let local = tag_text
            .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or("");
        let local_name = local.rsplit(':').next().unwrap_or(local);

        if local_name == "Signature" && !tag_text.starts_with('/') {
            let id = extract_xml_attr(tag_text, "ID");
            let base_loc = extract_xml_attr(tag_text, "BaseLoc");
            if let (Some(id), Some(loc)) = (id, base_loc) {
                // 表66：`Type` 可选，默认 `Seal`
                let sign_type = extract_xml_attr(tag_text, "Type")
                    .filter(|t| t == SIGN_TYPE_SEAL || t == SIGN_TYPE_SIGN)
                    .unwrap_or_else(|| SIGN_TYPE_SEAL.to_string());
                // 去重：同 ID 只保留一条（幂等重签的场景）
                if !out.iter().any(|e| e.id == id) {
                    out.push(SignListEntry { id, sign_type, base_loc: loc });
                }
            }
        }
        pos = gt + 1;
    }
    out
}

/// 从一段「标签内文本」里取属性值（`attr="value"` 或 `attr='value'`）
///
/// 要求属性名前必须是空白，避免 `XID=".."` 误匹配 `ID=".."`。
fn extract_xml_attr(tag_text: &str, attr: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{}={}", attr, quote);
        let mut search = 0usize;
        while let Some(rel) = tag_text[search..].find(&pat) {
            let at = search + rel;
            // 前一字符必须是空白（或正好在开头）
            let prev_ok = at == 0
                || tag_text[..at]
                    .chars()
                    .next_back()
                    .map(|c| c.is_whitespace())
                    .unwrap_or(false);
            if prev_ok {
                let vstart = at + pat.len();
                if let Some(vend_rel) = tag_text[vstart..].find(quote) {
                    return Some(tag_text[vstart..vstart + vend_rel].to_string());
                }
            }
            search = at + pat.len();
        }
    }
    None
}

/// 构建签名列表文件（`Signs/Signatures.xml`）—— GB/T 33190-2016 第 18.1 章
///
/// 整个文档只有**一份**，登记所有签名描述文件的入口。
/// `OFD.xml` 的 `DocBody` 下用 `<ofd:Signatures>` 指向它。
///
/// ```xml
/// <ofd:Signatures xmlns:ofd="http://www.ofdspec.org/2016">
///   <ofd:Signature ID="s0" Type="Seal" BaseLoc="/Doc_0/Signs/Sign_0/Signature.xml"/>
///   <ofd:Signature ID="s1" Type="Sign" BaseLoc="/Doc_0/Signs/Sign_1/Signature.xml"/>
///   <ofd:MaxSignId>s1</ofd:MaxSignId>
/// </ofd:Signatures>
/// ```
///
/// 旧实现完全没有这个文件，只写了 `<Signs><SignID>` —— 标准表3 里
/// `DocBody` 的子元素是 `DocInfo / DocRoot / Versions / Signatures`，
/// **没有 `Signs`**。没有签名列表，阅读器不知道有哪些签名，自然不显示。
fn build_signatures_list_xml(sign_entries: &[SignListEntry]) -> String {
    let mut body = String::new();
    for e in sign_entries {
        // `Type` 必须逐条照抄条目自己的值 —— 早先硬编码 `Seal`，
        // 封口签名（`Sign`）会被登记成签章，阅读器按签章去校验外观而失败。
        body.push_str(&format!(
            "  <ofd:Signature ID=\"{}\" Type=\"{}\" BaseLoc=\"{}\"/>\n",
            e.id, e.sign_type, e.base_loc
        ));
    }
    // `MaxSignId` 是「已用到的最大标识」，标准（表66）推荐 `sNNN` 从 1 开始。
    //
    // ⚠️ 必须按**数值**取最大，不能简单取列表末位：合并历史条目后列表顺序
    // 是「旧的前、新的后」，看似末位最大，但一旦发生幂等重签（同 ID 去重后
    // 位置不变）就会出现末位不是最大值的情况，届时下一枚章会取到已占用的 ID。
    // 这里对 `s<数字>` 形式按数字比较，其他形式退化为字符串比较。
    let max_id = sign_entries
        .iter()
        .map(|e| e.id.clone())
        .max_by(|a, b| {
            let na = a.strip_prefix('s').and_then(|x| x.parse::<u64>().ok());
            let nb = b.strip_prefix('s').and_then(|x| x.parse::<u64>().ok());
            match (na, nb) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => a.cmp(b),
            }
        })
        .unwrap_or_else(|| "s0".to_string());

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Signatures xmlns:ofd="{ns}">
{body}  <ofd:MaxSignId>{max_id}</ofd:MaxSignId>
</ofd:Signatures>
"#,
        ns = OFD_NS,
        body = body,
        max_id = max_id,
    )
}

/// 更新 OFD.xml：在 `<DocBody>` 内写入 `<Signatures>` 指向签名列表文件
///
/// ## 标准依据（GB/T 33190-2016 表3 / 7.4）
///
/// `DocBody` 的子元素只有四个：`DocInfo`（必选）、`DocRoot`（必选）、
/// `Versions`（可选）、`Signatures`（可选）。**没有 `Signs`**。
///
/// `Signatures` 是 `ST_Loc`，指向签名列表文件（如 `Doc_0/Signs/Signatures.xml`），
/// 而不是像旧实现那样写 `<Signs><SignID>...</SignID></Signs>` 一堆条目。
///
/// ## 命名空间感知
///
/// 跟随原文件的写法决定用不用 `ofd:` 前缀 —— 原实现无条件插 `<ofd:Signs>`，
/// 遇到 `<OFD xmlns="http://ns.ofd.cn/ofd">`（默认命名空间、未声明 ofd 前缀）的文件
/// 会产出非法 XML（`unbound prefix`），阅读器一律拒绝解析。
fn update_ofd_xml(ofd_xml: &str, signatures_list_path: &str) -> Option<String> {
    let use_prefix = ofd_xml.contains("<ofd:OFD") || ofd_xml.contains("<ofd:DocBody");
    let (tag, tag_close) = if use_prefix {
        ("ofd:Signatures", "ofd:Signatures")
    } else {
        ("Signatures", "Signatures")
    };

    // ## ST_Loc 的前导 `/` 要跟随原文件的 `DocRoot` 写法
    //
    // 标准允许两种：`/Doc_0/Signs/Signatures.xml`（包内绝对）与
    // `Doc_0/Signs/Signatures.xml`（相对包根）。同一份 OFD.xml 里
    // `DocRoot` 不带 `/`、`Signatures` 带 `/` 虽然都合法，但风格割裂，
    // 而且部分国产阅读器对 "带 `/`" 的 ST_Loc 解析有 bug。
    // 直接对齐原文 DocRoot 的前导风格最稳。
    let docroot_has_slash = ofd_xml.contains("<DocRoot>/") || ofd_xml.contains("<ofd:DocRoot>/");
    let signatures_list_path: &str = if docroot_has_slash {
        signatures_list_path
    } else {
        signatures_list_path.trim_start_matches('/')
    };

    // 情形 A：已有 <Signatures>（重复签署/幂等等场景确实会出现），替换其文本内容
    //
    // ## ⚠️ 这里曾有一个致命 off-by-one，导致「第二枚章必然失败」
    //
    // 旧写法把两种 token 塞进同一个循环：
    //     let open_tokens = [format!("<{}>", tag), format!("<{} ", tag)];
    //     ...
    //     let after = op + tok.len();                                  // 已越过 '>'
    //     let close_of_open = ofd_xml[after..].find('>')...            // 又找一次 '>'
    //
    // 第一个 token `<Signatures>` **本身已经带 `>`**，`op + tok.len()` 之后
    // 指针已经在元素内容里了（本是 `Doc_0/Signs/Signatures.xml`），此时再
    // `find('>')` 会一路越过内容、找到**结束标签 `</Signatures>` 的那个 `>`**。
    // 于是 `close_of_open` 落在结束标签之后，接着从这里找 `</Signatures>`
    // 必然返回 `None` → 整个函数返回 `None` → 调用处报
    // 「无法在 OFD.xml 中定位 <DocBody>/<DocRoot> 以插入 <Signatures>」。
    //
    // 表现就是：**第一枚章正常**（此时 OFD.xml 还没有 `<Signatures>`，
    // 走下面的情形 B 插入），**第二枚章必炸**（此时已经有 `<Signatures>`，
    // 走本情形 A）。已用 `test/diag-two-seals.mjs` 在真实页面复现并定位。
    //
    // 正确做法：按 token 是否已包含 `>` 分别处理开标签的终点。
    //
    // 另外这两种 token 必须区分 `<Signature>` 与 `<Signatures>` —— 带空格的
    // `<Signatures ` 不会误匹配 `<Signature `（后者没有 `s`），但为防将来
    // 有人把 tag 改成 `Signature`，这里仍用「token 后必须是 `>` 或空白」的
    // 语义来保证边界正确。
    let end_tok = format!("</{}>", tag_close);
    let open_pos: Option<usize> = ["<".to_string() + tag + ">", "<".to_string() + tag + " "]
        .iter()
        .filter_map(|tok| ofd_xml.find(tok.as_str()))
        .min();

    if let Some(op) = open_pos {
        // 开标签的终点：只需找**这一个**标签自己的 '>'。
        // `op` 是 `<` 的位置，其后第一次出现的 '>' 就是开标签的结束
        // （属性值里理论上可能有 '>'，但 ST_Loc 路径不会，且 DocBody 的
        //  `<Signatures>` 本就不带属性）。
        let close_of_open = ofd_xml[op..].find('>').map(|i| op + i + 1)?;
        // 从开标签之后找同名结束标签
        let cl = ofd_xml[close_of_open..]
            .find(end_tok.as_str())
            .map(|i| close_of_open + i)?;
        let mut out = String::with_capacity(ofd_xml.len() + 64);
        out.push_str(&ofd_xml[..close_of_open]);
        out.push_str(signatures_list_path);
        out.push_str(&ofd_xml[cl..]);
        return Some(out);
    }

    // 情形 B：没有 <Signatures>，插到 <DocRoot> 之后（保持标准元素顺序）
    //
    // 标准里 DocBody 的顺序是 DocInfo → DocRoot → Versions → Signatures。
    // 插在 DocRoot 之后能兼容两种原文件（有 DocInfo 或没有）。
    let new_elem = format!("<{tag}>{}</{tag}>", signatures_list_path);
    let docroot_open = ["ofd:DocRoot", "DocRoot"]
        .iter()
        .find_map(|t| ofd_xml.find(&format!("<{}>", t)).map(|p| (p, t.to_string())));

    if let Some((p, t)) = docroot_open {
        // 定位 DocRoot 的结束标签
        let end_tok = format!("</{}>", t);
        let after_open = p + t.len() + 2;
        if let Some(e) = ofd_xml[after_open..].find(end_tok.as_str()) {
            // ⚠️ insert_at 必须正好落在 `</DocRoot>` 之后，**不能**把后面的
            // 换行/缩进吃掉。原来的写法自己补 '\n' + "  "，而原文那里本来就
            // 已有 `\r\n  `，结果拼出 `\n  \r\n  `（多一个空行 + 混合行尾）。
            let insert_at = after_open + e + end_tok.len();

            // 行尾风格跟随原文件：CRLF 文件别插 LF，否则缩进看着正常、
            // 但严格比较/校验（含部分阅读器的空白敏感解析）会不一致。
            let eol = if ofd_xml.contains("\r\n") { "\r\n" } else { "\n" };

            // 缩进跟随 `<DocRoot>` 所在行的前导空白
            let line_start = ofd_xml[..p].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let indent: String = ofd_xml[line_start..p]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();

            let mut out = String::with_capacity(ofd_xml.len() + new_elem.len() + 16);
            out.push_str(&ofd_xml[..insert_at]);
            // 若原文件是紧凑写法（`</DocRoot>` 后面紧跟 `</DocBody>` 且同在一行），
            // 就跟着紧凑；否则另起一行、缩进对齐。
            let tail_starts_newline = ofd_xml[insert_at..].starts_with('\n')
                || ofd_xml[insert_at..].starts_with("\r\n");
            if tail_starts_newline || !indent.is_empty() {
                out.push_str(eol);
                out.push_str(&indent);
                out.push_str(&new_elem);
            } else {
                out.push_str(&new_elem);
            }
            out.push_str(&ofd_xml[insert_at..]);
            return Some(out);
        }
    }

    // 情形 C：连 DocRoot 都没有（畸形文件），退到最后插在 </DocBody> 前
    let docbody_close = if use_prefix { "</ofd:DocBody>" } else { "</DocBody>" };
    let pos = ofd_xml.find(docbody_close)?;
    let mut out = String::with_capacity(ofd_xml.len() + new_elem.len() + 16);
    out.push_str(&ofd_xml[..pos]);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("    {}\n  ", new_elem));
    out.push_str(&ofd_xml[pos..]);
    Some(out)
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_sign_xml() {
        let seal = PlacedSeal {
            id: 0,
            page_index: 0,
            x: 100.0,
            y: 200.0,
            width: 100.0,
            height: 100.0,
            seal_info: SealInfo {
                origin: "cloud".to_string(),
                seal_id: "test-001".to_string(),
                seal_name: "测试印章".to_string(),
                width: 100.0,
                height: 100.0,
                seal_type: Some(1),
                seal_image: String::new(),
                sign_cert_sn: None,
                sign_data: None,
                sign_cert: None,
                seal_start_time: None,
                seal_end_time: None,
                signer_name: None,
                sign_time: None,
                sign_method: None,
                cert_issuer: None,
                cert_subject: None,
                cert_start_time: None,
                cert_end_time: None,
                cert_algorithm: None,
                cert_data: None,
            },
            signature: None,
            signed: false,
            byte_range: None,
            pkcs7: None,
        };

        let params = ses::SesParams::default();
        let doc_hash = crypto::sm3_hash(b"<Document/>");
        let page_hash = crypto::sm3_hash(b"<Page/>");

        let xml = build_sign_xml(
            "Doc_0",
            "Doc_0/Signs/Sign_0",
            "s0",
            SIGN_TYPE_SEAL,
            &doc_hash,
            Some(("Doc_0/Pages/Page_1.xml", &page_hash)),
            &[],
            Some(StampSpec {
                seal: &seal,
                page_id: 1,
                annot_id: 1003,
            }),
            &params,
        );

        // ## 根节点必须是单数 <ofd:Signature>
        //
        // 旧实现根节点写 <ofd:Signatures>（复数）+ 中间套一层 <ofd:SignedData>，
        // 与标准第 18.2 章完全不符 —— 阅读器拒绝解析，签名列表里看不到。
        assert!(xml.contains("<ofd:Signature "), "根节点应为 <ofd:Signature>: {xml}");
        assert!(!xml.contains("<ofd:Signatures"), "Sign_N.xml 不得用复数根节点: {xml}");
        assert!(!xml.contains("SignedData"), "标准无 SignedData 中间层: {xml}");

        // ## 根节点必须带 ID，且与签名列表里的 Signature@ID 一致
        //
        // GM/T 0099 表 B.1：「ID … 应与指向文件中根节点标识一致」。
        // 缺这个属性时福昕比对不上 → 判定签名无效 → 左侧不出现「管理数字签名」。
        assert!(
            xml.contains(r#"<ofd:Signature xmlns:ofd="http://www.ofdspec.org/2016" ID="s0">"#),
            "根节点必须带 ID 属性且值正确: {xml}"
        );

        // ## SignedInfo 必须原名
        assert!(xml.contains("<ofd:SignedInfo>"), "缺 <ofd:SignedInfo>: {xml}");

        // ## SignatureMethod 是**元素文本**，不是 Algorithm 属性
        assert!(
            xml.contains("<ofd:SignatureMethod>"),
            "SignatureMethod 应为元素文本（旧实现用 Algorithm 属性）: {xml}"
        );
        assert!(
            !xml.contains("SignatureMethod Algorithm="),
            "SignatureMethod 不得写成属性: {xml}"
        );

        // ## SignatureDateTime 是 14 位无分隔
        let dt_ok = xml
            .split("<ofd:SignatureDateTime>")
            .nth(1)
            .and_then(|s| s.split("</ofd:SignatureDateTime>").next())
            .map(|s| s.len() == 14 && s.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(false);
        assert!(dt_ok, "SignatureDateTime 应为 14 位数字: {xml}");
        assert!(!xml.contains('T'), "SignatureDateTime 不得带 ISO 8601 的 'T': {xml}");

        // ## References 必须带 CheckMethod（SM3 OID）
        assert!(
            xml.contains(r#"CheckMethod="1.2.156.10197.1.401""#),
            "References 缺 CheckMethod=SM3: {xml}"
        );
        // 子节点是 <ofd:Reference FileRef>，不是 <ofd:Ref ID Type FileRef>
        assert!(xml.contains("<ofd:Reference FileRef="), "应为 <ofd:Reference FileRef>: {xml}");
        assert!(!xml.contains("<ofd:Ref "), "不得用旧的 <ofd:Ref ID Type>: {xml}");

        // ## FileRef 用包内绝对路径
        assert!(
            xml.contains(r#"FileRef="/Doc_0/Document.xml""#),
            "FileRef 应为包内绝对路径: {xml}"
        );
        assert!(
            xml.contains(r#"FileRef="/Doc_0/Pages/Page_1.xml""#),
            "页 FileRef 应为包内绝对路径: {xml}"
        );
        assert!(!xml.contains("../"), "FileRef 不得用相对路径: {xml}");

        // ## StampAnnot 的三个值都是**属性**
        assert!(
            xml.contains(r#"<ofd:StampAnnot ID="1003" PageRef="1" Boundary=""#),
            "StampAnnot 应为 ID/PageRef/Boundary 属性形式: {xml}"
        );
        assert!(
            !xml.contains("<ofd:PageRef") && !xml.contains("<ofd:Boundary"),
            "PageRef/Boundary 不得写成子元素: {xml}"
        );

        // ## Seal 下是 <ofd:BaseLoc>，且位于 SignedInfo 内
        assert!(xml.contains("<ofd:Seal>"), "缺 <ofd:Seal>: {xml}");
        assert!(xml.contains("<ofd:BaseLoc>"), "Seal 子元素应为 BaseLoc: {xml}");
        assert!(!xml.contains("SealObj"), "不得用旧的 <ofd:SealObj BaseLoc=>: {xml}");
        let seal_pos = xml.find("<ofd:Seal>").unwrap();
        let signed_info_end = xml.find("</ofd:SignedInfo>").unwrap();
        assert!(
            seal_pos < signed_info_end,
            "Seal 必须在 SignedInfo 内（旧实现放在 SignedData 外）: {xml}"
        );

        // ## SignedValue 是**元素文本**
        assert!(
            xml.contains("<ofd:SignedValue>/Doc_0/Signs/Sign_0/SignedValue.dat</ofd:SignedValue>"),
            "SignedValue 应为元素文本: {xml}"
        );
        assert!(xml.contains("Seal.esl"), "缺 Seal.esl 引用: {xml}");
    }

    /// `Signatures.xml`：签名列表文件（GB/T 33190-2016 第 18.1 章）
    #[test]
    fn test_build_signatures_list_xml() {
        let entries = vec![
            SignListEntry {
                id: "s1".to_string(),
                sign_type: SIGN_TYPE_SEAL.to_string(),
                base_loc: "/Doc_0/Signs/Sign_0/Signature.xml".to_string(),
            },
            SignListEntry {
                id: "s2".to_string(),
                sign_type: SIGN_TYPE_SEAL.to_string(),
                base_loc: "/Doc_0/Signs/Sign_1/Signature.xml".to_string(),
            },
            // 封口签名必须原样保留 `Type="Sign"`，不能被改写成 `Seal`
            SignListEntry {
                id: "s3".to_string(),
                sign_type: SIGN_TYPE_SIGN.to_string(),
                base_loc: "/Doc_0/Signs/Sign_2/Signature.xml".to_string(),
            },
        ];
        let xml = build_signatures_list_xml(&entries);

        // 根节点是复数 <ofd:Signatures>
        assert!(xml.contains("<ofd:Signatures "), "根节点应为 <ofd:Signatures>: {xml}");
        // 每个签名一条 <ofd:Signature ID Type BaseLoc/>
        assert!(
            xml.contains(r#"<ofd:Signature ID="s1" Type="Seal" BaseLoc="/Doc_0/Signs/Sign_0/Signature.xml"/>"#),
            "签名条目结构不符: {xml}"
        );
        assert!(
            xml.contains(r#"<ofd:Signature ID="s2" Type="Seal" BaseLoc="/Doc_0/Signs/Sign_1/Signature.xml"/>"#),
            "签名条目结构不符: {xml}"
        );
        assert!(
            xml.contains(r#"<ofd:Signature ID="s3" Type="Sign" BaseLoc="/Doc_0/Signs/Sign_2/Signature.xml"/>"#),
            "封口签名必须保留 Type=\"Sign\"（不能硬编码成 Seal）: {xml}"
        );
        // MaxSignId 取最后一个
        assert!(xml.contains("<ofd:MaxSignId>s3</ofd:MaxSignId>"), "MaxSignId 不符: {xml}");
    }

    /// 封口签名（`Type="Sign"`）**不得**带 `StampAnnot` / `Seal`
    ///
    /// ## 为什么这条必须断言
    ///
    /// `ofd_seals::parse_one_sign` 早先「没有 Boundary 也返回 Some、坐标退默认
    /// (0,0,42,42)」，于是封口签名会被读成一枚章 —— 每次保存后重开文档，
    /// 页面左上角就凭空多一枚幽灵章。本次把判据改成「无 StampAnnot 即非视觉签名」，
    /// 但这只是解析端兜底；**源头**是构建时就不该把外观写进 `Sign` 类型的签名。
    #[test]
    fn test_seal_closure_has_no_visual() {
        let params = ses::SesParams::default();
        let doc_hash = crypto::sm3_hash(b"<Document/>");

        let xml = build_sign_xml(
            "Doc_0",
            "Doc_0/Signs/Sign_2",
            "s2",
            SIGN_TYPE_SIGN,
            &doc_hash,
            None,
            &[(
                "/Doc_0/Pages/Page_1/Annotation.xml".to_string(),
                crypto::sm3_hash(b"<Annot/>"),
            )],
            None,
            &params,
        );

        assert!(
            xml.contains(r#"Type="Sign""#),
            "根节点必须带 Type=\"Sign\": {xml}"
        );
        assert!(
            !xml.contains("StampAnnot"),
            "封口签名不得含 StampAnnot（否则会被画成幽灵章）: {xml}"
        );
        assert!(
            !xml.contains("<ofd:Seal>"),
            "封口签名不得含 <ofd:Seal> 区块: {xml}"
        );
        // 保护范围必须覆盖「落章签名排除掉的那些文件」—— 这正是封口的意义
        assert!(
            xml.contains(r#"FileRef="/Doc_0/Pages/Page_1/Annotation.xml""#),
            "封口签名必须把页注释文件纳入保护: {xml}"
        );
        // 页内容文件这次不单独签（走 extra_refs），但仍应在 References 里出现时由调用方负责
        assert!(
            xml.contains(r#"FileRef="/Doc_0/Document.xml""#),
            "封口签名也必须保护 Document.xml: {xml}"
        );
    }

    /// `OFD.xml` 的 `<DocBody>` 必须写 `<Signatures>`（ST_Loc），不是 `<Signs>`
    #[test]
    fn test_update_ofd_xml() {
        // 前缀命名空间写法，DocRoot 带前导 `/`
        let src = r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016" Version="1.0">
  <ofd:DocBody>
    <ofd:DocInfo><ofd:DocID>abc</ofd:DocID></ofd:DocInfo>
    <ofd:DocRoot>/Doc_0/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
</ofd:OFD>"#;
        let out = update_ofd_xml(src, "/Doc_0/Signs/Signatures.xml").unwrap();
        assert!(
            out.contains("<ofd:Signatures>/Doc_0/Signs/Signatures.xml</ofd:Signatures>"),
            "应插入 <ofd:Signatures> 指向列表文件: {out}"
        );
        assert!(!out.contains("<Signs>"), "不得写旧的 <Signs>: {out}");
        // 插在 DocRoot 之后
        let docroot = out.find("</ofd:DocRoot>").unwrap();
        let sigs = out.find("<ofd:Signatures>").unwrap();
        assert!(docroot < sigs, "Signatures 应在 DocRoot 之后: {out}");

        // 默认命名空间写法：不得产出未声明的 ofd 前缀
        let src2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<OFD xmlns="http://ns.ofd.cn/ofd" Version="1.0">
  <DocBody>
    <DocRoot>Doc_0/Document.xml</DocRoot>
  </DocBody>
</OFD>"#;
        let out2 = update_ofd_xml(src2, "/Doc_0/Signs/Signatures.xml").unwrap();
        // DocRoot 不带 `/` → Signatures 也跟着不带（风格一致）
        assert!(
            out2.contains("<Signatures>Doc_0/Signs/Signatures.xml</Signatures>"),
            "DocRoot 无前导 / 时 Signatures 也应无前导 /: {out2}"
        );
        assert!(
            !out2.contains("<ofd:"),
            "默认命名空间文件不得出现未声明的 ofd 前缀（unbound prefix）: {out2}"
        );
        // 不得引入多余空行（旧实现拼出 `\n  \r\n  `）
        assert!(
            !out2.contains("\n  \n") && !out2.contains("\n  \r\n"),
            "不得残留空白行: {out2:?}"
        );
    }

    /// 连续两次签署：第二次必须命中「情形 A」并成功替换，不得返回 None
    ///
    /// ## 这是「第二枚章必然失败」的回归防线
    ///
    /// 旧实现在情形 A 里对已经带 `>` 的 token `<Signatures>` 又找一次 `>`，
    /// 指针越过元素内容落到结束标签之后，`find("</Signatures>")` 恒为 None，
    /// 于是盖第二枚章必报「无法在 OFD.xml 中定位 <DocBody>/<DocRoot>」。
    ///
    /// 本用例把「第一次签署后的 OFD.xml」当作输入再跑一次，正是当时炸掉的场景。
    #[test]
    fn test_update_ofd_xml_repeated() {
        // ── 前缀命名空间，连续两次 ──
        let src = r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016" Version="1.0">
  <ofd:DocBody>
    <ofd:DocRoot>/Doc_0/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
</ofd:OFD>"#;
        let first = update_ofd_xml(src, "/Doc_0/Signs/Signatures.xml")
            .expect("第一次签署应成功（情形 B 插入）");
        let second = update_ofd_xml(&first, "/Doc_0/Signs/Signatures.xml")
            .expect("第二次签署必须成功（情形 A 替换）—— 这就是过去炸掉的地方");

        // 内容正确
        assert!(
            second.contains("<ofd:Signatures>/Doc_0/Signs/Signatures.xml</ofd:Signatures>"),
            "第二次后 <Signatures> 内容应正确: {second}"
        );
        // 幂等：不得出现两个 <Signatures>
        assert_eq!(
            second.matches("<ofd:Signatures>").count(),
            1,
            "只应有一个 <Signatures>，不得重复插入: {second}"
        );
        assert_eq!(
            second.matches("</ofd:Signatures>").count(),
            1,
            "只应有一个 </ofd:Signatures>: {second}"
        );

        // ── 默认命名空间（sample.ofd 的真实形态），连续两次 ──
        let src2 = r#"<?xml version='1.0' encoding='UTF-8'?>
<OFD xmlns="http://ns.ofd.cn/ofd" Version="1.1">
  <DocBody DocName="Doc_0">
    <DocRoot>Doc_0/Document.xml</DocRoot>
  </DocBody>
</OFD>"#;
        let f1 = update_ofd_xml(src2, "/Doc_0/Signs/Signatures.xml")
            .expect("默认命名空间第一次应成功");
        let f2 = update_ofd_xml(&f1, "/Doc_0/Signs/Signatures.xml")
            .expect("默认命名空间第二次也必须成功");
        assert!(
            f2.contains("<Signatures>Doc_0/Signs/Signatures.xml</Signatures>"),
            "第二次后内容应正确: {f2}"
        );
        assert_eq!(f2.matches("<Signatures>").count(), 1, "不得重复插入: {f2}");
    }

    /// CRLF 文件里插入的元素必须用 CRLF，不能混入 LF
    #[test]
    fn test_update_ofd_xml_crlf() {
        let src = "<?xml version='1.0' encoding='UTF-8'?>\r\n\
<OFD xmlns=\"http://ns.ofd.cn/ofd\" Version=\"1.1\">\r\n\
  <DocBody DocName=\"Doc_0\">\r\n\
    <DocRoot>Doc_0/Document.xml</DocRoot>\r\n\
  </DocBody>\r\n\
</OFD>";
        let out = update_ofd_xml(src, "/Doc_0/Signs/Signatures.xml").unwrap();
        // 除了被插入的那一行，不应该出现裸 LF（\r\n 之外）
        let bare_lf = out.matches('\n').count() - out.matches("\r\n").count();
        assert_eq!(bare_lf, 0, "CRLF 文件不得混入裸 LF: {out:?}");
        assert!(
            out.contains("    <Signatures>Doc_0/Signs/Signatures.xml</Signatures>\r\n"),
            "缩进应 4 空格、行尾应 CRLF: {out:?}"
        );
    }

    /// 后续落章必然追加的三类文件必须被排除出 References
    ///
    /// 若它们进了保护列表，第 2 枚章一落就会把第 1 枚章判成「文档已修改」。
    #[test]
    fn test_exclude_always_appended_files() {
        let root = "Doc_0";
        // 必被追加 → 必须排除
        for p in [
            "Doc_0/Annotations.xml",
            "Doc_0/DocumentRes.xml",
            "Doc_0/Pages/Page_1/Annotation.xml",
            "Doc_0/Pages/Page_1/Annotation.xml",
        ] {
            assert!(
                is_always_appended_by_later_seals(root, p),
                "{p} 应被排除（后续落章必然追加它）"
            );
        }
        // 不会因“再落一枚”而变 → 必须保留保护
        for p in [
            "Doc_0/Document.xml",
            "Doc_0/Pages/Page_1/Content.xml",
            "Doc_0/Res/Seal_0.png",
            "Doc_0/PublicRes.xml",
            "Doc_0/Res/font_1.otf",
        ] {
            assert!(
                !is_always_appended_by_later_seals(root, p),
                "{p} 不应被排除（后续落章不会改它）"
            );
        }
    }

    /// `collect_extra_refs` 不得把三类“必追加”文件收进 References
    #[test]
    fn test_collect_extra_refs_skips_volatile() {
        let mut files: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
        files.insert("Doc_0/Document.xml".into(), b"<Document/>".to_vec());
        files.insert("Doc_0/Annotations.xml".into(), b"<Annotations/>".to_vec());
        files.insert("Doc_0/DocumentRes.xml".into(), b"<Res/>".to_vec());
        files.insert("Doc_0/Pages/Page_1/Content.xml".into(), b"<Page/>".to_vec());
        files.insert("Doc_0/Pages/Page_1/Annotation.xml".into(), b"<PageAnnot/>".to_vec());
        files.insert("Doc_0/Res/Seal_0.png".into(), b"png".to_vec());
        files.insert("Doc_0/Signs/Sign_0/Signature.xml".into(), b"<Signature/>".to_vec());
        files.insert("OFD.xml".into(), b"<OFD/>".to_vec());

        let refs = collect_extra_refs(&files, "Doc_0", "Doc_0/Pages/Page_1/Content.xml");
        let paths: Vec<&str> = refs.iter().map(|(p, _)| p.as_str()).collect();

        assert!(
            paths.contains(&"/Doc_0/Res/Seal_0.png"),
            "印章图片本体应受保护: {paths:?}"
        );
        for bad in [
            "/Doc_0/Annotations.xml",
            "/Doc_0/DocumentRes.xml",
            "/Doc_0/Pages/Page_1/Annotation.xml",
        ] {
            assert!(!paths.contains(&bad), "{bad} 不该进 References: {paths:?}");
        }
        // 调用方已单独签的两个，以及签名目录、OFD.xml 都不该重复出现
        for bad in [
            "/Doc_0/Document.xml",
            "/Doc_0/Pages/Page_1/Content.xml",
            "/Doc_0/Signs/Sign_0/Signature.xml",
            "/OFD.xml",
        ] {
            assert!(!paths.contains(&bad), "{bad} 不该进 References: {paths:?}");
        }
    }

    /// `scan_used_ids` 要能认出真实占用，且忽略非数字 ID（`s0` / `L1`）
    #[test]
    fn test_scan_used_ids() {
        let mut files: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
        files.insert(
            "Doc_0/Pages/Page_1/Content.xml".into(),
            br#"<Page ID="1"><ContentLayer ID="L1"><TextObject ID="162"/></ContentLayer></Page>"#
                .to_vec(),
        );
        files.insert(
            "Doc_0/Signs/Signatures.xml".into(),
            br#"<Signatures><Signature ID="s7"/></Signatures>"#.to_vec(),
        );
        files.insert(
            "Doc_0/DocumentRes.xml".into(),
            br#"<Res><MultiMedia ID="105"><MediaFile>a.png</MediaFile></MultiMedia></Res>"#.to_vec(),
        );
        // 非 XML 不参与扫描
        files.insert("Doc_0/Res/Seal_0.png".into(), b"ID=\"99999\"".to_vec());

        assert_eq!(scan_used_ids(&files), 162, "应取所有 XML 里最大的数字 ID");
    }
}
