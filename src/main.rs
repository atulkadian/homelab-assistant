//! A Telegram bot for checking on a Linux server.
//!
//! Start reading here: `main` loads the settings, then `handler` decides
//! what happens to each message.

mod actions;
mod apps;
mod backups;
mod config;
mod docker;
mod heat;
mod helper;
mod logs;
mod network;
mod outage;
mod power;
mod problems;
mod redact;
mod reply;
mod shutdown;
mod state;
mod status;

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use teloxide::{
    RequestError,
    prelude::*,
    types::User,
    utils::{
        command::{BotCommands, ParseError},
        html::escape,
    },
};
use tokio::time::timeout;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use config::Config;
use reply::Reply;

/// Where the settings are, unless HOMELAB_ASSISTANT_CONFIG says otherwise.
const DEFAULT_CONFIG_PATH: &str = "/etc/homelab-assistant/config.toml";

// Every command the bot knows. teloxide turns `/status` into `Command::Status`,
// and uses the descriptions for /help and Telegram's menu.
// These lines use // because teloxide would add a /// comment to the /help text.
#[derive(BotCommands, Clone, Debug, PartialEq)]
#[command(rename_rule = "lowercase", description = "Commands:")]
enum Command {
    #[command(description = "show this list")]
    Help,
    #[command(hide)]
    Start,
    #[command(description = "processor, memory, disks, temperature and power")]
    Status,
    #[command(description = "what is running, stopped or failing")]
    Apps,
    #[command(description = "the latest log lines of an app", parse_with = rest_of_message)]
    Logs(String),
    #[command(description = "when each backup was last made")]
    Backups,
    #[command(description = "connection, signal, speed of response and data used")]
    Network,
    #[command(description = "restart, stop or start an app")]
    Manage,
    #[command(description = "reset Wi-Fi or restart the server")]
    Server,
    #[command(
        description = "shut the server down, after you type its name",
        parse_with = rest_of_message
    )]
    Shutdown(String),
}

/// Gives a command everything that follows it, such as the app's name after
/// `/logs`. It can be empty.
fn rest_of_message(text: String) -> Result<(String,), ParseError> {
    Ok((text,))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    problems::catch_crashes();
    let result = run().await;
    if let Err(err) = &result {
        problems::note(&format!("The bot stopped: {err:#}"));
    }
    result
}

async fn run() -> anyhow::Result<()> {
    let log_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(log_filter).init();

    let config_path = std::env::var("HOMELAB_ASSISTANT_CONFIG")
        .unwrap_or_else(|_| DEFAULT_CONFIG_PATH.to_string());
    // Arc lets every part of the bot share one copy of the settings.
    let config = Arc::new(Config::load(&config_path)?);
    if config.allowed_users.is_empty() {
        warn!("allowed_users is empty: message the bot, then copy your ID from this log");
    }

    let token = std::env::var("TELOXIDE_TOKEN").context("TELOXIDE_TOKEN is not set")?;
    let bot = Bot::new(token);

    let just_crashed = problems::just_crashed();
    // First, in case the bot crashed at start and is about to do it again. The
    // limit is for when there is no internet.
    let _ = timeout(Duration::from_secs(20), problems::report(&bot, &config)).await;

    // These run next to everything below, so also while there is no internet.
    tokio::spawn(problems::watch(bot.clone(), config.clone()));
    tokio::spawn(outage::watch(bot.clone(), config.clone()));
    tokio::spawn(heat::watch(bot.clone(), config.clone()));

    // This also checks the token, so a wrong one fails here with a clear error.
    while let Err(err) = bot.set_my_commands(Command::bot_commands()).await {
        if !matches!(err, RequestError::Network(_)) {
            return Err(err).context("could not register the commands with Telegram");
        }
        warn!("could not reach Telegram, trying again in 15 seconds");
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
    if just_crashed {
        // Telegram sends a message again if the bot crashed while answering it.
        // Without this, one bad message could crash the bot forever.
        warn!("dropping waiting messages, because the bot crashed");
        bot.delete_webhook().drop_pending_updates(true).await?;
    }
    info!("bot started");

    Dispatcher::builder(bot, handler())
        .dependencies(dptree::deps![config])
        .error_handler(Arc::new(problems::note_error))
        .enable_ctrlc_handler()
        .build()
        .dispatch()
        .await;
    Ok(())
}

/// Tries each branch in order and stops at the first one that matches.
fn handler() -> Handler<'static, ResponseResult<()>, teloxide::dispatching::DpHandlerDescription> {
    dptree::entry()
        .branch(
            Update::filter_message()
                // First, so nothing below ever runs for a stranger.
                .branch(dptree::filter(is_not_allowed).endpoint(ignore_message))
                .branch(
                    dptree::entry()
                        .filter_command::<Command>()
                        .endpoint(answer_command),
                )
                .branch(dptree::endpoint(answer_unknown)),
        )
        .branch(
            // A tap on a button. Strangers' taps match nothing.
            Update::filter_callback_query()
                .filter(is_allowed_tap)
                .endpoint(answer_tap),
        )
}

fn is_not_allowed(message: Message, config: Arc<Config>) -> bool {
    // Private chats only: in a group, everyone would see the replies.
    !(may_use_bot(message.from.as_ref(), &config) && message.chat.is_private())
}

fn is_allowed_tap(query: CallbackQuery, config: Arc<Config>) -> bool {
    let is_private = query
        .message
        .as_ref()
        .is_some_and(|message| message.chat().is_private());
    may_use_bot(Some(&query.from), &config) && is_private
}

fn may_use_bot(user: Option<&User>, config: &Config) -> bool {
    user.is_some_and(|user| config.allowed_users.contains(&user.id.0))
}

/// Strangers get no reply, so the bot doesn't reveal that it is running.
async fn ignore_message(message: Message) -> ResponseResult<()> {
    let user_id = message.from.map(|user| user.id.0);
    warn!(?user_id, chat_id = message.chat.id.0, "ignored a message");
    Ok(())
}

async fn answer_command(
    bot: Bot,
    message: Message,
    command: Command,
    config: Arc<Config>,
) -> ResponseResult<()> {
    // Each branch gives a Result with the reply, or with what went wrong.
    // `Reply::from` turns plain text into a reply without buttons.
    let result = match &command {
        Command::Help | Command::Start => Ok(Command::descriptions().to_string().into()),
        Command::Status => status::read(config)
            .await
            .map(|status| status.to_string().into()),
        Command::Apps => apps::read().await.map(|apps| apps::format(&apps).into()),
        Command::Logs(name) => logs::read(name).await.map(Reply::from),
        Command::Backups => backups::read(&config).await.map(|text| Reply {
            text,
            buttons: actions::backup_buttons(&config),
        }),
        Command::Network => network::read().await.map(Reply::from),
        Command::Manage => actions::choose_app(&config).await,
        Command::Server => Ok(actions::choose_server_action(&config)),
        Command::Shutdown(name) => match shutdown::check(name, message.date.timestamp(), &config) {
            Ok(()) => return shutdown::count_down(bot, message.chat.id).await,
            Err(reply) => Ok(reply),
        },
    };
    let reply = result.unwrap_or_else(|err| {
        error!("{command:?} failed: {err:#}");
        escape(&format!("That didn't work: {err:#}")).into()
    });
    reply::send(&bot, message.chat.id, reply).await?;
    Ok(())
}

async fn answer_tap(bot: Bot, query: CallbackQuery, config: Arc<Config>) -> ResponseResult<()> {
    actions::press(&bot, &query, &config).await
}

async fn answer_unknown(bot: Bot, message: Message) -> ResponseResult<()> {
    let text = "I don't know that one. Try /help.".to_string();
    reply::send(&bot, message.chat.id, text.into()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: u64 = 111;
    const STRANGER: u64 = 222;

    fn config() -> Arc<Config> {
        Arc::new(Config {
            allowed_users: vec![OWNER],
            ..Config::default()
        })
    }

    /// Builds a message from the same JSON that Telegram sends.
    fn message(user_id: u64, chat_type: &str) -> Message {
        let json = format!(
            r#"{{
                "message_id": 1, "date": 0, "text": "/status",
                "from": {{"id": {user_id}, "is_bot": false, "first_name": "Test"}},
                "chat": {{"id": {user_id}, "type": "{chat_type}", "title": "T", "first_name": "T"}}
            }}"#
        );
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn owner_is_allowed_in_a_private_chat() {
        assert!(!is_not_allowed(message(OWNER, "private"), config()));
    }

    #[test]
    fn strangers_are_not_allowed() {
        assert!(is_not_allowed(message(STRANGER, "private"), config()));
    }

    #[test]
    fn groups_are_not_allowed_even_for_the_owner() {
        assert!(is_not_allowed(message(OWNER, "group"), config()));
    }

    #[test]
    fn nobody_is_allowed_when_the_list_is_empty() {
        let empty = Arc::new(Config::default());
        assert!(is_not_allowed(message(OWNER, "private"), empty));
    }

    #[test]
    fn only_the_owner_can_tap_buttons() {
        let tap = |user_id: u64, chat_type: &str| -> CallbackQuery {
            let json = serde_json::json!({
                "id": "1", "chat_instance": "1", "data": "cancel:",
                "from": {"id": user_id, "is_bot": false, "first_name": "Test"},
                "message": {
                    "message_id": 1, "date": 1, "text": "x",
                    "chat": {"id": 5, "type": chat_type, "title": "T", "first_name": "T"},
                },
            });
            serde_json::from_value(json).unwrap()
        };
        assert!(is_allowed_tap(tap(OWNER, "private"), config()));
        assert!(!is_allowed_tap(tap(STRANGER, "private"), config()));
        assert!(!is_allowed_tap(tap(OWNER, "group"), config()));
    }

    #[test]
    fn help_shows_only_the_commands() {
        let help = Command::descriptions().to_string();
        assert!(help.starts_with("Commands:"), "{help}");
        assert!(help.contains("/status"));
    }

    #[test]
    fn commands_are_recognised() {
        assert_eq!(Command::parse("/status", "bot").unwrap(), Command::Status);
        assert_eq!(
            Command::parse("/logs web", "bot").unwrap(),
            Command::Logs("web".to_string())
        );
        assert_eq!(
            Command::parse("/logs", "bot").unwrap(),
            Command::Logs(String::new())
        );
    }
}
