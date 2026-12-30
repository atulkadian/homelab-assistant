//! The settings file. See config.example.toml.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

/// serde fills this in from the TOML file, matching keys to field names.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)] // a mistyped key is an error, not silently ignored
pub struct Config {
    /// Telegram user IDs that may use the bot.
    pub allowed_users: Vec<u64>,
    /// Mount points to show in /status.
    #[serde(default = "default_disks")]
    pub disks: Vec<PathBuf>,
}

fn default_disks() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        // `?` returns early on an error; `with_context` adds which file it was.
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("mistake in {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_file_is_valid() {
        let config = Config::load("config.example.toml").unwrap();
        assert!(config.allowed_users.is_empty());
    }

    #[test]
    fn disks_default_to_the_root_disk() {
        let config: Config = toml::from_str("allowed_users = [1]").unwrap();
        assert_eq!(config.disks, [PathBuf::from("/")]);
    }

    #[test]
    fn mistyped_keys_are_rejected() {
        assert!(toml::from_str::<Config>("allowed_users = [1]\ndisk = []").is_err());
    }
}
