//! Hides passwords and tokens in log lines before they go to Telegram.
//! It catches the usual shapes. It can't catch every secret.

use std::sync::LazyLock;

use regex::Regex;

/// What to look for, and what to put in its place. `$1` is the part of the
/// match in the first brackets, which stays.
///
/// `LazyLock` builds the list on first use and keeps it, because preparing a
/// regular expression is slow.
static RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        // Colours for terminals. Not secret, just unreadable in Telegram.
        (r"\x1b\[[0-9;]*[A-Za-z]", ""),
        // https://user:password@example.com
        (r"(://)[^/\s@]+@", "$1[hidden]@"),
        // Authorization: Bearer abc
        (r"(?i)\b(bearer|basic)\s+[^\s\x22',]+", "$1 [hidden]"),
        // password=abc, "api_key": "abc", DB_TOKEN: abc
        (
            r"(?i)((?:token|secret|passw(?:or)?d|pwd|api[_-]?key|access[_-]?key|credential|cookie)\w*[\x22']?\s*[=:]\s*[\x22']?)[^\s\x22',;&}]+",
            "$1[hidden]",
        ),
        // Telegram bot tokens
        (r"\b\d{8,12}:[\w-]{30,}", "[hidden]"),
        // Amazon-style key names
        (r"\bAKIA[0-9A-Z]{16}\b", "[hidden]"),
        // Any long run of letters and digits is probably a key.
        (r"[A-Za-z0-9_+=-]{32,}", "[hidden]"),
    ]
    .map(|(pattern, replacement)| (Regex::new(pattern).expect("valid pattern"), replacement))
    .into()
});

pub fn redact(line: &str) -> String {
    let mut line = line.to_string();
    for (pattern, replacement) in RULES.iter() {
        line = pattern.replace_all(&line, *replacement).into_owned();
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_hidden() {
        let cases = [
            ("password=hunter2 ok", "password=[hidden] ok"),
            (r#"{"api_key": "abc123"}"#, r#"{"api_key": "[hidden]"}"#),
            ("DB_TOKEN_OLD: abc", "DB_TOKEN_OLD: [hidden]"),
            (
                "Authorization: Bearer abc.def",
                "Authorization: Bearer [hidden]",
            ),
            (
                "postgres://me:pw@db:5432/x",
                "postgres://[hidden]@db:5432/x",
            ),
            ("GET /?token=abc&page=2", "GET /?token=[hidden]&page=2"),
            (
                "bot 123456789:AAabcdefghijklmnopqrstuvwxyz0123456 up",
                "bot [hidden] up",
            ),
            ("key AKIAABCDEFGHIJKLMNOP", "key [hidden]"),
            ("id 0123456789abcdef0123456789abcdef", "id [hidden]"),
        ];
        for (line, expected) in cases {
            assert_eq!(redact(line), expected);
        }
    }

    #[test]
    fn ordinary_lines_stay_as_they_are() {
        for line in [
            "2026-01-02T03:04:05Z backed up notes: notes-2026-01-02T0304Z.sql.gz",
            "GET /assets/app.js 200 in 12 ms",
            "listening on http://localhost:3000",
        ] {
            assert_eq!(redact(line), line);
        }
    }

    #[test]
    fn colours_are_removed() {
        assert_eq!(redact("\x1b[32mINFO\x1b[0m ready"), "INFO ready");
    }
}
