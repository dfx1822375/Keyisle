use std::{
    mem::size_of,
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
            GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
    },
};
use zeroize::Zeroize;

use super::wide;

static NEXT_COPY_NONCE: AtomicU64 = AtomicU64::new(1);
const NONCE_FORMAT_NAME: &str = "KeyisleClipboardCopyNonce";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipboardToken {
    owner: usize,
    sequence: u32,
    nonce: u64,
}

impl ClipboardToken {
    pub fn is_valid(self) -> bool {
        self.owner != 0 && self.sequence != 0 && self.nonce != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingClipboard {
    owner: usize,
    nonce: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardCopyOutcome {
    Confirmed(ClipboardToken),
    PendingConfirm(PendingClipboard),
    Replaced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardConfirm {
    Confirmed(ClipboardToken),
    Busy,
    Replaced,
}

fn next_nonce() -> u64 {
    let seq = NEXT_COPY_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());
    (pid << 32) | (seq & 0xffff_ffff).max(1)
}

fn set_u64_clipboard(format: u32, value: u64) -> bool {
    if format == 0 {
        return false;
    }
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of::<u64>());
        if memory.is_null() {
            return false;
        }
        let ptr = GlobalLock(memory);
        if ptr.is_null() {
            let _ = GlobalFree(memory);
            return false;
        }
        *ptr.cast::<u64>() = value;
        let _ = GlobalUnlock(memory);
        if SetClipboardData(format, memory).is_null() {
            let _ = GlobalFree(memory);
            return false;
        }
        true
    }
}

unsafe fn read_u64_clipboard(format: u32) -> Option<u64> {
    if format == 0 {
        return None;
    }
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() || GlobalSize(handle) < size_of::<u64>() {
            return None;
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return None;
        }
        let value = std::ptr::read_unaligned(ptr.cast::<u64>());
        let _ = GlobalUnlock(handle);
        Some(value)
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
/// Tags the clipboard with a private per-copy nonce so delayed ownership confirmation and clear
/// checks only ever act on the exact copy written by Keyisle.
pub fn copy_protected_text(owner: usize, text: &str) -> Result<ClipboardCopyOutcome, String> {
    const CF_UNICODETEXT_ID: u32 = 13;
    if owner == 0 {
        return Err("无法获取窗口句柄，已取消复制。".into());
    }
    if text.is_empty() || text.len() > 65536 {
        return Err("无可复制的有效内容。".into());
    }
    let nonce = next_nonce();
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
        let nonce_format = RegisterClipboardFormatW(wide(NONCE_FORMAT_NAME).as_ptr());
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
                || !set_u64_clipboard(nonce_format, nonce)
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
            return Err("剪贴板关闭异常，敏感内容可能已写入，请检查或手动清空剪贴板。".into());
        }
        let pending = PendingClipboard { owner, nonce };
        for _ in 0..6 {
            match try_confirm_clipboard(pending) {
                ClipboardConfirm::Confirmed(token) => {
                    return Ok(ClipboardCopyOutcome::Confirmed(token));
                }
                ClipboardConfirm::Replaced => return Ok(ClipboardCopyOutcome::Replaced),
                ClipboardConfirm::Busy => thread::sleep(Duration::from_millis(10)),
            }
        }
        Ok(ClipboardCopyOutcome::PendingConfirm(pending))
    }
}

pub fn try_confirm_clipboard(pending: PendingClipboard) -> ClipboardConfirm {
    if pending.owner == 0 || pending.nonce == 0 {
        return ClipboardConfirm::Replaced;
    }
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return ClipboardConfirm::Busy;
        }
        let nonce_format = RegisterClipboardFormatW(wide(NONCE_FORMAT_NAME).as_ptr());
        let current_owner = GetClipboardOwner() as usize;
        let final_sequence = GetClipboardSequenceNumber();
        let current_nonce = read_u64_clipboard(nonce_format);
        let _ = CloseClipboard();
        if current_owner == pending.owner
            && current_nonce == Some(pending.nonce)
            && final_sequence != 0
        {
            ClipboardConfirm::Confirmed(ClipboardToken {
                owner: pending.owner,
                sequence: final_sequence,
                nonce: pending.nonce,
            })
        } else {
            ClipboardConfirm::Replaced
        }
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
        let nonce_format = RegisterClipboardFormatW(wide(NONCE_FORMAT_NAME).as_ptr());
        let matches = GetClipboardSequenceNumber() == token.sequence
            && GetClipboardOwner() as usize == token.owner
            && read_u64_clipboard(nonce_format) == Some(token.nonce);
        let cleared = !matches || EmptyClipboard() != 0;
        let _ = CloseClipboard();
        cleared
    }
}
