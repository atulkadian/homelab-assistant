//! `/shutdown`, which is hard to do by accident. You type the server's name,
//! and then have 30 seconds to change your mind.

use std::{
    sync::atomic::{AtomicI32, Ordering},
    time::Duration,
};

use chrono::Utc;
use sysinfo::System;
use teloxide::{RequestError, prelude::*, types::MessageId, utils::html::escape};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};
use tracing::{error, info};

use crate::{
    actions::{self, Button},
    config::Config,
    reply::{self, Reply},
};

const COUNTDOWN: Duration = Duration::from_secs(30);

/// The message that shows the countdown, or 0 while there is none.
static COUNTING_DOWN: AtomicI32 = AtomicI32::new(0);

/// Held while the seconds in the message are being changed. "Cancel" waits for
/// it, or a late change could put the countdown back over "Cancelled".
static UPDATING: Mutex<()> = Mutex::const_new(());

/// Also the longest that "Cancel" has to wait before it answers.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(3);

/// `Ok` when the countdown may start, and otherwise the reply that says why not.
/// `sent_at` is when you sent the command, in seconds since 1970.
pub fn check(typed_name: &str, sent_at: i64, config: &Config) -> Result<(), Reply> {
    if !config.allow_actions {
        return Err(actions::actions_are_off());
    }
    let server_name = server_name();
    if typed_name.trim() != server_name {
        return Err(instructions(&server_name, config).into());
    }
    // Telegram can deliver a command again after the server has started, and
    // that must not shut it down once more.
    if !actions::is_fresh(sent_at, Utc::now().timestamp(), actions::boot_time()) {
        let text = "That command is too old, so nothing was done. Send it again.";
        return Err(text.to_string().into());
    }
    Ok(())
}

fn server_name() -> String {
    System::host_name().unwrap_or_else(|_| "server".to_string())
}

fn instructions(server_name: &str, config: &Config) -> String {
    let note = config
        .shutdown_note
        .as_deref()
        .unwrap_or("Someone has to switch it on again by hand.");
    format!(
        "This shuts the server down, and every app with it. {}\n\n\
        If you're sure, send this with the server's name:\n\
        <code>/shutdown {}</code>",
        escape(note),
        escape(server_name)
    )
}

/// Shows a cancel button and shuts down unless someone presses it in time.
pub async fn count_down(bot: Bot, chat_id: ChatId) -> ResponseResult<()> {
    let message = reply::send(&bot, chat_id, time_left(COUNTDOWN.as_secs())).await?;
    let end = Instant::now() + COUNTDOWN;
    COUNTING_DOWN.store(message.id.0, Ordering::SeqCst);

    // The wait is a task of its own, so that the bot can hear "Cancel" meanwhile.
    // If the bot stops during the wait, the server stays on.
    tokio::spawn(async move {
        show_seconds(&bot, chat_id, message.id, end).await;
        sleep_until(end).await;
        if !take(message.id) {
            return; // cancelled, or a newer countdown took over
        }
        info!("shutting down");
        let text = match actions::carry_out("shut-down").await {
            Ok(()) => "⏻ Shutting down.".to_string(),
            Err(err) => {
                error!("could not shut down: {err:#}");
                format!("❌ That didn't work: {}", escape(&format!("{err:#}")))
            }
        };
        if let Err(err) = reply::edit(&bot, chat_id, message.id, text.into()).await {
            error!("could not update the countdown: {err}");
        }
    });
    Ok(())
}

fn time_left(seconds: u64) -> Reply {
    let unit = if seconds == 1 { "second" } else { "seconds" };
    Reply {
        text: format!("⚠️ Shutting down in {seconds} {unit}."),
        buttons: vec![vec![Button::CancelShutdown.with_label("Cancel")]],
    }
}

/// Changes the message every second until the countdown ends or is cancelled.
/// The end doesn't move if Telegram is slow: this skips seconds to catch up.
async fn show_seconds(bot: &Bot, chat_id: ChatId, message_id: MessageId, end: Instant) {
    for seconds in (1..COUNTDOWN.as_secs()).rev() {
        let due = end - Duration::from_secs(seconds);
        sleep_until(due).await;
        if due.elapsed() >= Duration::from_secs(1) {
            continue;
        }

        let updating = UPDATING.lock().await;
        if COUNTING_DOWN.load(Ordering::SeqCst) != message_id.0 {
            return;
        }
        let update = reply::edit_once(bot, chat_id, message_id, time_left(seconds));
        let result = timeout(UPDATE_TIMEOUT, update).await;
        drop(updating);

        if let Ok(Err(RequestError::RetryAfter(wait))) = result {
            let _ = timeout_at(end, sleep(wait.duration())).await;
        }
    }
}

pub async fn cancel(message_id: MessageId) -> Reply {
    let text = if take(message_id) {
        "Cancelled. The server stays on."
    } else {
        "That countdown is already over."
    };
    let _ = UPDATING.lock().await;
    text.to_string().into()
}

/// Ends the countdown of this message. Only one caller gets `true`, so either
/// the shutdown or the cancel button wins, never both.
fn take(message_id: MessageId) -> bool {
    COUNTING_DOWN
        .compare_exchange(message_id.0, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            allow_actions: true,
            ..Config::default()
        }
    }

    #[test]
    fn needs_the_right_name() {
        let now = Utc::now().timestamp();
        for name in ["", "yes", "other-server"] {
            let reply = check(name, now, &config()).err().unwrap();
            assert!(reply.text.contains("/shutdown "), "{name}");
        }
    }

    #[test]
    fn ignores_an_old_command() {
        let reply = check(&server_name(), 1, &config()).err().unwrap();
        assert!(reply.text.contains("too old"));
    }

    #[test]
    fn needs_actions_to_be_on() {
        let now = Utc::now().timestamp();
        let reply = check(&server_name(), now, &Config::default())
            .err()
            .unwrap();
        assert!(reply.text.contains("Actions are off"));
    }

    #[test]
    fn says_what_happens_afterwards() {
        let mut config = config();
        assert!(instructions("x", &config).contains("by hand"));
        config.shutdown_note = Some("It wakes at 8.".to_string());
        assert!(instructions("x", &config).contains("It wakes at 8."));
    }

    #[test]
    fn a_countdown_ends_only_once() {
        COUNTING_DOWN.store(7, Ordering::SeqCst);
        assert!(!take(MessageId(6)), "another message");
        assert!(take(MessageId(7)));
        assert!(!take(MessageId(7)), "already over");
    }
}
