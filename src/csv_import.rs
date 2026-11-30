use crate::vault::Credential;
use std::{fs::File, io::Read, path::Path};
use zeroize::Zeroizing;

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_RECORDS: usize = 10_000;
const INVALID_CSV: &str = "CSV 格式无效，请检查逗号和引号后重试。";

#[derive(Default)]
pub struct Import {
    pub records: Vec<Credential>,
    pub duplicates: usize,
    pub skipped: usize,
}

pub enum ParsedCsv {
    Ready(Import),
    Ambiguous { standard: Import, legacy: Import },
}

fn imports_equal(left: &Import, right: &Import) -> bool {
    left.skipped == right.skipped
        && left.records.len() == right.records.len()
        && left
            .records
            .iter()
            .zip(&right.records)
            .all(|(a, b)| {
                a.title == b.title
                    && a.username == b.username
                    && a.password.as_str() == b.password.as_str()
                    && a.category == b.category
                    && a.tags == b.tags
                    && a.url == b.url
                    && a.notes == b.notes
                    && a.sensitive == b.sensitive
            })
}

pub fn read(path: &Path) -> Result<ParsedCsv, String> {
    let mut bytes = Zeroizing::new(Vec::new());
    let file = File::open(path).map_err(|_| "无法打开 CSV 文件。")?;
    let meta = file.metadata().map_err(|_| "无法读取 CSV 文件。")?;
    if !meta.is_file() {
        return Err("请选择普通 CSV 文件。".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("CSV 文件超过 8 MB，请分批导入。".into());
    }
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取 CSV 文件。")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("CSV 文件超过 8 MB，请分批导入。".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "请将 CSV 保存为 UTF-8 编码。")?;
    parse(text)
}

fn row(source: &mut &[u8], legacy_keepass: bool) -> Result<Vec<Zeroizing<String>>, String> {
    let mut fields = Vec::new();
    loop {
        if fields.len() >= 128 {
            return Err("CSV 列数过多。".into());
        }
        let mut field = Zeroizing::new(Vec::new());
        if let [b'"', rest @ ..] = *source {
            *source = rest;
            loop {
                match *source {
                    [b'"', b'"', remaining @ ..] if !legacy_keepass => {
                        field.push(b'"');
                        *source = remaining;
                    }
                    [b'\\', next @ (b'"' | b'\\'), remaining @ ..] if legacy_keepass => {
                        field.push(*next);
                        *source = remaining;
                    }
                    [b'"', remaining @ ..] => {
                        *source = remaining;
                        break;
                    }
                    [next, remaining @ ..] => {
                        field.push(*next);
                        *source = remaining;
                    }
                    [] => return Err(INVALID_CSV.into()),
                }
            }
        } else {
            let end = source
                .iter()
                .position(|c| matches!(c, b',' | b'\r' | b'\n' | b'"'))
                .unwrap_or(source.len());
            field.extend_from_slice(&source[..end]);
            *source = &source[end..];
        }
        fields.push(Zeroizing::new(
            String::from_utf8(std::mem::take(&mut *field)).map_err(|_| INVALID_CSV)?,
        ));
        match *source {
            [b',', remaining @ ..] => *source = remaining,
            [b'\r', b'\n', remaining @ ..] | [b'\r' | b'\n', remaining @ ..] => {
                *source = remaining;
                return Ok(fields);
            }
            [] => return Ok(fields),
            _ => return Err(INVALID_CSV.into()),
        }
    }
}

fn parse(input: &str) -> Result<ParsedCsv, String> {
    let mut probe = input
        .trim_start_matches('\u{feff}')
        .trim_start_matches(['\r', '\n'])
        .as_bytes();
    let headers: Vec<_> = row(&mut probe, false)?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let keepass_headers =
        headers.iter().any(|h| h == "account") && headers.iter().any(|h| h == "login name");
    if !keepass_headers {
        return parse_with(input, false).map(ParsedCsv::Ready);
    }
    match (parse_with(input, false), parse_with(input, true)) {
        (Ok(standard), Err(_)) => Ok(ParsedCsv::Ready(standard)),
        (Err(_), Ok(legacy)) => Ok(ParsedCsv::Ready(legacy)),
        (Ok(standard), Ok(legacy)) => {
            if imports_equal(&standard, &legacy) {
                Ok(ParsedCsv::Ready(standard))
            } else {
                Ok(ParsedCsv::Ambiguous { standard, legacy })
            }
        }
        (Err(err), Err(_)) => Err(err),
    }
}

fn parse_with(input: &str, legacy_keepass: bool) -> Result<Import, String> {
    let mut source = input
        .trim_start_matches('\u{feff}')
        .trim_start_matches(['\r', '\n'])
        .as_bytes();
    let headers: Vec<_> = row(&mut source, false)?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let column = |aliases: &[&str]| {
        aliases
            .iter()
            .find_map(|alias| headers.iter().position(|h| h == alias))
    };
    let user = column(&[
        "login_username",
        "username",
        "user name",
        "login name",
        "login",
    ])
    .ok_or("无法识别 CSV 用户名列，请使用支持的密码导出格式。")?;
    let password = column(&["login_password", "password"]).ok_or("无法识别 CSV 密码列。")?;
    let kind = column(&["type"]);
    let title = column(&["name", "title", "account"]);
    let url = column(&["login_uri", "url", "web site", "website"]);
    let notes = column(&["notes", "note", "comments", "comment"]);
    let category = column(&["folder", "group", "collections", "category"]);
    let tags = column(&["tags"]);
    let reprompt = column(&["reprompt"]);
    let mut result = Import::default();
    for index in 0.. {
        if source.is_empty() {
            break;
        }
        if index >= MAX_RECORDS {
            return Err("CSV 超过 10000 行，请分批导入。".into());
        }
        let mut cells = row(&mut source, legacy_keepass)?;
        if cells.iter().all(|field| field.is_empty()) {
            continue;
        }
        if cells.len() != headers.len()
            || cells
                .iter()
                .any(|field| field.len() > 65536 || field.contains('\0'))
            || cells[password].is_empty()
        {
            result.skipped += 1;
            continue;
        }
        let field = |index: Option<usize>| index.map(|i| cells[i].as_str()).unwrap_or("");
        if kind.is_some() && !field(kind).trim().eq_ignore_ascii_case("login") {
            result.skipped += 1;
            continue;
        }
        let address = field(url).trim();
        let name = field(title).trim();
        let name = if !name.is_empty() {
            name
        } else {
            crate::search::web_host(address).unwrap_or(cells[user].trim())
        };
        if name.is_empty() {
            result.skipped += 1;
            continue;
        }
        let mut record = Credential {
            title: name.into(),
            username: cells[user].to_string(),
            category: field(category).trim().into(),
            tags: field(tags).into(),
            url: address.into(),
            notes: field(notes).into(),
            sensitive: field(reprompt).trim() == "1",
            ..Credential::default()
        };
        record.password = std::mem::take(&mut cells[password]);
        result.records.push(record);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unwrap_ready(parsed: ParsedCsv) -> Import {
        match parsed {
            ParsedCsv::Ready(import) => import,
            ParsedCsv::Ambiguous { .. } => panic!("expected unambiguous CSV"),
        }
    }

    #[test]
    fn browser_bitwarden_and_keepass_exports() {
        let browser = unwrap_ready(parse("\u{feff}name,url,username,password,note\r\n,https://example.com/a,u,\" a,\"\"b\"\" \",\"first\r\nsecond\"\r\n").unwrap());
        assert_eq!(browser.records[0].title, "example.com");
        assert_eq!(browser.records[0].password.as_str(), " a,\"b\" ");
        assert_eq!(browser.records[0].notes, "first\r\nsecond");
        let bitwarden = unwrap_ready(parse("folder,type,name,notes,login_uri,login_username,login_password,reprompt\nWork,login,Email,,example.org,a,p,1\n, note,Hidden,secret,,,,\n").unwrap());
        assert_eq!(bitwarden.skipped, 1);
        assert_eq!(bitwarden.records[0].category, "Work");
        assert!(bitwarden.records[0].sensitive);
        let keepass = unwrap_ready(parse(concat!(
            r#""Group","Account","Login Name","Password","Web Site","Comments""#,
            "\n",
            r#""Work","Email","user","p\"a\\b","https://example.org","""#
        ))
        .unwrap());
        assert_eq!(keepass.records[0].password.as_str(), "p\"a\\b");
        assert_eq!(keepass.records[0].category, "Work");
        // Legacy KeePass 1.x: escaped quote immediately followed by comma inside a field.
        let legacy_quote_comma = unwrap_ready(parse(concat!(
            r#""Account","Login Name","Password","Web Site""#,
            "\n",
            r#""Email","user","a\",b","https://example.org""#
        ))
        .unwrap());
        assert_eq!(legacy_quote_comma.records[0].password.as_str(), "a\",b");
        // RFC KeePass 2.x: trailing backslash before closing quote.
        let trailing = unwrap_ready(parse(concat!(
            r#""Account","Login Name","Password","Web Site""#,
            "\n",
            r#""Email","user","ends\","https://example.org""#
        ))
        .unwrap());
        assert_eq!(trailing.records[0].password.as_str(), "ends\\");
        assert_eq!(trailing.records[0].url, "https://example.org");
        // RFC KeePass 2.x: backslash immediately followed by RFC-escaped double quote.
        let rfc_bs_quote = unwrap_ready(parse(concat!(
            r#""Account","Login Name","Password","Web Site""#,
            "\n",
            r#""Email","user","a\""b","https://example.org""#
        ))
        .unwrap());
        assert_eq!(rfc_bs_quote.records[0].password.as_str(), "a\\\"b");
        // Ambiguous: double backslash under KeePass headers is valid in both RFC and legacy with different passwords.
        let ambiguous = parse(concat!(
            r#""Account","Login Name","Password","Web Site""#,
            "\n",
            r#""Email","user","a\\b","https://example.org""#
        ))
        .unwrap();
        match ambiguous {
            ParsedCsv::Ambiguous { standard, legacy } => {
                assert_eq!(standard.records[0].password.as_str(), r"a\\b");
                assert_eq!(legacy.records[0].password.as_str(), r"a\b");
            }
            ParsedCsv::Ready(_) => panic!("expected ambiguous KeePass format"),
        }
        assert!(parse("name,username,password\nmail,u,\"unterminated").is_err());
        assert!(parse("name,username,password\nmail,u,\"quoted\"suffix").is_err());
    }
}
