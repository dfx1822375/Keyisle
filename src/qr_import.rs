//! Offline image import. Never forward decoder errors or raw payloads to the UI.
use crate::totp::{MAX_INPUT_BYTES, TotpConfig, TotpMeta, percent_decode_once};
use data_encoding::{BASE32_NOPAD, BASE64, BASE64_NOPAD};
use image::{ImageFormat, ImageReader, Limits};
use std::{
    io::{Cursor, Read},
    path::Path,
};
use zeroize::Zeroizing;

pub const MAX_BYTES: usize = 10 << 20;
const BAD: &str = "二维码不是有效的 TOTP 两步验证格式。";
const IMAGE: &str = "图片损坏或格式不支持，请选择 PNG、JPEG 或 BMP。";
const LARGE: &str = "图片超过 10 MiB 或 1677 万像素限制。";
const UNSUPPORTED: &str = "仅支持 TOTP，无法导入 HOTP、Steam 或不支持的算法和位数。";
type Result<T> = std::result::Result<T, String>;

pub struct GrayFrame {
    width: usize,
    height: usize,
    pixels: Zeroizing<Vec<u8>>,
}
impl GrayFrame {
    pub fn new(width: usize, height: usize, pixels: Zeroizing<Vec<u8>>) -> Result<Self> {
        if width == 0
            || height == 0
            || width.checked_mul(height) != Some(pixels.len())
            || pixels.len() > 4096 * 4096
        {
            return Err(LARGE.into());
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

pub fn read(path: &Path) -> Result<GrayFrame> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        let Some(std::path::Component::Prefix(p)) = path.components().next() else {
            return Err(IMAGE.into());
        };
        let std::path::Prefix::Disk(letter) = p.kind() else {
            return Err(IMAGE.into());
        };
        let drive: Vec<_> = std::ffi::OsStr::new(&format!("{}:\\\0", letter as char))
            .encode_wide()
            .collect();
        if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 5 | 6) {
            return Err("请选择本地磁盘上的图片。".into());
        }
    }
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        crate::maintenance::regular(parent, true).map_err(|_| IMAGE)?;
    }
    crate::maintenance::regular(path, false).map_err(|_| IMAGE)?;
    let file = std::fs::File::open(path).map_err(|_| IMAGE)?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IMAGE)?;
    decode(&bytes)
}

pub fn decode(bytes: &[u8]) -> Result<GrayFrame> {
    if bytes.len() > MAX_BYTES {
        return Err(LARGE.into());
    }
    let format = image::guess_format(bytes).map_err(|_| IMAGE)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp
    ) {
        return Err(IMAGE.into());
    }
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let (w, h) = reader().into_dimensions().map_err(|_| IMAGE)?;
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err(LARGE.into());
    }
    let mut r = reader();
    let mut limits = Limits::default();
    limits.max_alloc = Some(128 << 20);
    r.limits(limits);
    let pixels = r.decode().map_err(|_| IMAGE)?.into_luma8().into_raw();
    GrayFrame::new(w as _, h as _, Zeroizing::new(pixels))
}

pub struct QrTotpCandidate {
    pub label: String,
    pub issuer: String,
    pub account: String,
    pub uri: Zeroizing<String>,
    pub meta: TotpMeta,
}

impl QrTotpCandidate {
    pub fn confirmation(&self) -> String {
        let account = &self.account;
        let masked = if let Some((name, domain)) = account.split_once('@') {
            format!("{}***@{domain}", name.chars().next().unwrap_or('*'))
        } else if account.chars().count() > 8 {
            format!("{}***", account.chars().take(2).collect::<String>())
        } else {
            account.clone()
        };
        let source = if account.is_empty() {
            self.label.clone()
        } else if self.issuer.is_empty() || self.issuer == *account {
            masked
        } else {
            format!("{} · {masked}", self.issuer)
        };
        format!(
            "已导入两步验证：{source}（{} 位 / {} 秒）",
            self.meta.digits, self.meta.period
        )
    }
}

#[derive(Default)]
pub struct Scan {
    pub candidates: Vec<QrTotpCandidate>,
    pub skipped: usize,
    detected: bool,
}
impl Scan {
    fn add(&mut self, config: TotpConfig, issuer: &str, account: &str) {
        let meta = config.meta();
        let secret = config.secret_normalized();
        let uri = Zeroizing::new(format!(
            "otpauth://totp/Keyisle?secret={secret}&algorithm={}&digits={}&period={}",
            meta.algorithm.as_str(),
            meta.digits,
            meta.period
        ));
        if self.candidates.iter().any(|c| c.uri == uri) {
            return;
        }
        let clean = |s: &str| {
            let normalized = Zeroizing::new(
                s.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_uppercase())
                    .collect::<String>(),
            );
            if normalized.contains(secret) || s.contains("://") || s.contains('=') {
                return String::new();
            }
            s.trim()
                .chars()
                .filter(|c| {
                    !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
                .take(32)
                .collect::<String>()
        };
        let issuer = clean(issuer);
        let account = clean(account);
        let mut label = [issuer.as_str(), account.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        if label.is_empty() {
            label = format!("两步验证 {}", self.candidates.len() + 1)
        }
        self.candidates.push(QrTotpCandidate {
            label,
            issuer,
            account,
            uri,
            meta,
        });
    }

    fn payload(&mut self, uri: &str) -> Result<()> {
        self.detected = true;
        if uri.len() > MAX_INPUT_BYTES {
            return Err(BAD.into());
        }
        if let Some((endpoint, query)) = uri.split_once('?')
            && endpoint.eq_ignore_ascii_case("otpauth-migration://offline")
        {
            let mut values = query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .filter(|(key, _)| key.eq_ignore_ascii_case("data"));
            let (_, data) = values.next().ok_or(BAD)?;
            if data.is_empty() || values.next().is_some() || query.contains('#') {
                return Err(BAD.into());
            }
            let b64 = percent_decode_once(data)?;
            let encoding = if b64.ends_with('=') {
                BASE64
            } else {
                BASE64_NOPAD
            };
            let mut buf = Zeroizing::new(vec![0; encoding.decode_len(b64.len()).map_err(|_| BAD)?]);
            let n = encoding
                .decode_mut(b64.as_bytes(), &mut buf)
                .map_err(|_| BAD)?;
            let mut message = &buf[..n];
            let mut batch = Scan::default();
            while !message.is_empty() {
                match varint(&mut message)? {
                    10 => batch.entry(bytes(&mut message)?)?,
                    16 | 24 | 32 | 40 => {
                        varint(&mut message)?;
                    }
                    _ => return Err(BAD.into()),
                }
            }
            self.skipped += batch.skipped;
            for c in batch.candidates {
                if !self.candidates.iter().any(|old| old.uri == c.uri) {
                    self.candidates.push(c)
                }
            }
            return Ok(());
        }
        let prefix = uri.get(..15).unwrap_or_default();
        if prefix.eq_ignore_ascii_case("otpauth://hotp/")
            || uri
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("steam:"))
        {
            self.skipped += 1;
            return Ok(());
        }
        if !prefix.eq_ignore_ascii_case("otpauth://totp/") {
            return Err(BAD.into());
        }
        let (label, query) = uri[15..].split_once('?').ok_or(BAD)?;
        if query
            .split('&')
            .any(|p| p.eq_ignore_ascii_case("encoder=steam"))
        {
            self.skipped += 1;
            return Ok(());
        }
        let config = TotpConfig::parse(uri)?;
        let label = percent_decode_once(label)?;
        let (issuer, account) = label.split_once(':').unwrap_or(("", &label));
        let param = query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| k.eq_ignore_ascii_case("issuer"))
            .map(|(_, v)| percent_decode_once(v))
            .transpose()?;
        self.add(
            config,
            param.as_ref().map_or(issuer, |s| s.as_str()),
            account,
        );
        Ok(())
    }

    // Exactly two protobuf levels. Reject duplicate fields, groups and unexpected wire types.
    fn entry(&mut self, mut data: &[u8]) -> Result<()> {
        let (mut secret, mut name, mut issuer): (&[u8], &str, &str) = (&[], "", "");
        let (mut algo, mut digits, mut kind, mut seen) = (0, 0, 0, 0u32);
        while !data.is_empty() {
            let tag = varint(&mut data)?;
            if tag > 56 || seen & (1 << (tag >> 3)) != 0 {
                return Err(BAD.into());
            }
            seen |= 1 << (tag >> 3);
            match tag {
                10 => secret = bytes(&mut data)?,
                18 => name = std::str::from_utf8(bytes(&mut data)?).map_err(|_| BAD)?,
                26 => issuer = std::str::from_utf8(bytes(&mut data)?).map_err(|_| BAD)?,
                32 => algo = varint(&mut data)?,
                40 => digits = varint(&mut data)?,
                48 => kind = varint(&mut data)?,
                56 => {
                    varint(&mut data)?;
                }
                _ => return Err(BAD.into()),
            }
        }
        // Treat absent and explicit zero enum values alike for migration compatibility.
        if kind != 2 || algo > 3 || digits > 2 {
            self.skipped += 1;
            return Ok(());
        }
        if !(10..=64).contains(&secret.len()) {
            return Err(BAD.into());
        }
        let key = Zeroizing::new(BASE32_NOPAD.encode(secret));
        let config = TotpConfig::from_stored(
            &key,
            ["SHA1", "SHA1", "SHA256", "SHA512"][algo as usize],
            if digits == 2 { 8 } else { 6 },
            30,
        )?;
        self.add(config, issuer, name);
        Ok(())
    }

    fn finish(self) -> Result<Self> {
        if !self.candidates.is_empty() {
            Ok(self)
        } else if self.skipped > 0 {
            Err(UNSUPPORTED.into())
        } else if self.detected {
            Err(BAD.into())
        } else {
            Err("未检测到二维码，请尝试截取清晰完整的二维码。".into())
        }
    }
}

fn varint(data: &mut &[u8]) -> Result<u64> {
    let mut n = 0;
    for shift in (0..=63).step_by(7) {
        let (&b, rest) = data.split_first().ok_or(BAD)?;
        *data = rest;
        if shift == 63 && b > 1 {
            return Err(BAD.into());
        }
        n |= u64::from(b & 127) << shift;
        if b < 128 {
            return Ok(n);
        }
    }
    Err(BAD.into())
}
fn bytes<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = usize::try_from(varint(data)?).map_err(|_| BAD)?;
    let (value, rest) = data.split_at_checked(len).ok_or(BAD)?;
    *data = rest;
    Ok(value)
}

pub fn scan(frames: Vec<GrayFrame>) -> Result<Scan> {
    let mut result = Scan::default();
    for frame in frames {
        let (w, h) = (frame.width, frame.height);
        let before = result.candidates.len();
        for scale in [1, 2] {
            if scale == 2 && w.max(h) <= 1600 {
                break;
            }
            for invert in [0, 255] {
                if result.candidates.len() > before || w.min(h) / scale < 21 {
                    break;
                }
                let mut image =
                    rqrr::PreparedImage::prepare_from_greyscale(w / scale, h / scale, |x, y| {
                        frame.pixels[(y * w + x) * scale] ^ invert
                    });
                for grid in image.detect_grids() {
                    result.detected = true;
                    let mut raw = Zeroizing::new(Vec::with_capacity(MAX_INPUT_BYTES));
                    if grid.decode_to(&mut *raw).is_ok()
                        && let Ok(uri) = std::str::from_utf8(&raw)
                    {
                        let _ = result.payload(uri);
                    }
                }
            }
        }
    }
    result.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    const PNG: &[u8] = include_bytes!("../tests/fixtures/single.png");
    #[test]
    fn standard_and_inverted() {
        for invert in [0, 255] {
            let mut frame = decode(PNG).unwrap();
            for p in frame.pixels.iter_mut() {
                *p ^= invert
            }
            let scan = scan(vec![frame]).unwrap();
            assert_eq!(scan.candidates[0].label, "Orbit · Demo");
            assert_eq!(
                TotpConfig::parse(&scan.candidates[0].uri)
                    .unwrap()
                    .secret_normalized(),
                "JBSWY3DPEHPK3PXP"
            );
        }
    }
    #[test]
    fn confirmation_masks_accounts_and_rejects_secret_labels() {
        for (label, expected) in [
            (
                "Orbit:alice%40example.invalid",
                "Orbit · a***@example.invalid",
            ),
            ("工作室:很长的账号测试字符串", "工作室 · 很长***"),
            ("Orbit:Demo", "Orbit · Demo"),
            ("JBSWY3DPEHPK3PXP", "两步验证 1"),
        ] {
            let mut scan = Scan::default();
            scan.payload(&format!("otpauth://totp/{label}?secret=JBSWY3DPEHPK3PXP"))
                .unwrap();
            assert_eq!(
                scan.candidates[0].confirmation(),
                format!("已导入两步验证：{expected}（6 位 / 30 秒）")
            );
        }
    }
    #[test]
    fn migration_image() {
        let scan = scan(vec![
            decode(include_bytes!("../tests/fixtures/migration.png")).unwrap(),
        ])
        .unwrap();
        assert_eq!(scan.candidates.len(), 2);
        assert_eq!(scan.candidates[1].meta.digits, 8);
    }
    #[test]
    fn migration_proto3_defaults_and_query_parameters() {
        for fields in [vec![], vec![32, 0], vec![40, 0], vec![32, 0, 40, 0]] {
            let mut batch = vec![10, 14 + fields.len() as u8, 10, 10];
            batch.extend([255; 10]);
            batch.extend(fields);
            batch.extend([48, 2]);
            let data = BASE64
                .encode(&batch)
                .replace('/', "%2F")
                .replace('=', "%3D");
            let mut scan = Scan::default();
            scan.payload(&format!(
                "OtpAuth-Migration://OFFLINE?v=1&DaTa={data}&other=x=y"
            ))
            .unwrap();
            assert_eq!(scan.skipped, 0);
            assert_eq!(scan.candidates.len(), 1);
            let meta = scan.candidates[0].meta;
            assert_eq!(
                (meta.algorithm.as_str(), meta.digits, meta.period),
                ("SHA1", 6, 30)
            );
        }
    }

    #[test]
    fn migration_rejects_ambiguous_data_and_unsupported_digits() {
        for query in ["other=data", "data=", "data=EAE=&DATA=EAE="] {
            let mut scan = Scan::default();
            assert!(
                scan.payload(&format!("otpauth-migration://offline?{query}"))
                    .is_err()
            );
        }
        let mut scan = Scan::default();
        scan.entry(&[10, 10, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 40, 3, 48, 2])
            .unwrap();
        assert_eq!(scan.finish().err().unwrap(), UNSUPPORTED);
    }

    #[test]
    fn migration_filter_and_dedup() {
        let mut batch = Vec::new();
        for (algo, kind) in [(3, 2), (3, 2), (4, 2), (1, 1)] {
            batch.extend([10, 18, 10, 10]);
            batch.extend([42; 10]);
            batch.extend([32, algo, 40, 1, 48, kind]);
            let mut scan = Scan::default();
            scan.payload(&format!(
                "otpauth-migration://offline?data={}",
                BASE64.encode(&batch)
            ))
            .unwrap();
            assert_eq!(scan.candidates.len(), 1);
            assert_eq!(scan.skipped, (batch.len() / 20).saturating_sub(2));
        }
        let mut scan = Scan::default();
        scan.entry(&batch[42..60]).unwrap();
        assert_eq!(scan.finish().err().unwrap(), UNSUPPORTED);
        assert!(varint(&mut &[255; 10][..]).is_err());
        assert!(bytes(&mut &[5, 0][..]).is_err());
    }
    #[test]
    fn invalid_and_unsupported_payloads_never_show_secrets() {
        let mut invalid = Scan::default();
        assert!(invalid.payload("https://example.invalid").is_err());
        assert_eq!(invalid.finish().err().unwrap(), BAD);
        for uri in [
            "steam://ABC",
            "otpauth://hotp/demo",
            "otpauth://totp/demo?secret=JBSWY3DPEHPK3PXP&encoder=steam",
        ] {
            let mut scan = Scan::default();
            scan.payload(uri).unwrap();
            assert_eq!(scan.finish().err().unwrap(), UNSUPPORTED);
        }
        let mut scan = Scan::default();
        scan.payload("otpauth://totp/JBSWY3DPEHPK3PXP?secret=JBSWY3DPEHPK3PXP")
            .unwrap();
        assert!(!scan.candidates[0].label.contains("JBSWY"));
    }
    #[test]
    fn rejects_bad_images() {
        assert!(decode(b"broken").is_err());
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_err());
        let mut buf = Cursor::new(Vec::new());
        image::GrayImage::new(4097, 1)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        assert_eq!(decode(buf.get_ref()).err().unwrap(), LARGE);
    }
}

/// Packed Windows DIB. Unlike a BMP file there is no file header or pixel offset.
pub fn dib(data: &[u8]) -> Result<GrayFrame> {
    if data.len() < 40 {
        return Err(IMAGE.into());
    }
    let word = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let header = word(0) as usize;
    let w = word(4) as usize;
    let height = word(8) as i32;
    let h = height.unsigned_abs() as usize;
    let stride = (word(12) >> 16) as usize / 8;
    if !matches!(header, 40 | 52 | 56 | 108 | 124)
        || data.len() < header
        || !matches!(word(12), 0x180001 | 0x200001)
        || w == 0
        || h == 0
        || w > 4096
        || h > 4096
        || word(32) != 0
    {
        return Err(IMAGE.into());
    }
    let mut offset = header;
    let masks = match word(16) {
        0 => [0xff0000, 0xff00, 0xff],
        3 if data.len() >= 52 => {
            if header == 40 {
                offset += 12
            }
            [word(40), word(44), word(48)]
        }
        _ => return Err(IMAGE.into()),
    };
    let mut used = 0;
    for mask in masks {
        if mask == 0
            || mask & used != 0
            || (stride == 3 && mask > 0xffffff)
            || mask.count_ones() != (mask >> mask.trailing_zeros()).trailing_ones()
        {
            return Err(IMAGE.into());
        }
        used |= mask;
    }
    let pitch = (w * stride).next_multiple_of(4);
    let rows = data.get(offset..offset + h * pitch).ok_or(IMAGE)?;
    let mut pixels = Zeroizing::new(Vec::with_capacity(w * h));
    for y in 0..h {
        let row = if height < 0 { y } else { h - 1 - y };
        for p in rows[row * pitch..][..w * stride].chunks_exact(stride) {
            let value = u32::from_le_bytes([p[0], p[1], p[2], p.get(3).copied().unwrap_or(0)]);
            let [r, g, b] =
                masks.map(|mask| (u64::from(value & mask) * 255 / u64::from(mask)) as u32);
            pixels.push(((77 * r + 150 * g + 29 * b) >> 8) as u8);
        }
    }
    GrayFrame::new(w, h, pixels)
}

#[test]
fn dib_rows_masks_and_truncation() {
    for (header, bpp, height, fields) in [(40usize, 24, -2i32, 0), (124, 32, 2, 3), (40, 32, -2, 3)]
    {
        let offset = if fields == 3 { header.max(52) } else { header };
        let mut data = vec![0; offset + 8];
        for (pos, val) in [
            (0, header as u32),
            (4, 1),
            (8, height as u32),
            (12, 1 | (bpp << 16)),
            (16, fields),
        ] {
            data[pos..pos + 4].copy_from_slice(&val.to_le_bytes());
        }
        if fields == 3 {
            data[40] = 255;
            data[45] = 255;
            data[50] = 255
        }
        data[offset] = 255;
        let frame = dib(&data).unwrap();
        assert_eq!(
            frame.pixels[usize::from(height > 0)],
            if fields == 3 { 76 } else { 28 }
        );
        data.pop();
        assert!(dib(&data).is_err());
    }
}
