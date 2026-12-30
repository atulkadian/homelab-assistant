//! Lists the Docker containers for /apps.

use anyhow::Context;
use serde::Deserialize;
use teloxide::utils::html::escape;

use crate::docker::{self, Question};

/// Docker Compose puts the app's short name in this label.
const SHORT_NAME_LABEL: &str = "com.docker.compose.service=";

/// One container, from one line of `docker ps --format '{{json .}}'`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")] // Docker writes "Names", Rust writes `names`
pub struct App {
    #[serde(rename = "ID")]
    id: String,
    names: String,
    /// One word, such as "running" or "exited".
    state: String,
    /// For people, such as "Up 3 hours (healthy)" or "Exited (1) 2 days ago".
    status: String,
    /// Every label in one line, separated by commas.
    #[serde(default)]
    labels: String,
}

/// The order here is the order in the message.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Condition {
    Failing,
    Running,
    Stopped,
}

impl App {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The container's full name, such as "project-web-1".
    pub fn container(&self) -> &str {
        &self.names
    }

    /// The short name from Docker Compose, such as "web", if there is one.
    pub fn name(&self) -> &str {
        self.labels
            .split(',')
            .find_map(|label| label.strip_prefix(SHORT_NAME_LABEL))
            .unwrap_or(&self.names)
    }

    /// Also true for an app that keeps crashing, because it can be stopped.
    pub fn is_running(&self) -> bool {
        matches!(self.state.as_str(), "running" | "restarting")
    }

    pub fn icon(&self) -> &'static str {
        match self.condition() {
            Condition::Failing => "🔴",
            Condition::Running => "🟢",
            Condition::Stopped => "⚪",
        }
    }

    /// One line for a message, as HTML.
    pub fn describe(&self) -> String {
        let name = escape(self.name());
        format!("{} {name}: {}", self.icon(), escape(&self.status))
    }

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
    parse(&docker::ask(Question::List).await?)
}

fn parse(output: &str) -> anyhow::Result<Vec<App>> {
    let mut apps = Vec::new();
    for line in output.lines() {
        // When Docker has a problem, the line is its error message, not JSON.
        let app: App =
            serde_json::from_str(line).with_context(|| format!("Docker answered: {line}"))?;
        apps.push(app);
    }
    apps.sort_by(|a, b| a.name().cmp(b.name()));
    Ok(apps)
}

/// The message, as HTML.
pub fn format(apps: &[App]) -> String {
    if apps.is_empty() {
        return "📦 <b>Apps</b>\nDocker has no containers.".to_string();
    }

    let mut text = "📦 <b>Apps</b>\n".to_string();
    let groups = [
        (Condition::Failing, "Needs attention"),
        (Condition::Running, "Running"),
        (Condition::Stopped, "Stopped"),
    ];
    for (condition, title) in groups {
        let group: Vec<&App> = apps
            .iter()
            .filter(|app| app.condition() == condition)
            .collect();
        if group.is_empty() {
            continue;
        }
        text += &format!("\n<b>{title} ({})</b>\n", group.len());
        for app in group {
            text += &app.describe();
            text += "\n";
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, state: &str, status: &str) -> App {
        App {
            id: "1".to_string(),
            names: name.to_string(),
            state: state.to_string(),
            status: status.to_string(),
            labels: String::new(),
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
    fn compose_apps_use_their_short_name() {
        let output = r#"{"ID":"1","Names":"home-web-1","State":"running","Status":"Up","Labels":"a=b,com.docker.compose.service=web,c=d"}"#;
        let apps = parse(output).unwrap();
        assert_eq!(apps[0].name(), "web");
        assert_eq!(apps[0].container(), "home-web-1");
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
