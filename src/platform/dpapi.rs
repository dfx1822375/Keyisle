use std::ptr::null_mut;
use windows_sys::Win32::Foundation::LocalFree;
use zeroize::{Zeroize, Zeroizing};

const SESSION_TOKEN_ENTROPY: &[u8] = b"Keyisle.StayUnlocked.v1";

pub fn save_session_token(
    root: &std::path::Path,
    vault_path: &std::path::Path,
    master: &str,
) -> Result<(), String> {
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };
    let path_str = vault_path.to_str().ok_or("无法保存当前密码库的登录缓存。")?;
    let path_bytes = path_str.as_bytes();
    let master_bytes = master.as_bytes();
    let Ok(path_len) = u32::try_from(path_bytes.len()) else {
        return Err("密码库路径过长，无法缓存登录状态。".into());
    };
    let mut plain = Zeroizing::new(Vec::with_capacity(4 + path_bytes.len() + master_bytes.len()));
    plain.extend_from_slice(&path_len.to_le_bytes());
    plain.extend_from_slice(path_bytes);
    plain.extend_from_slice(master_bytes);

    let mut entropy = SESSION_TOKEN_ENTROPY.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plain.len()).map_err(|_| "主密码过长，无法缓存登录状态。")?,
        pbData: plain.as_mut_ptr(),
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let encrypted = unsafe {
        if CryptProtectData(
            &in_blob,
            null_mut(),
            &entropy_blob,
            null_mut(),
            null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        ) == 0
            || out_blob.pbData.is_null()
        {
            return Err("无法使用 Windows DPAPI 加密登录缓存。".into());
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let bytes = slice.to_vec();
        let _ = LocalFree(out_blob.pbData.cast());
        bytes
    };
    let target = root.join(windows_password_manager::settings::SESSION_TOKEN_FILE);
    if let Ok(meta) = std::fs::symlink_metadata(&target)
        && !meta.file_type().is_file()
    {
        return Err("登录缓存路径无效，拒绝写入。".into());
    }
    let temp = root.join(windows_password_manager::settings::SESSION_TOKEN_TEMP);
    std::fs::write(&temp, &encrypted)
        .and_then(|_| std::fs::rename(&temp, &target))
        .map_err(|_| "无法写入本机登录缓存。".into())
}

pub fn load_session_token(
    root: &std::path::Path,
    expected_vault_path: &std::path::Path,
) -> Option<Zeroizing<String>> {
    use std::io::Read;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    let target = root.join(windows_password_manager::settings::SESSION_TOKEN_FILE);
    let meta = std::fs::symlink_metadata(&target).ok()?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > 65536 {
        return None;
    }
    let mut encrypted = Vec::new();
    std::fs::File::open(&target)
        .ok()?
        .take(65537)
        .read_to_end(&mut encrypted)
        .ok()?;
    if encrypted.is_empty() || encrypted.len() > 65536 {
        return None;
    }
    let mut entropy = SESSION_TOKEN_ENTROPY.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_mut_ptr(),
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let plain = unsafe {
        if CryptUnprotectData(
            &in_blob,
            null_mut(),
            &entropy_blob,
            null_mut(),
            null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        ) == 0
            || out_blob.pbData.is_null()
        {
            return None;
        }
        let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let copy = Zeroizing::new(slice.to_vec());
        slice.zeroize();
        let _ = LocalFree(out_blob.pbData.cast());
        copy
    };
    if plain.len() < 5 {
        return None;
    }
    let path_len = u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]) as usize;
    if 4 + path_len >= plain.len() {
        return None;
    }
    let stored_path = std::str::from_utf8(&plain[4..4 + path_len]).ok()?;
    if stored_path != expected_vault_path.to_str()? {
        return None;
    }
    let master = std::str::from_utf8(&plain[4 + path_len..]).ok()?;
    if master.is_empty() {
        return None;
    }
    Some(Zeroizing::new(master.to_owned()))
}

pub fn clear_session_token(root: &std::path::Path) {
    let _ = std::fs::remove_file(root.join(windows_password_manager::settings::SESSION_TOKEN_FILE));
    let _ = std::fs::remove_file(root.join(windows_password_manager::settings::SESSION_TOKEN_TEMP));
}
