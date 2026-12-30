//! Asks Docker for the list of apps or for an app's log.

use std::{path::Path, time::Duration};

use anyhow::{Context, bail};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    process::Command,
};

/// systemd listens here and starts deploy/apps-helper.sh for each question.
/// See "Docker access" in the README.
const SOCKET: &str = "/run/homelab-assistant-apps.sock";

const TIMEOUT: Duration = Duration::from_secs(10);

pub enum Question<'a> {
    List,
    /// The log of the container with this name.
    Logs(&'a str),
}

pub async fn ask(question: Question<'_>) -> anyhow::Result<String> {
    let answer = async {
        if Path::new(SOCKET).exists() {
            ask_helper(question).await
        } else {
            run_docker(question).await
        }
    };
    tokio::time::timeout(TIMEOUT, answer)
        .await
        .context("no answer from Docker after 10 seconds")?
}

async fn ask_helper(question: Question<'_>) -> anyhow::Result<String> {
    let line = match question {
        Question::List => "list\n".to_string(),
        Question::Logs(container) => format!("logs {container}\n"),
    };
    let mut socket = UnixStream::connect(SOCKET)
        .await
        .context("could not open the apps socket")?;
    socket.write_all(line.as_bytes()).await?;

    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).await?;
    // Logs can hold anything, so replace what isn't valid text.
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

/// Without the socket, such as when you try the bot by hand.
async fn run_docker(question: Question<'_>) -> anyhow::Result<String> {
    let mut command = Command::new("docker");
    match question {
        Question::List => command.args(["ps", "--all", "--format", "{{json .}}"]),
        Question::Logs(container) => {
            command.args(["logs", "--timestamps", "--tail", "300", container])
        }
    };
    let result = command
        .kill_on_drop(true) // don't leave it running after a timeout
        .output()
        .await
        .context("could not run docker")?;

    let errors = String::from_utf8_lossy(&result.stderr);
    if !result.status.success() {
        bail!("{}", errors.trim());
    }
    // `docker logs` sends what the app wrote as errors to stderr.
    Ok(String::from_utf8_lossy(&result.stdout).into_owned() + &errors)
}
