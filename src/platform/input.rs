use std::{
    mem::{size_of, zeroed},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::ClientToScreen,
    System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use zeroize::Zeroize;

use super::{failure, is_foreground};

#[derive(Clone, Copy)]
pub struct Target {
    window: usize,
    focus: usize,
    process: u32,
    thread: u32,
    captured: Instant,
    location: Option<(i32, i32, bool)>,
}

impl Target {
    pub(super) fn window_handle(&self) -> usize {
        self.window
    }

    pub fn capture() -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            let mut process = 0;
            let thread = GetWindowThreadProcessId(window, &mut process);
            if window.is_null() || thread == 0 || process == GetCurrentProcessId() {
                return None;
            }
            let mut info: GUITHREADINFO = zeroed();
            info.cbSize = size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(thread, &mut info) == 0 || info.hwndFocus.is_null() {
                return None;
            }
            let mut point: POINT = zeroed();
            let caret = !info.hwndCaret.is_null() && info.rcCaret.bottom > info.rcCaret.top;
            let location = if caret {
                point.x = info.rcCaret.left;
                point.y = info.rcCaret.top;
                (ClientToScreen(info.hwndCaret, &mut point) != 0)
                    .then_some((point.x, point.y, true))
            } else {
                (GetCursorPos(&mut point) != 0).then_some((point.x, point.y, false))
            };
            Some(Self {
                location,
                window: window as usize,
                focus: info.hwndFocus as usize,
                process,
                thread,
                captured: Instant::now(),
            })
        }
    }

    pub fn application_key(&self) -> Option<String> {
        unsafe {
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            };
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.process);
            if process.is_null() {
                return None;
            }
            let mut path = [0u16; 32768];
            let mut length = path.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
            CloseHandle(process);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&path[..length as usize]);
            std::path::Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
        }
    }
    pub fn app_name(&self) -> String {
        unsafe {
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            };
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.process);
            if process.is_null() {
                return "目标应用".into();
            }
            let mut path = [0u16; 32768];
            let mut length = path.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
            CloseHandle(process);
            if ok == 0 {
                return "目标应用".into();
            }
            let path = String::from_utf16_lossy(&path[..length as usize]);
            let name = std::path::Path::new(&path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy();
            match name.to_ascii_lowercase().as_str() {
                "chrome" => "Chrome".into(),
                "atrust" => "aTrust".into(),
                _ => name.chars().filter(|c| !c.is_control()).take(48).collect(),
            }
        }
    }

    pub fn window_title(&self) -> String {
        let mut title = [0u16; 1024];
        let len =
            unsafe { GetWindowTextW(self.window as HWND, title.as_mut_ptr(), title.len() as i32) };
        String::from_utf16_lossy(&title[..len.max(0) as usize])
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    }

    pub fn description(&self, title: &str) -> String {
        let stripped = windows_password_manager::search::strip_browser_suffix(title);
        let display: String = stripped.chars().take(160).collect();
        if display.is_empty() {
            format!("填充至 {}", self.app_name())
        } else {
            format!("{} · {}", self.app_name(), display)
        }
    }

    pub fn location_source(&self) -> &'static str {
        match self.location {
            Some((_, _, true)) => "原输入框",
            Some((_, _, false)) => "原窗口 · 鼠标位置",
            None => "原窗口 · 无光标位置",
        }
    }

    pub fn location_details(&self) -> (&'static str, String, &'static str) {
        match self.location {
            Some((x, y, true)) => ("输入光标位置 ", format!("({x}, {y})"), " · 原输入框"),
            Some((x, y, false)) => ("呼出时鼠标 ", format!("({x}, {y})"), " · 已记录原输入窗口"),
            None => ("已记录原输入窗口；当前位置不可读取", String::new(), ""),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.captured.elapsed() > Duration::from_secs(60) {
            return Err("目标已过期，请重新点击输入框并按快捷键。".into());
        }
        unsafe {
            let mut process = 0;
            let thread = GetWindowThreadProcessId(self.window as HWND, &mut process);
            if IsWindow(self.window as HWND) == 0
                || IsWindow(self.focus as HWND) == 0
                || process != self.process
                || thread != self.thread
            {
                return Err("目标窗口已关闭或发生变化，已取消填充。".into());
            }
        }
        Ok(())
    }

    pub fn restore(&self) -> Result<(), String> {
        self.validate()?;
        unsafe {
            if IsIconic(self.window as HWND) != 0 || SetForegroundWindow(self.window as HWND) == 0 {
                return Err("无法恢复原窗口，请重新定位输入框后再试。".into());
            }
            // Foreground activation across input queues is asynchronous; wait before checking focus.
            let mut response = 0;
            if SendMessageTimeoutW(
                self.window as HWND,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                250,
                &mut response,
            ) == 0
            {
                return Err("目标应用暂未响应，已取消填充。请重新点击输入框后重试。".into());
            }
            self.verify_foreground()?;
            let mut info: GUITHREADINFO = zeroed();
            info.cbSize = size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(self.thread, &mut info) != 0
                && info.hwndFocus as usize == self.focus
            {
                return Ok(());
            }
            let current = GetCurrentThreadId();
            if AttachThreadInput(current, self.thread, 1) == 0 {
                return Err(failure("无法恢复原输入框的焦点"));
            }
            // SetFocus requires attached input queues when the saved control belongs to another thread.
            SetFocus(self.focus as HWND);
            let focused = GetGUIThreadInfo(self.thread, &mut info) != 0
                && info.hwndFocus as usize == self.focus;
            let detached = AttachThreadInput(current, self.thread, 0) != 0;
            if !focused || !detached {
                return Err("无法恢复原输入框的焦点，已取消填充。".into());
            }
        }
        Ok(())
    }

    pub fn verify_foreground(&self) -> Result<(), String> {
        self.validate()?;
        if !is_foreground(self.window) {
            return Err("填充期间目标窗口已切换，已取消后续输入。".into());
        }
        Ok(())
    }

    pub fn verify_focus(&self) -> Result<(), String> {
        self.verify_foreground()?;
        unsafe {
            let mut info: GUITHREADINFO = zeroed();
            info.cbSize = size_of::<GUITHREADINFO>() as u32;
            if GetForegroundWindow() as usize != self.window
                || GetGUIThreadInfo(self.thread, &mut info) == 0
                || info.hwndFocus as usize != self.focus
            {
                return Err("输入焦点已变化，已取消填充。请重新点击目标输入框。".into());
            }
        }
        Ok(())
    }

    pub fn after_tab(&self) -> Result<Option<Self>, String> {
        self.verify_foreground()?;
        let next = Self::capture().ok_or("无法确认切换后的输入框，已取消密码填充。")?;
        if next.window != self.window || next.process != self.process || next.thread != self.thread
        {
            return Err("切换后的输入框不属于原窗口，已取消密码填充。".into());
        }
        unsafe {
            if next.focus != self.window && IsChild(self.window as HWND, next.focus as HWND) == 0 {
                return Err("切换后的输入框不属于原窗口，已取消密码填充。".into());
            }
        }
        if next.focus == self.focus {
            unsafe {
                let mut class = [0u16; 256];
                let len = GetClassNameW(self.focus as HWND, class.as_mut_ptr(), class.len() as i32);
                if len == 0 {
                    return Err("无法识别输入框，已取消密码填充。".into());
                }
                // Native edit fields have separate HWNDs; wait for Tab before sending a password.
                if String::from_utf16_lossy(&class[..len as usize])
                    .to_lowercase()
                    .contains("edit")
                {
                    return Ok(None);
                }
            }
        }
        Ok(Some(Self {
            focus: next.focus,
            ..*self
        }))
    }

    pub fn fill(&self, units: &[windows_password_manager::InputUnit]) -> Result<(), String> {
        self.verify_foreground()?;
        unsafe {
            let mut info: GUITHREADINFO = zeroed();
            info.cbSize = size_of::<GUITHREADINFO>() as u32;
            if GetForegroundWindow() as usize != self.window
                || GetGUIThreadInfo(self.thread, &mut info) == 0
                || info.hwndFocus as usize != self.focus
            {
                return Err("输入焦点已变化，已取消填充。请重新点击目标输入框。".into());
            }
            if !trigger_keys_released() {
                return Err("检测到按键仍被按下，已取消填充。".into());
            }
            // shortcut: browser fields can share one HWND; require a new hotkey if the page changes.
            let mut inputs = Vec::with_capacity(units.len() * 2);
            for unit in units {
                let (virtual_key, scan, base_flags) = match unit {
                    windows_password_manager::InputUnit::Unicode(unit) => {
                        (0, *unit, KEYEVENTF_UNICODE)
                    }
                    windows_password_manager::InputUnit::Tab => (VK_TAB, 0, 0),
                };
                for flags in [base_flags, base_flags | KEYEVENTF_KEYUP] {
                    inputs.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: virtual_key,
                                wScan: scan,
                                dwFlags: flags,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    });
                }
            }
            // Never retry a partial send; the caller separates fields around an intentional Tab.
            let sent = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32,
            );
            let expected = inputs.len() as u32;
            std::slice::from_raw_parts_mut(
                inputs.as_mut_ptr().cast::<u8>(),
                inputs.len() * size_of::<INPUT>(),
            )
            .zeroize();
            if sent != expected {
                return Err(
                    "输入未完整发送，可能被目标软件或权限阻止。请检查输入框；不会自动重试。".into(),
                );
            }
        }
        Ok(())
    }
}

pub fn trigger_keys_released() -> bool {
    [
        VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_RETURN, VK_TAB, VK_LBUTTON, VK_RBUTTON,
    ]
    .into_iter()
    .chain(0x30..=0x5a)
    .chain(0x70..=0x87)
    .all(|key| unsafe { GetAsyncKeyState(key as i32) >= 0 })
}
