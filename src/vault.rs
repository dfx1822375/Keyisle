//! Local SQLCipher storage. No UI strings or Windows paths belong in this module.
use crate::totp::TotpConfig;
use rusqlite::{Connection, OpenFlags, params};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    time::Duration,
};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, String>;
pub const MAX_PINS: usize = 5;
pub const MASTER_REJECTED: &str = "主密码不正确，或无法解密密码库。";
const APP_ID: i32 = 0x504D4752;

#[derive(Default)]
pub struct Credential {
    pub id: i64,
    pub title: String,
    pub username: String,
    pub password: Zeroizing<String>,
    pub category: String,
    pub tags: String,
    pub url: String,
    pub notes: String,
    pub sensitive: bool,
}

pub enum TotpChange {
    Keep,
    Set(TotpConfig),
    Clear,
}

#[derive(Clone)]
pub struct Summary {
    pub id: i64,
    pub title: String,
    pub username: String,
    pub category: String,
    pub tags: String,
    pub sensitive: bool,
    pub url: String,
    pub last_used: i64,
    pub pinned: bool,
    pub has_password: bool,
    pub totp_digits: Option<u8>,
    pub totp_period: Option<u32>,
}

impl Summary {
    pub const fn has_totp(&self) -> bool {
        self.totp_digits.is_some()
    }
}

#[derive(Clone)]
pub struct PreparedSummary {
    title: crate::search::PreparedField,
    username: crate::search::PreparedField,
    tags: crate::search::PreparedField,
    category: crate::search::PreparedField,
    url: crate::search::PreparedField,
    pub tag_list: Vec<String>,
}

impl PreparedSummary {
    pub fn from_summary(summary: &Summary) -> Self {
        let tag_list = summary
            .tags
            .split([',', '，', ';', '；'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        Self {
            title: crate::search::PreparedField::new(&summary.title),
            username: crate::search::PreparedField::new(&summary.username),
            tags: crate::search::PreparedField::new(&summary.tags),
            category: crate::search::PreparedField::new(&summary.category),
            url: crate::search::PreparedField::new(&summary.url),
            tag_list,
        }
    }

    pub fn rank(&self, summary: &Summary, query: &str, category: &str, tag: &str) -> Option<i32> {
        self.rank_tokens(summary, &crate::search::query_tokens(query)?, category, tag)
    }

    pub fn rank_tokens(
        &self,
        summary: &Summary,
        tokens: &[String],
        category: &str,
        tag: &str,
    ) -> Option<i32> {
        if !category.is_empty() && summary.category != category {
            return None;
        }
        if !tag.is_empty() && !self.tag_list.iter().any(|item| item == tag) {
            return None;
        }
        crate::search::score_tokens(
            tokens,
            &[
                (&self.title, 120),
                (&self.username, 100),
                (&self.tags, 110),
                (&self.category, 80),
                (&self.url, 60),
            ],
        )
    }
}

impl Summary {
    pub fn matches(&self, query: &str, category: &str, tag: &str) -> bool {
        self.rank(query, category, tag).is_some()
    }
    pub fn rank(&self, query: &str, category: &str, tag: &str) -> Option<i32> {
        let tags: Vec<_> = self
            .tags
            .split([',', '，', ';', '；'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !category.is_empty() && self.category != category {
            return None;
        }
        if !tag.is_empty() && !tags.contains(&tag) {
            return None;
        }
        self.score(query)
    }
    pub fn score(&self, query: &str) -> Option<i32> {
        crate::search::score(
            query,
            &[
                (&self.title, 120),
                (&self.username, 100),
                (&self.tags, 110),
                (&self.category, 80),
                (&self.url, 60),
            ],
        )
    }
}

pub struct Vault {
    conn: Connection,
    path: PathBuf,
}

fn db<T>(value: rusqlite::Result<T>) -> Result<T> {
    value.map_err(|_| "密码库操作失败；请检查主密码、文件完整性和磁盘权限。".into())
}

fn parse_optional_digits(value: Option<i64>) -> Result<Option<u8>> {
    match value {
        None => Ok(None),
        Some(6) => Ok(Some(6)),
        Some(8) => Ok(Some(8)),
        Some(_) => Err("密码库中的两步验证位数配置已损坏。".into()),
    }
}

fn check_foreign_keys(conn: &Connection) -> Result<()> {
    let mut stmt = db(conn.prepare("PRAGMA foreign_key_check"))?;
    let mut rows = db(stmt.query([]))?;
    if db(rows.next())?.is_some() {
        return Err("密码库外键完整性检查失败，可能存在损坏或孤儿记录。".into());
    }
    Ok(())
}

fn verify_totp_table_schema(conn: &Connection, require_present: bool) -> Result<()> {
    let mut stmt = db(conn.prepare("PRAGMA table_info(credential_totp)"))?;
    let rows = db(stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(5)?,
        ))
    }))?;
    let cols: Vec<(String, String, i64, i64)> = db(rows.collect())?;
    if cols.is_empty() && !require_present {
        return Ok(());
    }
    let expected = [
        ("credential_id", "INTEGER", false, true),
        ("secret", "TEXT", true, false),
        ("algorithm", "TEXT", true, false),
        ("digits", "INTEGER", true, false),
        ("period", "INTEGER", true, false),
    ];
    let columns_ok = cols.len() == expected.len()
        && cols.iter().zip(expected).all(
            |((name, col_type, notnull, pk), (want_name, want_type, want_notnull, want_pk))| {
                name.eq_ignore_ascii_case(want_name)
                    && col_type.eq_ignore_ascii_case(want_type)
                    && (!want_notnull || *notnull != 0)
                    && (*pk != 0) == want_pk
            },
        );
    if !columns_ok {
        return Err("密码库两步验证附表结构异常，请先备份再排查。".into());
    }
    let mut fk_stmt = db(conn.prepare("PRAGMA foreign_key_list(credential_totp)"))?;
    let fk_rows = db(fk_stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(6)?,
        ))
    }))?;
    let fks: Vec<(String, String, String, String)> = db(fk_rows.collect())?;
    let has_cascade_fk = fks.iter().any(|(table, from, to, on_delete)| {
        table.eq_ignore_ascii_case("credentials")
            && from.eq_ignore_ascii_case("credential_id")
            && to.eq_ignore_ascii_case("id")
            && on_delete.eq_ignore_ascii_case("CASCADE")
    });
    if !has_cascade_fk {
        return Err("密码库两步验证附表缺少级联外键约束，请先备份再排查。".into());
    }
    Ok(())
}

fn ensure_no_orphan_totp_for_new_id(tx: &rusqlite::Transaction<'_>, id: i64) -> Result<()> {
    let mut stmt = db(tx.prepare("SELECT 1 FROM credential_totp WHERE credential_id=?1 LIMIT 1"))?;
    let mut rows = db(stmt.query([id]))?;
    if db(rows.next())?.is_some() {
        return Err("密码库两步验证附表存在异常残留记录，已取消保存。".into());
    }
    Ok(())
}

fn upsert_totp_row(tx: &rusqlite::Transaction<'_>, id: i64, cfg: &TotpConfig) -> Result<()> {
    db(tx.execute(
        "INSERT INTO credential_totp(credential_id,secret,algorithm,digits,period) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(credential_id) DO UPDATE SET secret=excluded.secret,algorithm=excluded.algorithm,digits=excluded.digits,period=excluded.period",
        params![
            id,
            cfg.secret_normalized(),
            cfg.algorithm().as_str(),
            i64::from(cfg.digits()),
            i64::from(cfg.period()),
        ],
    ))?;
    Ok(())
}

const INSERT_CREDENTIAL: &str = "INSERT INTO credentials(title,username,password,category,tags,url,notes,sensitive) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)";

fn insert_values(record: &Credential) -> [&dyn rusqlite::ToSql; 8] {
    [
        &record.title,
        &record.username,
        &*record.password,
        &record.category,
        &record.tags,
        &record.url,
        &record.notes,
        &record.sensitive,
    ]
}

fn validate_record(record: &Credential) -> Result<()> {
    if record.title.trim().is_empty() {
        return Err("名称不能为空。".into());
    }
    if [
        &record.title,
        &record.username,
        &record.password,
        &record.category,
        &record.tags,
        &record.url,
        &record.notes,
    ]
    .iter()
    .any(|s| s.len() > 65536 || s.contains('\0'))
    {
        return Err("字段过长或包含空字符。".into());
    }
    Ok(())
}

fn import_host(url: &str) -> Option<String> {
    crate::search::web_host(url).map(|host| host.to_lowercase().trim_start_matches("www.").to_owned())
}

#[derive(Default)]
struct ImportKeyBucket {
    has_unscoped: bool,
    hosts: HashSet<String>,
}

/// Retain every existing vault record first so dedup never depends on DB row order.
#[derive(Default)]
struct ImportKeys(HashMap<(String, String), ImportKeyBucket>);

impl ImportKeys {
    fn load(conn: &Connection) -> Result<Self> {
        let mut query = db(conn.prepare("SELECT title,username,url FROM credentials"))?;
        let rows = db(query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        }))?;
        let mut keys = Self::default();
        for row in rows {
            let (title, user, url) = db(row)?;
            keys.record_existing(&title, &user, &url);
        }
        Ok(keys)
    }

    fn record_existing(&mut self, title: &str, user: &str, url: &str) {
        let bucket = self
            .0
            .entry((title.trim().to_lowercase(), user.trim().to_lowercase()))
            .or_default();
        match import_host(url) {
            Some(host) => {
                bucket.hosts.insert(host);
            }
            None => bucket.has_unscoped = true,
        }
    }

    /// Returns false when the candidate matches an existing or previously accepted entry.
    fn insert(&mut self, title: &str, user: &str, url: &str) -> bool {
        let host = import_host(url);
        let bucket = self
            .0
            .entry((title.trim().to_lowercase(), user.trim().to_lowercase()))
            .or_default();
        let duplicate = match &host {
            None => bucket.has_unscoped || !bucket.hosts.is_empty(),
            Some(h) => bucket.has_unscoped || bucket.hosts.contains(h),
        };
        if duplicate {
            return false;
        }
        match host {
            Some(h) => {
                bucket.hosts.insert(h);
            }
            None => bucket.has_unscoped = true,
        }
        true
    }
}

impl Vault {
    fn connect(path: &Path, master: &str, create: bool, read_only: bool) -> Result<Self> {
        if master.is_empty() || master.len() > 4096 || master.contains('\0') {
            return Err("主密码为空、过长或含有空字符。".into());
        }
        let flags = (if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        }) | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = db(Connection::open_with_flags(path, flags))?;
        let version: String = db(conn.query_row("PRAGMA cipher_version", [], |r| r.get(0)))?;
        if version.is_empty() {
            return Err("当前构建未启用 SQLCipher，拒绝打开密码库。".into());
        }
        // Use the codec API so the master password never becomes part of SQL text.
        let key_len = i32::try_from(master.len()).map_err(|_| "主密码过长。")?;
        let rc =
            unsafe { rusqlite::ffi::sqlite3_key(conn.handle(), master.as_ptr().cast(), key_len) };
        if rc != rusqlite::ffi::SQLITE_OK {
            return Err("无法设置密码库密钥。".into());
        }
        db(conn.execute_batch(
            "PRAGMA cipher_memory_security=ON; PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;",
        ))?;
        let fk_enabled: i64 = db(conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)))?;
        if fk_enabled != 1 {
            return Err("无法启用密码库外键保护。".into());
        }
        db(conn.busy_timeout(Duration::from_secs(2)))?;
        // Reading schema authenticates the password before any persistent settings change.
        let schema_probe = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        });
        if !create
            && matches!(&schema_probe, Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::NotADatabase)
        {
            return Err(MASTER_REJECTED.into());
        }
        db(schema_probe)?;
        if !create {
            let app_id: i32 = db(conn.query_row("PRAGMA application_id", [], |r| r.get(0)))?;
            let schema: i32 = db(conn.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
            if app_id != APP_ID || !(schema == 2 || schema == 1) {
                return Err("不是受支持的密码库版本，未进行修改。".into());
            }
        }
        if !read_only {
            let journal: String =
                db(conn.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0)))?;
            if !journal.eq_ignore_ascii_case("delete") {
                return Err("无法设置密码库日志模式。".into());
            }
            db(conn.execute_batch("PRAGMA synchronous=FULL;"))?;
        }
        Ok(Self {
            conn,
            path: path.to_owned(),
        })
    }

    pub fn create(path: &Path, master: &str) -> Result<Self> {
        if master.chars().count() < 10 {
            return Err("主密码至少需要 10 个字符。".into());
        }
        // Reserve without truncation: an existing vault must never be overwritten.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| "无法创建密码库：文件已存在或目录不可写。")?;
        drop(file);
        let result = (|| {
            let vault = Self::connect(path, master, true, false)?;
            db(vault.conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; PRAGMA application_id={APP_ID}; PRAGMA user_version=2;
                CREATE TABLE credentials (
                    id INTEGER PRIMARY KEY, title TEXT NOT NULL, username TEXT NOT NULL,
                    password TEXT NOT NULL, category TEXT NOT NULL, tags TEXT NOT NULL,
                    url TEXT NOT NULL, notes TEXT NOT NULL, sensitive INTEGER NOT NULL DEFAULT 0 CHECK(sensitive IN (0,1)));
                COMMIT;"
            )))?;
            vault.ensure_usage()?;
            Ok(vault)
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    pub fn open(path: &Path, master: &str) -> Result<Self> {
        let mut vault = Self::connect(path, master, false, false)?;
        let version: i32 = db(vault
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0)))?;
        if version == 1 {
            let backup = path.with_extension(format!(
                "pre-v04-{}.db",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            vault.backup(&backup)?;
            db(vault.conn.execute_batch("BEGIN IMMEDIATE; ALTER TABLE credentials ADD COLUMN sensitive INTEGER NOT NULL DEFAULT 0 CHECK(sensitive IN (0,1)); PRAGMA user_version=2; COMMIT;"))?;
        }
        vault.ensure_usage()?;
        Ok(vault)
    }

    fn ensure_usage(&self) -> Result<()> {
        db(self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS usage (credential_id INTEGER PRIMARY KEY REFERENCES credentials(id) ON DELETE CASCADE, last_used INTEGER NOT NULL CHECK(last_used >= 0));
             CREATE TABLE IF NOT EXISTS application_usage (application TEXT NOT NULL, credential_id INTEGER NOT NULL REFERENCES credentials(id) ON DELETE CASCADE, last_used INTEGER NOT NULL CHECK(last_used >= 0), PRIMARY KEY(application,credential_id));
             CREATE TABLE IF NOT EXISTS credential_pins (credential_id INTEGER PRIMARY KEY REFERENCES credentials(id) ON DELETE CASCADE);
             CREATE TABLE IF NOT EXISTS credential_totp (
                 credential_id INTEGER PRIMARY KEY REFERENCES credentials(id) ON DELETE CASCADE,
                 secret TEXT NOT NULL,
                 algorithm TEXT NOT NULL DEFAULT 'SHA1' CHECK(algorithm IN ('SHA1','SHA256','SHA512')),
                 digits INTEGER NOT NULL DEFAULT 6 CHECK(digits IN (6,8)),
                 period INTEGER NOT NULL DEFAULT 30 CHECK(period BETWEEN 15 AND 120)
             );",
        ))?;
        verify_totp_table_schema(&self.conn, true)?;
        check_foreign_keys(&self.conn)
    }

    pub fn record_used(&mut self, id: i64) -> Result<()> {
        self.record_used_in_application(id, "")
    }

    pub fn recent_for_application(&self, application: &str) -> Result<HashMap<i64, i64>> {
        if application.is_empty() {
            return Ok(HashMap::new());
        }
        let mut statement = db(self.conn.prepare(
            "SELECT credential_id,last_used FROM application_usage WHERE application=?1",
        ))?;
        let rows = db(statement.query_map([application], |row| Ok((row.get(0)?, row.get(1)?))))?;
        db(rows.collect())
    }

    pub fn record_used_in_application(&mut self, id: i64, application: &str) -> Result<()> {
        if application.len() > 1024 || application.contains('\0') {
            return Err("应用标识无效。".into());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            .min(i64::MAX as u128 - 1) as i64;
        let transaction = db(self.conn.transaction())?;
        db(transaction.execute("INSERT INTO usage(credential_id,last_used) VALUES(?1,max(?2,coalesce((SELECT max(last_used) FROM usage),0)+1)) ON CONFLICT(credential_id) DO UPDATE SET last_used=excluded.last_used", params![id,now]))?;
        if !application.is_empty() {
            db(transaction.execute("INSERT INTO application_usage(application,credential_id,last_used) SELECT ?1,credential_id,last_used FROM usage WHERE credential_id=?2 ON CONFLICT(application,credential_id) DO UPDATE SET last_used=excluded.last_used", params![application,id]))?;
        }
        db(transaction.commit())
    }

    pub fn verify_master(path: &Path, master: &str) -> Result<()> {
        Self::connect(path, master, false, true)?.check()
    }

    pub(crate) fn rekey_copy(
        source: &Path,
        destination: &Path,
        old: &str,
        new: &str,
    ) -> Result<()> {
        if new.is_empty() || new.len() > 4096 || new.contains('\0') {
            return Err("新主密码为空、过长或含有空字符。".into());
        }
        let key_len = i32::try_from(new.len()).map_err(|_| "新主密码过长。")?;
        let mut original = Self::connect(source, old, false, false)?;
        original.backup(destination)?;
        drop(original);
        let copy = Self::connect(destination, old, false, false)?;
        // The codec API keeps both passphrases out of SQL text and preserves old schemas.
        let rc = unsafe {
            rusqlite::ffi::sqlite3_rekey(copy.conn.handle(), new.as_ptr().cast(), key_len)
        };
        if rc != rusqlite::ffi::SQLITE_OK {
            return Err("备份重新加密失败，原文件未被替换。".into());
        }
        copy.check()?;
        drop(copy);
        Self::verify_master(destination, new)?;
        OpenOptions::new()
            .write(true)
            .open(destination)
            .and_then(|file| file.sync_all())
            .map_err(|_| "无法同步重新加密的文件。".to_string())
    }

    pub fn is_sensitive(&self, id: i64) -> Result<bool> {
        db(self
            .conn
            .query_row("SELECT sensitive FROM credentials WHERE id=?1", [id], |r| {
                r.get(0)
            }))
    }

    pub fn title(&self, id: i64) -> Result<String> {
        db(self
            .conn
            .query_row("SELECT title FROM credentials WHERE id=?1", [id], |r| {
                r.get(0)
            }))
    }

    pub fn engine_info(&self) -> Result<String> {
        let version: String = db(self
            .conn
            .query_row("PRAGMA cipher_version", [], |r| r.get(0)))?;
        let provider: String = db(self
            .conn
            .query_row("PRAGMA cipher_provider", [], |r| r.get(0)))?;
        let temp: i32 = db(self.conn.query_row("PRAGMA temp_store", [], |r| r.get(0)))?;
        let kdf: String = db(self.conn.query_row("PRAGMA kdf_iter", [], |r| r.get(0)))?;
        if temp != 2 {
            return Err("未启用内存临时存储。".into());
        }
        Ok(format!(
            "SQLCipher={version}, provider={provider}, temp_store=MEMORY, kdf_iter={kdf}"
        ))
    }

    pub fn list(&self) -> Result<Vec<Summary>> {
        let mut statement = db(self.conn.prepare(
            "SELECT c.id,c.title,c.username,c.category,c.tags,c.sensitive,c.url,coalesce(u.last_used,0),p.credential_id IS NOT NULL,t.digits,c.password <> '',t.period FROM credentials c LEFT JOIN usage u ON u.credential_id=c.id LEFT JOIN credential_pins p ON p.credential_id=c.id LEFT JOIN credential_totp t ON t.credential_id=c.id ORDER BY c.title,c.id",
        ))?;
        let raw_rows = db(statement.query_map([], |r| {
            Ok((
                Summary {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    username: r.get(2)?,
                    category: r.get(3)?,
                    tags: r.get(4)?,
                    sensitive: r.get(5)?,
                    url: r.get(6)?,
                    last_used: r.get(7)?,
                    pinned: r.get(8)?,
                    has_password: r.get(10)?,
                    totp_digits: None,
                    totp_period: r.get(11)?,
                },
                r.get::<_, Option<i64>>(9)?,
            ))
        }))?;
        let mut out = Vec::new();
        for item in raw_rows {
            let (mut summary, raw_digits) = db(item)?;
            summary.totp_digits = parse_optional_digits(raw_digits)?;
            out.push(summary);
        }
        Ok(out)
    }

    pub fn get(&self, id: i64) -> Result<Credential> {
        db(self.conn.query_row("SELECT id,title,username,password,category,tags,url,notes,sensitive FROM credentials WHERE id=?1", [id], |r| Ok(Credential {
            id: r.get(0)?, title: r.get(1)?, username: r.get(2)?, password: Zeroizing::new(r.get(3)?),
            category: r.get(4)?, tags: r.get(5)?, url: r.get(6)?, notes: r.get(7)?, sensitive: r.get(8)?,
        })))
    }

    pub fn details(&self, id: i64) -> Result<(Credential, bool, Option<u8>, Option<u32>)> {
        let (record, has_password, raw_digits, period) = db(self.conn.query_row(
            "SELECT c.id,c.title,c.username,c.category,c.tags,c.url,c.notes,c.sensitive,c.password<>'',t.digits,t.period FROM credentials c LEFT JOIN credential_totp t ON t.credential_id=c.id WHERE c.id=?1",
            [id],
            |r| {
                Ok((
                    Credential {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        username: r.get(2)?,
                        category: r.get(3)?,
                        tags: r.get(4)?,
                        url: r.get(5)?,
                        notes: r.get(6)?,
                        sensitive: r.get(7)?,
                        ..Credential::default()
                    },
                    r.get::<_, bool>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<u32>>(10)?,
                ))
            },
        ))?;
        Ok((record, has_password, parse_optional_digits(raw_digits)?, period))
    }

    pub fn totp_digits(&self, id: i64) -> Result<Option<u8>> {
        let raw = match self.conn.query_row(
            "SELECT digits FROM credential_totp WHERE credential_id=?1",
            [id],
            |r| r.get::<_, i64>(0),
        ) {
            Ok(digits) => Some(digits),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => return db(Err(error)),
        };
        parse_optional_digits(raw)
    }

    pub fn totp(&self, id: i64) -> Result<Option<TotpConfig>> {
        let row = match self.conn.query_row(
            "SELECT secret,algorithm,digits,period FROM credential_totp WHERE credential_id=?1",
            [id],
            |r| {
                Ok((
                    Zeroizing::new(r.get::<_, String>(0)?),
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        ) {
            Ok(row) => row,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(error) => return db(Err(error)),
        };
        TotpConfig::from_stored(row.0.as_str(), &row.1, row.2, row.3).map(Some)
    }

    pub fn password(&self, id: i64) -> Result<Zeroizing<String>> {
        db(self.conn.query_row(
            "SELECT password FROM credentials WHERE id=?1",
            [id],
            |row| row.get::<_, String>(0).map(Zeroizing::new),
        ))
    }

    pub fn preview_import(
        &self,
        mut import: crate::csv_import::Import,
    ) -> Result<crate::csv_import::Import> {
        let mut keys = ImportKeys::load(&self.conn)?;
        import.records.retain(|item| {
            let unique = keys.insert(
                &item.credential.title,
                &item.credential.username,
                &item.credential.url,
            );
            import.duplicates += usize::from(!unique);
            unique
        });
        import.invalid_totp = import.records.iter().filter(|r| r.invalid_totp).count();
        Ok(import)
    }

    pub fn import_many_records(
        &mut self,
        records: &[crate::csv_import::ImportRecord],
    ) -> Result<(usize, usize)> {
        let tx = db(self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
        let mut keys = ImportKeys::load(&tx)?;
        let mut count = 0;
        let mut invalid_totp = 0;
        for item in records {
            validate_record(&item.credential)?;
            if keys.insert(
                &item.credential.title,
                &item.credential.username,
                &item.credential.url,
            ) {
                db(tx.execute(INSERT_CREDENTIAL, insert_values(&item.credential)))?;
                let id = tx.last_insert_rowid();
                ensure_no_orphan_totp_for_new_id(&tx, id)?;
                if let Some(cfg) = item.totp.as_ref() {
                    upsert_totp_row(&tx, id, cfg)?;
                }
                if item.invalid_totp {
                    invalid_totp += 1;
                }
                count += 1;
            }
        }
        db(tx.commit())?;
        Ok((count, invalid_totp))
    }

    pub fn import_many(&mut self, records: &[Credential]) -> Result<usize> {
        let tx = db(self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
        let mut keys = ImportKeys::load(&tx)?;
        let mut count = 0;
        for record in records {
            validate_record(record)?;
            if keys.insert(&record.title, &record.username, &record.url) {
                db(tx.execute(INSERT_CREDENTIAL, insert_values(record)))?;
                let id = tx.last_insert_rowid();
                ensure_no_orphan_totp_for_new_id(&tx, id)?;
                count += 1;
            }
        }
        db(tx.commit())?;
        Ok(count)
    }

    pub fn toggle_pin(&mut self, id: i64) -> Result<bool> {
        let tx = db(self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
        let pinned =
            db(tx.execute("DELETE FROM credential_pins WHERE credential_id=?1", [id]))? == 0;
        if pinned {
            let count: i64 =
                db(tx.query_row("SELECT count(*) FROM credential_pins", [], |row| row.get(0)))?;
            if count >= MAX_PINS as i64 {
                return Err(format!("最多置顶 {MAX_PINS} 个账号，请先取消一个置顶。"));
            }
            db(tx.execute(
                "INSERT INTO credential_pins(credential_id) VALUES(?1)",
                [id],
            ))?;
        }
        db(tx.commit())?;
        Ok(pinned)
    }

    pub fn save(&mut self, record: &Credential) -> Result<i64> {
        self.save_with_totp(record, &TotpChange::Keep)
    }

    pub fn save_with_totp(&mut self, record: &Credential, totp: &TotpChange) -> Result<i64> {
        validate_record(record)?;
        let tx = db(self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
        let values = params![
            record.title,
            record.username,
            record.password.as_str(),
            record.category,
            record.tags,
            record.url,
            record.notes,
            record.sensitive,
            record.id
        ];
        let id = if record.id == 0 {
            db(tx.execute(INSERT_CREDENTIAL, insert_values(record)))?;
            let id = tx.last_insert_rowid();
            ensure_no_orphan_totp_for_new_id(&tx, id)?;
            id
        } else {
            let changed = db(tx.execute("UPDATE credentials SET title=?1,username=?2,password=?3,category=?4,tags=?5,url=?6,notes=?7,sensitive=?8 WHERE id=?9", values))?;
            if changed != 1 {
                return Err("账号已不存在，请刷新后重试。".into());
            }
            record.id
        };
        match totp {
            TotpChange::Keep => {}
            TotpChange::Set(cfg) => upsert_totp_row(&tx, id, cfg)?,
            TotpChange::Clear => {
                db(tx.execute("DELETE FROM credential_totp WHERE credential_id=?1", [id]))?;
            }
        }
        db(tx.commit())?;
        Ok(id)
    }

    pub fn delete(&mut self, id: i64) -> Result<()> {
        self.delete_many(&[id])
    }

    pub fn delete_many(&mut self, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Err("请先选择要删除的账号。".into());
        }
        let tx = db(self.conn.transaction())?;
        {
            let mut delete = db(tx.prepare("DELETE FROM credentials WHERE id=?1"))?;
            for id in ids {
                if db(delete.execute([id]))? != 1 {
                    return Err("账号已不存在，请刷新后重试。".into());
                }
            }
        }
        db(tx.commit())
    }

    pub fn check(&self) -> Result<()> {
        let mut stmt = db(self.conn.prepare("PRAGMA cipher_integrity_check"))?;
        let mut rows = db(stmt.query([]))?;
        if db(rows.next())?.is_some() {
            return Err("密码库加密完整性检查失败。".into());
        }
        let check: String = db(self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0)))?;
        if check != "ok" {
            return Err("密码库结构完整性检查失败。".into());
        }
        verify_totp_table_schema(&self.conn, false)?;
        check_foreign_keys(&self.conn)?;
        Ok(())
    }

    pub fn backup(&mut self, destination: &Path) -> Result<()> {
        self.check()?;
        // DELETE journal mode + a writer reservation gives a committed encrypted snapshot.
        let tx = db(self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
        let mut source = fs::File::open(&self.path).map_err(|_| "无法读取密码库。")?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|_| "无法创建备份；请选择不存在的新文件。")?;
        let result = std::io::copy(&mut source, &mut output).and_then(|_| output.sync_all());
        if result.is_err() {
            drop(output);
            let _ = fs::remove_file(destination);
            return Err("备份失败，可能磁盘空间不足。".into());
        }
        db(tx.commit())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn import_keys_ignore_username_case_keep_distinct_sites_and_ignore_existing_order() {
        let mut keys = super::ImportKeys::default();
        assert!(keys.insert("Admin", "root", "https://a.example"));
        assert!(!keys.insert("admin", "ROOT", "a.example/login"));
        assert!(keys.insert("Admin", "root", "https://b.example"));
        assert!(!keys.insert("Admin", "root", ""));
        assert!(keys.insert("Mail", "Alice@Example.com", ""));
        assert!(!keys.insert("mail", "alice@example.com", "https://mail.example"));

        let mut order_a = super::ImportKeys::default();
        order_a.record_existing("Admin", "root", "https://a.example");
        order_a.record_existing("Admin", "root", "");
        let mut order_b = super::ImportKeys::default();
        order_b.record_existing("Admin", "root", "");
        order_b.record_existing("Admin", "root", "https://a.example");
        assert_eq!(
            order_a.insert("Admin", "root", "https://b.example"),
            order_b.insert("Admin", "root", "https://b.example")
        );
        assert!(!order_a.insert("Admin", "root", "https://b.example"));
    }

    #[test]
    fn pins_persist_and_batch_insert_rolls_back_on_validation_error() {
        let root = std::env::temp_dir().join(format!("pins-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("vault.db");
        let master = "Pin-Test-Only!2026";
        let mut vault = super::Vault::create(&path, master).unwrap();
        let entry = |title: String| super::Credential {
            title,
            ..Default::default()
        };
        assert!(
            vault
                .import_many(&[entry("Would import".into()), entry("".into())])
                .is_err()
        );
        assert!(vault.list().unwrap().is_empty());
        let ids: Vec<_> = (0..6)
            .map(|i| vault.save(&entry(i.to_string())).unwrap())
            .collect();
        for id in &ids[..super::MAX_PINS] {
            assert!(vault.toggle_pin(*id).unwrap());
        }
        assert!(vault.toggle_pin(ids[5]).is_err());
        drop(vault);
        let mut vault = super::Vault::open(&path, master).unwrap();
        assert_eq!(
            vault
                .list()
                .unwrap()
                .iter()
                .filter(|record| record.pinned)
                .count(),
            super::MAX_PINS
        );
        assert!(!vault.toggle_pin(ids[1]).unwrap());
        assert!(vault.toggle_pin(ids[5]).unwrap());
        vault.delete(ids[0]).unwrap();
        assert!(vault.toggle_pin(ids[1]).unwrap());
        drop(vault);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn batch_delete_rolls_back_when_an_id_is_missing() {
        let root = std::env::temp_dir().join(format!("batch-delete-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut vault = super::Vault::create(&root.join("vault.db"), "Batch-Only!2026").unwrap();
        let first = vault
            .save(&super::Credential {
                title: "First".into(),
                ..Default::default()
            })
            .unwrap();
        let second = vault
            .save(&super::Credential {
                title: "Second".into(),
                sensitive: true,
                ..Default::default()
            })
            .unwrap();
        assert!(vault.delete_many(&[first, i64::MAX, second]).is_err());
        assert_eq!(vault.list().unwrap().len(), 2);
        assert!(vault.delete_many(&[first, first]).is_err());
        assert_eq!(vault.list().unwrap().len(), 2);
        vault.delete_many(&[first, second]).unwrap();
        assert!(vault.list().unwrap().is_empty());
        drop(vault);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn details_only_indicate_password_presence_and_rejection_is_distinct() {
        let root =
            std::env::temp_dir().join(format!("private-details-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("vault.db");
        let mut vault = super::Vault::create(&path, "Details-Test!2026").unwrap();
        let id = vault
            .save(&super::Credential {
                title: "Synthetic".into(),
                password: zeroize::Zeroizing::new("Hidden-Only!".into()),
                ..Default::default()
            })
            .unwrap();
        let (details, has_password, totp_digits, period) = vault.details(id).unwrap();
        assert_eq!(period, None);
        assert!(has_password && details.password.is_empty() && totp_digits.is_none());
        assert_eq!(vault.password(id).unwrap().as_str(), "Hidden-Only!");
        assert_eq!(
            super::Vault::verify_master(&path, "Wrong-Only!").unwrap_err(),
            super::MASTER_REJECTED
        );
        assert_ne!(
            super::Vault::verify_master(&root.join("missing.db"), "Wrong-Only!").unwrap_err(),
            super::MASTER_REJECTED
        );
        drop(vault);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn application_usage_is_scoped_persistent_and_cascades_on_delete() {
        let root =
            std::env::temp_dir().join(format!("application-usage-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("vault.db");
        let mut vault = super::Vault::create(&path, "Application-Only!2026").unwrap();
        let id = vault
            .save(&super::Credential {
                title: "VPN".into(),
                ..Default::default()
            })
            .unwrap();
        vault.record_used_in_application(id, "atrust.exe").unwrap();
        assert!(
            vault
                .recent_for_application("atrust.exe")
                .unwrap()
                .contains_key(&id)
        );
        assert!(
            vault
                .recent_for_application("chrome.exe")
                .unwrap()
                .is_empty()
        );
        assert!(vault.record_used_in_application(id, "bad\0name").is_err());
        assert!(
            vault
                .record_used_in_application(i64::MAX, "atrust.exe")
                .is_err()
        );
        drop(vault);
        let mut vault = super::Vault::open(&path, "Application-Only!2026").unwrap();
        assert!(
            vault
                .recent_for_application("atrust.exe")
                .unwrap()
                .contains_key(&id)
        );
        vault.delete(id).unwrap();
        assert!(
            vault
                .recent_for_application("atrust.exe")
                .unwrap()
                .is_empty()
        );
        drop(vault);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn usage_is_monotonic_encrypted_persistent_and_cascades_on_delete() {
        use super::*;
        let root = std::env::temp_dir().join(format!("usage-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("vault.db");
        let mut vault = Vault::create(&path, "Usage-Test-Only!2026").unwrap();
        let first = vault
            .save(&Credential {
                title: "邮箱".into(),
                ..Default::default()
            })
            .unwrap();
        let second = vault
            .save(&Credential {
                title: "aTrust".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(vault.list().unwrap().iter().all(|r| r.last_used == 0));
        vault.record_used(first).unwrap();
        let stamp = vault
            .list()
            .unwrap()
            .into_iter()
            .find(|r| r.id == first)
            .unwrap()
            .last_used;
        vault.record_used(second).unwrap();
        vault.record_used(first).unwrap();
        let rows = vault.list().unwrap();
        assert!(rows.iter().find(|r| r.id == first).unwrap().last_used > stamp);
        assert!(vault.record_used(i64::MAX).is_err());
        drop(vault);
        let mut vault = Vault::open(&path, "Usage-Test-Only!2026").unwrap();
        assert!(
            vault
                .list()
                .unwrap()
                .into_iter()
                .find(|r| r.id == second)
                .unwrap()
                .last_used
                > stamp
        );
        vault.delete(first).unwrap();
        assert_eq!(
            vault
                .conn
                .query_row("SELECT count(*) FROM usage", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            1
        );
        drop(vault);
        assert_ne!(&std::fs::read(&path).unwrap()[..16], b"SQLite format 3\0");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn summary_search_filters_without_loading_passwords() {
        let row = super::Summary {
            id: 1,
            title: "aTrust".into(),
            username: "demo".into(),
            category: "工作".into(),
            tags: "客户端， 测试; VPN".into(),
            sensitive: false,
            url: String::new(),
            last_used: 0,
            pinned: false,
            has_password: true,
            totp_digits: None,
            totp_period: None,
        };
        assert!(row.matches(" ATRUST 客户端 ", "工作", "VPN"));
        assert!(!row.matches("", "个人", ""));
        assert!(!row.matches("", "", "VP"));
        assert!(!row.matches("secret-password", "", ""));
    }
    #[test]
    fn legacy_upgrade_preserves_records_and_creates_backup() {
        use super::*;
        let path = std::env::temp_dir().join(format!(
            "legacy-vault-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let master = "Legacy-Test-Only!2026";
        let old = Vault::create(&path, master).unwrap();
        old.conn.execute_batch("ALTER TABLE credentials DROP COLUMN sensitive; PRAGMA user_version=1; INSERT INTO credentials(title,username,password,category,tags,url,notes) VALUES('legacy','user','secret','','','','');").unwrap();
        drop(old);
        let mut migrated = Vault::open(&path, master).unwrap();
        let row = migrated.list().unwrap().remove(0);
        assert!(!row.sensitive);
        let mut record = migrated.get(row.id).unwrap();
        assert_eq!(record.password.as_str(), "secret");
        record.sensitive = true;
        migrated.save(&record).unwrap();
        let backups: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(path.file_stem().unwrap().to_str().unwrap())
                    && p.extension().is_some_and(|e| e == "db")
                    && p != &path
            })
            .collect();
        assert_eq!(backups.len(), 1);
        let backup = Vault::connect(&backups[0], master, false, false).unwrap();
        let version: i32 = backup
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
        drop(backup);
        let changed = path.with_extension("rekey-test.db");
        Vault::rekey_copy(&backups[0], &changed, master, "New-Legacy-Master!2026").unwrap();
        let rekeyed = Vault::connect(&changed, "New-Legacy-Master!2026", false, true).unwrap();
        assert_eq!(
            rekeyed
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            1
        );
        drop(rekeyed);
        std::fs::remove_file(changed).unwrap();
        drop(migrated);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&backups[0]).unwrap();
    }
    #[test]
    fn list_distinguishes_password_and_totp_only_entries() {
        let path = std::env::temp_dir().join(format!("totp-summary-{}.db", std::process::id()));
        let mut vault = super::Vault::create(&path, "Totp-Summary-Test!2026").unwrap();
        let change =
            super::TotpChange::Set(crate::totp::TotpConfig::parse("GEZDGNBVGY3TQOJQ").unwrap());
        for (title, password) in [("Both", "test-password"), ("Totp only", "")] {
            vault
                .save_with_totp(
                    &super::Credential {
                        title: title.into(),
                        password: zeroize::Zeroizing::new(password.into()),
                        ..Default::default()
                    },
                    &change,
                )
                .unwrap();
        }
        // A metadata-only view makes any accidental secret SELECT fail at prepare time.
        vault.conn.execute_batch(
            "CREATE TEMP VIEW credential_totp AS
             SELECT credential_id,digits,period FROM main.credential_totp;"
        ).unwrap();
        let rows = vault.list().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.totp_period == Some(30)));
        assert_eq!(vault.details(rows[0].id).unwrap().3, Some(30));
        assert!(rows.iter().all(super::Summary::has_totp));
        assert!(rows[0].has_password);
        assert!(!rows[1].has_password);
        drop(vault);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn totp_three_state_storage_cascade_integrity_and_atomic_rollback() {
        let root = std::env::temp_dir().join(format!("totp-vault-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("vault.db");
        let backup_path = root.join("backup.db");
        let rekey_path = root.join("rekey.db");
        let master = "Totp-Vault-Test!2026";
        let mut vault = super::Vault::create(&path, master).unwrap();

        // 1. Create with non-default SHA512 / 8 / 60 TOTP.
        let cfg = crate::totp::TotpConfig::parse(
            "otpauth://totp/GitHub:alice?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&algorithm=SHA512&digits=8&period=60",
        )
        .unwrap();
        let id = vault
            .save_with_totp(
                &super::Credential {
                    title: "GitHub".into(),
                    username: "alice".into(),
                    password: zeroize::Zeroizing::new("Pass!1234".into()),
                    notes: "initial".into(),
                    ..Default::default()
                },
                &super::TotpChange::Set(cfg.clone_config()),
            )
            .unwrap();

        // Summary & details expose only non-sensitive totp_digits=Some(8), never secret.
        let list = vault.list().unwrap();
        assert_eq!(list[0].totp_digits, Some(8));
        assert_eq!(list[0].totp_period, Some(60));
        assert!(list[0].has_totp());
        assert!(!list[0].matches("GEZDGNBV", "", ""));
        let (details, has_password, totp_digits, period) = vault.details(id).unwrap();
        assert_eq!(period, Some(60));
        assert!(has_password && details.password.is_empty() && totp_digits == Some(8));
        assert_eq!(vault.totp_digits(id).unwrap(), Some(8));
        let loaded = vault.totp(id).unwrap().unwrap();
        assert!(loaded.same_as(&cfg));

        // 2. Ordinary save (TotpChange::Keep) preserves SHA512/8/60 losslessly.
        let mut edited = vault.get(id).unwrap();
        edited.notes = "updated-notes".into();
        vault.save(&edited).unwrap();
        assert!(vault.totp(id).unwrap().unwrap().same_as(&cfg));

        // 3. Backup and rekey_copy preserve credential_totp cleanly.
        vault.backup(&backup_path).unwrap();
        super::Vault::rekey_copy(&path, &rekey_path, master, "Totp-Rekey-New!2026").unwrap();
        let backed = super::Vault::open(&backup_path, master).unwrap();
        assert!(backed.totp(id).unwrap().unwrap().same_as(&cfg));
        drop(backed);
        let rekeyed = super::Vault::open(&rekey_path, "Totp-Rekey-New!2026").unwrap();
        assert!(rekeyed.totp(id).unwrap().unwrap().same_as(&cfg));
        drop(rekeyed);

        // 4. Fault injection on credential_totp rolls back both save_with_totp and import_many_with_totp.
        vault
            .conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_totp_insert BEFORE INSERT ON credential_totp BEGIN SELECT RAISE(ABORT, 'simulated totp failure'); END;",
            )
            .unwrap();
        assert!(
            vault
                .save_with_totp(
                    &super::Credential {
                        title: "MustRollback".into(),
                        ..Default::default()
                    },
                    &super::TotpChange::Set(cfg.clone_config()),
                )
                .is_err()
        );
        assert_eq!(vault.list().unwrap().len(), 1);
        assert!(
            vault
                .import_many_records(&[
                    crate::csv_import::ImportRecord {
                        credential: super::Credential {
                            title: "BatchFirst".into(),
                            ..Default::default()
                        },
                        totp: None,
                        invalid_totp: false,
                    },
                    crate::csv_import::ImportRecord {
                        credential: super::Credential {
                            title: "BatchFailTotp".into(),
                            ..Default::default()
                        },
                        totp: Some(cfg.clone_config()),
                        invalid_totp: false,
                    },
                ])
                .is_err()
        );
        assert_eq!(vault.list().unwrap().len(), 1);
        vault.conn.execute_batch("DROP TRIGGER fail_totp_insert").unwrap();

        // 5. Explicit Clear removes TOTP; Delete cascades cleanly.
        vault
            .save_with_totp(&edited, &super::TotpChange::Clear)
            .unwrap();
        assert!(vault.totp(id).unwrap().is_none());
        assert_eq!(vault.totp_digits(id).unwrap(), None);
        vault
            .save_with_totp(&edited, &super::TotpChange::Set(cfg.clone_config()))
            .unwrap();
        vault.delete(id).unwrap();
        let leftover: i64 = vault
            .conn
            .query_row("SELECT count(*) FROM credential_totp", [], |r| r.get(0))
            .unwrap();
        assert_eq!(leftover, 0);

        // Deleting max ID then inserting new record does not inherit anything.
        let id2 = vault
            .save(&super::Credential {
                title: "FreshAfterMaxDelete".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(vault.totp(id2).unwrap().is_none());

        // 6. Corrupted secret in credential_totp returns Err (distinct from Ok(None)).
        vault
            .conn
            .execute(
                "INSERT INTO credential_totp(credential_id,secret,algorithm,digits,period) VALUES(?1,'NOT-BASE32!','SHA1',6,30)",
                [id2],
            )
            .unwrap();
        assert!(vault.totp(id2).is_err());

        // 7. Orphan credential_totp row (injected with foreign_keys=OFF) is rejected by check() & open().
        vault.delete(id2).unwrap();
        vault
            .conn
            .execute_batch(
                "PRAGMA foreign_keys=OFF; INSERT INTO credential_totp(credential_id,secret,algorithm,digits,period) VALUES(999,'GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ','SHA1',6,30); PRAGMA foreign_keys=ON;",
            )
            .unwrap();
        assert!(vault.check().is_err());
        drop(vault);
        assert!(super::Vault::open(&path, master).is_err());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn totp_legacy_downgrade_and_rekey_compatibility() {
        let root = std::env::temp_dir().join(format!(
            "totp-compat-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("vault.db");
        let rekeyed = root.join("rekeyed.db");
        let legacy_path = root.join("legacy-v163.db");
        let master = "Compat-Test-Only!2026";
        let new_master = "Compat-New-Only!2026";

        // 1. Fresh v1.7.0 vault keeps user_version == 2 for v1.6.3 downgrade compatibility.
        let mut vault = super::Vault::create(&path, master).unwrap();
        let version: i64 = vault
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 2);

        let cfg = crate::totp::TotpConfig::parse(
            "otpauth://totp/Keyisle:compat?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&algorithm=SHA512&digits=8&period=60",
        )
        .unwrap();
        let id = vault
            .save_with_totp(
                &super::Credential {
                    title: "CompatAccount".into(),
                    username: "alice".into(),
                    password: zeroize::Zeroizing::new("pass-123".into()),
                    notes: "before downgrade".into(),
                    ..Default::default()
                },
                &super::TotpChange::Set(cfg.clone_config()),
            )
            .unwrap();
        drop(vault);

        // Secret must never appear in plaintext in encrypted database file.
        let raw_bytes = std::fs::read(&path).unwrap();
        assert!(
            !raw_bytes
                .windows(b"GEZDGNBVGY3TQOJQ".len())
                .any(|w| w == b"GEZDGNBVGY3TQOJQ")
        );

        // 2. Simulate v1.6.3 client editing the account without touching credential_totp.
        {
            let v = super::Vault::open(&path, master).unwrap();
            v.conn
                .execute(
                    "UPDATE credentials SET notes=?1 WHERE id=?2",
                    rusqlite::params!["edited by v1.6.3", id],
                )
                .unwrap();
        }
        // Reopen in v1.7.0: notes updated AND TOTP intact.
        {
            let v = super::Vault::open(&path, master).unwrap();
            v.check().unwrap();
            let (cred, _, digits, _) = v.details(id).unwrap();
            assert_eq!(cred.notes, "edited by v1.6.3");
            assert_eq!(digits, Some(8));
            let loaded = v.totp(id).unwrap().unwrap();
            assert_eq!(loaded.algorithm(), crate::totp::TotpAlgorithm::Sha512);
            assert_eq!(loaded.digits(), 8);
            assert_eq!(loaded.period(), 60);
            assert_eq!(
                crate::totp::generate_at(&loaded, 1_234_567_890)
                    .unwrap()
                    .code(),
                crate::totp::generate_at(&cfg, 1_234_567_890)
                    .unwrap()
                    .code()
            );
        }

        // 3. Vault::rekey_copy preserves credential_totp and user_version == 2.
        super::Vault::rekey_copy(&path, &rekeyed, master, new_master).unwrap();
        let rekeyed_bytes = std::fs::read(&rekeyed).unwrap();
        assert!(
            !rekeyed_bytes
                .windows(b"GEZDGNBVGY3TQOJQ".len())
                .any(|w| w == b"GEZDGNBVGY3TQOJQ")
        );
        {
            let v = super::Vault::open(&rekeyed, new_master).unwrap();
            v.check().unwrap();
            let version: i64 = v
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 2);
            let loaded = v.totp(id).unwrap().unwrap();
            assert_eq!(loaded.algorithm(), crate::totp::TotpAlgorithm::Sha512);
            assert_eq!(loaded.digits(), 8);
            assert_eq!(loaded.period(), 60);
            assert_eq!(
                crate::totp::generate_at(&loaded, 1_234_567_890)
                    .unwrap()
                    .code(),
                crate::totp::generate_at(&cfg, 1_234_567_890)
                    .unwrap()
                    .code()
            );
        }

        // 4. Legacy v1.6.3 vault (user_version == 2, no credential_totp table) upgrades cleanly.
        {
            let mut v = super::Vault::create(&legacy_path, master).unwrap();
            v.save(&super::Credential {
                title: "LegacyOnly".into(),
                ..Default::default()
            })
            .unwrap();
            v.conn.execute_batch("DROP TABLE credential_totp").unwrap();
        }
        super::Vault::verify_master(&legacy_path, master).unwrap();
        {
            let mut v = super::Vault::open(&legacy_path, master).unwrap();
            v.check().unwrap();
            let items = v.list().unwrap();
            assert_eq!(items.len(), 1);
            assert!(!items[0].has_totp());
            assert!(v.totp(items[0].id).unwrap().is_none());
            v.save_with_totp(
                &v.get(items[0].id).unwrap(),
                &super::TotpChange::Set(cfg.clone_config()),
            )
            .unwrap();
            assert_eq!(v.totp_digits(items[0].id).unwrap(), Some(8));
        }

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_totp_table_schemas_are_rejected() {
        let cases = [
            (
                "missing-fk",
                "CREATE TABLE credential_totp(credential_id INTEGER PRIMARY KEY,secret TEXT NOT NULL,algorithm TEXT NOT NULL,digits INTEGER NOT NULL,period INTEGER NOT NULL)",
            ),
            (
                "missing-cascade",
                "CREATE TABLE credential_totp(credential_id INTEGER PRIMARY KEY REFERENCES credentials(id),secret TEXT NOT NULL,algorithm TEXT NOT NULL,digits INTEGER NOT NULL,period INTEGER NOT NULL)",
            ),
            (
                "missing-pk",
                "CREATE TABLE credential_totp(credential_id INTEGER NOT NULL REFERENCES credentials(id) ON DELETE CASCADE,secret TEXT NOT NULL,algorithm TEXT NOT NULL,digits INTEGER NOT NULL,period INTEGER NOT NULL)",
            ),
        ];
        for (label, ddl) in cases {
            let root = std::env::temp_dir().join(format!(
                "totp-schema-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let path = root.join("vault.db");
            let master = "Schema-Test-Only!2026";
            {
                let v = super::Vault::create(&path, master).unwrap();
                v.conn
                    .execute_batch(&format!("DROP TABLE credential_totp; {ddl};"))
                    .unwrap();
                assert!(v.check().is_err(), "expected check() err for {label}");
            }
            assert!(
                super::Vault::open(&path, master).is_err(),
                "expected open() err for {label}"
            );
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn encrypted_lifecycle() {
        super::storage_self_check().unwrap();
    }
}

/// Runs with synthetic data in an isolated directory; also executable on Windows.
pub fn storage_self_check() -> Result<String> {
    let root = std::env::temp_dir().join(format!(
        "password-manager-storage-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).map_err(|_| "无法创建测试目录。")?;
    let result = (|| {
        let master = "Storage-Test-Only!2026";
        let path = root.join("密码库.db");
        let backup = root.join("备份.db");
        assert!(Vault::open(&path, master).is_err());
        assert!(!path.exists());
        let mut vault = Vault::create(&path, master)?;
        let info = vault.engine_info()?;
        let record = Credential {
            title: "unique-title-测试".into(),
            username: "unique-user@example.invalid".into(),
            password: Zeroizing::new("unique-password-🔒€".into()),
            category: "工作".into(),
            tags: "客户端,测试".into(),
            notes: "多行\n备注".into(),
            ..Default::default()
        };
        assert!(vault.save(&Credential::default()).is_err());
        let id = vault.save(&record)?;
        assert!(Vault::create(&path, master).is_err());
        vault.check()?;
        vault.backup(&backup)?;
        assert!(vault.backup(&backup).is_err());
        let bytes = fs::read(&path).unwrap();
        for needle in [
            record.title.as_bytes(),
            record.username.as_bytes(),
            record.password.as_bytes(),
            record.category.as_bytes(),
        ] {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle));
        }
        assert_ne!(&bytes[..16], b"SQLite format 3\0");
        db(vault.conn.execute_batch("CREATE TEMP TRIGGER fail_update BEFORE UPDATE ON credentials BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;"))?;
        let mut rejected = vault.get(id)?;
        rejected.title = "must-not-be-committed".into();
        assert!(vault.save(&rejected).is_err());
        assert_eq!(vault.get(id)?.title, record.title);
        db(vault.conn.execute_batch("DROP TRIGGER fail_update"))?;
        let mut edited = vault.get(id)?;
        edited.password = Zeroizing::new("changed-password".into());
        edited.sensitive = true;
        vault.save(&edited)?;
        drop(vault);
        assert!(Vault::open(&path, "wrong-password").is_err());
        let mut vault = Vault::open(&path, master)?;
        assert_eq!(vault.get(id)?.password.as_str(), "changed-password");
        assert!(vault.is_sensitive(id)?);
        assert!(vault.list()?[0].sensitive);
        Vault::verify_master(&path, master)?;
        assert!(Vault::verify_master(&path, "wrong-password").is_err());
        assert_eq!(vault.list()?.len(), 1);
        vault.delete(id)?;
        assert!(vault.list()?.is_empty());
        assert!(vault.save(&edited).is_err());
        drop(vault);
        let restored = Vault::open(&backup, master)?;
        restored.check()?;
        assert_eq!(
            restored.get(id)?.password.as_str(),
            record.password.as_str()
        );
        drop(restored);
        let mut damaged = fs::read(&backup).unwrap();
        damaged[100] ^= 0x80;
        fs::write(root.join("damaged.db"), damaged).unwrap();
        assert!(
            Vault::open(&root.join("damaged.db"), master)
                .and_then(|v| v.check())
                .is_err()
        );
        Ok(format!(
            "{info}\nPASS: create, CRUD, reopen, wrong key, encrypted bytes, backup/restore, corruption, overwrite protection"
        ))
    })();
    let _ = fs::remove_dir_all(root);
    result
}
