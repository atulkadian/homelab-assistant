//! Small files that the bot keeps, so it remembers things after a restart.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

/// systemd provides this folder. Without it, the bot isn't running as a service.
pub fn folder() -> Option<PathBuf> {
    std::env::var_os("STATE_DIRECTORY").map(PathBuf::from)
}

/// `T` is whatever type the caller expects in the file.
pub fn load<T: DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_str(&fs::read_to_string(file).ok()?).ok()
}

/// Writes a new file and then swaps it in, so a power cut can't leave half a file.
pub fn save<T: Serialize>(file: &Path, value: &T) -> anyhow::Result<()> {
    let new_path = file.with_extension("new");
    let mut new_file = File::create(&new_path)?;
    new_file.write_all(&serde_json::to_vec(value)?)?;
    new_file.sync_all()?; // wait until it's really on the disk
    fs::rename(&new_path, file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_value() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("number.json");
        assert_eq!(load::<i64>(&file), None);
        save(&file, &1).unwrap();
        save(&file, &2).unwrap();
        assert_eq!(load::<i64>(&file), Some(2));
    }
}
