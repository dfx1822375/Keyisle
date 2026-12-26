use std::{mem::size_of, ptr::null_mut, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardOwner, GetClipboardSequenceNumber,
            OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
};
use zeroize::Zeroize;

use super::wide;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipboardToken {
    owner: usize,
    sequence: u32,
}

impl ClipboardToken {
    pub fn is_valid(self) -> bool {
        self.owner != 0 && self.sequence != 0
    }
}

fn set_dword_clipboard(format: u32, value: u32) -> bool {
    if format == 0 {
        return false;
    }
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of::<u32>());
        if memory.is_null() {
            return false;
        }
        let ptr = GlobalLock(memory);
        if ptr.is_null() {
            let _ = GlobalFree(memory);
            return false;
        }
        *ptr.cast::<u32>() = value;
        let _ = GlobalUnlock(memory);
        if SetClipboardData(format, memory).is_null() {
            let _ = GlobalFree(memory);
            return false;
        }
        true
    }
}

/// Writes text to the clipboard excluded from Windows Clipboard History and cloud sync.
/// Returns `Ok(Some(token))` only when ownership and the final post-CloseClipboard sequence
/// number are confirmed; returns `Ok(None)` if another app already took over or confirmation
/// was unavailable so callers never schedule an unsafe clear.
pub fn copy_protected_text(owner: usize, text: &str) -> Result<Option<ClipboardToken>, String> {
    const CF_UNICODETEXT_ID: u32 = 13;
    if owner == 0 {
        return Err("无法获取窗口句柄，已取消复制。".into());
    }
    if text.is_empty() || text.len() > 65536 {
        return Err("无可复制的有效内容。".into());
    }
    unsafe {
        let mut opened = false;
        for _ in 0..4 {
            if OpenClipboard(owner as HWND) != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        if !opened {
            return Err("剪贴板正被其他程序占用，请稍后重试。".into());
        }
        let write_result: Result<(), String> = (|| {
            if EmptyClipboard() == 0 {
                return Err("无法清空系统剪贴板。".into());
            }
            let exclude = RegisterClipboardFormatW(
                wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr(),
            );
            let history = RegisterClipboardFormatW(wide("CanIncludeInClipboardHistory").as_ptr());
            let cloud = RegisterClipboardFormatW(wide("CanUploadToCloudClipboard").as_ptr());
            if !set_dword_clipboard(exclude, 1)
                || !set_dword_clipboard(history, 0)
                || !set_dword_clipboard(cloud, 0)
            {
                return Err("无法阻止剪贴板历史或云同步，已取消复制。".into());
            }
            let mut units: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            let byte_len = units.len() * size_of::<u16>();
            let memory = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if memory.is_null() {
                units.zeroize();
                return Err("无法分配剪贴板内存。".into());
            }
            let ptr = GlobalLock(memory);
            if ptr.is_null() {
                units.zeroize();
                let _ = GlobalFree(memory);
                return Err("无法写入剪贴板内存。".into());
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr.cast::<u16>(), units.len());
            let _ = GlobalUnlock(memory);
            units.zeroize();
            if SetClipboardData(CF_UNICODETEXT_ID, memory).is_null() {
                let _ = GlobalFree(memory);
                return Err("写入系统剪贴板失败。".into());
            }
            Ok(())
        })();
        let closed = CloseClipboard() != 0;
        write_result?;
        if !closed {
            return Err("无法完成系统剪贴板写入，请稍后重试。".into());
        }
        // Re-open briefly after CloseClipboard so we observe the final sequence number
        // (after Windows synthesizes compatibility formats) while confirming we still own it.
        for _ in 0..6 {
            if OpenClipboard(null_mut()) != 0 {
                let current_owner = GetClipboardOwner() as usize;
                let final_sequence = GetClipboardSequenceNumber();
                let _ = CloseClipboard();
                if current_owner == owner && final_sequence != 0 {
                    return Ok(Some(ClipboardToken {
                        owner,
                        sequence: final_sequence,
                    }));
                }
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(None)
    }
}

pub fn clear_clipboard_if_matches(token: ClipboardToken) -> bool {
    if !token.is_valid() {
        return true;
    }
    unsafe {
        if GetClipboardSequenceNumber() != token.sequence
            || GetClipboardOwner() as usize != token.owner
        {
            return true;
        }
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        let matches = GetClipboardSequenceNumber() == token.sequence
            && GetClipboardOwner() as usize == token.owner;
        let cleared = !matches || EmptyClipboard() != 0;
        let _ = CloseClipboard();
        cleared
    }
}
