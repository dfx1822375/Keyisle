//! Bounded local search over public credential metadata only.
use pinyin::ToPinyinMulti;

fn normalized(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap(),
            '\u{3000}' => ' ',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ü' { 'v' } else { c })
        .collect()
}
fn compact(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

#[derive(Clone, Default)]
struct Spelling {
    full: String,
    initials: String,
    full_positions: Vec<usize>,
    initial_positions: Vec<usize>,
}
impl Spelling {
    fn push(&mut self, syllable: &str, position: usize) {
        let Some(first) = syllable.chars().next() else {
            return;
        };
        self.full.push_str(syllable);
        self.initials.push(first);
        self.full_positions
            .extend(std::iter::repeat_n(position, syllable.chars().count()));
        self.initial_positions.push(position);
    }
}

/// Pre-computed search representation for a single public metadata field.
#[derive(Clone, Default)]
pub struct PreparedField {
    field: String,
    original: String,
    variants: Vec<Spelling>,
}

impl PreparedField {
    pub fn new(raw: &str) -> Self {
        let field = normalized(raw);
        let original = compact(&field);
        let variants = if field.chars().any(|c| c.to_pinyin_multi().is_some()) {
            pronunciations(&original)
        } else {
            Vec::new()
        };
        Self {
            field,
            original,
            variants,
        }
    }
}

fn pronunciations(text: &str) -> Vec<Spelling> {
    let mut variants = vec![Spelling::default()];
    for (position, ch) in text.chars().enumerate() {
        let syllables: Vec<_> = ch
            .to_pinyin_multi()
            .map(|p| {
                p.into_iter()
                    .map(|v| normalized(v.plain()))
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| vec![ch.to_string()]);
        if syllables.len() == 1 || variants.len() == 16 {
            for variant in &mut variants {
                variant.push(&syllables[0], position);
            }
            continue;
        }
        let mut next = Vec::new();
        // Bound polyphonic combinations to 16 so worst-case expansion stays O(1).
        for syllable in &syllables {
            for variant in &variants {
                if next.len() == 16 {
                    break;
                }
                let mut variant = variant.clone();
                variant.push(syllable, position);
                next.push(variant);
            }
            if next.len() == 16 {
                break;
            }
        }
        variants = next;
    }
    variants
}

fn one_edit(a: &[u8], b: &[u8]) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let mut i = 0;
    while i < a.len().min(b.len()) && a[i] == b[i] {
        i += 1;
    }
    if i == a.len().min(b.len()) {
        return true;
    }
    if a.len() == b.len() {
        a[i + 1..] == b[i + 1..]
            || (i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i] && a[i + 2..] == b[i + 2..])
    } else if a.len() < b.len() {
        a[i..] == b[i + 1..]
    } else {
        a[i + 1..] == b[i..]
    }
}

fn best_subsequence(text: &str, token: &str) -> Option<(i32, Vec<usize>)> {
    let query: Vec<_> = token.chars().collect();
    if query.is_empty() {
        return None;
    }
    let chars: Vec<_> = text.chars().collect();
    let max_gaps = query.len() * 3 + 4;
    let mut best: Option<(i32, Vec<usize>)> = None;
    let mut starts_tried = 0usize;
    for start in 0..chars.len() {
        if chars[start] != query[0] {
            continue;
        }
        starts_tried += 1;
        if starts_tried > 8 {
            break;
        }
        let mut positions = Vec::with_capacity(query.len());
        positions.push(start);
        let mut matched = 1;
        for (offset, &ch) in chars[start + 1..].iter().enumerate() {
            if matched < query.len() && ch == query[matched] {
                positions.push(start + 1 + offset);
                matched += 1;
                if matched == query.len() {
                    break;
                }
            }
        }
        if matched < query.len() {
            break;
        }
        let last = *positions.last().unwrap();
        let gaps = last - start + 1 - query.len();
        if gaps <= max_gaps {
            let score = 600 - (gaps * 8 + start.min(40)) as i32;
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, positions));
            }
        }
    }
    best
}

fn text_score(text: &str, token: &str) -> Option<i32> {
    if text == token {
        return Some(1000);
    }
    if text.starts_with(token) {
        return Some(900);
    }
    if let Some(position) = text.find(token) {
        return Some(800 - position.min(80) as i32);
    }
    if let Some((score, _)) = best_subsequence(text, token) {
        return Some(score);
    }
    if token.is_ascii() && (4..=32).contains(&token.len()) {
        if text
            .split(|c: char| !c.is_alphanumeric())
            .take(128)
            .any(|word| word.is_ascii() && one_edit(token.as_bytes(), word.as_bytes()))
        {
            return Some(400);
        }
    }
    None
}

pub fn query_tokens(query: &str) -> Option<Vec<String>> {
    let query = normalized(query);
    if query.chars().count() > 128 {
        return None;
    }
    let tokens: Vec<_> = query
        .split_whitespace()
        .map(|part| compact(part))
        .filter(|s| !s.is_empty())
        .take(17)
        .collect();
    (tokens.len() <= 16).then_some(tokens)
}

pub fn score_prepared(query: &str, fields: &[(&PreparedField, i32)]) -> Option<i32> {
    score_tokens(&query_tokens(query)?, fields)
}

pub(crate) fn score_tokens(tokens: &[String], fields: &[(&PreparedField, i32)]) -> Option<i32> {
    if tokens.is_empty() {
        return Some(0);
    }
    let mut best = vec![None; tokens.len()];
    for (prepared, weight) in fields {
        for (i, token) in tokens.iter().enumerate() {
            let raw = text_score(&prepared.original, token)
                .or_else(|| text_score(&prepared.field, token));
            let pinyin = prepared
                .variants
                .iter()
                .flat_map(|variant| {
                    [
                        text_score(&variant.full, token).map(|n| n - 50),
                        text_score(&variant.initials, token).map(|n| n - 90),
                    ]
                })
                .flatten()
                .max();
            if let Some(value) = raw.into_iter().chain(pinyin).max() {
                best[i] = Some(best[i].map_or(value + weight, |old: i32| old.max(value + weight)));
            }
        }
    }
    best.into_iter()
        .try_fold(0, |sum, n| n.map(|value| sum + value))
}

pub fn score(query: &str, fields: &[(&str, i32)]) -> Option<i32> {
    let tokens = query_tokens(query)?;
    if tokens.is_empty() {
        return Some(0);
    }
    let prepared: Vec<(PreparedField, i32)> = fields
        .iter()
        .map(|(text, weight)| (PreparedField::new(text), *weight))
        .collect();
    let refs: Vec<(&PreparedField, i32)> = prepared.iter().map(|(p, w)| (p, *w)).collect();
    score_tokens(&tokens, &refs)
}

fn match_positions(text: &str, token: &str) -> Option<Vec<usize>> {
    if let Some(byte) = text.find(token) {
        let start = text[..byte].chars().count();
        return Some((start..start + token.chars().count()).collect());
    }
    if let Some((_, positions)) = best_subsequence(text, token) {
        return Some(positions);
    }
    if token.is_ascii() && (4..=32).contains(&token.len()) {
        let mut offset = 0;
        for word in text
            .split_inclusive(|c: char| !c.is_alphanumeric())
            .take(128)
        {
            let trimmed = word.trim_end_matches(|c: char| !c.is_alphanumeric());
            if trimmed.is_ascii() && one_edit(token.as_bytes(), trimmed.as_bytes()) {
                return Some((offset..offset + trimmed.chars().count()).collect());
            }
            offset += word.chars().count();
        }
    }
    None
}

/// Original visible characters with match spans; never accepts credential secrets.
pub fn highlights(query: &str, text: &str) -> Vec<(String, bool)> {
    highlights_for_tokens(&query_tokens(query).unwrap_or_default(), text)
}

pub fn highlights_for_tokens(tokens: &[String], text: &str) -> Vec<(String, bool)> {
    if tokens.is_empty() {
        return vec![(text.to_string(), false)];
    }
    let chars: Vec<_> = text.chars().collect();
    let mut marks = vec![false; chars.len()];
    let mut original = String::new();
    let mut origin = Vec::new();
    let mut raw = String::new();
    let mut raw_origin = Vec::new();
    for (position, ch) in chars.iter().enumerate() {
        for folded in normalized(&ch.to_string()).chars() {
            raw.push(folded);
            raw_origin.push(position);
            if folded.is_alphanumeric() {
                original.push(folded);
                origin.push(position);
            }
        }
    }
    let variants = if original.chars().any(|c| c.to_pinyin_multi().is_some()) {
        pronunciations(&original)
    } else {
        Vec::new()
    };
    let identity: Vec<_> = (0..origin.len()).collect();
    let raw_identity: Vec<_> = (0..raw_origin.len()).collect();
    for token in tokens {
        let mut candidates = vec![
            (&original, identity.as_slice(), origin.as_slice(), 0),
            (&raw, raw_identity.as_slice(), raw_origin.as_slice(), 0),
        ];
        for variant in &variants {
            candidates.push((&variant.full, &variant.full_positions, &origin, 50));
            candidates.push((&variant.initials, &variant.initial_positions, &origin, 90));
        }
        if let Some((_, positions, mapping, source)) = candidates
            .into_iter()
            .filter_map(|(text, mapping, source, penalty)| {
                text_score(text, token)
                    .zip(match_positions(text, token))
                    .map(|(score, positions)| (score - penalty, positions, mapping, source))
            })
            .max_by_key(|(score, _, _, _)| *score)
        {
            for position in positions {
                if let Some(index) = mapping.get(position).and_then(|p| source.get(*p)) {
                    marks[*index] = true;
                }
            }
        }
    }
    let mut spans: Vec<(String, bool)> = Vec::new();
    for (ch, hit) in chars.into_iter().zip(marks) {
        if spans.last().is_none_or(|(_, marked)| *marked != hit) {
            spans.push((String::new(), hit));
        }
        spans.last_mut().unwrap().0.push(ch);
    }
    spans
}

pub fn highlighted_markdown(query: &str, text: &str) -> String {
    let mut result = String::new();
    for (part, hit) in highlights(query, text) {
        if hit {
            result.push_str("**");
        }
        for ch in part.chars() {
            if "\\*_`[]()<>!#|+-.~&={}:".contains(ch) {
                result.push('\\');
            }
            result.push(ch);
        }
        if hit {
            result.push_str("**");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn highlight_maps_pinyin_and_initials_back_to_chinese_and_escapes_markup() {
        assert_eq!(
            highlights("yx", "企业邮箱"),
            vec![("企业".into(), false), ("邮箱".into(), true)]
        );
        assert_eq!(
            highlights("youxiang", "企业邮箱"),
            highlights("yx", "企业邮箱")
        );
        assert!(highlights("yinhang", "银行重庆").contains(&("银行".into(), true)));
        assert_eq!(
            highlights("atrsut", "aTrust"),
            vec![("aTrust".into(), true)]
        );
        assert_eq!(
            highlights("ＶＰＮ", "Work VPN"),
            vec![("Work ".into(), false), ("VPN".into(), true)]
        );
        assert_eq!(
            highlighted_markdown("", "[name](url)*"),
            "\\[name\\]\\(url\\)\\*"
        );
        assert_eq!(
            highlights("usre", "demo.user"),
            vec![("demo.".into(), false), ("user".into(), true)]
        );
        assert_eq!(
            highlights("chorme", "Chrome 示例"),
            vec![("Chrome".into(), true), (" 示例".into(), false)]
        );
        assert_eq!(highlights("unknown", "邮箱"), vec![("邮箱".into(), false)]);
    }
    #[test]
    fn searches_chinese_pinyin_initials_width_typos_and_later_subsequences() {
        let fields = [("企业邮箱", 120), ("工作 VPN", 90), ("demo.user", 100)];
        for query in ["邮箱", "qiye youxiang", "qyyx", "yx", "ＶＰＮ", "demo VPN"] {
            assert!(score(query, &fields).is_some(), "{query}");
        }
        assert!(score("yinhang chongqing", &[("银行重庆", 120)]).is_some());
        assert!(score("atrsut", &[("aTrust", 120)]).is_some());
        assert!(score("mpd", &[("my_very_long_prefix_mpd", 120)]).is_some());
        assert_eq!(
            highlights("mpd", "my_very_long_prefix_mpd"),
            vec![("my_very_long_prefix_".into(), false), ("mpd".into(), true)]
        );
        assert!(score("xyzq", &fields).is_none());
        assert!(score(&"a".repeat(129), &fields).is_none());
        assert!(score("yx", &[(&format!("{}邮箱", "工作".repeat(2000)), 120)]).is_some());
        assert!(
            score("atrust", &[("aTrust", 120)]) > score("atrust", &[("a---t--r--u--s--t", 90)])
        );
        assert!(score("vpn", &[("VPN", 120)]) > score("vpn", &[("VPN", 90)]));
    }
}

pub(crate) fn web_host(address: &str) -> Option<&str> {
    let address = address.trim();
    let (address, has_scheme) = match address.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") =>
        {
            (rest, true)
        }
        Some(_) => return None,
        None => (address, false),
    };
    let authority = address.split(['/', '?', '#']).next()?;
    let host = authority.split(':').next()?.trim_end_matches('.');
    if authority.contains('@')
        || host.is_empty()
        || (!has_scheme && !host.contains('.'))
        || !host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'))
    {
        return None;
    }
    Some(host)
}

const BROWSER_SUFFIXES: [&str; 9] = [
    "google chrome",
    "microsoft edge",
    "mozilla firefox",
    "firefox",
    "brave",
    "chromium",
    "opera",
    "vivaldi",
    "360安全浏览器",
];

/// Strip a trailing browser brand suffix while preserving the original page title casing.
pub fn strip_browser_suffix(title: &str) -> String {
    // Edge separates its brand with U+200B; drop it before matching suffixes.
    let cleaned = title.replace('\u{200b}', "");
    let trimmed = cleaned.trim();
    for suffix in BROWSER_SUFFIXES {
        let len = suffix.len();
        if trimmed.len() >= len && trimmed.is_char_boundary(trimmed.len() - len) {
            let (head, tail) = trimmed.split_at(trimmed.len() - len);
            if tail.eq_ignore_ascii_case(suffix)
                && let Some(rest) = head.trim_end().strip_suffix(['-', '–', '—', '|'])
            {
                return rest.trim_end().to_owned();
            }
        }
    }
    trimmed.to_owned()
}

pub struct WindowTitle(String);

impl WindowTitle {
    pub fn new(title: &str) -> Self {
        Self(strip_browser_suffix(title).to_lowercase())
    }

    pub fn score(&self, name: &str, url: &str) -> u8 {
        let host = web_host(url).map(str::to_lowercase);
        let host = host.as_deref().map(|s| s.trim_start_matches("www."));
        if let Some(host) = host
            && host.contains('.')
            && self.contains(host, true)
        {
            return 3;
        }
        let name = name.trim().to_lowercase();
        if informative(&name) && self.contains(&name, false) {
            return 2;
        }
        if let Some((labels, _)) = host.and_then(|h| h.rsplit_once('.'))
            && labels
                .split('.')
                .any(|label| informative(label) && self.contains(label, false))
        {
            return 1;
        }
        0
    }

    fn contains(&self, needle: &str, domain: bool) -> bool {
        let boundary = |c: char| !c.is_alphanumeric() && (!domain || !matches!(c, '.' | '-'));
        self.0.match_indices(needle).any(|(start, matched)| {
            (!needle.starts_with(|c: char| c.is_ascii_alphanumeric())
                || self.0[..start].chars().next_back().is_none_or(boundary))
                && (!needle.ends_with(|c: char| c.is_ascii_alphanumeric())
                    || self.0[start + matched.len()..]
                        .chars()
                        .next()
                        .is_none_or(boundary))
        })
    }
}

fn informative(word: &str) -> bool {
    let min_length = if word.is_ascii() { 4 } else { 2 };
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .take(min_length)
        .count()
        == min_length
        && !matches!(
            word,
            "login"
                | "sign in"
                | "account"
                | "home"
                | "portal"
                | "mail"
                | "chrome"
                | "edge"
                | "admin"
                | "auth"
                | "cloud"
                | "console"
                | "signin"
                | "secure"
                | "online"
                | "管理后台"
                | "登录"
                | "首页"
                | "账号"
                | "邮箱"
        )
}

#[test]
fn ranks_window_title_without_partial_brand_or_domain() {
    let title = WindowTitle::new("Sign in to GitHub · github.com - Google Chrome");
    assert_eq!(title.score("Work", "https://www.github.com/session"), 3);
    assert_eq!(title.score("GitHub", ""), 2);
    assert_eq!(title.score("Another", "https://github.enterprise.org"), 1);
    assert_eq!(title.score("Chrome", ""), 0);
    assert_eq!(
        WindowTitle::new("notgithub.com").score("GitHub", "https://github.com"),
        0
    );
    assert_eq!(
        WindowTitle::new("欢迎登录企业邮箱").score("企业邮箱", ""),
        2
    );
    // Browser branding at the end of every tab title must not rank brand accounts.
    let docs = WindowTitle::new("Project Docs - Google Chrome");
    assert_eq!(docs.score("Google", ""), 0);
    assert_eq!(
        WindowTitle::new("Inbox - Personal - Microsoft\u{200b} Edge").score("Microsoft", ""),
        0
    );
    assert_eq!(
        WindowTitle::new("Sign in - Google Accounts - Google Chrome").score("Google", ""),
        2
    );
    assert_eq!(
        WindowTitle::new("Admin Console - Google Chrome").score("Other", "https://admin.example.org"),
        0
    );
    // Long titles (>160 chars) must strip the trailing browser name before truncation.
    let long_title = format!("{} - Google Chrome", "A".repeat(151));
    assert_eq!(WindowTitle::new(&long_title).score("Google", ""), 0);
    let display: String = strip_browser_suffix(&long_title).chars().take(160).collect();
    assert_eq!(display, "A".repeat(151));
}
