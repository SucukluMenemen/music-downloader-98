//! Word matching shared by Soulseek, YouTube and the "already downloaded?" check.
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

pub const BAD_WORDS: &[&str] = &[
    "remix", "live", "instrumental", "karaoke", "acapella", "cover", "edit", "mix", "sped", "slowed",
    "nightcore", "remaster", "vs", "mashup", "bootleg", "tribute",
];
const STOP_WORDS: &[&str] = &["the", "a", "and", "feat", "ft", "featuring", "with"];

/// Letters that don't break down into a plain one (Turkish ı, Nordic ø...): "Aydın" must become
/// "aydin", not "aydn".
fn translit(c: char, out: &mut String) {
    match c {
        'ı' => out.push('i'),
        'İ' => out.push('I'),
        'ø' => out.push('o'),
        'Ø' => out.push('O'),
        'ß' => out.push_str("ss"),
        'æ' => out.push_str("ae"),
        'Æ' => out.push_str("AE"),
        'œ' => out.push_str("oe"),
        'đ' | 'ð' => out.push('d'),
        'Đ' => out.push('D'),
        'ł' => out.push('l'),
        'Ł' => out.push('L'),
        'þ' => out.push_str("th"),
        _ => out.push(c),
    }
}

/// Lower-case ASCII words separated by single spaces.
pub fn norm(s: &str) -> String {
    let mut t = String::with_capacity(s.len());
    for c in s.chars() {
        translit(c, &mut t);
    }
    let ascii: String = t.nfkd().filter(char::is_ascii).collect::<String>().to_lowercase();
    let ascii = ascii.replace('&', " and ");
    let mut out = String::with_capacity(ascii.len());
    let mut gap = false;
    for c in ascii.chars() {
        if c.is_ascii_alphanumeric() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

pub fn words(s: &str) -> Vec<String> {
    norm(s)
        .split(' ')
        .filter(|w| !w.is_empty() && !STOP_WORDS.contains(w))
        .map(str::to_owned)
        .collect()
}

pub fn word_set(s: &str) -> HashSet<String> {
    words(s).into_iter().collect()
}

static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[\(\[].*?[\)\]]").unwrap());
static DASH_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+-\s+.*$").unwrap());

/// "Song (feat. X) - Remastered 2011" -> "Song"
pub fn core_title(title: &str) -> String {
    let t = DASH_TAIL.replace(title, "");
    BRACKETS.replace_all(&t, "").into_owned()
}

/// The title without "(feat. x)" or "[Remastered]" (brackets removed first, then "- ...").
pub fn bare_title(title: &str) -> String {
    let t = BRACKETS.replace_all(title, "");
    DASH_TAIL.replace(&t, "").into_owned()
}

pub fn strip_brackets(s: &str) -> String {
    BRACKETS.replace_all(s, "").into_owned()
}

/// A file or folder name that works on every system.
pub fn safe(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.');
    let cut: String = cleaned.chars().take(150).collect();
    if cut.is_empty() { "Unknown".into() } else { cut }
}

pub fn first_artist(artists: &[String], artist: &str) -> String {
    artists
        .first()
        .cloned()
        .unwrap_or_else(|| artist.split(',').next().unwrap_or("").trim().to_owned())
}

pub fn casefold(s: &str) -> String {
    s.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_turkish_and_symbols() {
        assert_eq!(norm("Aydın & Şebnem!"), "aydin and sebnem");
        assert_eq!(words("The Beatles feat. Someone"), vec!["beatles", "someone"]);
        assert_eq!(norm("  Hello -- World "), "hello world");
    }

    #[test]
    fn titles() {
        assert_eq!(bare_title("Song (feat. X) - Remastered 2011"), "Song");
        assert_eq!(safe("a/b:c?. "), "a_b_c_");
        assert_eq!(safe(""), "Unknown");
    }
}
