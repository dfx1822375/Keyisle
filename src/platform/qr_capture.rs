use std::{ptr::null_mut, thread, time::Duration};
use windows_password_manager::qr_import::{self, GrayFrame};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*},
    UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow},
};
use zeroize::{Zeroize, Zeroizing};

pub fn read_clipboard_image() -> Result<GrayFrame, String> {
    for _ in 0..8 {
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                thread::sleep(Duration::from_millis(15));
                continue;
            }
            let png = RegisterClipboardFormatW(super::wide("PNG").as_ptr());
            let mut image = None;
            for format in [png, 17, 8] {
                if format == 0 {
                    continue;
                }
                let handle = GetClipboardData(format);
                if handle.is_null() {
                    continue;
                }
                let size = GlobalSize(handle);
                let limit = if format == png {
                    qr_import::MAX_BYTES
                } else {
                    4096 * 4096 * 4 + 124
                };
                if size == 0 || size > limit {
                    continue;
                }
                let ptr = GlobalLock(handle) as *const u8;
                if ptr.is_null() {
                    continue;
                }
                image = Some((
                    format == png,
                    Zeroizing::new(std::slice::from_raw_parts(ptr, size).to_vec()),
                ));
                GlobalUnlock(handle);
                break;
            }
            CloseClipboard();
            let (encoded, bytes) = image.ok_or("剪贴板中没有可用的图片，请先截取二维码。")?;
            return if encoded {
                qr_import::decode(&bytes)
            } else {
                qr_import::dib(&bytes)
            };
        }
    }
    Err("剪贴板正忙，请稍后重试。".into())
}

pub fn hide_for_capture(owner: usize, hide: bool) {
    unsafe {
        ShowWindow(owner as HWND, if hide { SW_HIDE } else { SW_SHOW });
    }
}

pub fn capture_screens_for_qr() -> Result<Vec<GrayFrame>, String> {
    unsafe extern "system" fn monitor(_: HMONITOR, _: HDC, rect: *mut RECT, param: LPARAM) -> i32 {
        unsafe {
            let frames = &mut *(param as *mut Vec<GrayFrame>);
            let rect = *rect;
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 4096 * 4096 {
                return 1;
            }
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return 1;
            }
            let dc = CreateCompatibleDC(screen);
            if !dc.is_null() {
                let mut info = BITMAPINFO::default();
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as _,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                };
                let mut ptr = null_mut();
                let bitmap =
                    CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
                if !bitmap.is_null() {
                    let old = SelectObject(dc, bitmap);
                    let ok = !old.is_null()
                        && BitBlt(
                            dc,
                            0,
                            0,
                            w,
                            h,
                            screen,
                            rect.left,
                            rect.top,
                            SRCCOPY | CAPTUREBLT,
                        ) != 0;
                    GdiFlush();
                    SelectObject(dc, old);
                    let raw = std::slice::from_raw_parts_mut(ptr as *mut u8, (w * h * 4) as usize);
                    if ok {
                        let pixels = Zeroizing::new(
                            raw.chunks_exact(4)
                                .map(|p| {
                                    ((29 * u32::from(p[0])
                                        + 150 * u32::from(p[1])
                                        + 77 * u32::from(p[2]))
                                        >> 8) as u8
                                })
                                .collect(),
                        );
                        if let Ok(frame) = GrayFrame::new(w as _, h as _, pixels) {
                            frames.push(frame)
                        }
                    }
                    raw.zeroize();
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
            }
            ReleaseDC(null_mut(), screen);
            1
        }
    }
    let mut frames = Vec::<GrayFrame>::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            std::ptr::null(),
            Some(monitor),
            &mut frames as *mut _ as LPARAM,
        );
    }
    if frames.is_empty() {
        Err("无法抓取屏幕，请尝试剪贴板识码。".into())
    } else {
        Ok(frames)
    }
}
