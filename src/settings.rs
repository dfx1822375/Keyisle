use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const BACKUP_DIRECTORY: &str = "backup-directory.txt";
pub const WALLPAPER_FILE: &str = "wallpaper.bin";
pub const WALLPAPER_TEMP: &str = "wallpaper.tmp";
pub const WALLPAPER_LIMIT: u64 = 10 * 1024 * 1024;
pub const SESSION_TOKEN_FILE: &str = "session-token.bin";
pub const SESSION_TOKEN_TEMP: &str = "session-token.tmp";
pub const SESSION_FILL: &str = "session-fill.txt";
pub const SESSION_FILL_TEMP: &str = "session-fill.tmp";
pub const SNAPSHOT_FILES: [&str; 13] = [
    "shortcut.txt",
    "lock-settings.txt",
    "lock-on-system-events.txt",
    "stay-unlocked.txt",
    SESSION_FILL,
    "launch-settings.txt",
    "theme.txt",
    "theme-palette.txt",
    "appearance.txt",
    "screen-protection.txt",
    "auto-update.txt",
    BACKUP_DIRECTORY,
    WALLPAPER_FILE,
];
pub const SNAPSHOT_TEMP_FILES: [&str; 13] = [
    "shortcut.tmp",
    "lock-settings.tmp",
    "lock-on-system-events.tmp",
    "stay-unlocked.tmp",
    SESSION_FILL_TEMP,
    "launch-settings.tmp",
    "theme.tmp",
    "theme-palette.tmp",
    "appearance.tmp",
    "screen-protection.tmp",
    "auto-update.tmp",
    "backup-directory.tmp",
    WALLPAPER_TEMP,
];
pub const RESET_EXTRA_FILES: &[&str] = &[
    "window.txt",
    "window.tmp",
    "last-vault.txt",
    "last-vault.tmp",
    SESSION_TOKEN_FILE,
    SESSION_TOKEN_TEMP,
];

pub fn backup_directory(root: &Path) -> Result<PathBuf, String> {
    match fs::read_to_string(root.join(BACKUP_DIRECTORY)) {
        Ok(value) if value.is_empty() => Ok(root.join("backups")),
        Ok(value) => backup_path(&value),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(root.join("backups")),
        Err(_) => Err("无法读取默认备份目录设置。".into()),
    }
}

pub fn backup_dialog_directory(root: &Path) -> Result<PathBuf, String> {
    let configured = backup_directory(root)?;
    if backup_folder_available(&configured) {
        return Ok(configured);
    }
    let fallback = root.join("backups");
    fs::create_dir_all(&fallback).map_err(|_| "无法打开默认或本地备份目录。")?;
    if !backup_folder_available(&fallback) {
        return Err("无法打开默认或本地备份目录。".into());
    }
    Ok(fallback)
}

pub fn backup_folder_available(path: &Path) -> bool {
    crate::maintenance::regular(path, true).is_ok() && fs::read_dir(path).is_ok()
}

pub fn save_backup_directory(root: &Path, value: &str) -> Result<(), String> {
    if !value.is_empty() {
        let directory = backup_path(value)?;
        if directory != root.join("backups") && !backup_folder_available(&directory) {
            return Err("无法打开所选备份目录，请选择可访问的文件夹。".into());
        }
    }
    let temporary = root.join("backup-directory.tmp");
    fs::write(&temporary, value)
        .and_then(|_| fs::rename(&temporary, root.join(BACKUP_DIRECTORY)))
        .map_err(|_| "无法保存默认备份目录设置。".into())
}

fn backup_path(value: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value);
    if value.len() > 32768 || !path.is_absolute() || value.chars().any(char::is_control) {
        return Err("默认备份目录无效，请选择一个文件夹。".into());
    }
    Ok(path)
}

pub const DEFAULT_THEME: i32 = 4;
const THEME_PALETTE_FILE: &str = "theme-palette.txt";

fn parse_theme_name(name: &str) -> Result<i32, String> {
    match name {
        "teal" => Ok(0),
        "blue" => Ok(1),
        "violet" => Ok(2),
        "graphite" => Ok(3),
        "aurora" => Ok(4),
        "sunset" => Ok(5),
        "forest" => Ok(6),
        "amber" => Ok(7),
        _ => Err("配色设置无效，请保留文件并检查。".into()),
    }
}

fn legacy_fallback_theme(index: i32) -> i32 {
    match index {
        0 | 4 | 6 => 0, // teal (closest fallback for aurora & forest)
        1 => 1,         // blue
        2 | 5 => 2,     // violet (closest fallback for sunset)
        3 | 7 => 3,     // graphite (closest fallback for amber)
        _ => 0,
    }
}

fn theme_name(index: i32) -> Result<&'static str, String> {
    match index {
        0 => Ok("teal"),
        1 => Ok("blue"),
        2 => Ok("violet"),
        3 => Ok("graphite"),
        4 => Ok("aurora"),
        5 => Ok("sunset"),
        6 => Ok("forest"),
        7 => Ok("amber"),
        _ => Err("配色选项无效。".into()),
    }
}

pub fn load_theme(root: &Path) -> Result<i32, String> {
    let base = match fs::read_to_string(root.join("theme.txt")) {
        Ok(text) => Some(parse_theme_name(text.trim())?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("无法读取配色设置。".into()),
    };
    let extended = match fs::read_to_string(root.join(THEME_PALETTE_FILE)) {
        Ok(text) => Some(parse_theme_name(text.trim())?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("无法读取配色设置。".into()),
    };
    match (base, extended) {
        // Respect a newer legacy choice saved by 1.5.0 if theme.txt diverged from the fallback.
        (Some(base_idx), Some(ext_idx)) if base_idx != legacy_fallback_theme(ext_idx) => {
            Ok(base_idx)
        }
        (_, Some(ext_idx)) => Ok(ext_idx),
        (Some(base_idx), None) => Ok(base_idx),
        (None, None) => Ok(DEFAULT_THEME),
    }
}

pub fn save_theme(root: &Path, index: i32) -> Result<(), String> {
    let full_name = theme_name(index)?;
    let legacy_name = theme_name(legacy_fallback_theme(index))?;
    // Keep theme.txt strictly within the 4 names accepted by release 1.5.0 for safe downgrade.
    let temp = root.join("theme.tmp");
    fs::write(&temp, format!("{legacy_name}\n")).map_err(|_| "无法写入配色设置。")?;
    fs::rename(temp, root.join("theme.txt")).map_err(|_| "无法保存配色设置。")?;
    let palette_path = root.join(THEME_PALETTE_FILE);
    if index >= 4 {
        let palette_temp = root.join("theme-palette.tmp");
        fs::write(&palette_temp, format!("{full_name}\n")).map_err(|_| "无法写入配色设置。")?;
        fs::rename(palette_temp, palette_path).map_err(|_| "无法保存配色设置。".into())
    } else {
        match fs::remove_file(palette_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("无法保存配色设置。".into()),
        }
    }
}

fn load_bool_setting(
    root: &Path,
    file: &str,
    default: bool,
    invalid_err: &str,
    read_err: &str,
) -> Result<bool, String> {
    match fs::read_to_string(root.join(file)) {
        Ok(text) => match text.trim() {
            "0" | "off" => Ok(false),
            "1" | "on" => Ok(true),
            _ => Err(invalid_err.into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default),
        Err(_) => Err(read_err.into()),
    }
}

fn save_bool_setting(
    root: &Path,
    file: &str,
    temp: &str,
    enabled: bool,
    write_err: &str,
    save_err: &str,
) -> Result<(), String> {
    let value = if enabled { "1\n" } else { "0\n" };
    let temp_path = root.join(temp);
    fs::write(&temp_path, value).map_err(|_| write_err)?;
    fs::rename(temp_path, root.join(file)).map_err(|_| save_err.into())
}

pub fn load_screen_protection(root: &Path) -> Result<bool, String> {
    load_bool_setting(
        root,
        "screen-protection.txt",
        false,
        "防截屏保护设置无效，请保留文件并检查。",
        "无法读取防截屏保护设置。",
    )
}

pub fn save_screen_protection(root: &Path, enabled: bool) -> Result<(), String> {
    save_bool_setting(
        root,
        "screen-protection.txt",
        "screen-protection.tmp",
        enabled,
        "无法写入防截屏保护设置。",
        "无法保存防截屏保护设置。",
    )
}

pub fn load_auto_update(root: &Path) -> Result<bool, String> {
    load_bool_setting(
        root,
        "auto-update.txt",
        true,
        "自动更新检查设置无效，请保留文件并检查。",
        "无法读取自动更新检查设置。",
    )
}

pub fn save_auto_update(root: &Path, enabled: bool) -> Result<(), String> {
    save_bool_setting(
        root,
        "auto-update.txt",
        "auto-update.tmp",
        enabled,
        "无法写入自动更新检查设置。",
        "无法保存自动更新检查设置。",
    )
}

pub fn load_lock_on_system_events(root: &Path) -> Result<bool, String> {
    load_bool_setting(
        root,
        "lock-on-system-events.txt",
        true,
        "系统事件锁库设置无效，请保留文件并检查。",
        "无法读取系统事件锁库设置。",
    )
}

pub fn save_lock_on_system_events(root: &Path, enabled: bool) -> Result<(), String> {
    save_bool_setting(
        root,
        "lock-on-system-events.txt",
        "lock-on-system-events.tmp",
        enabled,
        "无法写入系统事件锁库设置。",
        "无法保存系统事件锁库设置。",
    )
}

pub fn load_stay_unlocked(root: &Path) -> Result<bool, String> {
    load_bool_setting(
        root,
        "stay-unlocked.txt",
        false,
        "退出后保持登录设置无效，请保留文件并检查。",
        "无法读取退出后保持登录设置。",
    )
}

pub fn save_stay_unlocked(root: &Path, enabled: bool) -> Result<(), String> {
    save_bool_setting(
        root,
        "stay-unlocked.txt",
        "stay-unlocked.tmp",
        enabled,
        "无法写入退出后保持登录设置。",
        "无法保存退出后保持登录设置。",
    )
}

// A missing, malformed or unreadable preference must never opt the user in.
pub fn load_session_fill(root: &Path) -> bool {
    let path = root.join(SESSION_FILL);
    fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == 2)
        && fs::read(path).is_ok_and(|bytes| bytes == b"1\n")
}

pub fn save_session_fill(root: &Path, enabled: bool) -> Result<(), String> {
    let temp = root.join(SESSION_FILL_TEMP);
    fs::write(&temp, if enabled { "1\n" } else { "0\n" })
        .and_then(|_| fs::rename(temp, root.join(SESSION_FILL)))
        .map_err(|_| "无法保存敏感项快填设置。".into())
}

pub struct Snapshot {
    root: PathBuf,
    files: Vec<(&'static str, Option<Vec<u8>>)>,
}
impl Snapshot {
    pub fn capture(root: &Path, include_wallpaper: bool) -> Result<Self, String> {
        let mut files = Vec::new();
        for name in SNAPSHOT_FILES {
            if name == WALLPAPER_FILE && !include_wallpaper {
                continue;
            }
            let path = root.join(name);
            let limit = if name == WALLPAPER_FILE {
                WALLPAPER_LIMIT
            } else {
                32768
            };
            let contents = match fs::symlink_metadata(&path) {
                Ok(meta) if !meta.file_type().is_file() || meta.len() > limit => {
                    return Err("设置文件无效，未进行修改。".into());
                }
                Ok(_) => {
                    let mut bytes = Vec::new();
                    fs::File::open(path)
                        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
                        .map_err(|_| "无法读取原设置。")?;
                    if bytes.len() as u64 > limit {
                        return Err("设置文件无效，未进行修改。".into());
                    }
                    Some(bytes)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err("无法读取原设置。".into()),
            };
            files.push((name, contents));
        }
        Ok(Self {
            root: root.to_owned(),
            files,
        })
    }
    pub fn restore(&self) -> Result<(), String> {
        let mut failed = false;
        for (index, (name, contents)) in self.files.iter().enumerate() {
            let target = self.root.join(name);
            let result = if let Some(bytes) = contents {
                let temp = self.root.join(format!("settings-rollback-{index}.tmp"));
                fs::write(&temp, bytes).and_then(|_| fs::rename(temp, target))
            } else {
                match fs::remove_file(target) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    other => other,
                }
            };
            failed |= result.is_err();
        }
        if failed {
            Err("部分设置未能恢复，请重新打开设置核对。".into())
        } else {
            Ok(())
        }
    }
}
#[test]
fn rollback_preserves_exact_files_and_absent_defaults() {
    let root = std::env::temp_dir().join(format!("settings-snapshot-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join(SNAPSHOT_FILES[0]), b"Ctrl+Alt+P\n").unwrap();
    let snapshot = Snapshot::capture(&root, true).unwrap();
    for name in SNAPSHOT_FILES {
        fs::write(root.join(name), b"new").unwrap();
    }
    snapshot.restore().unwrap();
    assert_eq!(
        fs::read(root.join(SNAPSHOT_FILES[0])).unwrap(),
        b"Ctrl+Alt+P\n"
    );
    assert!(
        SNAPSHOT_FILES[1..]
            .iter()
            .all(|name| !root.join(name).exists())
    );
    fs::create_dir(root.join(SNAPSHOT_FILES[1])).unwrap();
    assert!(Snapshot::capture(&root, true).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn themes_and_screen_protection_round_trip_and_roll_back() {
    let root = std::env::temp_dir().join(format!("theme-settings-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    assert_eq!(load_theme(&root).unwrap(), DEFAULT_THEME);
    assert!(!load_screen_protection(&root).unwrap());
    assert!(load_auto_update(&root).unwrap());
    for index in 0..8 {
        save_theme(&root, index).unwrap();
        assert_eq!(load_theme(&root).unwrap(), index);
        let legacy = fs::read_to_string(root.join("theme.txt")).unwrap();
        assert!(matches!(
            legacy.trim(),
            "teal" | "blue" | "violet" | "graphite"
        ));
    }
    // Extended palette saves 1.5.0-compatible fallback in theme.txt; editing theme.txt in 1.5.0 wins.
    save_theme(&root, 6).unwrap();
    assert_eq!(fs::read_to_string(root.join("theme.txt")).unwrap().trim(), "teal");
    assert_eq!(load_theme(&root).unwrap(), 6);
    fs::write(root.join("theme.txt"), "blue\n").unwrap();
    assert_eq!(load_theme(&root).unwrap(), 1);
    save_theme(&root, 7).unwrap();
    save_screen_protection(&root, true).unwrap();
    save_auto_update(&root, false).unwrap();
    assert!(load_screen_protection(&root).unwrap());
    assert!(!load_auto_update(&root).unwrap());
    let wallpaper = vec![0x7a; 64 * 1024];
    fs::write(root.join(WALLPAPER_FILE), &wallpaper).unwrap();
    let snapshot = Snapshot::capture(&root, true).unwrap();
    save_theme(&root, 1).unwrap();
    save_screen_protection(&root, false).unwrap();
    save_auto_update(&root, true).unwrap();
    fs::remove_file(root.join(WALLPAPER_FILE)).unwrap();
    snapshot.restore().unwrap();
    assert_eq!(load_theme(&root).unwrap(), 7);
    assert!(load_screen_protection(&root).unwrap());
    assert!(!load_auto_update(&root).unwrap());
    assert_eq!(fs::read(root.join(WALLPAPER_FILE)).unwrap(), wallpaper);
    let snapshot = Snapshot::capture(&root, false).unwrap();
    fs::write(root.join(WALLPAPER_FILE), b"new wallpaper").unwrap();
    snapshot.restore().unwrap();
    assert_eq!(
        fs::read(root.join(WALLPAPER_FILE)).unwrap(),
        b"new wallpaper"
    );
    assert!(save_theme(&root, 8).is_err());
    assert_eq!(load_theme(&root).unwrap(), 7);
    fs::write(root.join("theme.txt"), "unknown").unwrap();
    assert!(load_theme(&root).is_err());
    fs::write(root.join("auto-update.txt"), "unknown").unwrap();
    assert!(load_auto_update(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn snapshot_rejects_wallpaper_symlinks_only_when_needed() {
    let root = std::env::temp_dir().join(format!("wallpaper-link-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("image"), b"image").unwrap();
    std::os::unix::fs::symlink(root.join("image"), root.join(WALLPAPER_FILE)).unwrap();
    assert!(Snapshot::capture(&root, true).is_err());
    Snapshot::capture(&root, false).unwrap().restore().unwrap();
    assert!(
        fs::symlink_metadata(root.join(WALLPAPER_FILE))
            .unwrap()
            .is_symlink()
    );
    fs::remove_dir_all(root).unwrap();
}

pub fn load_appearance(root: &Path) -> Result<i32, String> {
    match fs::read_to_string(root.join("appearance.txt")) {
        Ok(text) => match text.trim() {
            "system" => Ok(0),
            "light" => Ok(1),
            "dark" => Ok(2),
            _ => Err("外观模式设置无效。".into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(_) => Err("无法读取外观模式设置。".into()),
    }
}

pub fn save_appearance(root: &Path, index: i32) -> Result<(), String> {
    let value = match index {
        0 => "system",
        1 => "light",
        2 => "dark",
        _ => return Err("外观模式无效。".into()),
    };
    fs::write(root.join("appearance.tmp"), format!("{value}\n"))
        .and_then(|_| fs::rename(root.join("appearance.tmp"), root.join("appearance.txt")))
        .map_err(|_| "无法保存外观模式。".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowLayout {
    // Virtual-screen coordinates captured via GetWindowRect and restored via SetWindowPos.
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}
impl WindowLayout {
    fn valid(&self) -> bool {
        [self.left, self.top, self.right, self.bottom]
            .iter()
            .all(|v| v.unsigned_abs() <= 1_000_000)
            && self.right > self.left
            && self.bottom > self.top
            && (640..=16384).contains(&self.width)
            && (560..=16384).contains(&self.height)
    }
    pub fn load(root: &Path) -> Result<Option<Self>, String> {
        let text = match fs::read_to_string(root.join("window.txt")) {
            Ok(text) if text.len() <= 256 => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err("无法读取窗口布局，已使用默认位置和大小。".into()),
        };
        let values = text
            .lines()
            .map(str::parse::<i32>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "窗口布局无效，已使用默认位置和大小。")?;
        if values.len() != 7 || ![0, 1].contains(&values[6]) {
            return Err("窗口布局无效。".into());
        }
        let layout = Self {
            left: values[0],
            top: values[1],
            right: values[2],
            bottom: values[3],
            width: values[4] as u32,
            height: values[5] as u32,
            maximized: values[6] == 1,
        };
        if !layout.valid() {
            return Err("窗口布局超出支持范围，已使用默认布局。".into());
        }
        Ok(Some(layout))
    }
    pub fn save(&self, root: &Path) -> Result<(), String> {
        if !self.valid() {
            return Err("窗口布局无效，未保存。".into());
        }
        let data = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            self.left,
            self.top,
            self.right,
            self.bottom,
            self.width,
            self.height,
            self.maximized as u8
        );
        fs::write(root.join("window.tmp"), data)
            .and_then(|_| fs::rename(root.join("window.tmp"), root.join("window.txt")))
            .map_err(|_| "无法保存窗口位置和大小。".into())
    }
}

#[test]
fn appearance_and_window_layout_validate_defaults_and_round_trip() {
    let root = std::env::temp_dir().join(format!("appearance-layout-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    assert_eq!(load_appearance(&root).unwrap(), 0);
    assert_eq!(WindowLayout::load(&root).unwrap(), None);
    for index in 0..3 {
        save_appearance(&root, index).unwrap();
        assert_eq!(load_appearance(&root).unwrap(), index);
    }
    let layout = WindowLayout {
        left: -1200,
        top: 40,
        right: -100,
        bottom: 900,
        width: 733,
        height: 573,
        maximized: true,
    };
    layout.save(&root).unwrap();
    assert_eq!(WindowLayout::load(&root).unwrap(), Some(layout));
    assert!(save_appearance(&root, 3).is_err());
    fs::write(root.join("window.txt"), "0\n0\n20\n30\n-1\n200\n0\n").unwrap();
    assert!(WindowLayout::load(&root).is_err());
    fs::write(root.join("appearance.txt"), "unknown").unwrap();
    assert!(load_appearance(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn lock_on_system_events_and_stay_unlocked_round_trip_and_roll_back() {
    let root = std::env::temp_dir().join(format!("lock-prefs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    assert!(load_lock_on_system_events(&root).unwrap());
    assert!(!load_stay_unlocked(&root).unwrap());
    let snap = Snapshot::capture(&root, false).unwrap();
    assert!(!load_session_fill(&root));
    save_session_fill(&root, true).unwrap();
    assert!(load_session_fill(&root));
    save_lock_on_system_events(&root, false).unwrap();
    save_stay_unlocked(&root, true).unwrap();
    assert!(!load_lock_on_system_events(&root).unwrap());
    assert!(load_stay_unlocked(&root).unwrap());
    snap.restore().unwrap();
    assert!(!root.join(SESSION_FILL).exists());
    fs::write(root.join(SESSION_FILL), "1?").unwrap();
    assert!(!load_session_fill(&root));
    save_session_fill(&root, false).unwrap();
    assert!(!load_session_fill(&root));
    assert!(load_lock_on_system_events(&root).unwrap());
    assert!(!load_stay_unlocked(&root).unwrap());
    fs::write(root.join("lock-on-system-events.txt"), "maybe").unwrap();
    assert!(load_lock_on_system_events(&root).is_err());
    fs::write(root.join("stay-unlocked.txt"), "maybe").unwrap();
    assert!(load_stay_unlocked(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn session_fill_strictly_rejects_relaxed_values_and_symlinks() {
    let root = std::env::temp_dir().join(format!("session-fill-strict-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    assert!(!load_session_fill(&root));
    for rejected in [
        &b"0\n"[..],
        b"1",
        b"on\n",
        b"on",
        b"1\r\n",
        b" 1\n",
        b"1 \n",
        b"1?",
    ] {
        fs::write(root.join(SESSION_FILL), rejected).unwrap();
        assert!(!load_session_fill(&root));
    }
    fs::write(root.join(SESSION_FILL), b"1\n").unwrap();
    assert!(load_session_fill(&root));
    fs::remove_file(root.join(SESSION_FILL)).unwrap();
    fs::create_dir(root.join(SESSION_FILL)).unwrap();
    assert!(!load_session_fill(&root));
    fs::remove_dir(root.join(SESSION_FILL)).unwrap();
    #[cfg(unix)]
    {
        fs::write(root.join("target-session-fill"), b"1\n").unwrap();
        std::os::unix::fs::symlink(root.join("target-session-fill"), root.join(SESSION_FILL))
            .unwrap();
        assert!(!load_session_fill(&root));
    }
    fs::remove_dir_all(root).unwrap();
}
