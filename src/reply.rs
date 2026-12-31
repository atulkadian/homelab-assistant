//! Sends messages to Telegram and changes them, trying again when the
//! connection fails.

use std::time::Duration;

use sysinfo::System;
use teloxide::{
    ApiError, RequestError,
    payloads::{EditMessageTextSetters, SendMessageSetters},
    prelude::*,
    requests::Output,
    types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode},
    utils::html::escape,
};
use tracing::warn;

use crate::config::Config;

/// How long to wait before each new try when Telegram can't be reached.
/// Long enough for Wi-Fi to come back after the bot has reset it.
const RETRY_SECONDS: [u64; 6] = [1, 2, 5, 10, 20, 30];

/// A message, with buttons below it if there are any.
pub struct Reply {
    /// HTML, so `<b>` makes text bold.
    pub text: String,
    /// One list for each row of buttons.
    pub buttons: Vec<Vec<InlineKeyboardButton>>,
}

/// Lets `text.into()` make a reply without buttons.
impl From<String> for Reply {
    fn from(text: String) -> Self {
        Self {
            text,
            buttons: Vec::new(),
        }
    }
}

pub async fn send(bot: &Bot, chat_id: ChatId, reply: Reply) -> ResponseResult<Message> {
    let mut request = bot
        .send_message(chat_id, reply.text)
        .parse_mode(ParseMode::Html);
    if !reply.buttons.is_empty() {
        request = request.reply_markup(InlineKeyboardMarkup::new(reply.buttons));
    }
    // Only when the connection was never made. After that, Telegram may already
    // have the message, and trying again could send it twice.
    with_retries(request, |err| err.is_connect()).await
}

/// Sends a message that nobody asked for to every allowed user.
/// `text` is HTML, with `SERVER` where the name of the server goes.
pub async fn tell_everyone(bot: &Bot, config: &Config, text: &str) -> ResponseResult<()> {
    let host_name = System::host_name().unwrap_or_else(|_| "The server".to_string());
    let text = text.replace("SERVER", &format!("<b>{}</b>", escape(&host_name)));
    for user in &config.allowed_users {
        // In a private chat, the chat has the same ID as the person.
        let chat_id = ChatId(*user as i64);
        match send(bot, chat_id, text.clone().into()).await {
            // Someone who never wrote to the bot can't get messages from it.
            Err(RequestError::Api(err)) => warn!("could not tell {user}: {err}"),
            result => {
                result?;
            }
        }
    }
    Ok(())
}

/// Replaces a message that the bot sent earlier, and its buttons.
pub async fn edit(
    bot: &Bot,
    chat_id: ChatId,
    message_id: MessageId,
    reply: Reply,
) -> ResponseResult<()> {
    let request = edit_request(bot, chat_id, message_id, reply);
    // Changing a message twice does no harm, so try again after any failure.
    match with_retries(request, |_| true).await {
        Ok(_) | Err(RequestError::Api(ApiError::MessageNotModified)) => Ok(()),
        Err(err) => Err(err),
    }
}

/// Like `edit`, but gives up at the first failure. For changes that the next one
/// replaces anyway.
pub async fn edit_once(
    bot: &Bot,
    chat_id: ChatId,
    message_id: MessageId,
    reply: Reply,
) -> ResponseResult<()> {
    edit_request(bot, chat_id, message_id, reply).await?;
    Ok(())
}

fn edit_request(
    bot: &Bot,
    chat_id: ChatId,
    message_id: MessageId,
    reply: Reply,
) -> <Bot as Requester>::EditMessageText {
    bot.edit_message_text(chat_id, message_id, reply.text)
        .parse_mode(ParseMode::Html)
        .reply_markup(InlineKeyboardMarkup::new(reply.buttons))
}

/// `R` stands for any kind of request, so sending and editing share this.
async fn with_retries<R>(
    request: R,
    can_retry: impl Fn(&reqwest::Error) -> bool,
) -> ResponseResult<Output<R>>
where
    R: Request<Err = RequestError> + Clone,
{
    for seconds in RETRY_SECONDS {
        // Nothing is sent until `.await`, so the request can be cloned.
        match request.clone().send().await {
            Err(RequestError::Network(err)) if can_retry(&err) => {
                warn!("could not reach Telegram, trying again in {seconds} seconds");
                tokio::time::sleep(Duration::from_secs(seconds)).await;
            }
            // Too many messages at once. Telegram did nothing and says how long to wait.
            Err(RequestError::RetryAfter(wait)) => tokio::time::sleep(wait.duration()).await,
            result => return result,
        }
    }
    // The last try. If this fails too, the error goes to the log.
    request.send().await
}
