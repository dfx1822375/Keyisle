<p align="right">
  <strong>English</strong> · <a href="./README.zh-CN.md">简体中文</a>
</p>

<h1 align="center">Keyisle</h1>

<p align="center">
  <strong>A lightweight, offline-first local password manager for Windows — built with Rust, Slint WGPU, and SQLCipher.</strong>
</p>

<p align="center">
  <a href="https://github.com/dfx1822375/Keyisle/releases/latest"><img src="https://img.shields.io/badge/Download-Windows%20x64-16A34A?style=flat-square&logo=windows11&logoColor=white" alt="Download Latest Windows x64 Release" /></a>
  <img src="https://img.shields.io/badge/Rust-2024-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Slint-WGPU%20DX12-2563EB?style=flat-square" alt="Slint WGPU DX12" />
  <img src="https://img.shields.io/badge/Vault-SQLCipher%20AES--256-0D7C86?style=flat-square" alt="SQLCipher AES-256" />
  <img src="https://img.shields.io/badge/Autofill-Zero%20Clipboard-7C3AED?style=flat-square" alt="Zero Clipboard Autofill" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-3B82F6?style=flat-square" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="./docs/preview.png"><img src="./docs/preview.png" alt="Keyisle in light mode with the Aurora palette, pinned accounts, categories, and tags" width="100%" /></a><br />
  <sub>The light Aurora palette with live Windows Acrylic. Click any screenshot to open it at full resolution.</sub>
</p>

Keyisle (密屿) keeps your passwords in an encrypted local vault. Press `Ctrl+Alt+P` from a browser or desktop app, search by name or pinyin, and fill a credential using the keyboard.

---

## Interface Showcase

<p align="center">
  <a href="./docs/screenshots/quick-fill.png"><img src="./docs/screenshots/quick-fill.png" alt="The light-mode Quick Fill popup beside a sample login form, with pinyin search results highlighted" width="100%" /></a><br />
  <sub><strong>Quick Fill</strong> · Search “youxiang” to find email accounts. Fill the password, username, or both from the keyboard.</sub>
</p>

<table align="center">
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/settings.png"><img src="./docs/screenshots/settings.png" alt="Light-mode appearance settings and eight palette swatches" width="100%" /></a><br />
      <sub><strong>Appearance</strong> · Eight palettes, light and dark modes, and optional custom wallpapers</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/verification.png"><img src="./docs/screenshots/verification.png" alt="Light-mode verification dialog showing Windows password, PIN or Hello, and master password" width="100%" /></a><br />
      <sub><strong>Sensitive entries</strong> · Verify each action using one of three methods</sub>
    </td>
  </tr>
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/account-editor.png"><img src="./docs/screenshots/account-editor.png" alt="Account editor with password generator, category, and tag controls" width="100%" /></a><br />
      <sub><strong>Account editor</strong> · Generate a password and reuse existing categories and tags</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/backup-manager.png"><img src="./docs/screenshots/backup-manager.png" alt="Encrypted backup list with multiple backups selected" width="100%" /></a><br />
      <sub><strong>Encrypted backups</strong> · Restore a separate copy or select several backups for deletion</sub>
    </td>
  </tr>
</table>

<details>
  <summary>View account details</summary>
  <p align="center">
    <a href="./docs/screenshots/account-details.png"><img src="./docs/screenshots/account-details.png" alt="Read-only account details with the password masked" width="86%" /></a>
  </p>
</details>

<sub>Screenshots use a demo vault, fictional accounts, and a sample sign-in form. The app UI is in Simplified Chinese.</sub>

---

## Feature Highlights

- **Live Windows Acrylic** layers the frameless interface over the desktop on compatible DX12 systems. Keyisle falls back to software rendering when a compatible GPU is unavailable.
- **Keyboard search** supports Chinese text, full pinyin, initials, and typo-tolerant matching. With an empty query, pinned accounts come first, followed by window-title matches and recent fills.
- **Clipboard-free fill** types credentials directly. Form submission stays under your control. A protected copy from the details page clears after 15 seconds or when the vault locks.
- **Encrypted migration and backups** cover CSV imports from Chrome, Edge, Bitwarden, and KeePass, with duplicate detection and an encrypted backup before import.
- **Sensitive entries** offer per-action verification with your Windows password, PIN / Hello, or vault master password. Screen capture protection is optional.

---

## Security & Capabilities

| Security Area | Behavior & Boundaries |
| :--- | :--- |
| **Vault Encryption** | Local SQLCipher database; master password requires at least 10 characters and cannot be recovered if forgotten |
| **Credential Input** | Unicode simulated keystrokes with zero clipboard usage; elevated apps and secure desktops may reject simulated input |
| **Protected Copy** | Excluded from Windows Clipboard History and cleared after 15 seconds or when the vault locks |
| **Sensitive Entries** | Verification is required by default. In Settings → Security, you can skip verification for Quick Fill only while both Windows and the vault are unlocked. Anyone using your session could fill a password into a plain text field. Lock the vault before stepping away. |
| **Capture & Session Lock** | Optional `WDA_EXCLUDEFROMCAPTURE`; Windows lock, sleep, session disconnect, and idle timeout lock automatically |
| **Backup & Reset** | Auto-backup before edits and CSV imports; factory reset clears managed files while preserving external exports (not secure erasure) |
| **Update Integrity** | Embedded public key verifies ECDSA P-256 signed `update.json`, version monotonicity, and installer SHA-256 |

> Transparency note: Keyisle has not undergone an independent third-party security audit. Automated checks cannot replace an audit or defend against a compromised OS. See the [validation record](docs/validation.md), [storage & backup guide](docs/storage.md), and [installation guide](docs/installation.md).

---

## Keyboard Shortcuts

| Action | Shortcut | Notes |
| :--- | :---: | :--- |
| **Open Quick-Fill Popup** | `Ctrl+Alt+P` | Configurable via live shortcut recording in Settings |
| **Move Selection** | `↑` / `↓` | Works in both Main Window and Quick Fill |
| **Fill Password Only** | `Enter` | Never auto-submits login forms |
| **Fill Username Only** | `Ctrl+Enter` | Handy for two-step login pages |
| **Fill Username → Tab → Password** | `Shift+Enter` | Trigger from the username field |
| **Open Main Window** | `Ctrl+Shift+M` | Switch directly from Quick Fill |
| **Dismiss Popup** | `Esc` | Works even while another ordinary app has focus |
| **View Account Details** | `Alt+Enter` | Opens read-only view with masked password |
| **Edit Account** | Double-click / `F2` | Sensitive entries require verification first |
| **Account Context Menu** | Right-click / `Shift+F10` | Pin (up to 5), view, edit, or delete |
| **Switch Verification Method** | `Tab` / `Shift+Tab` | Cycles Windows password, PIN / Hello, and master key |

---

## Install & Quick Start

### Download

**[Open the latest GitHub Release](https://github.com/dfx1822375/Keyisle/releases/latest)** and pick a package (per-user install, no administrator privileges or extra runtime required):

| Release Asset | Recommended For |
| :--- | :--- |
| **`Keyisle-<version>-Setup-x64.exe`** | Recommended. Setup wizard, Start menu entry, optional desktop shortcut, and uninstaller |
| **`Keyisle-<version>-Windows-x64-portable.zip`** | Portable build — extract and run `Keyisle.exe` directly |
| **`SHA256SUMS`** | Verify file integrity with PowerShell `Get-FileHash -Algorithm SHA256` |

Program files default to `%LOCALAPPDATA%\Programs\Keyisle` and vaults/preferences live in `%LOCALAPPDATA%\PasswordHelper` (shared by installer and portable builds; upgrades and uninstalls preserve your data; the current installer is unsigned so Windows may show an unknown-publisher prompt).

### Quick Start

1. Launch Keyisle and set a master password of at least 10 characters to create your encrypted local vault.
2. Click **Add account** on the right of the glass dock (or import existing entries via **More → Import CSV** from Chrome, Edge, Bitwarden, or KeePass).
3. Click the login field in your browser or desktop app and press `Ctrl+Alt+P`.
4. Search by text, pinyin, or initials, then press `Enter`, `Ctrl+Enter`, or `Shift+Enter` to fill.

### Build from Source (WSL2 → Windows x64)

Prerequisites: Rust (1.92+), LLVM including `llvm-rc`, `cargo-xwin`, and Python 3 (plus NSIS for building the installer). Build caches default to `E:\CodexBuild\windows-password-manager` and can be overridden with `PASSWORD_MANAGER_BUILD_ROOT`.

```bash
# Run all 44 core Rust unit tests
bash scripts/test-core.sh

# Cross-compile the Windows x64 Release binary
bash scripts/build-windows.sh

# Generate third-party notices and build the Windows installer
python3 scripts/generate-notices.py
python3 scripts/build-installer.py
```

---

## Settings & Customization

All preferences save atomically in one action with automatic snapshot rollback on failure:

| Setting | Options |
| :--- | :--- |
| **Appearance Mode** | `Follow System` · `Light` · `Dark` |
| **Color Palettes (8)** | **Dual-tone**: `Aurora (Default)` · `Sunset` · `Forest` · `Amber`<br />**Classic**: `Teal` · `Blue` · `Violet` · `Graphite` |
| **Window Background** | Local PNG / JPEG image + live interface transparency slider (auto-frosted in Quick Fill) |
| **Auto-Lock Policy** | `1` / `5 (Default)` / `15` / `30` / `60 min` · Basis: `Computer Idle` or `Vault Idle` |
| **Privacy Protection** | Optional window screen-capture protection (`WDA_EXCLUDEFROMCAPTURE`) |
| **Backups & Startup** | Custom default backup folder · Launch at logon (optional tray start) · Background update checks |

---

## Tech Stack

- **Core & Encryption**: [Rust 2024](https://www.rust-lang.org/), [SQLCipher](https://www.zetetic.net/sqlcipher/) (`rusqlite`), [`zeroize`](https://docs.rs/zeroize/), [`pinyin`](https://docs.rs/pinyin/)
- **UI & Rendering**: [Slint 1.18](https://slint.dev/), `femtovg-wgpu` (DX12 DirectComposition transparent swapchain) with automatic `renderer-software` fallback
- **Windows Integration**: [`windows-rs`](https://github.com/microsoft/windows-rs) & [`windows-sys`](https://crates.io/crates/windows-sys) (DWM / Acrylic, Windows Hello / WinRT, UIA / AccessKit, system tray, global hotkeys)
- **Iconography**: Liquid-crystal key SVG sources in `assets/keyisle*.svg`, compiled into multi-DPI `.ico` and installer artwork via `scripts/generate-icon.ps1`

---

## License

Released under the [MIT License](./LICENSE) · Third-party dependency notices in [THIRD-PARTY-NOTICES.txt](./THIRD-PARTY-NOTICES.txt) · UI powered by [Slint](https://slint.dev/).
