# 如何获取 SM2 测试证书（用于替换 mock 证书）

> 目标：让第三方阅读器/验签工具显示「签名有效」。
> 当前 `mock_data/mock_ec_cert.der` 是自签测试证书，验签方的根证书库里没有它 → 链验证必然失败。

---

## 一、先搞清楚需要什么

代码里证书注入接口已经就绪：

```rust
// src/lib.rs
pub fn set_sign_cert(alg: &str, cert_b64: &str, key_b64: &str) -> Result<(), JsValue>
```

需要两样东西，**都是 base64 编码的 DER 二进制**（不是 PEM 文本）：

| 参数 | 内容 | 文件 |
|---|---|---|
| `cert_b64` | X.509 证书的 DER | `.cer` / `.crt`（DER 格式）或 PEM 转 DER |
| `key_b64` | 私钥的 DER，**PKCS#8 格式** | `.key` / `.p8` |

⚠️ 常见坑：
- PEM（`-----BEGIN CERTIFICATE-----`）不能直接传，必须先 `openssl x509 -outform DER`
- 私钥必须是 **PKCS#8**（`-----BEGIN PRIVATE KEY-----`），不能是 PKCS#1（`BEGIN RSA PRIVATE KEY`）或 SEC1（`BEGIN EC PRIVATE KEY`）

---

## 二、三条获取路径（按成本从低到高）

### 路径 A：自己签一张（最快，5 分钟，但只有自己认）

适合先跑通「验签流程」，验证签名结构是否合规。

```bash
# 1) 生成 SM2 私钥（PKCS#8）
openssl ecparam -genkey -name SM2 -out sm2.key.pem
openssl pkcs8 -topk8 -nocrypt -in sm2.key.pem -out sm2.pk8.pem

# 2) 生成自签证书（CN 改成你的实际主体）
openssl req -new -x509 -key sm2.pk8.pem -out sm2.crt.pem -days 3650 \
  -subj "/C=CN/O=测试机构/CN=测试签章证书" \
  -sigopt distid:1234567812345678

# 3) 转 DER + base64
openssl x509 -in sm2.crt.pem -outform DER -out sm2.crt.der
openssl pkcs8 -topk8 -nocrypt -in sm2.pk8.pem -outform DER -out sm2.key.der

base64 -w0 sm2.crt.der > sm2_cert.b64
base64 -w0 sm2.key.der > sm2_key.b64
```

**局限**：自签证书没有可信根，福昕等阅读器仍会显示「证书不受信任」。但**签名本身能验通**——能区分「签名值算错」和「证书不受信」这两类问题，这对排障非常有价值。

⚠️ **注意 SM2 的用户 ID（distid）**：GM/T 0003 规定 SM2 签名默认用户 ID 是 `1234567812345678`。C 端 libsm 和 OpenSSL 必须用同一个 ID，否则验签必失败。这条最容易踩。

---

### 路径 B：向 CA 申请测试证书（推荐）

国内做电子签章的正规 CA，基本都提供**测试/试用证书**，通常免费或象征性收费：

| CA 机构 | 测试证书 | 说明 |
|---|---|---|
| **CFCA**（中国金融认证中心） | 有测试环境 | 金融行业最权威，需要商务对接 |
| **天威诚信 / iTrusChina** | 有试用 | 提供 SM2 测试证书，配合其签章产品 |
| **上海CA（UniTrust）** | 有测试 | 政务/企业场景常用 |
| **吉大正元 / 格尔软件** | 有测试 | 多为私有协议对接 |

**申请时明确说这几句**（能省很多来回）：
1. 「需要 **SM2 签名证书**，不是 RSA」
2. 「私钥需要能导出为 **PKCS#8 DER**」（有些 CA 给的是硬件 Key 或加密容器，取不出私钥就无法在 WASM 里签）
3. 「需要配套的**根证书和中间 CA 证书**」（验签方要装这条链）
4. 「用于 **OFD/PDF 电子签章**，遵循 GM/T 0031 和 GB/T 33190」

⚠️ **最关键的坑**：绝大多数商用 CA 的私钥**不允许导出**（存在 UKey / 加密机里）。如果拿不到可导出的私钥，就无法在浏览器 WASM 里本地签名——那种场景必须走「云签服务」（代码里 `set_cloud_sign_url` / `cloud_sign` 接口已预留）。

---

### 路径 C：用现有系统的证书（如果主人所在单位有）

OpenSign 那套系统如果已经接了真实 CA，证书和私钥通常在服务端配置里。直接复用即可，注意格式要求同上。

---

## 三、拿到证书后怎么接入

### 3.1 临时验证（改代码）

把 DER 转成 base64 后，在 `index.html` 初始化时调用：

```js
// index.html 的 init_application() 之前
try {
  await window.set_sign_cert('sm2', CERT_B64, KEY_B64);
  console.log('[cert] 真实证书注入成功');
} catch (e) {
  console.error('[cert] 注入失败', e);
}
```

### 3.2 正式做法（配置文件）

建议把证书放 `certs/` 目录（项目里已有这个目录），通过 fetch 加载，不硬编码在 JS 里：

```
certs/
  ├── sm2_cert.der      # X.509 DER
  ├── sm2_key.der       # PKCS#8 DER
  └── ca_chain.pem      # 根 + 中间 CA（给验签方用）
```

```js
const certB64 = await (await fetch('/certs/sm2_cert.der')).arrayBuffer()
  .then(b => btoa(String.fromCharCode(...new Uint8Array(b))));
const keyB64  = await (await fetch('/certs/sm2_key.der')).arrayBuffer()
  .then(b => btoa(String.fromCharCode(...new Uint8Array(b))));
await window.set_sign_cert('sm2', certB64, keyB64);
```

### 3.3 证书更换后必须做的事

1. **重算 `SIGNATURE_CONTENTS_SIZE`**：真实证书链会让 PKCS#7 显著变大。当前值是 12288（6KB），按注释里的实测表，真实 CA 证书链约 4~6KB，勉强够；若带 RFC3161 时间戳会超，届时按报错提示上调。
2. **验证签名值能编成 DER**：`openssl asn1parse` 检查一次。
3. **让验签方导入根证书**：这一步绕不过去——证书链的可信度是验签方的配置，不是我们能控制的。

---

## 四、怎么判断「已经修好了」

分三层，逐层验证：

| 层 | 验证方法 | 通过标准 |
|---|---|---|
| **L1 摘要自洽** | 解 OFD 包，用 SM3 重算 `Document.xml`，与 `Sign_0.xml` 的 `CheckValue` 比对 | 完全一致（当前已修好 ✅） |
| **L2 签名可验** | `openssl` 或自写脚本，用证书公钥验 `SignedValue.dat` | 验签返回 true |
| **L3 阅读器认可** | 福昕/数科打开，看签名面板 | 显示「签名有效」而非「无法识别」 |

**注意**：L1 修好 ≠ L3 修好。L2/L3 依赖证书可信度，属于「信任链问题」，不是纯代码问题。

---

## 五、我能帮主人做什么

1. 主人把证书文件（DER + PKCS#8 私钥）放进来，我改接入代码 + 跑完整验签验证
2. 主人只有 CA 联系方式但没有证书，我可以帮写申请材料（技术需求清单）
3. 主人想先用自签证书跑通流程，我可以生成一套测试证书 + 写验签脚本，把 L2 打通

---

## 附：快速自检命令

```bash
# 看证书主体和有效期
openssl x509 -in sm2.crt.der -inform DER -noout -subject -dates

# 确认是 SM2 曲线（应有 ASN1 OID: SM2）
openssl x509 -in sm2.crt.der -inform DER -noout -text | grep -A2 "Public Key Algorithm"

# 确认私钥是 PKCS#8
openssl pkey -in sm2.key.der -inform DER -noout -text 2>&1 | head -3

# 证书与私钥是否配对（两个 modulus/pubkey 应一致）
openssl x509 -in sm2.crt.der -inform DER -noout -pubkey
openssl pkey -in sm2.key.der -inform DER -pubout
```
