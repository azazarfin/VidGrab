//! Safe cross-platform filename sanitization with optional Bangla transliteration.

use std::path::{Path, PathBuf};

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn transliterate_bangla_char(ch: char) -> Option<&'static str> {
    match ch {
        'অ' => Some("o"),
        'আ' | 'া' => Some("a"),
        'ই' | 'ঈ' | 'ি' | 'ী' => Some("i"),
        'উ' | 'ঊ' | 'ু' | 'ূ' => Some("u"),
        'ঋ' | 'ৃ' => Some("ri"),
        'এ' | 'ে' => Some("e"),
        'ঐ' | 'ৈ' => Some("oi"),
        'ও' | 'ো' => Some("o"),
        'ঔ' | 'ৌ' => Some("ou"),
        'ক' => Some("k"),
        'খ' => Some("kh"),
        'গ' => Some("g"),
        'ঘ' => Some("gh"),
        'ঙ' | 'ং' => Some("ng"),
        'চ' => Some("ch"),
        'ছ' => Some("chh"),
        'জ' | 'য' => Some("j"),
        'ঝ' => Some("jh"),
        'ঞ' => Some("n"),
        'ট' | 'ত' => Some("t"),
        'ঠ' | 'থ' => Some("th"),
        'ড' | 'দ' => Some("d"),
        'ঢ' | 'ধ' => Some("dh"),
        'ণ' | 'ন' => Some("n"),
        'প' => Some("p"),
        'ফ' => Some("ph"),
        'ব' => Some("b"),
        'ভ' => Some("bh"),
        'ম' => Some("m"),
        'র' | '\u{09DC}' | '\u{09DD}' => Some("r"),
        'ল' => Some("l"),
        'শ' | 'ষ' => Some("sh"),
        'স' => Some("s"),
        'হ' => Some("h"),
        '\u{09DF}' => Some("y"),
        'ৎ' => Some("t"),
        'ঃ' => Some("h"),
        'ঁ' | '্' | '\u{09BC}' => Some(""),
        '০' => Some("0"),
        '১' => Some("1"),
        '২' => Some("2"),
        '৩' => Some("3"),
        '৪' => Some("4"),
        '৫' => Some("5"),
        '৬' => Some("6"),
        '৭' => Some("7"),
        '৮' => Some("8"),
        '৯' => Some("9"),
        _ => None,
    }
}

pub fn sanitize_filename(raw: &str, transliterate_bangla: bool) -> String {
    let mut out = String::with_capacity(raw.len().min(180));
    for ch in raw.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push(' ');
            continue;
        }
        if transliterate_bangla {
            if let Some(mapped) = transliterate_bangla_char(ch) {
                out.push_str(mapped);
                continue;
            }
        }
        out.push(ch);
    }

    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut trimmed = collapsed
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();

    if trimmed.is_empty() {
        trimmed = "download".to_owned();
    }

    // Limit to 160 chars cleanly on UTF-8 boundary.
    if trimmed.chars().count() > 160 {
        trimmed = trimmed.chars().take(160).collect::<String>().trim().to_owned();
    }

    let upper = trimmed.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    if WINDOWS_RESERVED.contains(&stem) {
        trimmed = format!("_{trimmed}");
    }
    trimmed
}

/// Choose a non-colliding file path in `dir` with `stem` and `ext`.
pub fn allocate_output_path(dir: &Path, stem: &str, ext: &str, transliterate_bangla: bool) -> PathBuf {
    let safe_stem = sanitize_filename(stem, transliterate_bangla);
    let safe_ext = ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase();
    let suffix = if safe_ext.is_empty() {
        String::new()
    } else {
        format!(".{safe_ext}")
    };

    let candidate = dir.join(format!("{safe_stem}{suffix}"));
    if !candidate.exists() {
        return candidate;
    }
    for n in 1..=9999 {
        let next = dir.join(format!("{safe_stem} ({n}){suffix}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{safe_stem}-{}{suffix}", uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_unsafe_chars_and_bangla() {
        assert_eq!(sanitize_filename("foo/bar:baz*?.mp4", true), "foo bar baz .mp4");
        assert_eq!(sanitize_filename("বাংলা ভিডিও", false), "বাংলা ভিডিও");
        assert_eq!(sanitize_filename("বাংলা", true), "bangla");
        assert_eq!(sanitize_filename("CON", false), "_CON");
        assert_eq!(sanitize_filename("   ...  ", false), "download");
    }
}
