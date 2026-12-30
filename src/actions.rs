//! Buttons that change something: /manage for apps and /server for the server.
//!
//! Each action takes two taps. The first one asks, the second one confirms.
//! The button itself carries what to do, so the bot has nothing to remember.

use std::{
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
    time::Duration,
};

use anyhow::bail;
use chrono::Utc;
use sysinfo::System;
use teloxide::{prelude::*, types::InlineKeyboardButton, utils::html::escape};
use tracing::{error, info};

use crate::{
    apps::{self, App},
    config::Config,
    helper, logs,
    reply::{self, Reply},
};

/// Leads to deploy/actions-helper.sh.
const SOCKET: &str = "/run/homelab-assistant-actions.sock";

/// Resetting Wi-Fi can take a minute or two.
const TIMEOUT: Duration = Duration::from_secs(180);

/// A confirm button stops working after this long.
const CONFIRM_SECONDS: i64 = 120;

/// The message whose confirm button was used last. A quick double tap reaches
/// the bot as two taps, and the second one must do nothing.
static LAST_CONFIRMED: AtomicI32 = AtomicI32::new(0);

/// The text in it is the container's ID.
#[derive(Debug, Clone, PartialEq)]
enum Action {
    Restart(String),
    Stop(String),
    Start(String),
    BackUp,
    ReconnectWifi,
    ReloadWifi,
    Reboot,
    ShutDown,
}

impl Action {
    /// A short form for the button, such as "restart 4f2a". The script that
    /// carries out the action understands the same words.
    fn code(&self) -> String {
        match self {
            Action::Restart(id) => format!("restart {id}"),
            Action::Stop(id) => format!("stop {id}"),
            Action::Start(id) => format!("start {id}"),
            Action::BackUp => "back-up".to_string(),
            Action::ReconnectWifi => "reconnect-wifi".to_string(),
            Action::ReloadWifi => "reload-wifi".to_string(),
            Action::Reboot => "reboot".to_string(),
            Action::ShutDown => "shut-down".to_string(),
        }
    }

    fn parse(code: &str) -> Option<Self> {
        let (word, id) = code.split_once(' ').unwrap_or((code, ""));
        let id = id.to_string();
        Some(match word {
            "restart" => Action::Restart(id),
            "stop" => Action::Stop(id),
            "start" => Action::Start(id),
            "back-up" => Action::BackUp,
            "reconnect-wifi" => Action::ReconnectWifi,
            "reload-wifi" => Action::ReloadWifi,
            "reboot" => Action::Reboot,
            "shut-down" => Action::ShutDown,
            _ => return None,
        })
    }

    /// The text on the button.
    fn label(&self) -> &'static str {
        match self {
            Action::Restart(_) => "Restart",
            Action::Stop(_) => "Stop",
            Action::Start(_) => "Start",
            Action::BackUp => "Back up now",
            Action::ReconnectWifi => "Reconnect Wi-Fi",
            Action::ReloadWifi => "Reload Wi-Fi driver",
            Action::Reboot => "Restart the server",
            Action::ShutDown => "Shut down the server",
        }
    }

    /// The container that the action is about, if it is about one.
    fn container<'a>(&self, apps: &'a [App], config: &Config) -> Option<&'a App> {
        match self {
            Action::Restart(id) | Action::Stop(id) | Action::Start(id) => {
                apps.iter().find(|app| app.id() == id)
            }
            Action::BackUp => logs::find(apps, &config.backups.as_ref()?.app),
            _ => None,
        }
    }

    fn needs_container(&self) -> bool {
        matches!(
            self,
            Action::Restart(_) | Action::Stop(_) | Action::Start(_) | Action::BackUp
        )
    }

    /// What will happen, shown above the confirm button. `app` is HTML.
    fn explain(&self, app: &str, config: &Config) -> String {
        match self {
            Action::Restart(_) => format!("Restart <b>{app}</b>?"),
            Action::Stop(_) => format!("Stop <b>{app}</b>? It stays off until you start it."),
            Action::Start(_) => format!("Start <b>{app}</b>?"),
            Action::BackUp => format!("Back up now? This restarts <b>{app}</b>."),
            Action::ReconnectWifi => {
                "Reconnect Wi-Fi? The server is offline for up to a minute.".to_string()
            }
            Action::ReloadWifi => "Reload the Wi-Fi driver? The server is offline for a minute or \
                two. If the driver doesn't come back, the server stays offline until it restarts."
                .to_string(),
            Action::Reboot => {
                "Restart the server? Every app is offline for a few minutes.".to_string()
            }
            Action::ShutDown => {
                let note = config
                    .shutdown_note
                    .as_deref()
                    .unwrap_or("Someone has to switch it on again by hand.");
                format!("Shut down the server? {}", escape(note))
            }
        }
    }

    /// Shown while it happens. For a restart or shutdown this is the last word.
    fn progress(&self, app: &str) -> String {
        match self {
            Action::Restart(_) => format!("⏳ Restarting {app}…"),
            Action::Stop(_) => format!("⏳ Stopping {app}…"),
            Action::Start(_) => format!("⏳ Starting {app}…"),
            Action::BackUp => "⏳ Starting a backup…".to_string(),
            Action::ReconnectWifi => "⏳ Reconnecting Wi-Fi…".to_string(),
            Action::ReloadWifi => "⏳ Reloading the Wi-Fi driver…".to_string(),
            Action::Reboot => {
                "🔄 Restarting. I'll send a message when the server is back.".to_string()
            }
            Action::ShutDown => "⏻ Shutting down.".to_string(),
        }
    }

    /// `None` when the bot goes down with the server.
    fn success(&self, app: &str) -> Option<String> {
        match self {
            Action::Restart(_) => Some(format!("✅ {app} was restarted.")),
            Action::Stop(_) => Some(format!("✅ {app} was stopped.")),
            Action::Start(_) => Some(format!("✅ {app} was started.")),
            Action::BackUp => {
                Some("✅ The backup has started. Send /backups in a minute or two.".to_string())
            }
            Action::ReconnectWifi => Some("✅ Wi-Fi is connected again.".to_string()),
            Action::ReloadWifi => Some("✅ The Wi-Fi driver was reloaded.".to_string()),
            Action::Reboot | Action::ShutDown => None,
        }
    }
}

/// What a button does. Telegram allows 64 bytes for it.
#[derive(Debug, PartialEq)]
enum Button {
    /// Show what can be done with the app that has this ID.
    App(String),
    /// Ask for confirmation.
    Ask(Action),
    /// Do it. The time is when the bot asked, in seconds since 1970.
    Confirm(i64, Action),
    Cancel,
}

impl Button {
    fn data(&self) -> String {
        match self {
            Button::App(id) => format!("app:{id}"),
            Button::Ask(action) => format!("ask:{}", action.code()),
            Button::Confirm(asked_at, action) => format!("do:{asked_at}:{}", action.code()),
            Button::Cancel => "cancel:".to_string(),
        }
    }

    fn parse(data: &str) -> Option<Self> {
        let (kind, rest) = data.split_once(':')?;
        Some(match kind {
            "app" => Button::App(rest.to_string()),
            "ask" => Button::Ask(Action::parse(rest)?),
            "do" => {
                let (asked_at, code) = rest.split_once(':')?;
                Button::Confirm(asked_at.parse().ok()?, Action::parse(code)?)
            }
            "cancel" => Button::Cancel,
            _ => return None,
        })
    }

    fn with_label(&self, label: impl Into<String>) -> InlineKeyboardButton {
        InlineKeyboardButton::callback(label, self.data())
    }
}

/// One button in a row of its own that asks for this action.
fn ask_row(action: Action) -> Vec<InlineKeyboardButton> {
    let label = action.label();
    vec![Button::Ask(action).with_label(label)]
}

/// The answer to /manage.
pub async fn choose_app(config: &Config) -> anyhow::Result<Reply> {
    if !config.allow_actions {
        return Ok(actions_are_off());
    }
    let buttons: Vec<InlineKeyboardButton> = apps::read()
        .await?
        .iter()
        .map(|app| {
            let label = format!("{} {}", app.icon(), app.name());
            Button::App(app.id().to_string()).with_label(label)
        })
        .collect();
    Ok(Reply {
        text: "Which app?".to_string(),
        buttons: buttons.chunks(2).map(<[_]>::to_vec).collect(),
    })
}

/// The answer to /server.
pub fn choose_server_action(config: &Config) -> Reply {
    if !config.allow_actions {
        return actions_are_off();
    }
    let mut buttons = Vec::new();
    if has_wifi() {
        buttons.push(ask_row(Action::ReconnectWifi));
        buttons.push(ask_row(Action::ReloadWifi));
    }
    buttons.push(ask_row(Action::Reboot));
    buttons.push(ask_row(Action::ShutDown));
    Reply {
        text: "What should I do?".to_string(),
        buttons,
    }
}

/// The button below /backups, for an app that makes a backup when it starts.
pub fn backup_buttons(config: &Config) -> Vec<Vec<InlineKeyboardButton>> {
    let can_run = config
        .backups
        .as_ref()
        .is_some_and(|backups| backups.runs_on_start);
    if config.allow_actions && can_run {
        vec![ask_row(Action::BackUp)]
    } else {
        Vec::new()
    }
}

fn actions_are_off() -> Reply {
    "Actions are off. Set <code>allow_actions = true</code> in the settings file and install again."
        .to_string()
        .into()
}

fn has_wifi() -> bool {
    let Ok(interfaces) = std::fs::read_dir("/sys/class/net") else {
        return false;
    };
    interfaces
        .flatten()
        .any(|interface| interface.path().join("wireless").exists())
}

/// Handles a tap on a button by changing the message it belongs to.
pub async fn press(bot: &Bot, query: &CallbackQuery, config: &Config) -> ResponseResult<()> {
    // Stops the button from blinking. It's only cosmetic, so ignore a failure.
    let _ = bot.answer_callback_query(query.id.clone()).await;

    let Some(message) = query.regular_message() else {
        return Ok(()); // too old for Telegram to change
    };
    let show = async |reply| reply::edit(bot, message.chat.id, message.id, reply).await;

    let button = query.data.as_deref().and_then(Button::parse);
    let result = match button {
        Some(_) if !config.allow_actions => Ok(actions_are_off()),
        Some(Button::App(id)) => show_app(&id).await,
        Some(Button::Ask(action)) => confirm(action, config).await,
        Some(Button::Confirm(asked_at, action)) => {
            if !is_fresh(asked_at, Utc::now().timestamp(), boot_time()) {
                let text = "That button is too old, so nothing was done. Send the command again.";
                return show(text.to_string().into()).await;
            }
            if LAST_CONFIRMED.swap(message.id.0, Ordering::Relaxed) == message.id.0 {
                return Ok(());
            }
            match prepare(&action, config).await {
                Ok((app, line)) => {
                    info!("doing: {line}");
                    show(action.progress(&app).into()).await?;
                    match (carry_out(&line).await, action.success(&app)) {
                        (Ok(()), Some(text)) => Ok(text.into()),
                        (Ok(()), None) => return Ok(()),
                        (Err(err), _) => Err(err),
                    }
                }
                Err(err) => Err(err),
            }
        }
        Some(Button::Cancel) => Ok("Cancelled. Nothing was changed.".to_string().into()),
        None => Ok("I don't know that button any more.".to_string().into()),
    };

    show(result.unwrap_or_else(|err| {
        error!("a button failed: {err:#}");
        format!("❌ That didn't work: {}", escape(&format!("{err:#}"))).into()
    }))
    .await
}

/// Protects against old taps. Telegram delivers a tap again if the bot stopped
/// before confirming it. Without this, restarting the server could make it
/// restart again and again.
fn is_fresh(asked_at: i64, now: i64, boot_time: i64) -> bool {
    let age = now - asked_at;
    (0..=CONFIRM_SECONDS).contains(&age) && asked_at > boot_time
}

fn boot_time() -> i64 {
    // If this can't be read, treat every button as too old.
    System::boot_time().map_or(i64::MAX, |seconds| seconds as i64)
}

async fn show_app(id: &str) -> anyhow::Result<Reply> {
    let apps = apps::read().await?;
    let Some(app) = apps.iter().find(|app| app.id() == id) else {
        bail!("that app is gone. Send /manage again");
    };
    let id = id.to_string();
    let mut buttons = if app.is_running() {
        vec![
            ask_row(Action::Restart(id.clone())),
            ask_row(Action::Stop(id)),
        ]
    } else {
        vec![ask_row(Action::Start(id))]
    };
    buttons.push(vec![Button::Cancel.with_label("Cancel")]);
    Ok(Reply {
        text: app.describe(),
        buttons,
    })
}

async fn confirm(action: Action, config: &Config) -> anyhow::Result<Reply> {
    let (app, _) = prepare(&action, config).await?;
    let text = action.explain(&app, config);
    let label = format!("Yes, {}", lowercase_first(action.label()));
    let yes = Button::Confirm(Utc::now().timestamp(), action);
    Ok(Reply {
        text,
        buttons: vec![vec![
            yes.with_label(label),
            Button::Cancel.with_label("Cancel"),
        ]],
    })
}

/// Finds the app's name, as HTML, and the line to send to the script.
async fn prepare(action: &Action, config: &Config) -> anyhow::Result<(String, String)> {
    if !action.needs_container() {
        return Ok((String::new(), action.code()));
    }
    let apps = apps::read().await?;
    let Some(app) = action.container(&apps, config) else {
        bail!("that app is gone. Send /manage again");
    };
    let line = match action {
        Action::BackUp => Action::Restart(app.id().to_string()).code(),
        _ => action.code(),
    };
    Ok((escape(app.name()), line))
}

async fn carry_out(line: &str) -> anyhow::Result<()> {
    if !Path::new(SOCKET).exists() {
        bail!("actions only work when the bot is installed as a service");
    }
    let answer = helper::ask(SOCKET, line, TIMEOUT).await?;
    if answer.lines().last() == Some("ok") {
        return Ok(());
    }
    bail!("{}", answer.trim());
}

fn lowercase_first(text: &str) -> String {
    text[..1].to_lowercase() + &text[1..]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As long as the short IDs that Docker shows.
    const ID: &str = "0123456789ab";

    fn every_action() -> [Action; 8] {
        [
            Action::Restart(ID.to_string()),
            Action::Stop(ID.to_string()),
            Action::Start(ID.to_string()),
            Action::BackUp,
            Action::ReconnectWifi,
            Action::ReloadWifi,
            Action::Reboot,
            Action::ShutDown,
        ]
    }

    #[test]
    fn buttons_survive_the_trip_through_telegram() {
        let mut buttons = vec![Button::App(ID.to_string()), Button::Cancel];
        for action in every_action() {
            buttons.push(Button::Ask(action.clone()));
            buttons.push(Button::Confirm(1_800_000_000, action));
        }
        for button in buttons {
            let data = button.data();
            assert!(data.len() <= 64, "{data} is too long for Telegram");
            assert_eq!(Button::parse(&data), Some(button));
        }
    }

    #[test]
    fn unknown_buttons_do_nothing() {
        for data in ["", "do", "do:reboot", "do:1:format-disk", "ask:", "other:x"] {
            assert_eq!(Button::parse(data), None, "{data}");
        }
    }

    #[test]
    fn a_tap_works_only_soon_after_the_question() {
        let boot = 1_000;
        assert!(is_fresh(5_000, 5_010, boot));
        assert!(!is_fresh(5_000, 5_121, boot), "too old");
        assert!(!is_fresh(5_000, 4_990, boot), "from the future");
    }

    #[test]
    fn a_restart_is_not_repeated_after_the_server_comes_back() {
        // Asked at 5,000 and booted at 5,030. Telegram delivers the tap again
        // at 5,060, which is still within the time limit.
        assert!(!is_fresh(5_000, 5_060, 5_030));
    }

    #[test]
    fn nothing_is_offered_while_actions_are_off() {
        let config = Config::default();
        assert!(choose_server_action(&config).buttons.is_empty());
        assert!(backup_buttons(&config).is_empty());
    }

    #[test]
    fn the_shutdown_note_comes_from_the_settings() {
        let mut config = Config::default();
        assert!(Action::ShutDown.explain("", &config).contains("by hand"));
        config.shutdown_note = Some("It wakes at 8.".to_string());
        assert!(
            Action::ShutDown
                .explain("", &config)
                .ends_with("It wakes at 8.")
        );
    }
}
