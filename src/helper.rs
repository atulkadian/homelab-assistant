//! Talks to the scripts in deploy/ that run as root.
//! systemd listens on a socket and starts the script for each question.

use std::time::Duration;

use anyhow::Context;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

/// Sends one line and returns everything that the script prints.
pub async fn ask(socket: &str, line: &str, timeout: Duration) -> anyhow::Result<String> {
    tokio::time::timeout(timeout, exchange(socket, line))
        .await
        .with_context(|| format!("no answer after {} seconds", timeout.as_secs()))?
}

async fn exchange(socket: &str, line: &str) -> anyhow::Result<String> {
    let mut stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("could not open {socket}"))?;
    stream.write_all(format!("{line}\n").as_bytes()).await?;

    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    // Logs can hold anything, so replace what isn't valid text.
    Ok(String::from_utf8_lossy(&answer).into_owned())
}
