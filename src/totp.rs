//! RFC 4226 / RFC 6238 offline TOTP generation, RFC 4648 Base32 decoding, and `otpauth://totp/` parsing.
//!
//! Uses RustCrypto (`hmac`, `sha1`, `sha2`) so Linux tests and Windows builds share the same
//! implementation without modifying the update-verification trust chain. All Keyisle-owned secrets,
//! decoded key bytes, and generated codes are held in `Zeroizing` wrappers (note: third-party
//! RustCrypto digest internals do not expose a `zeroize` feature in this release).

use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub const MAX_INPUT_BYTES: usize = 4096;
/// RFC 4226 §4 specifies 128-bit (16-byte) minimum and 160-bit recommended secret lengths.
/// 10–15 bytes (80–120 bits) are accepted strictly for compatibility with legacy services.
pub const MIN_SECRET_BYTES: usize = 10;
/// Product ceiling for decoded TOTP secret bytes (512 bits).
pub const MAX_SECRET_BYTES: usize = 64;
pub const MIN_PERIOD_SECS: u32 = 15;
pub const MAX_PERIOD_SECS: u32 = 120;
pub const DEFAULT_DIGITS: u8 = 6;
pub const DEFAULT_PERIOD_SECS: u32 = 30;

pub const RECENT_PASSWORD_FILL_WINDOW: Duration = Duration::from_secs(120);

pub fn is_totp_context_hint(window_title: &str) -> bool {
    const CHINESE: &[&str] = &[
        "两步验证",
        "二步验证",
        "二次验证",
        "双重验证",
        "双因素",
        "动态口令",
        "动态密码",
        "动态码",
        "动态验证码",
        "身份验证器",
        "谷歌验证",
        "验证器",
        "一次性密码",
        "安全码",
        "验证码",
    ];
    const ENGLISH: &[&str] = &[
        "2fa",
        "totp",
        "otp",
        "mfa",
        "authenticator",
        "passcode",
        "two-factor",
        "two factor",
        "two-step",
        "two step",
        "one-time",
        "verification code",
        "security code",
        "auth code",
        "authentication code",
        "6-digit code",
        "6 digit code",
    ];

    if CHINESE.iter().any(|cue| window_title.contains(cue)) {
        return true;
    }
    let title = window_title.to_ascii_lowercase();
    let bytes = title.as_bytes();
    ENGLISH.iter().any(|cue| {
        title.match_indices(cue).any(|(start, _)| {
            (start == 0 || !bytes[start - 1].is_ascii_alphanumeric())
                && !bytes
                    .get(start + cue.len())
                    .is_some_and(u8::is_ascii_alphanumeric)
        })
    })
}

pub fn should_default_enter_to_totp(
    has_totp: bool,
    has_password: bool,
    recent_password_fill_matches: bool,
    target_is_totp_context: bool,
) -> bool {
    has_totp && (!has_password || recent_password_fill_matches || target_is_totp_context)
}

const MAX_NORMALIZED_BASE32_LEN: usize = 103; // ceil(64 * 8 / 5)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotpAlgorithm {
    Sha1,
    Sha256,
    Sha512,
}

impl TotpAlgorithm {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha512 => "SHA512",
        }
    }

    pub fn from_db_str(value: &str) -> Result<Self, String> {
        match value {
            "SHA1" => Ok(Self::Sha1),
            "SHA256" => Ok(Self::Sha256),
            "SHA512" => Ok(Self::Sha512),
            _ => Err("密码库中的两步验证算法配置已损坏。".into()),
        }
    }

    fn from_uri_param(value: &str) -> Result<Self, String> {
        if value.eq_ignore_ascii_case("SHA1") {
            Ok(Self::Sha1)
        } else if value.eq_ignore_ascii_case("SHA256") {
            Ok(Self::Sha256)
        } else if value.eq_ignore_ascii_case("SHA512") {
            Ok(Self::Sha512)
        } else {
            Err("不支持的两步验证哈希算法（仅支持 SHA1、SHA256、SHA512）。".into())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TotpMeta {
    pub algorithm: TotpAlgorithm,
    pub digits: u8,
    pub period: u32,
}

/// Validated, normalized TOTP configuration.
/// Intentionally omits `Debug` and `Clone` to avoid accidental secret leakage or needless copies.
pub struct TotpConfig {
    secret: Zeroizing<String>,
    algorithm: TotpAlgorithm,
    digits: u8,
    period: u32,
}

impl TotpConfig {
    pub fn parse(input: &str) -> Result<Self, String> {
        if input.len() > MAX_INPUT_BYTES {
            return Err("两步验证密钥或链接过长。".into());
        }
        let trimmed = trim_ascii_spaces(input);
        if trimmed.is_empty() {
            return Err("两步验证密钥不能为空。".into());
        }
        if trimmed.chars().any(char::is_control) {
            return Err("两步验证密钥或链接包含非法控制字符。".into());
        }
        if starts_with_ignore_ascii_case(trimmed, "steam://")
            || starts_with_ignore_ascii_case(trimmed, "steam:")
        {
            return Err("暂不支持 Steam 令牌格式，仅支持标准 TOTP 两步验证。".into());
        }
        if starts_with_ignore_ascii_case(trimmed, "otpauth://") {
            return parse_otpauth_uri(trimmed);
        }
        if trimmed.contains("://") || starts_with_ignore_ascii_case(trimmed, "otpauth:") {
            return Err("不支持的两步验证链接格式，请粘贴 Base32 密钥或 otpauth://totp/ 链接。".into());
        }
        let secret = normalize_and_validate_base32(trimmed)?;
        Ok(Self {
            secret,
            algorithm: TotpAlgorithm::Sha1,
            digits: DEFAULT_DIGITS,
            period: DEFAULT_PERIOD_SECS,
        })
    }

    pub fn from_stored(
        secret: &str,
        algorithm: &str,
        digits: i64,
        period: i64,
    ) -> Result<Self, String> {
        if secret.len() > MAX_NORMALIZED_BASE32_LEN + 8 {
            return Err("密码库中的两步验证密钥已损坏。".into());
        }
        let normalized = normalize_and_validate_base32(secret)
            .map_err(|_| "密码库中的两步验证密钥已损坏。".to_string())?;
        let algorithm = TotpAlgorithm::from_db_str(algorithm)?;
        let digits = match digits {
            6 => 6,
            8 => 8,
            _ => return Err("密码库中的两步验证位数配置已损坏。".into()),
        };
        let period = u32::try_from(period)
            .ok()
            .filter(|p| (MIN_PERIOD_SECS..=MAX_PERIOD_SECS).contains(p))
            .ok_or_else(|| "密码库中的两步验证周期配置已损坏。".to_string())?;
        Ok(Self {
            secret: normalized,
            algorithm,
            digits,
            period,
        })
    }

    pub fn secret_normalized(&self) -> &str {
        self.secret.as_str()
    }

    pub const fn algorithm(&self) -> TotpAlgorithm {
        self.algorithm
    }

    pub const fn digits(&self) -> u8 {
        self.digits
    }

    pub const fn period(&self) -> u32 {
        self.period
    }

    pub const fn meta(&self) -> TotpMeta {
        TotpMeta {
            algorithm: self.algorithm,
            digits: self.digits,
            period: self.period,
        }
    }

    pub fn same_as(&self, other: &Self) -> bool {
        self.secret.as_str() == other.secret.as_str()
            && self.algorithm == other.algorithm
            && self.digits == other.digits
            && self.period == other.period
    }

    #[cfg(test)]
    pub fn clone_config(&self) -> Self {
        Self {
            secret: Zeroizing::new(self.secret.as_str().to_owned()),
            algorithm: self.algorithm,
            digits: self.digits,
            period: self.period,
        }
    }
}

/// Generated one-time code and period metadata.
/// Intentionally omits `Debug` to prevent accidental logging of live codes.
pub struct TotpCode {
    code: Zeroizing<String>,
    remaining: u32,
    remaining_duration: Duration,
    period: u32,
    step: u64,
}

impl TotpCode {
    pub fn code(&self) -> &str {
        self.code.as_str()
    }

    pub fn formatted(&self) -> Zeroizing<String> {
        let raw = self.code.as_str();
        let half = raw.len() / 2;
        Zeroizing::new(format!("{} {}", &raw[..half], &raw[half..]))
    }

    pub const fn remaining(&self) -> u32 {
        self.remaining
    }

    pub const fn remaining_duration(&self) -> Duration {
        self.remaining_duration
    }

    pub const fn period(&self) -> u32 {
        self.period
    }

    pub const fn step(&self) -> u64 {
        self.step
    }
}

pub fn remaining_for_period(period: u32, now: SystemTime) -> Result<u32, String> {
    if !(MIN_PERIOD_SECS..=MAX_PERIOD_SECS).contains(&period) {
        return Err("两步验证周期无效。".into());
    }
    let secs = now.duration_since(UNIX_EPOCH).map_err(|_| "系统时间无效。")?.as_secs();
    Ok(period - (secs % u64::from(period)) as u32)
}

#[test]
fn countdown_rolls_over_without_credentials() {
    for period in [15, 30, 60] {
        let boundary = UNIX_EPOCH + Duration::from_secs(u64::from(period));
        assert_eq!(remaining_for_period(period, boundary - Duration::from_millis(1)), Ok(1));
        assert_eq!(remaining_for_period(period, boundary), Ok(period));
    }
    assert!(remaining_for_period(0, UNIX_EPOCH).is_err());
}

pub fn generate_at(config: &TotpConfig, unix_secs: u64) -> Result<TotpCode, String> {
    generate_at_duration(config, Duration::from_secs(unix_secs))
}

pub fn generate_at_duration(config: &TotpConfig, since_epoch: Duration) -> Result<TotpCode, String> {
    let unix_secs = since_epoch.as_secs();
    let period = u64::from(config.period);
    let step = unix_secs / period;
    let elapsed_secs = unix_secs % period;
    let remaining = (period - elapsed_secs) as u32;
    let elapsed_in_period = Duration::new(elapsed_secs, since_epoch.subsec_nanos());
    let remaining_duration = Duration::from_secs(period).saturating_sub(elapsed_in_period);
    let key = decode_base32_bytes(config.secret.as_str())?;
    let code = hotp_raw(&key, config.algorithm, config.digits, step)?;
    Ok(TotpCode {
        code,
        remaining,
        remaining_duration,
        period: config.period,
        step,
    })
}

pub fn generate_now(config: &TotpConfig) -> Result<TotpCode, String> {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "系统时间异常（早于 1970 年），无法生成两步验证码。".to_string())?;
    generate_at_duration(config, since_epoch)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RolloverState {
    pub initial_step: u64,
    pub meta: TotpMeta,
    pub data_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RolloverDecision {
    SendNow,
    Wait(RolloverState),
    Cancel(&'static str),
}

pub const MAX_ROLLOVER_WAIT: Duration = Duration::from_secs(2);
pub const MAX_PENDING_FILL_AGE: Duration = Duration::from_secs(10);

/// Decides whether a TOTP Quick Fill send should proceed immediately, wait for the exact adjacent
/// next time step (when <= 1s remains), or cancel on lock, stale request, timeout, sleep/resume,
/// backward/forward clock jump, data revision change, or TOTP parameter change.
pub fn decide_totp_rollover(
    wait_state: Option<(RolloverState, Duration)>,
    step: u64,
    remaining: u32,
    meta: TotpMeta,
    data_revision: u64,
    pending_age: Duration,
    locked: bool,
) -> RolloverDecision {
    if locked {
        return RolloverDecision::Cancel("密码库已锁定，已取消两步验证码填充。");
    }
    if pending_age > MAX_PENDING_FILL_AGE {
        return RolloverDecision::Cancel("填充请求已超时，已取消两步验证码填充。");
    }
    match wait_state {
        None => {
            if remaining <= 1 {
                RolloverDecision::Wait(RolloverState {
                    initial_step: step,
                    meta,
                    data_revision,
                })
            } else {
                RolloverDecision::SendNow
            }
        }
        Some((initial, waited)) => {
            if initial.data_revision != data_revision || initial.meta != meta {
                RolloverDecision::Cancel("两步验证配置已变化，已取消填充。")
            } else if waited > MAX_ROLLOVER_WAIT {
                RolloverDecision::Cancel("等待下一周期两步验证码超时，已取消填充。")
            } else if step < initial.initial_step {
                RolloverDecision::Cancel("检测到系统时间回跳，已取消两步验证码填充。")
            } else if step == initial.initial_step + 1 {
                RolloverDecision::SendNow
            } else if step > initial.initial_step + 1 {
                RolloverDecision::Cancel("检测到系统时间异常跳变，已取消两步验证码填充。")
            } else {
                RolloverDecision::Wait(initial)
            }
        }
    }
}

fn hotp_raw(
    key: &[u8],
    algorithm: TotpAlgorithm,
    digits: u8,
    counter: u64,
) -> Result<Zeroizing<String>, String> {
    let counter_bytes = counter.to_be_bytes();
    let digest = Zeroizing::new(match algorithm {
        TotpAlgorithm::Sha1 => {
            let mut mac = Hmac::<Sha1>::new_from_slice(key)
                .map_err(|_| "两步验证密钥初始化失败。".to_string())?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
        TotpAlgorithm::Sha256 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(key)
                .map_err(|_| "两步验证密钥初始化失败。".to_string())?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
        TotpAlgorithm::Sha512 => {
            let mut mac = Hmac::<Sha512>::new_from_slice(key)
                .map_err(|_| "两步验证密钥初始化失败。".to_string())?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
    });
    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    let modulo = match digits {
        6 => 1_000_000u32,
        8 => 100_000_000u32,
        _ => return Err("仅支持 6 位或 8 位两步验证码。".into()),
    };
    let width = usize::from(digits);
    Ok(Zeroizing::new(format!("{:0width$}", binary % modulo)))
}

pub fn trim_ascii_spaces(s: &str) -> &str {
    s.trim_matches(' ')
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn parse_otpauth_uri(uri: &str) -> Result<TotpConfig, String> {
    if uri.contains('#') {
        return Err("两步验证链接包含不受支持的片段标识（#）。".into());
    }
    let after_scheme = &uri["otpauth://".len()..];
    let (authority, rest) = after_scheme
        .split_once('/')
        .ok_or_else(|| "两步验证链接缺少路径和参数。".to_string())?;
    if authority.contains('@') || authority.contains(':') {
        return Err("两步验证链接格式无效（不允许包含用户信息或端口）。".into());
    }
    if authority.eq_ignore_ascii_case("hotp") {
        return Err("暂仅支持基于时间的 TOTP 动态码，不支持计数型 HOTP。".into());
    }
    if !authority.eq_ignore_ascii_case("totp") {
        return Err("不支持的两步验证类型（仅支持 otpauth://totp/）。".into());
    }
    let (label, query) = rest
        .split_once('?')
        .ok_or_else(|| "两步验证链接缺少查询参数。".to_string())?;
    let decoded_label = percent_decode_once(label)?;
    if decoded_label.chars().any(char::is_control) {
        return Err("两步验证链接标签包含非法控制字符。".into());
    }
    if query.is_empty() {
        return Err("两步验证链接缺少 secret 参数。".into());
    }

    let mut secret: Option<Zeroizing<String>> = None;
    let mut algorithm: Option<TotpAlgorithm> = None;
    let mut digits: Option<u8> = None;
    let mut period: Option<u32> = None;

    for pair in query.split('&') {
        if pair.is_empty() {
            return Err("两步验证链接包含空参数项。".into());
        }
        let (raw_key, raw_val) = pair
            .split_once('=')
            .ok_or_else(|| "两步验证链接参数格式无效。".to_string())?;
        if raw_key.is_empty() {
            return Err("两步验证链接包含空参数名。".into());
        }
        let key = percent_decode_once(raw_key)?;
        let val = percent_decode_once(raw_val)?;
        if key.chars().any(char::is_control) || val.chars().any(char::is_control) {
            return Err("两步验证链接参数包含非法控制字符。".into());
        }
        let key_lower = key.to_ascii_lowercase();
        match key_lower.as_str() {
            "secret" => {
                if secret.is_some() {
                    return Err("两步验证链接包含重复的 secret 参数。".into());
                }
                if val.is_empty() {
                    return Err("两步验证链接中的 secret 参数不能为空。".into());
                }
                secret = Some(normalize_and_validate_base32(val.as_str())?);
            }
            "algorithm" => {
                if algorithm.is_some() {
                    return Err("两步验证链接包含重复的 algorithm 参数。".into());
                }
                if val.is_empty() {
                    return Err("两步验证链接中的 algorithm 参数不能为空。".into());
                }
                algorithm = Some(TotpAlgorithm::from_uri_param(val.as_str())?);
            }
            "digits" => {
                if digits.is_some() {
                    return Err("两步验证链接包含重复的 digits 参数。".into());
                }
                digits = Some(parse_digits_strict(val.as_str())?);
            }
            "period" => {
                if period.is_some() {
                    return Err("两步验证链接包含重复的 period 参数。".into());
                }
                period = Some(parse_period_strict(val.as_str())?);
            }
            _ => {
                // Unknown parameters (such as issuer or image) are ignored; never make network calls.
            }
        }
    }

    let secret = secret.ok_or_else(|| "两步验证链接缺少 secret 参数。".to_string())?;
    Ok(TotpConfig {
        secret,
        algorithm: algorithm.unwrap_or(TotpAlgorithm::Sha1),
        digits: digits.unwrap_or(DEFAULT_DIGITS),
        period: period.unwrap_or(DEFAULT_PERIOD_SECS),
    })
}

fn parse_digits_strict(value: &str) -> Result<u8, String> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err("两步验证位数无效（仅支持 6 或 8 位）。".into());
    }
    match value.parse::<u8>() {
        Ok(6) => Ok(6),
        Ok(8) => Ok(8),
        _ => Err("两步验证位数无效（仅支持 6 或 8 位）。".into()),
    }
}

fn parse_period_strict(value: &str) -> Result<u32, String> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err("两步验证刷新周期无效（仅支持 15 至 120 秒）。".into());
    }
    match value.parse::<u32>() {
        Ok(p) if (MIN_PERIOD_SECS..=MAX_PERIOD_SECS).contains(&p) => Ok(p),
        _ => Err("两步验证刷新周期无效（仅支持 15 至 120 秒）。".into()),
    }
}

pub(crate) fn percent_decode_once(input: &str) -> Result<Zeroizing<String>, String> {
    let bytes = input.as_bytes();
    let mut out = Zeroizing::new(Vec::with_capacity(bytes.len()));
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("两步验证链接包含无效的百分号编码。".into());
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| "两步验证链接包含无效的百分号编码。".to_string())?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| "两步验证链接包含无效的百分号编码。".to_string())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = std::str::from_utf8(&out)
        .map_err(|_| "两步验证链接包含无效的 UTF-8 编码。".to_string())?
        .to_owned();
    Ok(Zeroizing::new(decoded))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn base32_value(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a'),
        b'2'..=b'7' => Some(b - b'2' + 26),
        _ => None,
    }
}

fn normalize_and_validate_base32(input: &str) -> Result<Zeroizing<String>, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err("两步验证密钥过长。".into());
    }
    let mut normalized = Zeroizing::new(String::with_capacity(input.len().min(128)));
    let mut padding = 0usize;
    let mut total_non_sep = 0usize;

    for ch in input.chars() {
        if ch == ' ' || ch == '-' {
            continue;
        }
        if !ch.is_ascii() {
            return Err("两步验证密钥包含非法字符，请仅使用 Base32 字符（A-Z、2-7）。".into());
        }
        let b = ch as u8;
        if b == b'=' {
            padding += 1;
            total_non_sep += 1;
            if padding > 6 {
                return Err("两步验证密钥填充符（=）数量无效。".into());
            }
            continue;
        }
        if padding > 0 {
            return Err("两步验证密钥填充符（=）位置无效。".into());
        }
        let Some(_) = base32_value(b) else {
            return Err("两步验证密钥包含非法字符，请仅使用 Base32 字符（A-Z、2-7）。".into());
        };
        if normalized.len() >= MAX_NORMALIZED_BASE32_LEN {
            return Err("两步验证密钥超过 64 字节上限。".into());
        }
        normalized.push((b as char).to_ascii_uppercase());
        total_non_sep += 1;
    }

    if normalized.is_empty() {
        return Err("两步验证密钥不能为空。".into());
    }
    if padding > 0 {
        if total_non_sep % 8 != 0 || !matches!(padding, 1 | 3 | 4 | 6) {
            return Err("两步验证密钥 Base32 填充长度无效。".into());
        }
    } else if !matches!(normalized.len() % 8, 0 | 2 | 4 | 5 | 7) {
        return Err("两步验证密钥 Base32 长度无效。".into());
    }

    let decoded = decode_base32_bytes(normalized.as_str())?;
    if decoded.len() < MIN_SECRET_BYTES {
        return Err("两步验证密钥过短（至少需要 10 字节，推荐 16 字节及以上）。".into());
    }
    if decoded.len() > MAX_SECRET_BYTES {
        return Err("两步验证密钥超过 64 字节上限。".into());
    }
    Ok(normalized)
}

fn decode_base32_bytes(unpadded_upper: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let mut out = Zeroizing::new(Vec::with_capacity((unpadded_upper.len() * 5) / 8));
    let mut buffer: u32 = 0;
    let mut bits: u8 = 0;
    for b in unpadded_upper.bytes() {
        let val = base32_value(b)
            .ok_or_else(|| "两步验证密钥包含非法 Base32 字符。".to_string())?;
        buffer = (buffer << 5) | u32::from(val);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
            buffer &= (1u32 << bits) - 1;
        }
    }
    // RFC 4648 §3.5: non-zero trailing unused bits in the final Base32 character must be rejected.
    if bits > 0 && buffer != 0 {
        return Err("两步验证密钥尾部填充位非零，请核对密钥是否完整。".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_hints_respect_ascii_word_boundaries() {
        for title in [
            "登录两步验证页",
            "二步验证",
            "二次验证",
            "双重验证",
            "双因素认证",
            "动态口令",
            "动态密码",
            "动态码",
            "动态验证码",
            "身份验证器",
            "谷歌验证",
            "验证器",
            "一次性密码",
            "安全码",
            "验证码",
            "2FA",
            "[Totp]",
            "请输入OTP码",
            "_MFA_",
            "Authenticator",
            "Passcode",
            "Two-Factor",
            "two factor",
            "Two-Step",
            "two step",
            "One-Time",
            "Verification Code",
            "Security Code",
            "Auth Code",
            "Authentication Code",
            "6-digit code",
            "6 digit code",
            "hotspot / OTP",
        ] {
            assert!(is_totp_context_hint(title), "{title}");
        }
        for title in [
            "",
            "Sign in to GitHub",
            "登录",
            "Password",
            "Wi-Fi Hotspot",
            "Photo Viewer",
            "Footprint",
            "Prototype",
            "xotp",
            "otp2",
            "12fa",
            "MFAx",
            "mytwo-step",
            "one-timer",
            "verification codes",
            "16 digit code",
            "security code9",
        ] {
            assert!(!is_totp_context_hint(title), "{title}");
        }
    }

    #[test]
    fn enter_requires_totp_and_only_needs_context_with_a_password() {
        for (recent, hint, mixed_default) in [
            (false, false, false),
            (false, true, true),
            (true, false, true),
            (true, true, true),
        ] {
            for password in [false, true] {
                assert!(!should_default_enter_to_totp(false, password, recent, hint));
            }
            assert!(should_default_enter_to_totp(true, false, recent, hint));
            assert_eq!(
                should_default_enter_to_totp(true, true, recent, hint),
                mixed_default
            );
        }
    }

    #[test]
    fn rfc4226_appendix_d_hotp_vectors() {
        // RFC 4226 Appendix D secret: ASCII "12345678901234567890"
        let secret = b"12345678901234567890";
        let expected = [
            "755224", "287082", "359152", "969429", "338314",
            "254676", "287922", "162583", "399871", "520489",
        ];
        for (counter, want) in expected.iter().enumerate() {
            let got = hotp_raw(secret, TotpAlgorithm::Sha1, 6, counter as u64).unwrap();
            assert_eq!(got.as_str(), *want, "RFC 4226 counter={counter}");
        }
    }

    #[test]
    fn rfc6238_appendix_b_totp_vectors_all_algorithms() {
        // RFC 6238 Appendix B test secrets (ASCII):
        // SHA1 (20 bytes):   "12345678901234567890"
        // SHA256 (32 bytes): "12345678901234567890123456789012"
        // SHA512 (64 bytes): "1234567890123456789012345678901234567890123456789012345678901234"
        let sha1_cfg = TotpConfig::parse(
            "otpauth://totp/RFC:sha1?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&algorithm=SHA1&digits=8&period=30",
        )
        .unwrap();
        let sha256_cfg = TotpConfig::parse(
            "otpauth://totp/RFC:sha256?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA====&algorithm=SHA256&digits=8&period=30",
        )
        .unwrap();
        let sha512_cfg = TotpConfig::parse(
            "otpauth://totp/RFC:sha512?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNA=&algorithm=SHA512&digits=8&period=30",
        )
        .unwrap();

        let vectors = [
            (59u64, "94287082", "46119246", "90693936"),
            (1_111_111_109, "07081804", "68084774", "25091201"),
            (1_111_111_111, "14050471", "67062674", "99943326"),
            (1_234_567_890, "89005924", "91819424", "93441116"),
            (2_000_000_000, "69279037", "90698825", "38618901"),
            (20_000_000_000, "65353130", "77737706", "47863826"),
        ];
        for (ts, want_sha1, want_sha256, want_sha512) in vectors {
            assert_eq!(generate_at(&sha1_cfg, ts).unwrap().code(), want_sha1);
            assert_eq!(generate_at(&sha256_cfg, ts).unwrap().code(), want_sha256);
            assert_eq!(generate_at(&sha512_cfg, ts).unwrap().code(), want_sha512);
        }
    }

    #[test]
    fn timing_boundaries_leading_zeros_and_custom_periods() {
        let cfg = TotpConfig::parse(
            "otpauth://totp/Test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&digits=6&period=30",
        )
        .unwrap();
        let at_0 = generate_at(&cfg, 0).unwrap();
        assert_eq!((at_0.step(), at_0.remaining(), at_0.period()), (0, 30, 30));
        let at_59 = generate_at(&cfg, 59).unwrap();
        assert_eq!((at_59.step(), at_59.remaining()), (1, 1));
        let at_60 = generate_at(&cfg, 60).unwrap();
        assert_eq!((at_60.step(), at_60.remaining()), (2, 30));
        let at_61 = generate_at(&cfg, 61).unwrap();
        assert_eq!((at_61.step(), at_61.remaining()), (2, 29));

        // RFC 6238 SHA1 at ts=1111111109 has leading zero ("07081804" -> 6-digit "081804").
        let lead = generate_at(&cfg, 1_111_111_109).unwrap();
        assert_eq!(lead.code(), "081804");
        assert_eq!(lead.formatted().as_str(), "081 804");

        let cfg8 = TotpConfig::parse(
            "otpauth://totp/Test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&digits=8&period=60",
        )
        .unwrap();
        let code8 = generate_at(&cfg8, 60).unwrap();
        assert_eq!(code8.code().len(), 8);
        assert_eq!(code8.formatted().len(), 9);
        assert_eq!((code8.step(), code8.remaining(), code8.period()), (1, 60, 60));

        // Sub-second remaining duration preserves precise expiry near period boundary.
        let near_end = generate_at_duration(&cfg, Duration::new(29, 950_000_000)).unwrap();
        assert_eq!(near_end.remaining(), 1);
        assert_eq!(near_end.remaining_duration(), Duration::from_millis(50));
    }

    #[test]
    fn base32_normalization_and_strict_rejections() {
        // Case-insensitive, ASCII spaces and hyphens, valid padding, 10-byte legacy compat (16 Base32 chars).
        let c1 = TotpConfig::parse("jbsw-y3dp ehpk-3pxp").unwrap();
        assert_eq!(c1.secret_normalized(), "JBSWY3DPEHPK3PXP");
        assert_eq!((c1.algorithm(), c1.digits(), c1.period()), (TotpAlgorithm::Sha1, 6, 30));

        // Valid 64-byte maximum secret (103 Base32 chars + 1 '=' pad = 104).
        let max_secret = format!("{}=", "A".repeat(103));
        assert!(TotpConfig::parse(&max_secret).is_ok());

        for bad in [
            "",
            "   ",
            "JBSWY3DP", // 5 bytes (< 10 bytes min)
            "JBSWY3DPEHPK3PX", // 15 chars: len % 8 == 7 -> 9 bytes (< 10 bytes min)
            "JBSWY3DPEHPK3PXPQ", // len % 8 == 1 (invalid remainder)
            "JBSWY3DPEHPK3PXPA==", // total len 19 (not multiple of 8)
            "JBSWY3DPEHPK3PXP=A======", // padding in middle
            "JBSWY3DPEHPK3PXP========", // 8 padding chars
            "JBSWY3DPEHPK3PXPAB", // 18 chars (11 bytes, 2 leftover bits: 'B'=1 -> non-zero trailing bit!)
            "JBSWY3DPEHPK3PX0", // '0' not in Base32
            "JBSWY3DPEHPK3PX8", // '8' not in Base32
            "ＪＢＳＷＹ３ＤＰＥＨＰＫ３ＰＸＰ", // full-width unicode
            "JBSWY3DP\u{00A0}EHPK3PXP", // non-ASCII NBSP
            "JBSWY3DP\nEHPK3PXP", // control char
            &"A".repeat(104), // 65 bytes (> 64 bytes max)
            &"A".repeat(MAX_INPUT_BYTES + 1),
        ] {
            assert!(TotpConfig::parse(bad).is_err(), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn otpauth_uri_parsing_and_strict_rejections() {
        // Percent-encoded secret + unknown image/issuer ignored.
        let cfg = TotpConfig::parse(
            "OTPAUTH://TOTP/GitHub%3Aalice?issuer=GitHub&image=https%3A%2F%2Fevil.example%2Fx.png&secret=JBSW%20Y3DP-EHPK3PXP&algorithm=sha256&digits=8&period=15",
        )
        .unwrap();
        assert_eq!(cfg.secret_normalized(), "JBSWY3DPEHPK3PXP");
        assert_eq!((cfg.algorithm(), cfg.digits(), cfg.period()), (TotpAlgorithm::Sha256, 8, 15));

        for bad in [
            "otpauth://hotp/Test?secret=JBSWY3DPEHPK3PXP&counter=0",
            "steam://JBSWY3DPEHPK3PXP",
            "https://example.com/?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/Test",
            "otpauth://totp/Test?",
            "otpauth://totp/Test?issuer=GitHub",
            "otpauth://totp/Test?secret=",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&algorithm=SHA1&algorithm=SHA256",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&algorithm=",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&algorithm=MD5",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&digits=6&digits=6",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&digits=7",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&digits=",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&period=30&period=30",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&period=0",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&period=14",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&period=121",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&period=999999999999",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&period=30s",
            "otpauth://totp/Test?secret=JBSW%ZZY3DPEHPK3PXP",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP#frag",
            "otpauth://user@totp/Test?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp:443/Test?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&&issuer=x",
            "otpauth:totp/Test?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/Bad%ZZLabel?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/Bad%0ALabel?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/Test?secret=JBSWY3DPEHPK3PXP&issuer=Bad%00Val",
            "\u{00A0}JBSWY3DPEHPK3PXP",
            "\u{3000}JBSWY3DPEHPK3PXP",
            "\tJBSWY3DPEHPK3PXP",
        ] {
            assert!(TotpConfig::parse(bad).is_err(), "expected URI rejection for {bad:?}");
        }
    }

    #[test]
    fn from_stored_rejects_corrupted_parameters() {
        assert!(TotpConfig::from_stored("JBSWY3DPEHPK3PXP", "SHA1", 6, 30).is_ok());
        assert!(TotpConfig::from_stored("JBSWY3DPEHPK3PXP", "MD5", 6, 30).is_err());
        assert!(TotpConfig::from_stored("JBSWY3DPEHPK3PXP", "SHA1", 7, 30).is_err());
        assert!(TotpConfig::from_stored("JBSWY3DPEHPK3PXP", "SHA1", 6, 10).is_err());
        assert!(TotpConfig::from_stored("BAD!", "SHA1", 6, 30).is_err());
    }

    #[test]
    fn rollover_decision_waits_for_next_step_and_cancels_on_timeout_or_clock_jump() {
        let sha1_6_30 = TotpMeta {
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        };
        let sha256_6_30 = TotpMeta {
            algorithm: TotpAlgorithm::Sha256,
            digits: 6,
            period: 30,
        };
        let sha1_8_30 = TotpMeta {
            algorithm: TotpAlgorithm::Sha1,
            digits: 8,
            period: 30,
        };
        let sha1_6_60 = TotpMeta {
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 60,
        };
        let initial = RolloverState {
            initial_step: 100,
            meta: sha1_6_30,
            data_revision: 7,
        };
        let fresh_age = Duration::from_millis(500);

        // Normal send when >1s remains
        assert_eq!(
            decide_totp_rollover(None, 100, 2, sha1_6_30, 7, fresh_age, false),
            RolloverDecision::SendNow
        );
        // Enters wait when <=1s remains
        assert_eq!(
            decide_totp_rollover(None, 100, 1, sha1_6_30, 7, fresh_age, false),
            RolloverDecision::Wait(initial)
        );
        // Continues waiting on same step within 2s
        assert_eq!(
            decide_totp_rollover(
                Some((initial, Duration::from_millis(800))),
                100,
                1,
                sha1_6_30,
                7,
                fresh_age,
                false
            ),
            RolloverDecision::Wait(initial)
        );
        // Sends on exact adjacent step (+1) within 2s
        assert_eq!(
            decide_totp_rollover(
                Some((initial, Duration::from_millis(1200))),
                101,
                30,
                sha1_6_30,
                7,
                fresh_age,
                false
            ),
            RolloverDecision::SendNow
        );
        // Cancels on backward clock jump
        assert!(matches!(
            decide_totp_rollover(
                Some((initial, Duration::from_millis(500))),
                99,
                25,
                sha1_6_30,
                7,
                fresh_age,
                false
            ),
            RolloverDecision::Cancel(_)
        ));
        // Cancels on abnormal forward clock jumps (100 -> 102, 100 -> 500)
        for jumped_step in [102, 500] {
            assert!(matches!(
                decide_totp_rollover(
                    Some((initial, Duration::from_millis(500))),
                    jumped_step,
                    30,
                    sha1_6_30,
                    7,
                    fresh_age,
                    false
                ),
                RolloverDecision::Cancel(_)
            ));
        }
        // Cancels on >2s rollover wait timeout
        assert!(matches!(
            decide_totp_rollover(
                Some((initial, Duration::from_millis(2001))),
                101,
                30,
                sha1_6_30,
                7,
                fresh_age,
                false
            ),
            RolloverDecision::Cancel(_)
        ));
        // Cancels on same-period secret swap (data_revision changed), algorithm/digits/period change
        assert!(matches!(
            decide_totp_rollover(
                Some((initial, Duration::from_millis(200))),
                101,
                30,
                sha1_6_30,
                8,
                fresh_age,
                false
            ),
            RolloverDecision::Cancel(_)
        ));
        for changed_meta in [sha256_6_30, sha1_8_30, sha1_6_60] {
            assert!(matches!(
                decide_totp_rollover(
                    Some((initial, Duration::from_millis(200))),
                    101,
                    changed_meta.period,
                    changed_meta,
                    7,
                    fresh_age,
                    false
                ),
                RolloverDecision::Cancel(_)
            ));
        }
        // Cancels on stale pending age (long pause/sleep after authorization)
        assert!(matches!(
            decide_totp_rollover(
                None,
                100,
                15,
                sha1_6_30,
                7,
                Duration::from_secs(11),
                false
            ),
            RolloverDecision::Cancel(_)
        ));
        // Cancels immediately if lock signal arrived right before send
        assert!(matches!(
            decide_totp_rollover(
                Some((initial, Duration::from_millis(300))),
                101,
                30,
                sha1_6_30,
                7,
                fresh_age,
                true
            ),
            RolloverDecision::Cancel(_)
        ));
    }
}
