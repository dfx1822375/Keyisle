use std::{
    cell::Cell,
    mem::{size_of, zeroed},
    ptr::null_mut,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::{
            DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
            DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
        },
        Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO,
            MonitorFromRect, MonitorFromWindow,
        },
    },
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::{
        Controls::MARGINS,
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

use super::{Target, failure, wide};

static MAX_HOVER_HWND: AtomicUsize = AtomicUsize::new(0);
static MAX_HOVER_CALLBACK: Mutex<Option<Box<dyn Fn(usize, bool) + Send>>> = Mutex::new(None);

pub fn set_screen_protection(window: usize, enabled: bool) {
    unsafe {
        let affinity = if enabled {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        let window = window as HWND;
        let mut current = WDA_NONE;
        if GetWindowDisplayAffinity(window, &mut current) == 0 || current != affinity {
            let _ = SetWindowDisplayAffinity(window, affinity);
        }
    }
}

pub fn set_max_hover_callback(callback: impl Fn(usize, bool) + Send + 'static) {
    *MAX_HOVER_CALLBACK.lock().unwrap() = Some(Box::new(callback));
}

pub fn is_foreground(window: usize) -> bool {
    unsafe { GetForegroundWindow() as usize == window }
}

pub fn activate(window: usize) {
    unsafe {
        if IsIconic(window as HWND) != 0 {
            ShowWindow(window as HWND, SW_RESTORE);
        }
        SetForegroundWindow(window as HWND);
    }
}

pub fn present_popup(window: usize, target: Option<Target>, reposition: bool) -> Result<(), String> {
    if !reposition {
        activate(window);
        return Ok(());
    }
    unsafe {
        let hwnd = window as HWND;
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            ((style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW) as isize,
        );
        let monitor = MonitorFromWindow(
            target.map(|t| t.window_handle() as HWND).unwrap_or(hwnd),
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let mut bounds: RECT = zeroed();
        if GetMonitorInfoW(monitor, &mut info) == 0 || GetWindowRect(hwnd, &mut bounds) == 0 {
            return Err(failure("无法定位悬浮搜索框"));
        }
        let mut monitor_dpi_x = 0u32;
        let mut monitor_dpi_y = 0u32;
        let window_dpi = GetDpiForWindow(hwnd);
        let (popup_w, popup_h) = if window_dpi > 0
            && GetDpiForMonitor(
                monitor,
                MDT_EFFECTIVE_DPI,
                &mut monitor_dpi_x,
                &mut monitor_dpi_y,
            ) == 0
            && monitor_dpi_x > 0
        {
            let ratio = monitor_dpi_x as f64 / window_dpi as f64;
            (
                ((bounds.right - bounds.left) as f64 * ratio).round() as i32,
                ((bounds.bottom - bounds.top) as f64 * ratio).round() as i32,
            )
        } else {
            (bounds.right - bounds.left, bounds.bottom - bounds.top)
        };
        let work = info.rcWork;
        let x = work.left + ((work.right - work.left - popup_w) / 2).max(0);
        let y = work.top + ((work.bottom - work.top - popup_h) / 4).max(0);
        if SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) == 0
        {
            return Err(failure("无法定位悬浮搜索框"));
        }
    }
    activate(window);
    Ok(())
}

pub fn apply_live_backdrop(window: usize, dark: bool, compact: bool) -> bool {
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_NONE: i32 = 1;
    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        pv_data: *mut std::ffi::c_void,
        cb_data: usize,
    }

    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(hwnd: HWND, data: *mut WindowCompositionAttribData) -> i32;

    unsafe {
        let hwnd = window as HWND;
        if hwnd.is_null() {
            return false;
        }
        let disable_bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE,
            fEnable: 0,
            hRgnBlur: null_mut(),
            fTransitionOnMaximized: 0,
        };
        let _ = DwmEnableBlurBehindWindow(hwnd, &disable_bb);

        let dark_mode: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            std::ptr::from_ref(&dark_mode).cast(),
            size_of_val(&dark_mode) as u32,
        );

        let full_frame = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        if DwmExtendFrameIntoClientArea(hwnd, &full_frame) < 0 {
            return false;
        }

        // Disable Win11's focus-dropping system backdrop so WCA Acrylic stays live
        // behind our DirectComposition swapchain both when focused and unfocused.
        let none = DWMSBT_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&none).cast(),
            size_of_val(&none) as u32,
        );

        let user32_name: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let user32 = GetModuleHandleW(user32_name.as_ptr());
        if !user32.is_null() {
            if let Some(proc) =
                GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr().cast())
            {
                let set_wca: SetWindowCompositionAttributeFn = std::mem::transmute(proc);
                // 0xAABBGGRR: balanced luminous frosted tint so live desktop Acrylic stays
                // vivid on Main while keeping Quick-Fill text high-contrast over dark apps.
                let tint: u32 = match (dark, compact) {
                    (true, true) => 0x52_22_17_0f,
                    (true, false) => 0x4c_22_17_0f,
                    (false, true) => 0x68_fe_fa_f6,
                    (false, false) => 0x54_fe_fa_f6,
                };
                let mut policy = AccentPolicy {
                    accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    accent_flags: 0,
                    gradient_color: tint,
                    animation_id: 0,
                };
                let mut data = WindowCompositionAttribData {
                    attrib: WCA_ACCENT_POLICY,
                    pv_data: std::ptr::from_mut(&mut policy).cast(),
                    cb_data: size_of::<AccentPolicy>(),
                };
                return set_wca(hwnd, &mut data) != 0;
            }
        }
        false
    }
}

pub fn round_window(window: usize, radius: f32, scale: f64, compact: bool) -> bool {
    unsafe {
        let window = window as HWND;
        if IsIconic(window) != 0 {
            return false;
        }
        if IsZoomed(window) != 0 {
            let corners = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                std::ptr::from_ref(&corners).cast(),
                size_of_val(&corners) as u32,
            );
            windows_sys::Win32::Graphics::Gdi::SetWindowRgn(window, null_mut(), 1);
            return false;
        }
        let corners = DWMWCP_ROUND;
        if DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            std::ptr::from_ref(&corners).cast(),
            size_of_val(&corners) as u32,
        ) >= 0
        {
            if compact {
                let margins = MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                };
                let _ = DwmExtendFrameIntoClientArea(window, &margins);
            }
            windows_sys::Win32::Graphics::Gdi::SetWindowRgn(window, null_mut(), 1);
            return compact;
        }
        let mut bounds: RECT = zeroed();
        if GetWindowRect(window, &mut bounds) == 0 {
            return false;
        }
        let diameter = (radius as f64 * scale * 2.0).round() as i32;
        let region = windows_sys::Win32::Graphics::Gdi::CreateRoundRectRgn(
            0,
            0,
            bounds.right - bounds.left + 1,
            bounds.bottom - bounds.top + 1,
            diameter,
            diameter,
        );
        if !region.is_null()
            && windows_sys::Win32::Graphics::Gdi::SetWindowRgn(window, region, 1) == 0
        {
            windows_sys::Win32::Graphics::Gdi::DeleteObject(region);
        }
        false
    }
}

#[derive(Clone, Copy)]
struct ResizeDrag {
    hwnd: usize,
    hit: u32,
    start_cursor: (i32, i32),
    start_rect: (i32, i32, i32, i32),
    min_w: i32,
    min_h: i32,
}

thread_local! {
    static RESIZE_DRAG: Cell<Option<ResizeDrag>> = const { Cell::new(None) };
}

fn is_resize_hit(hit: u32) -> bool {
    matches!(
        hit,
        HTLEFT
            | HTRIGHT
            | HTTOP
            | HTBOTTOM
            | HTTOPLEFT
            | HTTOPRIGHT
            | HTBOTTOMLEFT
            | HTBOTTOMRIGHT
    )
}

fn frameless_window_style(style: isize, resizable: bool) -> isize {
    // Windows 11 DWM fills winit's DirectComposition window with an opaque white
    // backing plate whenever WS_THICKFRAME is present (including after hide-to-tray
    // and reopen), killing live Acrylic. Always strip WS_THICKFRAME and handle edge
    // resizing directly in frameless_proc so live Acrylic persists across all transitions.
    let stripped = (WS_CAPTION | WS_BORDER | WS_THICKFRAME) as isize;
    if resizable {
        style & !(stripped | WS_POPUP as isize)
    } else {
        (style & !stripped) | WS_POPUP as isize
    }
}

unsafe extern "system" fn frameless_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    frame: usize,
) -> LRESULT {
    unsafe {
        if message == WM_STYLECHANGING && wparam == GWL_STYLE as usize {
            let style = &mut *(lparam as *mut STYLESTRUCT);
            style.styleNew = frameless_window_style(style.styleNew as isize, frame != 0) as u32;
        }
        if frame != 0 && message == WM_NCLBUTTONDBLCLK && wparam == HTCAPTION as usize {
            PostMessageW(
                window,
                WM_SYSCOMMAND,
                if IsZoomed(window) == 0 {
                    SC_MAXIMIZE
                } else {
                    SC_RESTORE
                } as usize,
                0,
            );
            return 0;
        }
        // Suppress native nonclient drawing and input around our own controls.
        if IsIconic(window) == 0 {
            if message == WM_NCPAINT {
                return 0;
            }
            if message == WM_NCCALCSIZE {
                if wparam != 0 && IsZoomed(window) != 0 {
                    let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                    let monitor = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONULL);
                    if !monitor.is_null() {
                        let mut info: MONITORINFO = zeroed();
                        info.cbSize = size_of::<MONITORINFO>() as u32;
                        if GetMonitorInfoW(monitor, &mut info) != 0 {
                            params.rgrc[0] = info.rcWork;
                        }
                    }
                }
                return 0;
            }
            if message == WM_NCHITTEST {
                if frame != 0 {
                    let scale = frame as f64 / 1000.0;
                    let mut bounds: RECT = zeroed();
                    if GetWindowRect(window, &mut bounds) != 0 {
                        // Signed screen coordinates also work on monitors left/above the primary.
                        let x = (lparam as u16 as i16) as i32 - bounds.left;
                        let y = ((lparam as u32 >> 16) as u16 as i16) as i32 - bounds.top;
                        let width = bounds.right - bounds.left;
                        let height = bounds.bottom - bounds.top;
                        if IsZoomed(window) == 0 {
                            let border = (6.0 * scale).ceil() as i32;
                            let left = x < border;
                            let right = x >= width - border;
                            let top = y < border;
                            let bottom = y >= height - border;
                            let hit = match (left, right, top, bottom) {
                                (true, _, true, _) => HTTOPLEFT,
                                (_, true, true, _) => HTTOPRIGHT,
                                (true, _, _, true) => HTBOTTOMLEFT,
                                (_, true, _, true) => HTBOTTOMRIGHT,
                                (true, _, _, _) => HTLEFT,
                                (_, true, _, _) => HTRIGHT,
                                (_, _, true, _) => HTTOP,
                                (_, _, _, true) => HTBOTTOM,
                                _ => HTCLIENT,
                            };
                            if hit != HTCLIENT {
                                return hit as LRESULT;
                            }
                        }
                        if x >= width - (80.0 * scale) as i32
                            && x < width - (44.0 * scale) as i32
                            && y >= (16.0 * scale) as i32
                            && y < (46.0 * scale) as i32
                        {
                            return HTMAXBUTTON as LRESULT;
                        }
                        if x < width - (236.0 * scale) as i32 && y < (52.0 * scale) as i32 {
                            return HTCAPTION as LRESULT;
                        }
                    }
                }
                if MAX_HOVER_HWND.swap(0, Ordering::SeqCst) == window as usize {
                    if let Some(cb) = MAX_HOVER_CALLBACK.lock().unwrap().as_ref() {
                        cb(window as usize, false);
                    }
                }
                return HTCLIENT as LRESULT;
            }
            if message == WM_NCMOUSEMOVE {
                let on_max = frame != 0 && wparam == HTMAXBUTTON as usize;
                let target = if on_max { window as usize } else { 0 };
                let prev = MAX_HOVER_HWND.swap(target, Ordering::SeqCst);
                if on_max && prev != window as usize {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_NONCLIENT | TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                    if let Some(cb) = MAX_HOVER_CALLBACK.lock().unwrap().as_ref() {
                        cb(window as usize, true);
                    }
                } else if !on_max && prev == window as usize {
                    if let Some(cb) = MAX_HOVER_CALLBACK.lock().unwrap().as_ref() {
                        cb(window as usize, false);
                    }
                }
            }
            if frame != 0 && message == WM_SETCURSOR && IsZoomed(window) == 0 {
                let hit = (lparam & 0xFFFF) as u32;
                let cursor_id = match hit {
                    HTLEFT | HTRIGHT => IDC_SIZEWE,
                    HTTOP | HTBOTTOM => IDC_SIZENS,
                    HTTOPLEFT | HTBOTTOMRIGHT => IDC_SIZENWSE,
                    HTTOPRIGHT | HTBOTTOMLEFT => IDC_SIZENESW,
                    _ => null_mut(),
                };
                if !cursor_id.is_null() {
                    SetCursor(LoadCursorW(null_mut(), cursor_id));
                    return 1;
                }
            }
            if frame != 0 && message == WM_NCLBUTTONDOWN && IsZoomed(window) == 0 {
                let hit = wparam as u32;
                if is_resize_hit(hit) {
                    let mut pt: POINT = zeroed();
                    let mut rect: RECT = zeroed();
                    if GetCursorPos(&mut pt) != 0 && GetWindowRect(window, &mut rect) != 0 {
                        let scale = frame as f64 / 1000.0;
                        RESIZE_DRAG.with(|drag| {
                            drag.set(Some(ResizeDrag {
                                hwnd: window as usize,
                                hit,
                                start_cursor: (pt.x, pt.y),
                                start_rect: (rect.left, rect.top, rect.right, rect.bottom),
                                min_w: (640.0 * scale).ceil() as i32,
                                min_h: (560.0 * scale).ceil() as i32,
                            }));
                        });
                        SetCapture(window);
                        return 0;
                    }
                }
            }
            if message == WM_MOUSEMOVE {
                if let Some(drag) = RESIZE_DRAG.with(Cell::get) {
                    if drag.hwnd == window as usize {
                        if (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) == 0 {
                            RESIZE_DRAG.with(|d| d.set(None));
                            let _ = ReleaseCapture();
                        } else {
                            let mut pt: POINT = zeroed();
                            if GetCursorPos(&mut pt) != 0 {
                                let dx = pt.x - drag.start_cursor.0;
                                let dy = pt.y - drag.start_cursor.1;
                                let (mut left, mut top, mut right, mut bottom) = drag.start_rect;
                                if matches!(drag.hit, HTLEFT | HTTOPLEFT | HTBOTTOMLEFT) {
                                    left = (left + dx).min(right - drag.min_w);
                                }
                                if matches!(drag.hit, HTRIGHT | HTTOPRIGHT | HTBOTTOMRIGHT) {
                                    right = (right + dx).max(left + drag.min_w);
                                }
                                if matches!(drag.hit, HTTOP | HTTOPLEFT | HTTOPRIGHT) {
                                    top = (top + dy).min(bottom - drag.min_h);
                                }
                                if matches!(drag.hit, HTBOTTOM | HTBOTTOMLEFT | HTBOTTOMRIGHT) {
                                    bottom = (bottom + dy).max(top + drag.min_h);
                                }
                                let _ = SetWindowPos(
                                    window,
                                    null_mut(),
                                    left,
                                    top,
                                    right - left,
                                    bottom - top,
                                    SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                            }
                            return 0;
                        }
                    }
                }
            }
            if message == WM_LBUTTONUP {
                let active = RESIZE_DRAG.with(|d| {
                    if d.get().is_some_and(|drag| drag.hwnd == window as usize) {
                        d.set(None);
                        true
                    } else {
                        false
                    }
                });
                if active {
                    let _ = ReleaseCapture();
                    return 0;
                }
            }
            if message == WM_CAPTURECHANGED {
                RESIZE_DRAG.with(|d| {
                    if d.get().is_some_and(|drag| drag.hwnd == window as usize) {
                        d.set(None);
                    }
                });
            }
            if message == 0x02A2 /* WM_NCMOUSELEAVE */ || message == WM_MOUSEMOVE {
                if MAX_HOVER_HWND.swap(0, Ordering::SeqCst) == window as usize {
                    if let Some(cb) = MAX_HOVER_CALLBACK.lock().unwrap().as_ref() {
                        cb(window as usize, false);
                    }
                }
            }
            if frame != 0 && wparam == HTMAXBUTTON as usize {
                if message == WM_NCLBUTTONDOWN {
                    return 0;
                }
                if message == WM_NCLBUTTONUP {
                    PostMessageW(
                        window,
                        WM_SYSCOMMAND,
                        if IsZoomed(window) == 0 {
                            SC_MAXIMIZE
                        } else {
                            SC_RESTORE
                        } as usize,
                        0,
                    );
                    return 0;
                }
            }
            if message == WM_NCACTIVATE {
                return DefSubclassProc(window, message, wparam, -1);
            }
        }
        if message == WM_NCDESTROY {
            RESIZE_DRAG.with(|d| {
                if d.get().is_some_and(|drag| drag.hwnd == window as usize) {
                    d.set(None);
                }
            });
            RemoveWindowSubclass(window, Some(frameless_proc), id);
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

pub fn configure_frameless_window(
    window: usize,
    resizable: bool,
    scale: f64,
) -> Result<bool, String> {
    unsafe {
        let window = window as HWND;
        if SetWindowSubclass(
            window,
            Some(frameless_proc),
            1,
            if resizable {
                (scale * 1000.0).round() as usize
            } else {
                0
            },
        ) == 0
        {
            return Err(failure("无法设置自绘窗口"));
        }
        let mut style_changed = false;
        if IsIconic(window) == 0 {
            let style = GetWindowLongPtrW(window, GWL_STYLE);
            let frameless = frameless_window_style(style, resizable);
            if style != frameless {
                style_changed = true;
                SetWindowLongPtrW(window, GWL_STYLE, frameless);
                SetWindowPos(
                    window,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        Ok(style_changed)
    }
}

pub fn system_menu(window: usize) {
    unsafe {
        let window = window as HWND;
        let mut bounds: RECT = zeroed();
        if GetWindowRect(window, &mut bounds) == 0 {
            return;
        }
        let menu = GetSystemMenu(window, 0);
        if menu.is_null() {
            return;
        }
        let action = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
            bounds.left + 12,
            bounds.top + 40,
            0,
            window,
            std::ptr::null(),
        );
        if action != 0 {
            PostMessageW(window, WM_SYSCOMMAND, action as usize, 0);
        }
    }
}

pub fn fit_window_to_work_area(window: usize) {
    unsafe {
        let window = window as HWND;
        if IsIconic(window) != 0 || IsZoomed(window) != 0 {
            return;
        }
        let mut bounds: RECT = zeroed();
        let mut monitor: MONITORINFO = zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        if GetWindowRect(window, &mut bounds) == 0
            || GetMonitorInfoW(
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            ) == 0
        {
            return;
        }
        let area = monitor.rcWork;
        let x = bounds.left.clamp(
            area.left,
            (area.right - (bounds.right - bounds.left)).max(area.left),
        );
        let y = bounds.top.clamp(
            area.top,
            (area.bottom - (bounds.bottom - bounds.top)).max(area.top),
        );
        if x != bounds.left || y != bounds.top {
            SetWindowPos(
                window,
                null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn system_dark() -> bool {
    use windows_sys::Win32::System::Registry::*;
    unsafe {
        let mut value = 1u32;
        let mut size = size_of::<u32>() as u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(),
            wide("AppsUseLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        ) == 0
            && value == 0
    }
}

pub fn window_position(window: usize) -> Option<(i32, i32)> {
    unsafe {
        let window = window as HWND;
        if IsIconic(window) != 0 || IsZoomed(window) != 0 {
            return None;
        }
        let mut bounds: RECT = zeroed();
        if GetWindowRect(window, &mut bounds) == 0 {
            return None;
        }
        Some((bounds.left, bounds.top))
    }
}

pub fn window_layout(
    window: usize,
    scale: f64,
    previous: Option<windows_password_manager::settings::WindowLayout>,
) -> Option<windows_password_manager::settings::WindowLayout> {
    unsafe {
        let window = window as HWND;
        if IsIconic(window) != 0 {
            return None;
        }
        if IsZoomed(window) != 0 {
            if let Some(prev) = previous {
                return Some(windows_password_manager::settings::WindowLayout {
                    maximized: true,
                    ..prev
                });
            }
            let mut place: WINDOWPLACEMENT = zeroed();
            place.length = size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(window, &mut place) == 0 {
                return None;
            }
            let bounds = place.rcNormalPosition;
            let phys_w = (bounds.right - bounds.left).max(1);
            let phys_h = (bounds.bottom - bounds.top).max(1);
            return Some(windows_password_manager::settings::WindowLayout {
                left: bounds.left,
                top: bounds.top,
                right: bounds.left + phys_w,
                bottom: bounds.top + phys_h,
                width: (phys_w as f64 / scale).round().clamp(640.0, 16384.0) as u32,
                height: (phys_h as f64 / scale).round().clamp(560.0, 16384.0) as u32,
                maximized: true,
            });
        }
        let mut bounds: RECT = zeroed();
        if GetWindowRect(window, &mut bounds) == 0 {
            return None;
        }
        let phys_w = bounds.right - bounds.left;
        let phys_h = bounds.bottom - bounds.top;
        if phys_w <= 0 || phys_h <= 0 {
            return None;
        }
        Some(windows_password_manager::settings::WindowLayout {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
            width: (phys_w as f64 / scale).round().clamp(640.0, 16384.0) as u32,
            height: (phys_h as f64 / scale).round().clamp(560.0, 16384.0) as u32,
            maximized: false,
        })
    }
}

pub fn restore_window_layout(
    window: usize,
    layout: windows_password_manager::settings::WindowLayout,
    fixed: bool,
    scale: f64,
) -> Result<(), String> {
    unsafe {
        let window = window as HWND;
        if IsIconic(window) != 0 || (IsZoomed(window) != 0 && (fixed || !layout.maximized)) {
            ShowWindow(window, SW_RESTORE);
        }
        if fixed {
            if SetWindowPos(
                window,
                null_mut(),
                layout.left,
                layout.top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            ) == 0
            {
                return Err(failure("无法恢复窗口位置"));
            }
            fit_window_to_work_area(window as usize);
        } else {
            let width = (layout.width as f64 * scale).round().max(1.0) as i32;
            let height = (layout.height as f64 * scale).round().max(1.0) as i32;
            if SetWindowPos(
                window,
                null_mut(),
                layout.left,
                layout.top,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) == 0
            {
                return Err(failure("无法恢复窗口布局"));
            }
            fit_window_to_work_area(window as usize);
            if layout.maximized {
                ShowWindow(window, SW_MAXIMIZE);
            }
        }
        Ok(())
    }
}

