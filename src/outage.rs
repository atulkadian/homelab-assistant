//! Tells you when the server is back after it was off or had no internet.
//!
//! The bot can't send anything during an outage. So it writes down when it last
//! reached Telegram, and looks at that time when the connection returns.

use std::{fs, path::Path, sync::Arc, time::Duration};

use anyhow::Context;
use chrono::{Local, TimeZone, Utc};
use sysinfo::System;
use teloxide::{prelude::*, utils::html::escape};
use tracing::{info, warn};

use crate::{actions, config::Config, reply, status::format_duration};

const CHECK_EVERY: Duration = Duration::from_secs(30);

/// Shorter gaps are too common to be worth a message.
const SHORTEST_OUTAGE: i64 = 2 * 60;

/// Runs for as long as the bot does.
pub async fn watch(bot: Bot, config: Arc<Config>) {
    // systemd provides this folder, and keeps it when the server restarts.
    let Some(folder) = std::env::var_os("STATE_DIRECTORY") else {
        return; // not running as a service
    };
    let file = Path::new(&folder).join("last-online");
    loop {
        // Any small request works as a check.
        if bot.get_me().await.is_ok()
            && let Err(err) = note_online(&bot, &config, &file).await
        {
            warn!("could not report the outage, trying again soon: {err:#}");
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

async fn note_online(bot: &Bot, config: &Config, file: &Path) -> anyhow::Result<()> {
    let now = Utc::now().timestamp();
    // There is no file the first time, and then there is nothing to report.
    let last_online = fs::read_to_string(file)
        .ok()
        .and_then(|text| text.trim().parse().ok());
    if let Some(last_online) = last_online
        && let Some(text) = describe(last_online, now, actions::boot_time())
    {
        info!("back after {} seconds", now - last_online);
        tell_everyone(bot, config, &text).await?;
    }
    // Last, so that a message that failed is tried again.
    save(file, now)
}

/// Writes a new file and then swaps it in, so a power cut can't leave half a file.
fn save(file: &Path, time: i64) -> anyhow::Result<()> {
    let new_file = file.with_extension("new");
    fs::write(&new_file, time.to_string())?;
    fs::rename(&new_file, file).context("could not save the time")
}

async fn tell_everyone(bot: &Bot, config: &Config, text: &str) -> ResponseResult<()> {
    let host_name = System::host_name().unwrap_or_else(|_| "The server".to_string());
    let text = format!("🟢 <b>{}</b> {text}", escape(&host_name));
    for user in &config.allowed_users {
        // In a private chat, the chat has the same ID as the person.
        let chat_id = ChatId(*user as i64);
        match reply::send(bot, chat_id, text.clone().into()).await {
            // Someone who never wrote to the bot can't get messages from it.
            Err(teloxide::RequestError::Api(err)) => warn!("could not tell {user}: {err}"),
            result => {
                result?;
            }
        }
    }
    Ok(())
}

/// What to say, if anything. All times are in seconds since 1970.
fn describe(last_online: i64, now: i64, boot_time: i64) -> Option<String> {
    let gap = now - last_online;
    let restarted = boot_time > last_online && boot_time <= now;
    if !restarted && gap < SHORTEST_OUTAGE {
        return None;
    }
    let what = if restarted {
        "has started and is online."
    } else {
        "is online again. It stayed on, but had no internet."
    };
    let since = Local.timestamp_opt(last_online, 0).single()?;
    Some(format!(
        "{what}\nOffline for {}, since {}.",
        format_duration(gap.max(60) as u64),
        since.format("%-d %b, %H:%M")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * 60;

    #[test]
    fn says_nothing_about_a_short_gap() {
        assert_eq!(describe(50_000, 50_030, 1_000), None);
    }

    #[test]
    fn reports_lost_internet() {
        let text = describe(50_000, 50_000 + 2 * HOUR, 1_000).unwrap();
        assert!(text.contains("stayed on"), "{text}");
        assert!(text.contains("Offline for 2h 0m"), "{text}");
    }

    #[test]
    fn reports_a_start_long_after_it_happened() {
        // The server started after an hour, but the internet took three more.
        let text = describe(50_000, 50_000 + 4 * HOUR, 50_000 + HOUR).unwrap();
        assert!(text.contains("has started"), "{text}");
        assert!(text.contains("Offline for 4h 0m"), "{text}");
    }

    #[test]
    fn reports_even_a_quick_restart() {
        let text = describe(50_000, 50_050, 50_020).unwrap();
        assert!(text.contains("Offline for 1m"), "{text}");
    }

    #[test]
    fn an_unknown_start_time_does_not_count_as_a_restart() {
        assert_eq!(describe(50_000, 50_030, i64::MAX), None);
    }

    #[test]
    fn saves_the_time() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("last-online");
        save(&file, 1).unwrap();
        save(&file, 2).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "2");
    }
}
