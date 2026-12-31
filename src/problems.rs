//! Tells you on Telegram when the bot itself crashed or hit an error.
//!
//! A crashing bot can't send anything. So it writes the reason to a file, and
//! sends it after systemd has started the bot again.

use std::{
    fs,
    path::{Path, PathBuf},
    process,
    sync::Arc,
    time::Duration,
};

use teloxide::{RequestError, prelude::*, utils::html::escape};
use tracing::{error, warn};

use crate::{config::Config, redact::redact, reply};

const CHECK_EVERY: Duration = Duration::from_secs(10);

/// The same problem is reported once in this time, even if it keeps happening.
const QUIET_TIME: Duration = Duration::from_secs(60 * 60);

/// Longer reasons are cut. The log has all of it.
const MAX_CHARACTERS: usize = 500;

/// Makes the bot write down the reason of a crash. In Rust a crash is a "panic".
pub fn catch_crashes() {
    let show_in_log = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        show_in_log(panic);
        note(&format!("The bot crashed: {panic}"));
        // A panic can stop one part and leave the rest running. Starting again
        // is safer than running with a part missing.
        process::exit(1);
    }));
}

/// Writes down a problem, to be sent soon.
pub fn note(problem: &str) {
    if let Some(folder) = folder()
        && let Err(err) = write(&folder, problem)
    {
        error!("could not write down a problem: {err}");
    }
}

/// For errors that no command could answer with "That didn't work".
pub async fn note_error(err: RequestError) {
    error!("could not reply: {err}");
    // Without a connection there is nothing to fix, and outage.rs reports it.
    if !matches!(err, RequestError::Network(_)) {
        note(&format!("The bot could not reply: {err}"));
    }
}

/// True when the bot starts again after a crash.
pub fn just_crashed() -> bool {
    folder().is_some_and(|folder| folder.join("problem").exists())
}

/// Runs for as long as the bot does.
pub async fn watch(bot: Bot, config: Arc<Config>) {
    loop {
        report(&bot, &config).await;
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

/// Sends the problem that was written down, if there is one.
pub async fn report(bot: &Bot, config: &Config) {
    let Some(folder) = folder() else { return };
    let Some(problem) = next(&folder) else { return };
    let text = format!(
        "⚠️ SERVER\n{}\n\nTo see more, run this on the server:\n\
        <code>sudo journalctl -u homelab-assistant -n 50</code>",
        escape(&problem)
    );
    match reply::tell_everyone(bot, config, &text).await {
        Ok(()) => finish(&folder),
        Err(err) => warn!("could not report a problem, trying again soon: {err}"),
    }
}

/// systemd provides this folder. Without it, the bot isn't running as a service.
fn folder() -> Option<PathBuf> {
    std::env::var_os("STATE_DIRECTORY").map(PathBuf::from)
}

fn write(folder: &Path, problem: &str) -> std::io::Result<()> {
    let file = folder.join("problem");
    // The first problem is usually the cause of the ones after it.
    if file.exists() {
        return Ok(());
    }
    let problem: String = redact(problem).chars().take(MAX_CHARACTERS).collect();
    fs::write(file, problem)
}

/// The problem to send now. One that was sent a short time ago is dropped.
fn next(folder: &Path) -> Option<String> {
    let problem = fs::read_to_string(folder.join("problem")).ok()?;
    let last = folder.join("last-problem");
    let is_recent = fs::metadata(&last)
        .and_then(|data| data.modified())
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age < QUIET_TIME));
    if is_recent && fs::read_to_string(&last).is_ok_and(|last| last == problem) {
        let _ = fs::remove_file(folder.join("problem"));
        return None;
    }
    Some(problem.trim().to_string())
}

/// Keeps the problem that was sent, to recognise it when it happens again.
fn finish(folder: &Path) {
    if let Err(err) = fs::rename(folder.join("problem"), folder.join("last-problem")) {
        error!("could not mark a problem as sent: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_the_same_problem_only_once() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        assert_eq!(next(folder), None);

        write(folder, "It broke").unwrap();
        assert_eq!(next(folder).unwrap(), "It broke");
        // Not sent yet, so it stays.
        assert_eq!(next(folder).unwrap(), "It broke");
        finish(folder);
        assert_eq!(next(folder), None);

        write(folder, "It broke").unwrap();
        assert_eq!(next(folder), None);
        write(folder, "Something else broke").unwrap();
        assert!(next(folder).is_some());
    }

    #[test]
    fn keeps_the_first_problem() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), "The cause").unwrap();
        write(folder.path(), "What followed").unwrap();
        assert_eq!(next(folder.path()).unwrap(), "The cause");
    }

    #[test]
    fn hides_the_bot_token() {
        let folder = tempfile::tempdir().unwrap();
        let secret = "AAabcdefghijklmnopqrstuvwxyz0123456";
        let problem = format!("https://api.telegram.org/bot123456789:{secret}/GetMe");
        write(folder.path(), &problem).unwrap();
        assert!(!next(folder.path()).unwrap().contains(secret));
    }

    #[test]
    fn cuts_a_long_reason() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), &"no ".repeat(1_000)).unwrap();
        assert!(next(folder.path()).unwrap().chars().count() <= MAX_CHARACTERS);
    }
}
