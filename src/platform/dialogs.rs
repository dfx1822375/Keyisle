use std::{
    ptr::null_mut,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};

use super::{failure, is_foreground, wide};

pub fn open_web_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.len() > 16384
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
        || url
            .split_once("://")
            .is_none_or(|(_, host)| host.is_empty())
    {
        return Err("只支持打开完整的 HTTP 或 HTTPS 网址，请编辑此账号检查网址。".into());
    }
    unsafe {
        if ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(url).as_ptr(),
            null_mut(),
            null_mut(),
            SW_SHOWNORMAL,
        ) as isize
            <= 32
        {
            return Err(failure("无法打开默认浏览器"));
        }
    }
    Ok(())
}

pub fn show_error(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("Keyisle").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileDialog {
    Save,
    Restore,
    Directory,
    Wallpaper,
    QrImage,
    Csv,
}

pub fn choose_path(
    owner: usize,
    initial: &std::path::Path,
    mode: FileDialog,
) -> Result<Option<std::path::PathBuf>, String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::{
        Win32::{
            Foundation::HWND,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM,
                FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog, IFileDialog,
                IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
        },
        core::{HRESULT, PCWSTR, w},
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| "无法初始化 Windows 文件选择器。")?;
        let result = (|| -> windows::core::Result<_> {
            let class = if mode == FileDialog::Save {
                &FileSaveDialog
            } else {
                &FileOpenDialog
            };
            let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;
            let mut flags =
                dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_DONTADDTORECENT;
            if mode == FileDialog::Directory {
                flags |= FOS_PICKFOLDERS;
            } else if mode == FileDialog::Wallpaper {
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("PNG / JPEG 图片"),
                    pszSpec: w!("*.png;*.jpg;*.jpeg"),
                }])?;
            } else if mode == FileDialog::QrImage {
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("PNG / JPEG / BMP 图片"),
                    pszSpec: w!("*.png;*.jpg;*.jpeg;*.bmp"),
                }])?;
            } else if mode == FileDialog::Csv {
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("CSV 文件 (*.csv)"),
                    pszSpec: w!("*.csv"),
                }])?;
            } else {
                dialog.SetFileTypes(&[
                    COMDLG_FILTERSPEC {
                        pszName: w!("加密密码库 (*.db)"),
                        pszSpec: w!("*.db"),
                    },
                    COMDLG_FILTERSPEC {
                        pszName: w!("所有文件"),
                        pszSpec: w!("*.*"),
                    },
                ])?;
                dialog.SetDefaultExtension(w!("db"))?;
            }
            dialog.SetOptions(flags)?;
            dialog.SetTitle(match mode {
                FileDialog::Save => w!("保存加密备份（请选择新文件）"),
                FileDialog::Restore => w!("选择要恢复的加密备份"),
                FileDialog::Directory => w!("选择默认备份目录"),
                FileDialog::Wallpaper => w!("选择背景图片"),
                FileDialog::QrImage => w!("选择两步验证二维码图片"),
                FileDialog::Csv => w!("选择要导入的 CSV"),
            })?;
            let path: Vec<_> = initial.as_os_str().encode_wide().chain([0]).collect();
            let folder: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
            dialog.SetFolder(&folder)?;
            if let Err(error) = dialog.Show(Some(HWND(owner as _))) {
                return if error.code() == HRESULT::from_win32(1223) {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let selected = std::ffi::OsString::from_wide(name.as_wide()).into();
            CoTaskMemFree(Some(name.0.cast()));
            Ok(Some(selected))
        })();
        CoUninitialize();
        result.map_err(|error| format!("无法打开文件选择器（{}）。", error.code()))
    }
}

pub fn begin_hello(
    owner: usize,
    title: &str,
) -> Result<
    windows_future::IAsyncOperation<
        windows::Security::Credentials::UI::UserConsentVerificationResult,
    >,
    String,
> {
    use windows::{
        Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier},
        Win32::{
            Foundation::HWND,
            System::WinRT::{
                IUserConsentVerifierInterop, RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
            },
        },
        core::{HSTRING, factory},
    };
    // The system prompt must be requested on the thread that owns its parent window.
    if unsafe { GetWindowThreadProcessId(owner as _, null_mut()) != GetCurrentThreadId() }
        || !is_foreground(owner)
    {
        return Err("请回到Keyisle再启动系统验证。".into());
    }
    unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED)
            .map_err(|_| "无法初始化 Windows 系统验证，请改用主密码。")?;
        let result = (|| {
            let interop: IUserConsentVerifierInterop =
                factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(|error| {
                    format!(
                        "Windows 验证接口不可用（0x{:08X}），请改用主密码。",
                        error.code().0 as u32
                    )
                })?;
            let operation: windows_future::IAsyncOperation<UserConsentVerificationResult> = interop
                .RequestVerificationForWindowAsync(HWND(owner as _), &HSTRING::from(title))
                .map_err(|error| {
                    format!(
                        "无法打开 Windows PIN / Hello（0x{:08X}）。请改用主密码。",
                        error.code().0 as u32
                    )
                })?;
            Ok(operation)
        })();
        RoUninitialize();
        result
    }
}

pub fn finish_hello(
    operation: windows_future::IAsyncOperation<
        windows::Security::Credentials::UI::UserConsentVerificationResult,
    >,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    locked: Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use windows::{
        Security::Credentials::UI::UserConsentVerificationResult,
        Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    };
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED).map_err(|_| "无法等待 Windows 验证，请改用主密码。")?;
        let result: Result<(), String> = (|| {
            let started = Instant::now();
            while operation
                .Status()
                .map_err(|_| "无法读取 Windows Hello 状态。")?
                == windows_future::AsyncStatus::Started
            {
                if cancel.load(std::sync::atomic::Ordering::SeqCst)
                    || locked.load(std::sync::atomic::Ordering::SeqCst)
                    || started.elapsed() >= Duration::from_secs(60)
                {
                    let _ = operation.Cancel();
                    return Err("验证已取消或超时。".into());
                }
                thread::sleep(Duration::from_millis(50));
            }
            let result = operation
                .join()
                .map_err(|_| "Windows Hello 验证失败，请重试或改用主密码。")?;
            if result == UserConsentVerificationResult::Verified {
                Ok(())
            } else {
                let reason = if result == UserConsentVerificationResult::DeviceNotPresent {
                    "系统未提供可用的 PIN / Hello 验证设备"
                } else if result == UserConsentVerificationResult::NotConfiguredForUser {
                    "当前 Windows 用户未配置 PIN / Hello"
                } else if result == UserConsentVerificationResult::DisabledByPolicy {
                    "PIN / Hello 验证被系统策略禁用"
                } else if result == UserConsentVerificationResult::DeviceBusy {
                    "系统验证设备正忙"
                } else if result == UserConsentVerificationResult::RetriesExhausted {
                    "系统验证重试次数已用尽"
                } else {
                    "系统验证未通过或已取消"
                };
                Err(format!(
                    "{reason}（结果 {}）；未执行操作，可输入主密码。",
                    result.0
                ))
            }
        })();
        RoUninitialize();
        result
    }
}
