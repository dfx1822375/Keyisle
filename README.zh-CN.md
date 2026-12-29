<p align="right">
  <a href="./README.md">English</a> · <strong>简体中文</strong>
</p>

<h1 align="center">Keyisle</h1>

<p align="center">
  <strong>为 Windows 打造的轻量级、零云端本地密码管理器，中文名“密屿”。</strong>
</p>

<p align="center">
  <a href="https://github.com/dfx1822375/Keyisle/releases/latest"><img src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD-Windows%20x64-16A34A?style=flat-square&logo=windows11&logoColor=white" alt="下载 Windows x64 最新版" /></a>
  <img src="https://img.shields.io/badge/Rust-2024-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Slint-WGPU%20DX12-2563EB?style=flat-square" alt="Slint WGPU DX12" />
  <img src="https://img.shields.io/badge/Vault-SQLCipher%20AES--256-0D7C86?style=flat-square" alt="SQLCipher AES-256" />
  <img src="https://img.shields.io/badge/%E5%AE%89%E5%85%A8-%E9%9B%B6%E5%89%AA%E8%B4%B4%E6%9D%BF%E5%A1%AB%E5%85%85-7C3AED?style=flat-square" alt="零剪贴板填充" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-3B82F6?style=flat-square" alt="MIT 开源协议" /></a>
</p>

<p align="center">
  <a href="./docs/preview.png"><img src="./docs/preview.png" alt="极光青紫浅色主界面，展示统一账号行、置顶、2FA 徽标与分类标签" width="100%" /></a><br />
  <sub>极光青紫浅色模式、Windows 实时磨砂与单阅读面账号列表（含 2FA 徽标）。点击任意截图可查看原图。</sub>
</p>

Keyisle（密屿）将账号密码与离线两步验证（2FA / TOTP）保存在本地加密密码库。浏览器或桌面应用的登录框获得焦点后，按 `Ctrl+Alt+P` 即可用名称或拼音查找账号，再用键盘直接填入凭据或验证码。

---

## 界面一览

<p align="center">
  <a href="./docs/screenshots/quick-fill.png"><img src="./docs/screenshots/quick-fill.png" alt="无框浅色快填悬浮框，展示智能回车 2FA 徽标、无明文实时余秒与顶部细进度条" width="100%" /></a><br />
  <sub><strong>快速填充</strong> · 智能 <code>Enter</code> 自动切换填入 2FA 验证码，实时显示剩余秒数与细进度条（绝不暴露明文验证码）。</sub>
</p>

<table align="center">
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/settings.png"><img src="./docs/screenshots/settings.png" alt="单滚动面设置页，展示 8 套配色色块、自定义背景、快捷键录制与品牌拨动开关" width="100%" /></a><br />
      <sub><strong>系统设置</strong> · 8 套配色、自定义背景、快捷键录制与现代安全拨动开关</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/verification.png"><img src="./docs/screenshots/verification.png" alt="浅色敏感项验证窗口，清晰分行展示操作与目标账号及三种验证方式" width="100%" /></a><br />
      <sub><strong>敏感项验证</strong> · 分行明确授权操作与目标账号，支持三种方式按次验证</sub>
    </td>
  </tr>
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/account-editor.png"><img src="./docs/screenshots/account-editor.png" alt="账号编辑页，展示密码生成器及剪贴板、本地图片、屏幕三种离线 2FA 识码入口" width="100%" /></a><br />
      <sub><strong>账号编辑</strong> · 密码生成，以及剪贴板 / 图片 / 屏幕三种离线 2FA 识码导入</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/backup-manager.png"><img src="./docs/screenshots/backup-manager.png" alt="加密备份列表批量选择界面，展示品牌青绿复选框与清理操作" width="100%" /></a><br />
      <sub><strong>加密备份</strong> · 恢复为独立副本，或批量清理本地加密备份</sub>
    </td>
  </tr>
</table>

<details>
  <summary>查看只读账号详情页</summary>
  <p align="center">
    <a href="./docs/screenshots/account-details.png"><img src="./docs/screenshots/account-details.png" alt="只读账号详情页，默认遮盖密码与 2FA 验证码并显示实时倒计时" width="86%" /></a>
  </p>
</details>

<sub>截图使用隔离的示例密码库、虚构账号和演示登录页。</sub>

---

## 主要功能

- **Windows 实时磨砂与三层通透界面**。在支持 DX12 的系统上，无边框玻璃外壳搭配单一连续阅读面、统一 32px 账号图标与克制字重；显卡不兼容时自动切换到软件渲染。
- **键盘搜索**。支持中文、全拼、简拼和常见拼写错误。搜索框为空时，优先显示置顶账号，再参考目标窗口标题和最近填充记录。
- **内置离线 2FA（TOTP）与离线识码导入**。支持 RFC 4226/6238（`SHA1` / `SHA256` / `SHA512`、6/8 位、15–120 秒周期），与账号同库加密存储；支持从剪贴板图片、本地 PNG/JPEG/BMP 或内存屏幕抓图离线识别标准 `otpauth://totp/` 及 Google 身份验证器 `otpauth-migration://` 迁移二维码（脱敏来源确认、多条可选、无损三态编辑不回显旧密钥）。
- **零剪贴板填充、智能回车与无明文倒计时**。通过模拟按键直接填入凭据，绝不自动提交表单。快填按 `Enter` 默认填密码，遇到纯 2FA 账号、同应用 120 秒内刚填过密码或 2FA 标题窗口时自动切换填 2FA，剩余 `<= 1 秒` 时自动跨周期等待；快填选中行与详情页遮罩态均实时展示剩余秒数与细进度条（最后 5 秒转琥珀色），全程不暴露明文验证码。
- **CSV 迁移与加密备份**。支持 Chrome、Edge、Bitwarden（含 `login_totp`）和 KeePass（或通用 `totp` 列）。导入时识别重复账号、跳过并汇报无效 TOTP，并在写入前创建加密备份。
- **敏感项保护与分发支持**。提供 Windows 密码、PIN / Hello、主密码三种按次验证与可选防截屏保护；内置 [SECURITY.md](SECURITY.md) 安全响应说明与 [WinGet / Scoop 清单生成工具](docs/release.md)（商店上架待提交）。

---

## 安全模型与核心能力

| 安全维度 | 实现方式与边界说明 |
| :--- | :--- |
| **本地密码库加密** | SQLCipher 本地加密，主密码至少 10 个字符，无云端上传，忘记主密码无法找回；TOTP 密钥与账号密码共用同一密码库密钥（库若泄露两者同时暴露），准确生成 TOTP 依赖本机系统时间准确 |
| **凭据填充通道** | Unicode 模拟按键直接注入，不经过系统剪贴板；TOTP 剩余 `<= 1 秒` 时自动等待下一个周期再填入；高权限窗口或安全桌面可能拒绝模拟输入 |
| **详情页临时复制** | 避开 Windows 剪贴板历史，密码 15 秒后、TOTP 按 `min(15 秒, 剩余时间)` 后或锁库瞬间自动清除；通过剪贴板所有权、序列号与私有复制 Nonce 核验，绝不误清用户后续覆盖内容，外部长期锁住剪贴板时清理可能延后 |
| **敏感项二次授权** | 默认逐次验证。可在「设置 → 安全」开启「敏感项快填复用 Windows 已解锁会话」用于密码/用户名快填，但**敏感账号的 2FA 快填始终强制逐次验证**。离开电脑前请锁库 |
| **TOTP 密钥与离线识码防护** | 专用 `TotpSecretField` 拦截复制/剪切/撤销/重做快捷键、屏蔽 UIA 文本暴露，并在关闭或锁库时销毁编辑实例；二维码识别全程在内存离线解码、不写临时文件不联网（用户自行截到系统剪贴板的图片仍受 Windows 剪贴板历史影响；已被入侵的系统超出防护范围） |
| **防截屏与会话锁库** | 可选 `WDA_EXCLUDEFROMCAPTURE`；支持空闲超时自动锁库，并可在「设置 → 安全」配置锁屏/休眠/会话断开自动锁库及基于 Windows DPAPI 的重启保持解锁 |
| **备份与一键还原** | 编辑已有账号及 CSV 导入前自动加密备份；移除或更换 TOTP 不会回溯擦除历史加密备份中的旧密钥；一键还原清理软件托管文件，保留外部导出（普通删除非物理擦除） |
| **更新完整性校验** | 内置公钥校验 ECDSA P-256 签名 `update.json`、版本单调递增与安装包 SHA-256 哈希 |

> 诚实声明：本项目尚未经过第三方独立安全审计；自动化测试无法替代专业审计，也无法防御已被入侵的操作系统环境。更多说明见 [安全响应](SECURITY.md)、[验证记录](docs/validation.md)、[存储与备份说明](docs/storage.md) 与 [安装与卸载说明](docs/installation.md)。

---

## 键盘快捷键

| 操作 | 快捷键 | 说明 |
| :--- | :---: | :--- |
| **呼出快填悬浮框** | `Ctrl+Alt+P` | 可在设置中按键实时录制修改 |
| **上下选择账号** | `↑` / `↓` | 主列表与快填悬浮框通用 |
| **智能填充（密码 / 2FA）** | `Enter` | 默认填密码；遇纯 2FA 账号、同应用 120 秒内刚填过密码或 2FA 标题窗口时自动填 2FA（底部栏与 `2FA · 回车` 徽标明确提示，绝不自动提交） |
| **仅填入用户名** | `Ctrl+Enter` | 适合分步登录页 |
| **用户名 → Tab → 密码** | `Shift+Enter` | 从用户名输入框开始连填 |
| **填入 2FA / 查看详情** | `Alt+Enter` | 快填悬浮框中填入 2FA 验证码（当智能回车默认 2FA 时反向填入密码，同时具备密码与 2FA 时底栏显示可点击按钮）；主界面中打开只读账号详情 |
| **进入主界面** | `Ctrl+Shift+M` | 从快填悬浮框快速切换 |
| **收起悬浮框** | `Esc` | 焦点在其他普通应用时同样有效 |
| **编辑当前账号** | 双击 / `F2` | 敏感项需先完成验证 |
| **打开账号菜单** | 右键 / `Shift+F10` | 支持置顶（最多 5 项）、编辑与删除 |
| **切换验证方式** | `Tab` / `Shift+Tab` | 在 Windows 密码、PIN / Hello、主密码间切换 |

---

## 安装与快速开始

### 下载安装

打开 **[GitHub Releases 最新版下载页](https://github.com/dfx1822375/Keyisle/releases/latest)**，选择适合的发行包（无需管理员权限，无需安装 Rust 或额外运行时）：

| 发行附件 | 推荐场景 |
| :--- | :--- |
| **`Keyisle-<版本>-Setup-x64.exe`** | 推荐。面向当前用户安装，含向导、开始菜单、可选桌面快捷方式与卸载入口 |
| **`Keyisle-<版本>-Windows-x64-portable.zip`** | 便携免安装，解压后直接运行 `Keyisle.exe` |
| **`SHA256SUMS`** | 配合 PowerShell `Get-FileHash -Algorithm SHA256` 校验完整性 |

默认程序目录为 `%LOCALAPPDATA%\Programs\Keyisle`，密码库与配置目录为 `%LOCALAPPDATA%\PasswordHelper`（安装版与便携版共用同一数据目录，升级或卸载均保留数据；安装包当前未签名，Windows 可能提示未知发布者）。

### 四步上手

1. 启动后设置至少 10 个字符的主密码，创建本地加密密码库。
2. 点击顶部工具栏右侧 **新增账号**（或通过 **更多 → 导入 CSV** 从 Chrome / Edge / Bitwarden / KeePass 批量迁移）。
3. 点击浏览器或桌面软件的登录输入框，按 `Ctrl+Alt+P` 呼出快填悬浮框。
4. 输入中文、拼音或首字母筛选账号，按 `Enter` / `Ctrl+Enter` / `Shift+Enter` / `Alt+Enter`（2FA）一键填入。

### 从源码构建（WSL2 → Windows x64）

环境要求：Rust（1.92+）、LLVM（含 `llvm-rc`）、`cargo-xwin`、Python 3（打包安装器另需 NSIS）。构建缓存默认位于 `E:\CodexBuild\windows-password-manager`，可通过 `PASSWORD_MANAGER_BUILD_ROOT` 覆盖。

```bash
# 运行 76 项核心 Rust 单元测试
bash scripts/test-core.sh

# 交叉编译 Windows x64 Release 可执行文件
bash scripts/build-windows.sh

# 生成第三方开源依赖声明、构建 Windows 安装包并生成 WinGet / Scoop 清单
python3 scripts/generate-notices.py
python3 scripts/build-installer.py
python3 scripts/generate-package-manifests.py
```

---

## 外观与系统设置

所有设置支持原子化统一保存，失败自动回滚：

| 设置项 | 可选配置 |
| :--- | :--- |
| **外观模式** | `跟随系统` · `浅色` · `深色` |
| **外观配色（8 套）** | **双色调色**：`极光青紫（默认）` · `暮光绯橙` · `森屿翠金` · `流金琥珀`<br />**经典配色**：`青绿` · `经典蓝` · `柔和紫` · `石墨灰` |
| **窗口背景** | 自定义本地 PNG / JPEG 背景图 + 实时界面透明度调节（悬浮框自动毛玻璃化） |
| **自动锁定与安全** | 空闲超时 `1` / `5（默认）` / `15` / `30` / `60 分钟`（`电脑无键鼠操作` 或 `密码库无操作`）· 系统锁屏/休眠自动锁库 · 可选 DPAPI 重启保持解锁 · 可选敏感项快填复用（不含 2FA） |
| **隐私防护** | 窗口防截屏与录屏保护（`WDA_EXCLUDEFROMCAPTURE`） |
| **备份与启动** | 自定义默认备份目录 · 开机自启（可静默驻留托盘）· 后台自动检查更新 |

---

## 技术栈

- **核心语言与加密**：[Rust 2024](https://www.rust-lang.org/)、[SQLCipher](https://www.zetetic.net/sqlcipher/)（`rusqlite`）、RustCrypto（`hmac` / `sha1` / `sha2`，离线 RFC 4226/6238 TOTP）、[`rqrr`](https://crates.io/crates/rqrr) & [`image`](https://crates.io/crates/image)（离线二维码识别）、[`zeroize`](https://docs.rs/zeroize/)、[`pinyin`](https://docs.rs/pinyin/)
- **界面与渲染引擎**：[Slint 1.18](https://slint.dev/)、`femtovg-wgpu`（DX12 DirectComposition 透明交换链）+ `renderer-software` 自动回退
- **Windows 原生集成**：[`windows-rs`](https://github.com/microsoft/windows-rs) & [`windows-sys`](https://crates.io/crates/windows-sys)（DWM / Acrylic、Windows Hello / WinRT、UIA / AccessKit、系统托盘与全局热键）
- **图标与视觉资产**：液态海晶钥匙矢量源 `assets/keyisle*.svg`，由 `scripts/generate-icon.ps1` 生成多分辨率 `.ico` 与安装侧栏图

---

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源 · 第三方依赖声明见 [THIRD-PARTY-NOTICES.txt](./THIRD-PARTY-NOTICES.txt) · 图形界面由 [Slint](https://slint.dev/) 驱动。
