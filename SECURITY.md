# Security policy / 安全响应

## Private reporting / 私下报告

Use [GitHub private vulnerability reporting](https://github.com/dfx1822375/Keyisle/security/advisories/new) when available. If disabled, open a public issue requesting a private reporting channel **without technical details**. Wait for a private channel before sharing a reproduction. Include the Keyisle version, Windows build, installation mode, impact and minimal steps using synthetic data. Never attach vaults, keys, QR images from real accounts, credentials or unredacted logs. Coordinate public disclosure with the maintainer.

请优先通过上方 GitHub 私密通道报告漏洞。若入口不可用，请在公开议题中仅请求私下联系。使用虚构数据复现，注明版本、安装方式、影响和复现步骤。请勿上传真实密码库、密钥、二维码或未脱敏日志。

## Scope / 支持范围

Security fixes target the latest stable release. Report regressions on main as well. Older releases have no guaranteed backports. 当前稳定版是安全修复目标，主分支回归也欢迎报告。

SQLCipher protects locked vault files subject to master-password strength. Passwords and TOTP seeds share the same vault. Backups may retain replaced secrets. An unlocked session, compromised Windows account, malicious accessibility client, input logger or administrator can expose credentials. Optional session persistence relies on Windows account protection. QR scanning runs locally. Screenshots already on the clipboard can remain in history or sync independently of Keyisle. This project has no independent security audit.

密码和两步验证密钥同库保存，旧备份可能保留历史密钥。请保护主密码、Windows 会话和备份。二维码识别不会清理系统已有剪贴板历史。已被控制的系统超出防护范围。

## Build verification / 构建核验

Build the matching source revision with the committed Cargo.lock and [release instructions](docs/release.md). Record toolchain, SDK, SQLCipher and NSIS versions. Compare release assets with SHA256SUMS obtained through a trusted channel. Build inputs are pinned where possible. Byte-for-byte reproducibility across environments has not been established. The signed update manifest and Windows Authenticode have separate trust chains. Current Windows packages lack Authenticode signatures.

请按发布文档记录工具链与依赖并核对下载文件哈希。尚未验证跨环境逐字节复现，当前安装包未做 Windows 代码签名。
