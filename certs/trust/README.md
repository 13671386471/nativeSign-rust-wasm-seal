# 信任库目录

把**受信任的 CA 根证书**（或需要"固定信任"的叶子证书）放在本目录，构建时会自动嵌入 wasm。

支持格式：`.cer` / `.crt` / `.der`（DER 或 Base64） / `.pem`

```bash
# 放好后重新构建
wasm-pack build --target web --out-dir pkg --release
```

## 两种信任锚的区别

| 类型 | 判定 | 适用 |
|---|---|---|
| CA 根证书 | 叶子证书 → 中间 → 根，逐级验签 | 推荐，一次配置覆盖该 CA 签发的所有证书 |
| 叶子证书（固定信任） | 证书指纹与信任库一致 | 对标 WPS 的 `Trustworthy` 目录做法，按证书信任 |

## 运行期导入（无需重新构建）

```js
// Base64 DER 或 PEM
OFD_Plugin.AddTrustAnchor(base64OrPem);
OFD_Plugin.ListTrustAnchors();
OFD_Plugin.ClearTrustAnchors();
```

导入的信任锚会持久化到 `localStorage`（键 `dianju_trust_anchors`），刷新不丢。
