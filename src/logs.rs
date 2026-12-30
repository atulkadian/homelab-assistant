//! Shows the latest log lines of an app for /logs.

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use teloxide::utils::html::escape;

use crate::{
    apps::{self, App},
    docker::{self, Question},
    redact::redact,
    status::format_duration,
};

const MAX_LINES: usize = 30;
const MAX_LINE_LENGTH: usize = 300;
/// Telegram allows 4,096 characters. This leaves room for the heading.
const MAX_LENGTH: usize = 3_800;

pub struct LogLine {
    pub time: DateTime<Utc>,
    pub text: String,
}

pub async fn read(name: &str) -> anyhow::Result<String> {
    let apps = apps::read().await?;
    match find(&apps, name) {
        Some(app) => {
            let lines = read_lines(app).await?;
            Ok(format(app.name(), &lines, Utc::now()))
        }
        None => Ok(format_choices(&apps, name)),
    }
}

/// Finds an app by its short name or its container's full name.
pub fn find<'a>(apps: &'a [App], name: &str) -> Option<&'a App> {
    let name = name.trim();
    apps.iter()
        .find(|app| app.name().eq_ignore_ascii_case(name) || app.container() == name)
}

/// The app's latest lines, oldest first, with secrets hidden.
pub async fn read_lines(app: &App) -> anyhow::Result<Vec<LogLine>> {
    parse(&docker::ask(Question::Logs(app.container())).await?)
}

fn parse(output: &str) -> anyhow::Result<Vec<LogLine>> {
    let mut lines = Vec::new();
    for line in output.lines() {
        // Docker puts the time in front of each line, then a space.
        let (time, text) = line.split_once(' ').unwrap_or((line, ""));
        let Ok(time) = time.parse() else {
            // No time means that this is Docker's own error message.
            bail!("Docker answered: {line}");
        };
        lines.push(LogLine {
            time,
            text: redact(text),
        });
    }
    // Normal output and errors arrive separately, so put them back in order.
    lines.sort_by_key(|line| line.time);
    Ok(lines)
}

fn format(name: &str, lines: &[LogLine], now: DateTime<Utc>) -> String {
    let name = escape(name);
    let Some(last) = lines.last() else {
        return format!("📜 <b>{name}</b>\nThe log is empty.");
    };

    // Go backwards from the newest line until the message is full.
    let mut chosen = Vec::new();
    let mut length = 0;
    for line in lines.iter().rev().take(MAX_LINES) {
        let text: String = line.text.chars().take(MAX_LINE_LENGTH).collect();
        length += text.encode_utf16().count() + 1; // how Telegram counts
        if length > MAX_LENGTH {
            break;
        }
        chosen.push(escape(&text));
    }
    chosen.reverse();

    format!(
        "📜 <b>{name}</b>\nLast line {} ago\n<pre>{}</pre>",
        age(last.time, now),
        chosen.join("\n"),
    )
}

pub fn age(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    // A clock that is slightly off could give a negative number.
    format_duration((now - time).num_seconds().max(0) as u64)
}

fn format_choices(apps: &[App], name: &str) -> String {
    let mut text = if name.trim().is_empty() {
        "Which app? Tap one to copy it, then send it.\n".to_string()
    } else {
        format!(
            "There is no app called {}. Try one of these:\n",
            escape(name)
        )
    };
    for app in apps {
        text += &format!("\n<code>/logs {}</code>", escape(app.name()));
    }
    text
}

/// Reads the log of the app with this name, or says that there is none.
pub async fn read_lines_of(name: &str) -> anyhow::Result<Vec<LogLine>> {
    let apps = apps::read().await?;
    let app = find(&apps, name).with_context(|| format!("there is no app called {name}"))?;
    read_lines(app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_put_in_order_and_secrets_hidden() {
        let output = "\
2026-01-02T03:00:02.000000000Z second password=abc
2026-01-02T03:00:01.000000000Z first
2026-01-02T03:00:03.000000000Z
";
        let lines = parse(output).unwrap();
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["first", "second password=[hidden]", ""]);
    }

    #[test]
    fn dockers_own_error_is_passed_on() {
        let result = parse("Error response from daemon: No such container: x");
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("No such container")
        );
    }

    #[test]
    fn long_logs_fit_in_one_message() {
        let time = Utc::now();
        let lines: Vec<LogLine> = (0..100)
            .map(|number| LogLine {
                time,
                text: format!("{number} {}", "é<".repeat(400)),
            })
            .collect();
        let message = format("web", &lines, time);
        assert!(message.contains("99 é"), "the newest line is there");
        // Telegram counts `&lt;` as one character.
        let shown = message.replace("&lt;", "<");
        assert!(shown.encode_utf16().count() < 4_096);
    }
}
