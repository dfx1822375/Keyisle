use crate::security::MasterAttempts;
use crate::vault::{PreparedSummary, Summary, Vault};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

pub struct VaultCache {
    pub entries: Vec<(Summary, PreparedSummary)>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
}

impl VaultCache {
    pub fn build(vault: &Vault) -> Result<Self, String> {
        let records = vault.list()?;
        let mut categories = BTreeSet::new();
        let mut tags = BTreeSet::new();
        let mut entries = Vec::with_capacity(records.len());
        for record in records {
            if !record.category.is_empty() {
                categories.insert(record.category.clone());
            }
            let prepared = PreparedSummary::from_summary(&record);
            for tag in &prepared.tag_list {
                tags.insert(tag.clone());
            }
            entries.push((record, prepared));
        }
        Ok(Self {
            entries,
            categories: categories.into_iter().collect(),
            tags: tags.into_iter().collect(),
        })
    }
}

pub struct Session {
    pub vault: Option<Vault>,
    pub vault_busy: bool,
    pub last_password_fill: Option<(i64, String, Instant)>,
    pub cache: Option<VaultCache>,
    pub master_key: Option<Zeroizing<String>>,
    pub path: PathBuf,
    pub root: PathBuf,
    pub generation: u64,
    pub data_revision: u64,
    pub working: bool,
    pub auth_owner: Option<usize>,
    pub notice: Option<String>,
    pub master_attempts: MasterAttempts,
}

fn unique_name(prefix: &str) -> String {
    format!(
        "{prefix}-{}-{}.db",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    )
}

impl Session {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(|_| "无法创建用户数据目录。")?;
        let preference = root.join("last-vault.txt");
        let path = if preference.exists() {
            let raw = fs::read_to_string(preference).map_err(|_| "无法读取密码库路径设置。")?;
            let value = raw.trim_end_matches(['\r', '\n']);
            if value.is_empty() || value.len() > 32768 {
                return Err("密码库路径设置损坏。".into());
            }
            PathBuf::from(value)
        } else {
            root.join("vault.db")
        };
        Ok(Self {
            vault: None,
            vault_busy: false,
            last_password_fill: None,
            cache: None,
            master_key: None,
            path,
            root,
            generation: 0,
            data_revision: 0,
            working: false,
            auth_owner: None,
            notice: None,
            master_attempts: MasterAttempts::default(),
        })
    }

    pub fn is_unlocked(&self) -> bool {
        self.vault.is_some() || self.vault_busy
    }

    pub fn accept(&mut self, vault: Vault) -> Result<(), String> {
        let path = self.path.to_str().ok_or("密码库路径不能保存为文本。")?;
        let temporary = self.root.join("last-vault.tmp");
        fs::write(&temporary, path)
            .and_then(|_| fs::rename(&temporary, self.root.join("last-vault.txt")))
            .map_err(|_| "无法保存密码库路径设置，文件仍保留在显示的路径。")?;
        self.cache = None;
        self.data_revision = self.data_revision.wrapping_add(1);
        self.last_password_fill = None;
        self.vault = Some(vault);
        Ok(())
    }

    pub fn record_fill_outcome(
        &mut self,
        record_id: i64,
        mode: crate::FillMode,
        app_key: &str,
        now: Instant,
    ) {
        use crate::FillMode;
        match mode {
            FillMode::Password | FillMode::Both => {
                self.last_password_fill = Some((record_id, app_key.to_owned(), now))
            }
            FillMode::Totp => self.last_password_fill = None,
            FillMode::Username => {}
        }
    }

    pub fn has_recent_password_fill(&self, record_id: i64, app_key: &str, now: Instant) -> bool {
        self.last_password_fill
            .as_ref()
            .is_some_and(|(id, app, at)| {
                *id == record_id
                    && app == app_key
                    && now.saturating_duration_since(*at)
                        <= crate::totp::RECENT_PASSWORD_FILL_WINDOW
            })
    }

    pub fn invalidate_cache(&mut self) {
        self.cache = None;
        self.data_revision = self.data_revision.wrapping_add(1);
    }

    pub fn ensure_cache(&mut self) -> Result<Option<&VaultCache>, String> {
        if self.vault.is_none() {
            if self.vault_busy {
                return Ok(self.cache.as_ref());
            }
            self.cache = None;
            return Ok(None);
        }
        if self.cache.is_none() {
            self.cache = Some(VaultCache::build(self.vault.as_ref().unwrap())?);
        }
        Ok(self.cache.as_ref())
    }

    pub fn lock(&mut self) {
        self.last_password_fill = None;
        self.generation = self.generation.wrapping_add(1);
        self.data_revision = self.data_revision.wrapping_add(1);
        self.vault = None;
        self.vault_busy = false;
        self.cache = None;
        self.master_key = None;
        self.auth_owner = None;
    }

    pub fn import_with_vault(
        root: &Path,
        vault: &mut Vault,
        import: crate::csv_import::Import,
        cancel: &AtomicBool,
    ) -> Result<(usize, usize, Option<VaultCache>), String> {
        if cancel.load(Ordering::SeqCst) {
            return Err("操作已取消。".into());
        }
        let checked = vault.preview_import(import)?;
        if checked.records.is_empty() {
            return Ok((0, 0, None));
        }
        let folder = root.join("backups");
        fs::create_dir_all(&folder).map_err(|_| "无法创建自动备份目录，已取消修改。")?;
        vault.backup(&folder.join(unique_name("auto")))?;
        crate::maintenance::prune_auto_backups(root, 10)?;
        if cancel.load(Ordering::SeqCst) {
            return Err("操作已取消。".into());
        }
        let (count, invalid_totp) = vault.import_many_records(&checked.records)?;
        // Commit already succeeded; never misreport failure if post-commit cache warm fails.
        let cache = VaultCache::build(vault).ok();
        Ok((count, invalid_totp, cache))
    }

    pub fn import_credentials(
        &mut self,
        import: crate::csv_import::Import,
    ) -> Result<usize, String> {
        let root = self.root.clone();
        let vault = self.vault.as_mut().ok_or("密码库已锁定。")?;
        let cancel = AtomicBool::new(false);
        let (count, _, cache) = Self::import_with_vault(&root, vault, import, &cancel)?;
        if count > 0 {
            self.cache = cache;
        }
        Ok(count)
    }

    pub fn backup_before_change(&mut self) -> Result<(), String> {
        let folder = self.root.join("backups");
        fs::create_dir_all(&folder).map_err(|_| "无法创建自动备份目录，已取消修改。")?;
        self.vault
            .as_mut()
            .ok_or("密码库已锁定。")?
            .backup(&folder.join(unique_name("auto")))?;
        crate::maintenance::prune_auto_backups(&self.root, 10)
    }

    pub fn restore_copy(&mut self, source: &Path) -> Result<(), String> {
        if self.working {
            return Err("请等待当前解锁操作完成。".into());
        }
        let destination = copy_backup(&self.root, source)?;
        self.lock();
        self.path = destination;
        Ok(())
    }
}

pub(crate) fn copy_backup(root: &Path, source: &Path) -> Result<PathBuf, String> {
    let mut input = fs::File::open(source).map_err(|_| "无法读取备份文件。")?;
    if input.metadata().map_err(|_| "无法读取备份大小。")?.len() > 128 * 1024 * 1024 {
        return Err("备份超过当前支持的 128 MiB。".into());
    }
    let destination = root.join(unique_name("restored"));
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
        .map_err(|_| "无法创建恢复副本。")?;
    let result = std::io::copy(&mut input.by_ref().take(128 * 1024 * 1024 + 1), &mut output)
        .and_then(|bytes| {
            if bytes > 128 * 1024 * 1024 {
                Err(std::io::Error::other("file grew"))
            } else {
                output.sync_all()
            }
        });
    if result.is_err() {
        drop(output);
        let _ = fs::remove_file(destination);
        return Err("复制备份失败，原密码库未被修改。".into());
    }
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FillMode;
    use crate::vault::Credential;
    use std::time::Duration;

    #[test]
    fn password_follow_up_matches_record_application_and_inclusive_window() {
        let root = std::env::temp_dir().join(unique_name("follow-up"));
        let mut session = Session::new(root.clone()).unwrap();
        let now = Instant::now();
        let end = now + Duration::from_secs(120);
        assert!(!session.has_recent_password_fill(1, "app", now));
        session.record_fill_outcome(1, FillMode::Password, "app", now);
        session.invalidate_cache();
        session.record_fill_outcome(2, FillMode::Username, "other", end);
        assert!(session.has_recent_password_fill(1, "app", end));
        assert!(!session.has_recent_password_fill(1, "app", end + Duration::from_nanos(1)));
        assert!(!session.has_recent_password_fill(2, "app", now));
        assert!(!session.has_recent_password_fill(1, "other", now));
        session.record_fill_outcome(2, FillMode::Both, "other", end);
        assert!(session.has_recent_password_fill(2, "other", now));
        assert!(!session.has_recent_password_fill(1, "app", end));
        session.record_fill_outcome(2, FillMode::Totp, "other", end);
        assert!(session.last_password_fill.is_none());
        session.record_fill_outcome(1, FillMode::Password, "app", now);
        session
            .accept(Vault::create(&session.path, "Follow-Up-Test!2026").unwrap())
            .unwrap();
        assert!(session.last_password_fill.is_none());
        session.record_fill_outcome(1, FillMode::Both, "app", now);
        session.lock();
        assert!(session.last_password_fill.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csv_duplicates_are_skipped_and_one_encrypted_backup_precedes_commit() {
        let root = std::env::temp_dir().join(unique_name("csv-import-test"));
        let mut session = Session::new(root.clone()).unwrap();
        let master = "Session-CSV-Only!2026";
        session
            .accept(Vault::create(&session.path, master).unwrap())
            .unwrap();
        let record = |title: &str| Credential {
            title: title.into(),
            username: "demo".into(),
            password: "synthetic".to_owned().into(),
            ..Default::default()
        };
        session
            .vault
            .as_mut()
            .unwrap()
            .save(&record("Existing"))
            .unwrap();
        let csv = crate::csv_import::Import {
            records: vec![
                record(" existing ").into(),
                record("New").into(),
                record("new").into(),
            ],
            ..Default::default()
        };
        let preview = session.vault.as_ref().unwrap().preview_import(csv).unwrap();
        assert_eq!((preview.records.len(), preview.duplicates), (1, 2));
        assert!(!root.join("backups").exists());
        assert_eq!(session.import_credentials(preview).unwrap(), 1);
        let duplicate = crate::csv_import::Import {
            records: vec![record("New").into()],
            ..Default::default()
        };
        assert_eq!(session.import_credentials(duplicate).unwrap(), 0);
        // Existing account without TOTP is never overwritten by duplicate CSV row with TOTP,
        // and invalid_totp reflects only retained non-duplicate records.
        let valid_totp = crate::totp::TotpConfig::parse("JBSWY3DPEHPK3PXP").unwrap();
        let with_totp = crate::csv_import::Import {
            records: vec![
                crate::csv_import::ImportRecord {
                    credential: record("Existing"),
                    totp: Some(valid_totp.clone_config()),
                    invalid_totp: false,
                },
                crate::csv_import::ImportRecord {
                    credential: record("TwoFa"),
                    totp: Some(valid_totp.clone_config()),
                    invalid_totp: false,
                },
                crate::csv_import::ImportRecord {
                    credential: record("TwoFa"),
                    totp: None,
                    invalid_totp: true,
                },
                crate::csv_import::ImportRecord {
                    credential: record("SteamOnly"),
                    totp: None,
                    invalid_totp: true,
                },
            ],
            invalid_totp: 2,
            ..Default::default()
        };
        let preview2 = session
            .vault
            .as_ref()
            .unwrap()
            .preview_import(with_totp)
            .unwrap();
        assert_eq!(
            (
                preview2.records.len(),
                preview2.duplicates,
                preview2.invalid_totp
            ),
            (2, 2, 1)
        );
        let cancel = AtomicBool::new(false);
        let (imported, invalid_totp, _) = Session::import_with_vault(
            &root,
            session.vault.as_mut().unwrap(),
            preview2,
            &cancel,
        )
        .unwrap();
        assert_eq!((imported, invalid_totp), (2, 1));
        let listed = session.vault.as_ref().unwrap().list().unwrap();
        let existing_row = listed.iter().find(|r| r.title == "Existing").unwrap();
        assert!(existing_row.totp_digits.is_none());
        let twofa_row = listed.iter().find(|r| r.title == "TwoFa").unwrap();
        assert_eq!(twofa_row.totp_digits, Some(6));
        let steam_row = listed.iter().find(|r| r.title == "SteamOnly").unwrap();
        assert!(steam_row.totp_digits.is_none());
        let backups = fs::read_dir(root.join("backups"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(backups.len(), 2);
        let mut backup_paths: Vec<_> = backups.into_iter().map(|e| e.path()).collect();
        backup_paths.sort();
        let backup = Vault::open(&backup_paths[0], master).unwrap();
        assert_eq!(backup.list().unwrap().len(), 1);
        drop(backup);
        assert_eq!(session.vault.as_ref().unwrap().list().unwrap().len(), 4);
        session.lock();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_restores_a_copy_and_remembers_only_accepted_vaults() {
        let root = std::env::temp_dir().join(unique_name("profile-test"));
        let mut session = Session::new(root.clone()).unwrap();
        let original = session.path.clone();
        let master = "Session-Test-Only!2026";
        session
            .accept(Vault::create(&original, master).unwrap())
            .unwrap();
        session
            .vault
            .as_mut()
            .unwrap()
            .save(&Credential {
                title: "before".into(),
                ..Default::default()
            })
            .unwrap();
        fs::create_dir_all(root.join("backups")).unwrap();
        let unmanaged = root.join("backups/auto-0.db");
        fs::write(&unmanaged, b"external user file").unwrap();
        for _ in 0..12 {
            session.backup_before_change().unwrap();
        }
        assert!(unmanaged.exists());
        assert_eq!(
            crate::maintenance::local_backups(&root, &original)
                .unwrap()
                .len(),
            10
        );
        let backup = crate::maintenance::local_backups(&root, &original)
            .unwrap()
            .pop()
            .unwrap();
        session
            .vault
            .as_mut()
            .unwrap()
            .save(&Credential {
                title: "after".into(),
                ..Default::default()
            })
            .unwrap();
        session.restore_copy(&backup).unwrap();
        assert!(session.vault.is_none());
        assert_eq!(Session::new(root.clone()).unwrap().path, original);
        let restored = session.path.clone();
        let vault = Vault::open(&restored, master).unwrap();
        assert_eq!(vault.list().unwrap().len(), 1);
        session.accept(vault).unwrap();
        fs::write(
            root.join("last-vault.txt"),
            format!("{}\r\n", restored.display()),
        )
        .unwrap();
        assert_eq!(Session::new(root.clone()).unwrap().path, restored);
        assert_eq!(
            crate::maintenance::inactive_vault_count(&root, &restored),
            1
        );
        assert_eq!(
            Vault::open(&original, master)
                .unwrap()
                .list()
                .unwrap()
                .len(),
            2
        );
        session.lock();
        assert!(session.vault.is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
