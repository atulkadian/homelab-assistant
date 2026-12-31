//! The settings file. See config.example.toml.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

/// Adds allowed users without writing them in the file, such as "123,456".
const ALLOWED_USERS_VARIABLE: &str = "HOMELAB_ASSISTANT_ALLOWED_USERS";

/// serde fills this in from the TOML file, matching keys to field names.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)] // a mistyped key is an error, not silently ignored
pub struct Config {
    /// Telegram user IDs that may use the bot.
    #[serde(default)]
    pub allowed_users: Vec<u64>,
    /// Whether /manage, /server and /shutdown may change things.
    #[serde(default)]
    pub allow_actions: bool,
    /// What happens after a shutdown, shown before you do it.
    pub shutdown_note: Option<String>,
    /// From this temperature on, the server counts as too hot.
    #[serde(default = "default_hot_celsius")]
    pub hot_celsius: f32,
    /// Disks to show in /status.
    #[serde(default = "default_disks")]
    pub disks: Vec<Disk>,
    /// Where /backups looks. Leave it out if you have no backups to show.
    pub backups: Option<Backups>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    /// The name to show, such as "Storage 1".
    pub name: String,
    /// Where the disk is mounted, such as "/".
    pub path: PathBuf,
}

/// How to recognise backups in an app's log.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backups {
    /// The app that makes the backups.
    pub app: String,
    /// Matches a line that reports a backup, with its name in `(?<name>...)`.
    pub success: String,
    /// Matches a line that reports a problem.
    pub failure: String,
    /// A backup older than this gets a warning.
    pub warn_after_hours: u32,
    /// Whether restarting the app makes a backup.
    #[serde(default)]
    pub runs_on_start: bool,
}

fn default_hot_celsius() -> f32 {
    90.0
}

fn default_disks() -> Vec<Disk> {
    vec![Disk {
        name: "Storage".to_string(),
        path: PathBuf::from("/"),
    }]
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        // `?` returns early on an error; `with_context` adds which file it was.
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let mut config: Self =
            toml::from_str(&text).with_context(|| format!("mistake in {}", path.display()))?;

        if let Ok(list) = std::env::var(ALLOWED_USERS_VARIABLE) {
            let users = parse_users(&list)
                .with_context(|| format!("mistake in {ALLOWED_USERS_VARIABLE}"))?;
            config.allowed_users.extend(users);
        }
        Ok(config)
    }
}

/// Turns "123, 456" into numbers. `collect` stops at the first one that isn't.
fn parse_users(list: &str) -> Result<Vec<u64>, std::num::ParseIntError> {
    list.split(',').map(|id| id.trim().parse()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_file_is_valid() {
        let config = Config::load("config.example.toml").unwrap();
        assert!(config.allowed_users.is_empty());
        assert_eq!(config.disks[0].name, "Storage 1");
    }

    #[test]
    fn disks_default_to_the_root_disk() {
        let config: Config = toml::from_str("allowed_users = [1]").unwrap();
        assert_eq!(config.disks[0].path, Path::new("/"));
    }

    #[test]
    fn mistyped_keys_are_rejected() {
        assert!(toml::from_str::<Config>("allowed_users = [1]\ndisk = []").is_err());
    }

    #[test]
    fn every_server_file_is_valid() {
        for entry in std::fs::read_dir("servers").unwrap() {
            Config::load(entry.unwrap().path()).unwrap();
        }
    }

    #[test]
    fn users_are_separated_by_commas() {
        assert_eq!(parse_users("123, 456"), Ok(vec![123, 456]));
        assert!(parse_users("123,someone").is_err());
    }
}
