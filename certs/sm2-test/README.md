# certs/sm2-test — 自签 SM2 测试证书

> ⚠️ **仅用于开发验证，不得用于生产**。
> 自签证书没有可信根，第三方阅读器会提示「证书不受信任」，
> 但它能证明**签名算法实现正确**（OpenSSL 独立验签通过）。

## 文件

| 文件 | 说明 |
|---|---|
| `sm2.crt.der` | X.509 证书 DER（**真 SM2 曲线 + SM2-with-SM3**）|
| `sm2.key.der` | 私钥 PKCS#8 DER（**测试用，无保护**）|
| `sm2_cert.b64` | 上面证书的 base64（供 `set_sign_cert` 用）|
| `sm2_key.b64` | 上面私钥的 base64 |

## 证书信息

```
Subject : C=CN, O=DianJu Test, OU=SM2 SelfSigned, CN=sm2-test@dianju.local
算法    : SM2-with-SM3（签名）/ id-ecPublicKey + ASN1 OID: SM2（公钥）
有效期  : 10 年
distid  : 1234567812345678（SM2 标准默认用户 ID，与代码 SM2_DIST_ID 一致）
```

## 怎么用

```js
// 浏览器里注入（覆盖内置 mock 证书）
const certB64 = await fetch('/certs/sm2-test/sm2_cert.b64').then(r => r.text()).then(s => s.trim());
const keyB64  = await fetch('/certs/sm2-test/sm2_key.b64').then(r => r.text()).then(s => s.trim());
window.__wasmModule.set_sign_cert('sm2', certB64, keyB64);
```

## 怎么验证签名对不对

```bash
# 完整验签（从 OFD 里抽 SignedValue.dat，用证书公钥验）
python tools/verify_pkcs7_sm2.py 你的文件.ofd certs/sm2-test/sm2.crt.der
```

看到 `✅ 验签通过 —— 签名算法实现正确` 就说明算法层没问题。

## 重新生成（如需更换）

```bash
openssl ecparam -genkey -name SM2 -out sm2.key.pem
openssl pkcs8 -topk8 -nocrypt -in sm2.key.pem -out sm2.pk8.pem
openssl req -new -x509 -key sm2.pk8.pem -out sm2.crt.pem -days 3650 \
  -subj "/C=CN/O=DianJu Test/OU=SM2 SelfSigned/CN=sm2-test@dianju.local" \
  -sigopt distid:1234567812345678
openssl x509 -in sm2.crt.pem -outform DER -out sm2.crt.der
openssl pkcs8 -topk8 -nocrypt -in sm2.pk8.pem -outform DER -out sm2.key.der
base64 -w0 sm2.crt.der > sm2_cert.b64
base64 -w0 sm2.key.der  > sm2_key.b64
```

⚠️ `-sigopt distid:1234567812345678` **不能省**。SM2 签名的 Z_A 里含用户 ID，
若 OpenSSL 与代码用的 distid 不一致，验签必失败。
代码里 `SM2_DIST_ID` 就是这个值，见 `src/crypto.rs`。
