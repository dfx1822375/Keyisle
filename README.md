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
  <a href="./docs/preview.png"><img src="./docs/preview.png" alt="Keyisle in light mode with the Aurora palette, unified account rows, pinned items, 2FA badges, and categories" width="100%" /></a><br />
  <sub>Light Aurora palette with live Windows Acrylic, 2FA badges, and a clean single-surface account list. Click any screenshot for full resolution.</sub>
</p>

Keyisle (密屿) keeps your passwords and offline 2FA tokens in an encrypted local vault. Press `Ctrl+Alt+P` from a browser or desktop app, search by name or pinyin, and fill credentials or 2FA codes straight from the keyboard.

---

## Interface Showcase

<p align="center">
  <a href="./docs/screenshots/quick-fill.png"><img src="./docs/screenshots/quick-fill.png" alt="Frameless light-mode Quick Fill popup showing Smart Enter 2FA badge, live remaining seconds without revealing codes, and hairline countdown progress bar" width="100%" /></a><br />
  <sub><strong>Quick Fill</strong> · Smart <code>Enter</code> auto-switches to 2FA with a live countdown (zero plaintext code exposed) and a clean hairline progress bar.</sub>
</p>

<table align="center">
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/settings.png"><img src="./docs/screenshots/settings.png" alt="Single-surface Settings page with eight palette swatches, wallpaper, shortcut recording, and brand-colored security switches" width="100%" /></a><br />
      <sub><strong>Settings</strong> · Eight palettes, custom wallpapers, shortcut recording, and modern security switches</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/verification.png"><img src="./docs/screenshots/verification.png" alt="Light-mode sensitive verification dialog separating action and target account with three verification methods" width="100%" /></a><br />
      <sub><strong>Sensitive entries</strong> · Clear action &amp; target summary with three per-action verification methods</sub>
    </td>
  </tr>
  <tr>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/account-editor.png"><img src="./docs/screenshots/account-editor.png" alt="Account editor with password generator and offline 2FA QR import from clipboard, image file, or screen" width="100%" /></a><br />
      <sub><strong>Account editor</strong> · Password generator plus offline 2FA QR import from clipboard, image, or screen</sub>
    </td>
    <td align="center" valign="top" width="50%">
      <a href="./docs/screenshots/backup-manager.png"><img src="./docs/screenshots/backup-manager.png" alt="Encrypted backup list in batch-selection mode with brand-colored checkboxes" width="100%" /></a><br />
      <sub><strong>Encrypted backups</strong> · Restore an isolated copy or batch-clean local encrypted backups</sub>
    </td>
  </tr>
</table>

<details>
  <summary>View read-only account details</summary>
  <p align="center">
    <a href="./docs/screenshots/account-details.png"><img src="./docs/screenshots/account-details.png" alt="Read-only account details with masked password, masked 2FA code with live countdown, and equal-width copy buttons" width="86%" /></a>
  </p>
</details>

<sub>Screenshots use a demo vault, fictional accounts, and a sample sign-in form. The app UI is in Simplified Chinese.</sub>

---

## Feature Highlights

- **Live Windows Acrylic & calm surface hierarchy** layer a frameless DX12 glass shell over the desktop with a single continuous reading surface, unified 32px row medallions, and automatic software-rendering fallback.
- **Keyboard search** supports Chinese text, full pinyin, initials, and typo-tolerant matching. With an empty query, pinned accounts come first, followed by window-title matches and recent fills.
- **Built-in offline 2FA (TOTP) & QR import** support RFC 4226/6238 (`SHA1`/`SHA256`/`SHA512`, 6/8 digits, 15–120s period) inside the same SQLCipher vault. Import standard `otpauth://totp/` or Google Authenticator `otpauth-migration://` QR codes offline from the clipboard, a local PNG/JPEG/BMP image, or a temporary in-memory screen capture, with masked source confirmation and lossless three-state editing.
- **Clipboard-free fill, Smart Enter & live countdown** type credentials directly without touching the clipboard and never auto-submit forms. `Enter` automatically switches to the 2FA code for pure-2FA accounts, same-app follow-up steps (within 120s), or 2FA-titled windows, and waits across a `<= 1s` rollover boundary. Quick Fill and masked Account Details display live remaining seconds and a thin progress bar without exposing plaintext codes.
- **Encrypted migration and backups** cover CSV imports from Chrome, Edge, Bitwarden (including `login_totp`), and KeePass (or generic `totp`), with duplicate detection, invalid-TOTP skip reporting, and an encrypted backup before import.
- **Sensitive entries & distribution readiness** provide per-action verification (Windows password, PIN / Hello, or master password), optional screen-capture protection, a [security policy](SECURITY.md), and a [WinGet & Scoop manifest generator](docs/release.md) (store listings pending).

---

## Security & Capabilities

| Security Area | Behavior & Boundaries |
| :--- | :--- |
| **Vault Encryption** | Local SQLCipher database; master password requires at least 10 characters and cannot be recovered if forgotten. TOTP secrets and account passwords share the same vault key (if the vault is compromised, both are exposed); valid TOTP codes require accurate system time |
| **Credential Input** | Unicode simulated keystrokes with zero clipboard usage; expiring TOTP codes (`<= 1s` remaining) wait for the next step before typing; elevated apps and secure desktops may reject simulated input |
| **Protected Copy** | Excluded from Windows Clipboard History and cleared after 15 seconds (or `min(15s, remaining)` for TOTP) or on vault lock. Verified by clipboard ownership, sequence number, and a per-copy private nonce so user-overwritten content is preserved; prolonged external clipboard locks may delay auto-clear until released |
| **Sensitive Entries** | Verification is required by default. In Settings → Security, you can skip verification for password/username Quick Fill while both Windows and the vault are unlocked, **but sensitive 2FA Quick Fill always requires per-action verification**. Lock the vault before stepping away |
| **TOTP Secret Input & QR Scan** | Dedicated `TotpSecretField` blocks Copy/Cut/Undo/Redo shortcuts, suppresses UIA text/value exposure, and destroys editor state on close/lock; offline QR scanning decodes strictly in RAM with zero disk writes or network calls (existing user clipboard screenshots remain subject to OS clipboard history; cannot guarantee immunity on a compromised OS) |
| **Capture & Session Lock** | Optional `WDA_EXCLUDEFROMCAPTURE`; idle timeout locks automatically; lock on Windows lock/sleep/session disconnect and DPAPI-backed stay-unlocked across restarts are configurable in Settings → Security |
| **Backup & Reset** | Auto-backup before edits and CSV imports; removing or replacing a TOTP secret does not retroactively erase old secrets from earlier encrypted backups; factory reset clears managed files while preserving external exports (not secure erasure) |
| **Update Integrity** | Embedded public key verifies ECDSA P-256 signed `update.json`, version monotonicity, and installer SHA-256 |

> Transparency note: Keyisle has not undergone an independent third-party security audit. Automated checks cannot replace an audit or defend against a compromised OS. See [SECURITY.md](SECURITY.md), the [validation record](docs/validation.md), [storage & backup guide](docs/storage.md), and [installation guide](docs/installation.md).

---

## Keyboard Shortcuts

| Action | Shortcut | Notes |
| :--- | :---: | :--- |
| **Open Quick-Fill Popup** | `Ctrl+Alt+P` | Configurable via live shortcut recording in Settings |
| **Move Selection** | `↑` / `↓` | Works in both Main Window and Quick Fill |
| **Smart Fill (Password or 2FA)** | `Enter` | Fills password by default; auto-switches to 2FA for pure-2FA accounts, within 120s after filling the same account in the same app, or on 2FA-titled windows (shown in the footer & `2FA · 回车` badge; never auto-submits) |
| **Fill Username Only** | `Ctrl+Enter` | Handy for two-step login pages |
| **Fill Username → Tab → Password** | `Shift+Enter` | Trigger from the username field |
| **Fill 2FA Code / View Details** | `Alt+Enter` | In Quick Fill, fills the 2FA code (or reverses to password when Smart Enter defaults to 2FA; the footer button appears for accounts with both a password and 2FA); in Main Window, opens read-only Details with masked password & 2FA code |
| **Open Main Window** | `Ctrl+Shift+M` | Switch directly from Quick Fill |
| **Dismiss Popup** | `Esc` | Works even while another ordinary app has focus |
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
2. Click **Add account** in the top toolbar (or import existing entries via **More → Import CSV** from Chrome, Edge, Bitwarden, or KeePass).
3. Click the login field in your browser or desktop app and press `Ctrl+Alt+P`.
4. Search by text, pinyin, or initials, then press `Enter`, `Ctrl+Enter`, `Shift+Enter`, or `Alt+Enter` (2FA) to fill.

### Build from Source (WSL2 → Windows x64)

Prerequisites: Rust (1.92+), LLVM including `llvm-rc`, `cargo-xwin`, and Python 3 (plus NSIS for building the installer). Build caches default to `E:\CodexBuild\windows-password-manager` and can be overridden with `PASSWORD_MANAGER_BUILD_ROOT`.

```bash
# Run all 76 core Rust unit tests
bash scripts/test-core.sh

# Cross-compile the Windows x64 Release binary
bash scripts/build-windows.sh

# Generate third-party notices, build the Windows installer, and render WinGet/Scoop manifests
python3 scripts/generate-notices.py
python3 scripts/build-installer.py
python3 scripts/generate-package-manifests.py
```

---

## Settings & Customization

All preferences save atomically in one action with automatic snapshot rollback on failure:

| Setting | Options |
| :--- | :--- |
| **Appearance Mode** | `Follow System` · `Light` · `Dark` |
| **Color Palettes (8)** | **Dual-tone**: `Aurora (Default)` · `Sunset` · `Forest` · `Amber`<br />**Classic**: `Teal` · `Blue` · `Violet` · `Graphite` |
| **Window Background** | Local PNG / JPEG image + live interface transparency slider (auto-frosted in Quick Fill) |
| **Auto-Lock & Security** | Idle timeout `1` / `5 (Default)` / `15` / `30` / `60 min` (`Computer Idle` or `Vault Idle`) · Lock on system lock/sleep/disconnect · Optional DPAPI stay-unlocked · Optional `session-fill` (excludes sensitive 2FA) |
| **Privacy Protection** | Optional window screen-capture protection (`WDA_EXCLUDEFROMCAPTURE`) |
| **Backups & Startup** | Custom default backup folder · Launch at logon (optional tray start) · Background update checks |

---

## Tech Stack

- **Core & Encryption**: [Rust 2024](https://www.rust-lang.org/), [SQLCipher](https://www.zetetic.net/sqlcipher/) (`rusqlite`), RustCrypto (`hmac`, `sha1`, `sha2` for offline RFC 4226/6238 TOTP), [`rqrr`](https://crates.io/crates/rqrr) & [`image`](https://crates.io/crates/image) (offline QR decoding), [`zeroize`](https://docs.rs/zeroize/), [`pinyin`](https://docs.rs/pinyin/)
- **UI & Rendering**: [Slint 1.18](https://slint.dev/), `femtovg-wgpu` (DX12 DirectComposition transparent swapchain) with automatic `renderer-software` fallback
- **Windows Integration**: [`windows-rs`](https://github.com/microsoft/windows-rs) & [`windows-sys`](https://crates.io/crates/windows-sys) (DWM / Acrylic, Windows Hello / WinRT, UIA / AccessKit, system tray, global hotkeys)
- **Iconography**: Liquid-crystal key SVG sources in `assets/keyisle*.svg`, compiled into multi-DPI `.ico` and installer artwork via `scripts/generate-icon.ps1`

---

## License

Released under the [MIT License](./LICENSE) · Third-party dependency notices in [THIRD-PARTY-NOTICES.txt](./THIRD-PARTY-NOTICES.txt) · UI powered by [Slint](https://slint.dev/).
