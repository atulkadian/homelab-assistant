//! Shows when each backup was last made, for /backups.
//! It looks for the lines described in the settings in one app's log.

use std::collections::BTreeMap;

use anyhow::Context;
use chrono::{DateTime, TimeDelta, Utc};
use regex::Regex;
use teloxide::utils::html::escape;

use crate::{
    config::{Backups, Config},
    logs::{self, LogLine, age},
};

pub async fn read(config: &Config) -> anyhow::Result<String> {
    let Some(settings) = &config.backups else {
        return Ok("The settings file has no [backups] section.".to_string());
    };
    let lines = logs::read_lines_of(&settings.app).await?;
    format(settings, &lines, Utc::now())
}

fn format(settings: &Backups, lines: &[LogLine], now: DateTime<Utc>) -> anyhow::Result<String> {
    let success = Regex::new(&settings.success).context("mistake in backups.success")?;
    let failure = Regex::new(&settings.failure).context("mistake in backups.failure")?;
    let limit = TimeDelta::hours(settings.warn_after_hours.into());

    // Lines are oldest first, so a newer backup replaces an older one.
    // A BTreeMap keeps its names in alphabetical order.
    let mut latest = BTreeMap::new();
    let mut problems = Vec::new();
    for line in lines {
        if let Some(found) = success.captures(&line.text) {
            let name = found
                .name("name")
                .context("backups.success needs a (?<name>...) part")?;
            latest.insert(name.as_str(), line.time);
        } else if failure.is_match(&line.text) && now - line.time <= limit {
            problems.push(line);
        }
    }

    let mut text = "💾 <b>Backups</b>\n".to_string();
    if latest.is_empty() {
        text += "⚠️ No backups in the log. It starts again when the app is recreated.\n";
    }
    for (name, time) in latest {
        let icon = if now - time > limit { "⚠️" } else { "✅" };
        text += &format!("{icon} {}: {} ago\n", escape(name), age(time, now));
    }
    if !problems.is_empty() {
        text += "\n<b>Recent problems</b>\n";
        // The newest 10 are enough to see what's wrong.
        for line in problems.iter().rev().take(10) {
            text += &format!("🔴 {} ago: {}\n", age(line.time, now), escape(&line.text));
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Backups {
        Backups {
            app: "backup".to_string(),
            success: "backed up (?<name>[^:]+):".to_string(),
            failure: "failed".to_string(),
            warn_after_hours: 7,
            runs_on_start: false,
        }
    }

    fn line(time: &str, text: &str) -> LogLine {
        LogLine {
            time: time.parse().unwrap(),
            text: text.to_string(),
        }
    }

    fn now() -> DateTime<Utc> {
        "2026-01-02T12:00:00Z".parse().unwrap()
    }

    #[test]
    fn shows_the_latest_backup_of_each_and_recent_problems() {
        let lines = [
            line("2026-01-01T10:00:00Z", "backup of notes failed"),
            line("2026-01-02T01:00:00Z", "backed up photos: a.gz"),
            line("2026-01-02T04:00:00Z", "backed up notes: b.gz"),
            line("2026-01-02T10:00:00Z", "backed up notes: c.gz"),
            line("2026-01-02T10:01:00Z", "backup of photos failed"),
        ];
        let expected = "\
💾 <b>Backups</b>
✅ notes: 2h 0m ago
⚠️ photos: 11h 0m ago

<b>Recent problems</b>
🔴 1h 59m ago: backup of photos failed
";
        assert_eq!(format(&settings(), &lines, now()).unwrap(), expected);
    }

    #[test]
    fn an_empty_log_is_a_warning() {
        let text = format(&settings(), &[], now()).unwrap();
        assert!(text.contains("⚠️ No backups"));
    }
}
