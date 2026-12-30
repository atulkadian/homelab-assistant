//! Tells you when the server has started, such as after a restart or a power cut.

use std::{path::PathBuf, time::Duration};

use sysinfo::System;
use teloxide::{prelude::*, utils::html::escape};
use tracing::warn;

use crate::{config::Config, reply};

/// If the server has been up for longer, only the bot was started.
const JUST_STARTED: Duration = Duration::from_secs(15 * 60);

pub async fn announce(bot: &Bot, config: &Config) {
    if !is_first_start() {
        return;
    }
    let host_name = System::host_name().unwrap_or_else(|_| "The server".to_string());
    let text = format!("🟢 <b>{}</b> has started.", escape(&host_name));
    for user in &config.allowed_users {
        // In a private chat, the chat has the same ID as the person.
        let chat_id = ChatId(*user as i64);
        if let Err(err) = reply::send(bot, chat_id, text.clone().into()).await {
            warn!("could not announce the start: {err}");
        }
    }
}

/// True once after the server starts. The mark is in a folder that systemd
/// provides, which is empty again after each restart of the server.
fn is_first_start() -> bool {
    let Some(folder) = std::env::var_os("RUNTIME_DIRECTORY") else {
        return false; // not running as a service
    };
    let mark = PathBuf::from(folder).join("announced");
    if mark.exists() || std::fs::write(&mark, "").is_err() {
        return false;
    }
    System::uptime().is_ok_and(|seconds| seconds < JUST_STARTED.as_secs())
}
