use std::{mem::size_of, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::GetLastError,
    System::{
        Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        },
        LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories},
        RemoteDesktop::*,
    },
};

mod clipboard;
mod dialogs;
mod dpapi;
mod input;
pub mod qr_capture;
mod tray;
mod window;

pub use clipboard::{
    ClipboardConfirm, ClipboardCopyOutcome, ClipboardToken, PendingClipboard,
    clear_clipboard_if_matches, copy_protected_text, try_confirm_clipboard,
};
pub use dialogs::{FileDialog, begin_hello, choose_path, finish_hello, open_web_url, show_error};
pub use dpapi::{clear_session_token, load_session_token, save_session_token};
pub use input::{Target, trigger_keys_released};
pub use tray::{Event, Native, watch_popup};
pub use window::{
    activate, apply_live_backdrop, configure_frameless_window, fit_window_to_work_area,
    is_foreground, present_popup, restore_window_layout, round_window, set_max_hover_callback,
    set_screen_protection, system_dark, system_menu, window_layout, window_position,
};

pub fn session_unlocked() -> bool {
    unsafe {
        let mut buffer = null_mut();
        let mut bytes = 0;
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        ) == 0
            || buffer.is_null()
        {
            return false;
        }
        // Only level 1 reports the session's connection and lock states.
        let unlocked = if bytes as usize >= size_of::<WTSINFOEXW>() {
            let info = &*buffer.cast::<WTSINFOEXW>();
            info.Level == 1 && {
                let session = &info.Data.WTSInfoExLevel1;
                session.SessionState == WTSActive
                    && session.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
            }
        } else {
            false
        };
        WTSFreeMemory(buffer.cast());
        unlocked
    }
}

pub fn harden_process() {
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
pub(super) fn failure(action: &str) -> String {
    format!("{action}（Windows 错误 {}）", unsafe { GetLastError() })
}

pub fn backup_time(nanos: u128) -> String {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
    };
    let Some(ticks) = (nanos / 100)
        .checked_add(116_444_736_000_000_000)
        .and_then(|n| u64::try_from(n).ok())
    else {
        return "时间不可用".into();
    };
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    if unsafe { FileTimeToSystemTime(&file, &mut utc) } == 0
        || unsafe { SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) } == 0
    {
        return "时间不可用".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    )
}

pub fn shortcut_key(code: slint::winit_030::winit::keyboard::KeyCode) -> Option<u32> {
    use slint::winit_030::winit::keyboard::KeyCode::*;
    for (keys, base) in [
        (
            &[
                KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN,
                KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
            ][..],
            0x41,
        ),
        (
            &[
                Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
            ][..],
            0x30,
        ),
        (
            &[
                F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18,
                F19, F20, F21, F22, F23, F24,
            ][..],
            0x70,
        ),
    ] {
        if let Some(index) = keys.iter().position(|key| *key == code) {
            return Some(base + index as u32);
        }
    }
    None
}
