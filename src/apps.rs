//! Lists the Docker containers for /apps.

use std::{path::Path, time::Duration};

use anyhow::{Context, bail};
use serde::Deserialize;
use teloxide::utils::html::escape;
use tokio::{io::AsyncReadExt, net::UnixStream, process::Command};

/// systemd listens here and answers with the output of `docker ps`.
/// See "How /apps sees Docker" in the README.
const SOCKET: &str = "/run/homelab-assistant-apps.sock";

const TIMEOUT: Duration = Duration::from_secs(10);

/// One container, from one line of `docker ps --format '{{json .}}'`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")] // Docker writes "Names", Rust writes `names`
pub struct App {
    names: String,
    /// One word, such as "running" or "exited".
    state: String,
    /// For people, such as "Up 3 hours (healthy)" or "Exited (1) 2 days ago".
    status: String,
}

/// The order here is the order in the message.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Condition {
    Failing,
    Running,
    Stopped,
}

impl App {
    fn condition(&self) -> Condition {
        match self.state.as_str() {
            "running" if self.status.contains("(unhealthy)") => Condition::Failing,
            "running" => Condition::Running,
            // Exit code 0 means it finished normally. 143 and 137 are what a
            // normal `docker stop` leaves, though 137 can also mean that it
            // ran out of memory.
            "exited" if self.exited_with(&["0", "137", "143"]) => Condition::Stopped,
            "created" | "paused" => Condition::Stopped,
            // Restarting over and over, crashed, or something new.
            _ => Condition::Failing,
        }
    }

    fn exited_with(&self, codes: &[&str]) -> bool {
        codes
            .iter()
            .any(|code| self.status.starts_with(&format!("Exited ({code})")))
    }
}

pub async fn read() -> anyhow::Result<Vec<App>> {
    let output = tokio::time::timeout(TIMEOUT, docker_ps())
        .await
        .context("no answer from Docker after 10 seconds")??;
    parse(&output)
}

async fn docker_ps() -> anyhow::Result<String> {
    if Path::new(SOCKET).exists() {
        let mut output = String::new();
        UnixStream::connect(SOCKET)
            .await
            .context("could not open the apps socket")?
            .read_to_string(&mut output)
            .await?;
        return Ok(output);
    }

    let result = Command::new("docker")
        .args(["ps", "--all", "--format", "{{json .}}"])
        .kill_on_drop(true) // don't leave it running after a timeout
        .output()
        .await
        .context("could not run docker")?;
    if !result.status.success() {
        bail!("{}", String::from_utf8_lossy(&result.stderr).trim());
    }
    Ok(String::from_utf8(result.stdout)?)
}

fn parse(output: &str) -> anyhow::Result<Vec<App>> {
    let mut apps = Vec::new();
    for line in output.lines() {
        // When Docker has a problem, the line is its error message, not JSON.
        let app: App =
            serde_json::from_str(line).with_context(|| format!("Docker answered: {line}"))?;
        apps.push(app);
    }
    apps.sort_by(|a, b| a.names.cmp(&b.names));
    Ok(apps)
}

/// The message, as HTML.
pub fn format(apps: &[App]) -> String {
    if apps.is_empty() {
        return "📦 <b>Apps</b>\nDocker has no containers.".to_string();
    }

    let mut text = "📦 <b>Apps</b>\n".to_string();
    let groups = [
        (Condition::Failing, "🔴", "Needs attention"),
        (Condition::Running, "🟢", "Running"),
        (Condition::Stopped, "⚪", "Stopped"),
    ];
    for (condition, icon, title) in groups {
        let group: Vec<&App> = apps
            .iter()
            .filter(|app| app.condition() == condition)
            .collect();
        if group.is_empty() {
            continue;
        }
        text += &format!("\n<b>{title} ({})</b>\n", group.len());
        for app in group {
            let name = escape(&app.names);
            let status = escape(&app.status);
            text += &format!("{icon} {name}: {status}\n");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, state: &str, status: &str) -> App {
        App {
            names: name.to_string(),
            state: state.to_string(),
            status: status.to_string(),
        }
    }

    #[test]
    fn reads_dockers_output_and_sorts_by_name() {
        let output = r#"{"ID":"1","Names":"web","State":"running","Status":"Up 3 hours"}
{"ID":"2","Names":"db","State":"exited","Status":"Exited (1) 2 days ago"}
"#;
        let apps = parse(output).unwrap();
        assert_eq!(apps[0].names, "db");
        assert_eq!(apps[1].status, "Up 3 hours");
    }

    #[test]
    fn dockers_own_error_is_passed_on() {
        let err = parse("Cannot connect to the Docker daemon").unwrap_err();
        assert!(err.to_string().contains("Cannot connect"));
    }

    #[test]
    fn conditions() {
        let condition = |state, status| app("x", state, status).condition();
        assert_eq!(condition("running", "Up 1 hour"), Condition::Running);
        assert_eq!(
            condition("running", "Up 1 hour (healthy)"),
            Condition::Running
        );
        assert_eq!(
            condition("running", "Up 1 hour (unhealthy)"),
            Condition::Failing
        );
        assert_eq!(
            condition("restarting", "Restarting (1) 5 seconds ago"),
            Condition::Failing
        );
        assert_eq!(
            condition("exited", "Exited (1) 1 hour ago"),
            Condition::Failing
        );
        assert_eq!(
            condition("exited", "Exited (0) 1 hour ago"),
            Condition::Stopped
        );
        assert_eq!(
            condition("exited", "Exited (143) 1 hour ago"),
            Condition::Stopped
        );
    }

    #[test]
    fn failing_apps_come_first() {
        let apps = [
            app("db", "running", "Up 3 days"),
            app("job", "exited", "Exited (0) 1 hour ago"),
            app("web", "restarting", "Restarting (1) 5 seconds ago"),
        ];
        let expected = "\
📦 <b>Apps</b>

<b>Needs attention (1)</b>
🔴 web: Restarting (1) 5 seconds ago

<b>Running (1)</b>
🟢 db: Up 3 days

<b>Stopped (1)</b>
⚪ job: Exited (0) 1 hour ago
";
        assert_eq!(format(&apps), expected);
    }
}
