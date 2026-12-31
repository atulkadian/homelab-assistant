//! Tells you when the server stays too hot, and when it has cooled down.

use std::{path::PathBuf, sync::Arc, time::Duration};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use teloxide::{prelude::*, utils::html::escape};
use tracing::warn;

use crate::{
    config::Config,
    reply, state,
    status::{Sensor, hottest_sensor},
};

const CHECK_EVERY: Duration = Duration::from_secs(5);

/// In seconds. A short peak is normal when an app starts.
const HOT_FOR: i64 = 30;

/// In seconds. Long, so that going up and down doesn't send many messages.
const COOL_FOR: i64 = 5 * 60;

/// It counts as cool when it is this far below the limit.
const COOL_BY: f32 = 10.0;

/// The last time the server was too hot. This is saved, because a server that
/// switches itself off can't tell you why until it's back.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LastHot {
    /// In seconds since 1970.
    pub time: i64,
    pub celsius: f32,
}

pub fn last_hot() -> Option<LastHot> {
    state::load(&file()?)
}

fn file() -> Option<PathBuf> {
    Some(state::folder()?.join("heat.json"))
}

/// Runs for as long as the bot does.
pub async fn watch(bot: Bot, config: Arc<Config>) {
    let Some(file) = file() else { return };
    let mut heat = Heat::default();
    loop {
        if let Some(sensor) = hottest_sensor() {
            let now = Utc::now().timestamp();
            if sensor.celsius >= config.hot_celsius {
                let last_hot = LastHot {
                    time: now,
                    celsius: sensor.celsius,
                };
                if let Err(err) = state::save(&file, &last_hot) {
                    warn!("could not save the temperature: {err:#}");
                }
            }
            if let Some(text) = heat.check(&sensor, config.hot_celsius, now) {
                match reply::tell_everyone(&bot, &config, &text).await {
                    Ok(()) => heat.said_hot = !heat.said_hot,
                    Err(err) => warn!("could not send an alert, trying again soon: {err}"),
                }
            }
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

#[derive(Debug, Default)]
struct Heat {
    /// Since when it has been too hot or cool, without a break.
    hot_since: Option<i64>,
    cool_since: Option<i64>,
    peak: f32,
    /// Whether the last message said that the server is hot.
    said_hot: bool,
}

impl Heat {
    /// Notes one reading, and gives the message to send, if any.
    fn check(&mut self, sensor: &Sensor, limit: f32, now: i64) -> Option<String> {
        let celsius = sensor.celsius;
        self.hot_since = (celsius >= limit).then(|| self.hot_since.unwrap_or(now));
        self.cool_since = (celsius < limit - COOL_BY).then(|| self.cool_since.unwrap_or(now));
        if self.hot_since == Some(now) && !self.said_hot {
            self.peak = 0.0; // a new hot period starts
        }
        self.peak = self.peak.max(celsius);

        let lasted = |since: Option<i64>, seconds| since.is_some_and(|time| now - time >= seconds);
        if !self.said_hot && lasted(self.hot_since, HOT_FOR) {
            Some(format!(
                "🔥 SERVER is too hot\n\
                {celsius:.0}°C ({}), and over {limit:.0}°C for more than {HOT_FOR} seconds.\n\
                It may switch itself off if this goes on.",
                escape(&sensor.name)
            ))
        } else if self.said_hot && lasted(self.cool_since, COOL_FOR) {
            Some(format!(
                "❄️ SERVER has cooled down\n{celsius:.0}°C now. The highest was {:.0}°C.",
                self.peak
            ))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks every 5 seconds, and returns the messages with their times.
    fn run(heat: &mut Heat, start: i64, seconds: i64, celsius: f32) -> Vec<(i64, String)> {
        let sensor = Sensor {
            name: "cpu".to_string(),
            celsius,
        };
        let mut messages = Vec::new();
        for now in (start..start + seconds).step_by(5) {
            if let Some(text) = heat.check(&sensor, 90.0, now) {
                heat.said_hot = !heat.said_hot;
                messages.push((now, text));
            }
        }
        messages
    }

    #[test]
    fn tells_once_when_hot_and_once_when_cool() {
        let mut heat = Heat::default();
        let hot = run(&mut heat, 0, 600, 95.0);
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].0, 30);
        assert!(hot[0].1.contains("95°C (cpu)"), "{}", hot[0].1);

        let cool = run(&mut heat, 600, 900, 60.0);
        assert_eq!(cool.len(), 1);
        assert_eq!(cool[0].0, 900);
        assert!(cool[0].1.contains("highest was 95°C"), "{}", cool[0].1);
    }

    #[test]
    fn says_nothing_about_a_short_peak() {
        let mut heat = Heat::default();
        assert!(run(&mut heat, 0, 25, 97.0).is_empty());
        assert!(run(&mut heat, 25, 600, 70.0).is_empty());
    }

    #[test]
    fn going_up_and_down_sends_no_more_messages() {
        let mut heat = Heat::default();
        assert_eq!(run(&mut heat, 0, 60, 92.0).len(), 1);
        for round in 0..10 {
            let start = 60 + round * 300;
            assert!(run(&mut heat, start, 240, 70.0).is_empty());
            assert!(run(&mut heat, start + 240, 60, 93.0).is_empty());
        }
    }
}
