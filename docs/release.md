# 首次公开发布与后续更新

主品牌为 Keyisle，中文简介名为“密屿”。源代码采用 MIT，第三方组件通知随安装包和便携包提供。

## 首次发布

1. 完成发布候选版的功能、安装、覆盖升级、卸载及数据保留验证。
2. 通过 GitHub 官方浏览器／设备授权登录，不在聊天或源码中提交密码和访问令牌。
3. 创建公开仓库，提交源码、MIT 许可证、第三方通知、说明和验证资料；排除密码库、备份、构建缓存、日志、真实凭据和签名私钥。
4. 固定发布仓库，记录安装包代码签名状态。应用内更新需完成检测、下载校验和实际升级验证后另行启用。
5. 以源码标签对应的最终构建生成安装包、便携 ZIP、校验清单和签名更新清单。将附件上传至 GitHub Release 草稿，核对版本及哈希后再公开发布。

公开源码仓库为 [dfx1822375/Keyisle](https://github.com/dfx1822375/Keyisle)。安装包、便携包和校验清单可从[最新版下载页](https://github.com/dfx1822375/Keyisle/releases/latest)获取。内置更新客户端需要发布页附带签名清单 `update.json`，才能检测并安装该发布版本。

## 更新约定与发布签名

用户流程为：后台定期检测并温和提示 → 用户在“关于 Keyisle”确认下载 → 验证 ECDSA P-256 发布者签名、防降级版本比较及安装包 SHA-256 → 安装前保护未保存草稿、清空受保护剪贴板、锁库并释放单实例锁 → 覆盖升级保留全部用户数据并自动重启。

版本检查和下载使用系统原生 `WinHTTP`（禁用 Cookie 与凭据附带），绝不携带密码库、账号、搜索内容或 Windows 凭据。网络操作在后台完成，具备超时、进度显示、失败反馈与取消；新版本提示绝不打断快捷填充悬浮框或敏感项验证。自动检查可在设置中关闭，并在设置页自动更新选项旁及“关于 Keyisle”均提供“检查更新”手动检测入口。

便携版在线升级仅替换当前运行的程序文件。需要同步便携包内的说明、截图和许可证时，可下载并解压完整新版便携包。

发布签名私钥保存在仓库外的构建目录 `keys/release-signing.pem`（或通过 `KEYISLE_SIGNING_KEY` 指定），对应公钥保存在 `assets/release-public.pem` 并内置于客户端源码中。每次执行 `scripts/package-release.py` 发布新版本时，会自动对版本号、固定仓库下载地址、文件大小、安装包／便携包／主程序 SHA-256 及更新说明摘要生成 `update.json` 签名，发版时将 `Keyisle-<版本>-Setup-x64.exe`、`Keyisle-<版本>-Windows-x64-portable.zip`、`update.json` 与 `SHA256SUMS` 一并上传到对应 GitHub Release（标签 `v<版本>`）即可让旧版客户端自动识别并一键覆盖升级。

签名私钥应保存在仅发布者可访问的位置。若存放在 WSL 挂载的 Windows 盘，需核对 Windows 文件权限，避免继承对其他用户开放的目录权限。

## 本地构建和交付

`build-windows.sh` 构建程序；`generate-icon.ps1` 生成 ICO；`generate-notices.py` 从锁定依赖及固定上游提交的许可缓存生成通知；`build-installer.py` 构建 NSIS 安装器。测试变体只改变注册表和快捷方式位置，避免写入用户真实的安装或启动登记。

`package-release.py` 只收录白名单文件，更新兼容的固定测试入口，并归档本轮诊断，仅保留最近三个发布版本。公开安装包、便携包和源码必须对应同一版本，上传前独立核对哈希、ZIP CRC 和附件内容。

## 发布后生成 WinGet 和 Scoop 清单

在最终附件上传并核对后，用 Python 3.10+ 和 PyYAML 运行以下命令。将示例版本换成刚发布的稳定版。默认读取仓库的 `release/v<版本>/SHA256SUMS`，现有打包脚本的输出目录需显式指定。

```bash
version=1.7.0
python3 -m unittest scripts/test_package_release.py scripts/test_package_manifests.py
python3 scripts/generate-package-manifests.py --version "$version" \
  --release-dir "/mnt/e/CodexBuild/windows-password-manager/release-v$version"
```

生成器拒绝重复、缺失或格式错误的摘要。目录中有最终附件时还会重新计算哈希。发布前应保留两个附件供核验。脚本只写本地文件。

1. 按 [WinGet 清单说明](https://learn.microsoft.com/en-us/windows/package-manager/package/manifest) 在 Windows 执行 `winget validate --manifest packaging/winget/manifests/d/dfx1822375/Keyisle/<版本>`。在干净测试机验证本地清单的安装、升级与卸载。NSIS 使用当前用户范围及区分大小写的 `/S`。静默退出码 10 表示程序忙，11 表示系统架构不支持，12 表示无法覆盖或移除文件。
2. 从最新的 [winget-pkgs](https://github.com/microsoft/winget-pkgs) 默认分支建立提交分支，复制 `packaging/winget/manifests/` 下对应版本目录到仓库同层级。检查差异只含四份清单，提交 PR 并附验证结果。
3. 在独立 Scoop 测试环境运行 `scoop install ./packaging/scoop/keyisle.json`，检查 x64 解压、快捷方式、启动及卸载。将 JSON 复制至目标 bucket 的 `bucket/keyisle.json`，用该仓库的 checkver 和测试脚本验证 [自动更新规则](https://github.com/ScoopInstaller/Scoop/wiki/App-Manifest-Autoupdate) 从 SHA256SUMS 精确匹配便携包，再按其贡献要求提交 PR。合并前请勿宣称已上架。

## SignPath OSS 准备

- 对照 [SignPath Foundation 条件](https://signpath.org/terms) 逐项核实公开源码、项目活跃度、贡献者、许可和全部依赖。尤其需先确认 Slint 当前许可是否满足要求。公开 SECURITY.md、第三方许可、隐私说明和可复核构建步骤。
- 保护仓库、构建及审批账号，启用双因素验证。记录维护者、构建发起人和签名审批人，建立可追踪到受保护提交的可信 CI 构建，再提交申请。当前尚未获得签名。
- 获批后先签主程序，再用签名程序生成便携包和安装器，最后签安装器并核对签名者、证书链和时间戳。重新计算所有摘要，生成并签署 update.json，复测安装升级，最后生成包管理器清单。完成验证后同步替换 README、安装文档及 SECURITY.md 中的未签名提示，按要求展示签名归属。
