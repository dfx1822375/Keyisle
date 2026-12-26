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
  <a href="./docs/preview.png"><img src="./docs/preview.png" alt="极光青紫浅色主界面，展示置顶账号、分类和标签" width="100%" /></a><br />
  <sub>极光青紫浅色模式与 Windows 实时磨砂。点击任意截图可查看原图。</sub>
</p>

Keyisle（密屿）将账号保存在本地加密密码库。浏览器或桌面应用的登录框获得焦点后，按 `Ctrl+Alt+P` 即可用名称或拼音查找账号，再用键盘填入。

---

## 界面一览

<p align="center">
  <a href="./docs/screenshots/quick-fill.png"><img src="./docs/screenshots/quick-fill.png" alt="浅色快填悬浮框和示例登录页，列表高亮拼音搜索命中的邮箱账号" width="100%" /></a><br />
  <sub><strong>快速填充</strong> · 输入 youxiang 查找邮箱账号。可用键盘单独填入密码或用户名，也可连填两项。</sub>
</p>

<table align="center">
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/settings.png"><img src="./docs/screenshots/settings.png" alt="浅色外观设置与 8 套配色色块" width="100%" /></a><br />
      <sub><strong>外观设置</strong> · 8 套配色、深浅模式与自定义壁纸</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/verification.png"><img src="./docs/screenshots/verification.png" alt="浅色敏感项验证窗口，显示 Windows 密码、PIN 或 Hello 与密码库主密码三种验证方式" width="100%" /></a><br />
      <sub><strong>敏感项验证</strong> · 三种验证方式按次授权</sub>
    </td>
  </tr>
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/account-editor.png"><img src="./docs/screenshots/account-editor.png" alt="账号编辑页，展示密码生成选项与分类、标签控件" width="100%" /></a><br />
      <sub><strong>账号编辑</strong> · 生成随机密码，选用已有分类和标签</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/backup-manager.png"><img src="./docs/screenshots/backup-manager.png" alt="加密备份列表，已选中多份备份" width="100%" /></a><br />
      <sub><strong>加密备份</strong> · 恢复为独立副本，或批量清理备份</sub>
    </td>
  </tr>
</table>

<details>
  <summary>查看账号详情页</summary>
  <p align="center">
    <a href="./docs/screenshots/account-details.png"><img src="./docs/screenshots/account-details.png" alt="只读账号详情页，默认遮盖密码" width="86%" /></a>
  </p>
</details>

<sub>截图使用隔离的示例密码库、虚构账号和演示登录页。</sub>

---

## 主要功能

- **Windows 实时磨砂**。在支持 DX12 的系统上，桌面色彩透过无边框窗口。显卡不兼容时自动切换到软件渲染。
- **键盘搜索**。支持中文、全拼、简拼和常见拼写错误。搜索框为空时，优先显示置顶账号，再参考目标窗口标题和最近填充记录。
- **键盘填充**。通过模拟按键填入凭据，提交登录表单由用户操作。详情页临时复制的内容在 15 秒后或锁库时清除。
- **CSV 迁移与加密备份**。支持 Chrome、Edge、Bitwarden 和 KeePass。导入时识别重复账号，并在写入前创建加密备份。
- **敏感项保护**。可选择使用 Windows 密码、PIN / Hello 或密码库主密码按次验证。防截屏保护可在设置中开启。

---

## 安全模型与核心能力

| 安全维度 | 实现方式与边界说明 |
| :--- | :--- |
| **本地密码库加密** | SQLCipher 本地加密，主密码至少 10 个字符，无云端上传，忘记主密码无法找回 |
| **凭据填充通道** | Unicode 模拟按键直接注入，不经过系统剪贴板；高权限窗口或安全桌面可能拒绝模拟输入 |
| **详情页临时复制** | 避开 Windows 剪贴板历史，15 秒后或锁库瞬间自动清除 |
| **敏感项二次授权** | 默认逐次验证。可在「设置 → 安全」开启「敏感项快填复用 Windows 已解锁会话」。Windows 和密码库均已解锁时，仅快填免验证。其他人也可能把密码填入明文框，离开前请锁库。 |
| **防截屏与会话锁库** | 可选 `WDA_EXCLUDEFROMCAPTURE`；Windows 锁屏、休眠、会话断开及空闲超时自动锁库 |
| **备份与一键还原** | 编辑已有账号及 CSV 导入前自动加密备份；一键还原清理软件托管文件，保留外部导出（普通删除非物理擦除） |
| **更新完整性校验** | 内置公钥校验 ECDSA P-256 签名 `update.json`、版本单调递增与安装包 SHA-256 哈希 |

> 诚实声明：本项目尚未经过第三方独立安全审计；自动化测试无法替代专业审计，也无法防御已被入侵的操作系统环境。更多测试与存储说明见 [验证记录](docs/validation.md)、[存储与备份说明](docs/storage.md) 与 [安装与卸载说明](docs/installation.md)。

---

## 键盘快捷键

| 操作 | 快捷键 | 说明 |
| :--- | :---: | :--- |
| **呼出快填悬浮框** | `Ctrl+Alt+P` | 可在设置中按键实时录制修改 |
| **上下选择账号** | `↑` / `↓` | 主列表与快填悬浮框通用 |
| **仅填入密码** | `Enter` | 不自动提交登录表单 |
| **仅填入用户名** | `Ctrl+Enter` | 适合分步登录页 |
| **用户名 → Tab → 密码** | `Shift+Enter` | 从用户名输入框开始连填 |
| **进入主界面** | `Ctrl+Shift+M` | 从快填悬浮框快速切换 |
| **收起悬浮框** | `Esc` | 焦点在其他普通应用时同样有效 |
| **查看只读详情** | `Alt+Enter` | 密码默认遮罩 |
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
2. 点击顶部操作坞右侧 **新增账号**（或通过 **更多 → 导入 CSV** 从 Chrome / Edge / Bitwarden / KeePass 批量迁移）。
3. 点击浏览器或桌面软件的登录输入框，按 `Ctrl+Alt+P` 呼出快填悬浮框。
4. 输入中文、拼音或首字母筛选账号，按 `Enter` / `Ctrl+Enter` / `Shift+Enter` 一键填入。

### 从源码构建（WSL2 → Windows x64）

环境要求：Rust（1.92+）、LLVM（含 `llvm-rc`）、`cargo-xwin`、Python 3（打包安装器另需 NSIS）。构建缓存默认位于 `E:\CodexBuild\windows-password-manager`，可通过 `PASSWORD_MANAGER_BUILD_ROOT` 覆盖。

```bash
# 运行 44 项核心 Rust 单元测试
bash scripts/test-core.sh

# 交叉编译 Windows x64 Release 可执行文件
bash scripts/build-windows.sh

# 生成第三方开源依赖声明并构建 Windows 安装包
python3 scripts/generate-notices.py
python3 scripts/build-installer.py
```

---

## 外观与系统设置

所有设置支持原子化统一保存，失败自动回滚：

| 设置项 | 可选配置 |
| :--- | :--- |
| **外观模式** | `跟随系统` · `浅色` · `深色` |
| **外观配色（8 套）** | **双色调色**：`极光青紫（默认）` · `暮光绯橙` · `森屿翠金` · `流金琥珀`<br />**经典配色**：`青绿` · `经典蓝` · `柔和紫` · `石墨灰` |
| **窗口背景** | 自定义本地 PNG / JPEG 背景图 + 实时界面透明度调节（悬浮框自动毛玻璃化） |
| **自动锁定** | `1` / `5（默认）` / `15` / `30` / `60 分钟` · 依据：`电脑无键鼠操作` 或 `密码库无操作` |
| **隐私防护** | 窗口防截屏与录屏保护（`WDA_EXCLUDEFROMCAPTURE`） |
| **备份与启动** | 自定义默认备份目录 · 开机自启（可静默驻留托盘）· 后台自动检查更新 |

---

## 技术栈

- **核心语言与加密**：[Rust 2024](https://www.rust-lang.org/)、[SQLCipher](https://www.zetetic.net/sqlcipher/)（`rusqlite`）、[`zeroize`](https://docs.rs/zeroize/)、[`pinyin`](https://docs.rs/pinyin/)
- **界面与渲染引擎**：[Slint 1.18](https://slint.dev/)、`femtovg-wgpu`（DX12 DirectComposition 透明交换链）+ `renderer-software` 自动回退
- **Windows 原生集成**：[`windows-rs`](https://github.com/microsoft/windows-rs) & [`windows-sys`](https://crates.io/crates/windows-sys)（DWM / Acrylic、Windows Hello / WinRT、UIA / AccessKit、系统托盘与全局热键）
- **图标与视觉资产**：液态海晶钥匙矢量源 `assets/keyisle*.svg`，由 `scripts/generate-icon.ps1` 生成多分辨率 `.ico` 与安装侧栏图

---

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源 · 第三方依赖声明见 [THIRD-PARTY-NOTICES.txt](./THIRD-PARTY-NOTICES.txt) · 图形界面由 [Slint](https://slint.dev/) 驱动。
