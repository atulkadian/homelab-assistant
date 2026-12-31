//! Tells you when the server is back after an outage, with the likely cause,
//! and when it goes on battery or gets power again.
//!
//! The bot can't send anything during an outage. So it keeps notes in a file:
//! when it last reached Telegram, when the server ran on battery, and whether
//! the router answered. When the connection returns, it sums them up.

use std::{path::Path, sync::Arc, time::Duration};

use chrono::{Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use teloxide::prelude::*;
use tracing::{info, warn};

use crate::{
    actions,
    config::Config,
    heat::{self, LastHot},
    network,
    power::{self, Power},
    reply, state,
    status::format_duration,
};

/// How often to look at the charger. Often, because a short power cut is enough
/// to restart a router.
const CHECK_POWER_EVERY: Duration = Duration::from_secs(2);

/// How many looks at the charger there are between two connection checks.
const POWER_CHECKS: u32 = 15;

/// In seconds. Shorter gaps are too common to be worth a message.
const SHORTEST_OUTAGE: i64 = 2 * 60;

/// In seconds. A change of power that is shorter gets no message.
const POWER_CHANGE: i64 = 60;

/// With fewer checks than this, the server was off for most of the outage.
const ENOUGH_CHECKS: u32 = 4;

/// What the bot has seen. All times are in seconds since 1970.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Notes {
    last_online: i64,
    /// The bot's last check, whether or not it was online.
    #[serde(default)] // missing in files from older versions
    last_running: i64,
    /// The first and last time that the server was seen on battery.
    on_battery: Option<(i64, i64)>,
    /// Checks during this outage in which the router did or didn't answer.
    router_answered: u32,
    router_silent: u32,
    /// Whether the last message said that the server is on battery.
    said_on_battery: bool,
}

impl Notes {
    fn note_power(&mut self, power: &Power, now: i64) {
        if power.plugged_in != Some(false) {
            return;
        }
        // Several power cuts in one outage count as one.
        let start = match self.on_battery {
            Some((start, _)) if self.had_power_cut() => start,
            _ => now,
        };
        self.on_battery = Some((start, now));
    }

    /// Whether the power was gone during this outage, or just before it.
    fn had_power_cut(&self) -> bool {
        self.on_battery
            .is_some_and(|(_, end)| end >= self.last_online - SHORTEST_OUTAGE)
    }
}

/// Runs for as long as the bot does.
pub async fn watch(bot: Bot, config: Arc<Config>) {
    let Some(folder) = state::folder() else {
        return;
    };
    let file = folder.join("outage.json");
    // There is no file the first time, and then there is nothing to report.
    let mut notes = state::load(&file).unwrap_or_else(|| Notes {
        last_online: Utc::now().timestamp(),
        ..Notes::default()
    });

    loop {
        if let Err(err) = check_connection(&bot, &config, &mut notes).await {
            warn!("could not send an alert, trying again soon: {err}");
        }
        notes.last_running = Utc::now().timestamp();
        if let Err(err) = state::save(&file, &notes) {
            warn!("could not save the notes about outages: {err:#}");
        }
        for _ in 0..POWER_CHECKS {
            notes.note_power(&read_power(), Utc::now().timestamp());
            tokio::time::sleep(CHECK_POWER_EVERY).await;
        }
    }
}

async fn check_connection(bot: &Bot, config: &Config, notes: &mut Notes) -> ResponseResult<()> {
    let power = read_power();
    notes.note_power(&power, Utc::now().timestamp());

    // Any small request works as a check.
    if bot.get_me().await.is_err() {
        if network::router_answers().await {
            notes.router_answered += 1;
        } else {
            notes.router_silent += 1;
        }
        return Ok(());
    }

    let now = Utc::now().timestamp();
    if let Some(text) = summarise(notes, &power, heat::last_hot(), now, actions::boot_time()) {
        info!("back after {} seconds: {notes:?}", now - notes.last_online);
        reply::tell_everyone(bot, config, &text).await?;
        // This message says how the power is now, so it needs no other one.
        notes.said_on_battery = power.plugged_in == Some(false);
    }
    // After the message, so that one that failed is tried again.
    notes.last_online = now;
    notes.router_answered = 0;
    notes.router_silent = 0;

    if let Some(text) = power_change(notes, &power, now) {
        reply::tell_everyone(bot, config, &text).await?;
        notes.said_on_battery = !notes.said_on_battery;
    }
    Ok(())
}

fn read_power() -> Power {
    power::read(Path::new(power::POWER_SUPPLY_DIR))
}

/// The message when the server goes on battery or gets power again. This looks at
/// the charger, because a full battery can stop charging while plugged in.
fn power_change(notes: &Notes, power: &Power, now: i64) -> Option<String> {
    let (start, end) = notes.on_battery?;
    let mut text = match (power.plugged_in?, notes.said_on_battery) {
        (false, false) if now - start >= POWER_CHANGE => {
            format!(
                "🔋 SERVER lost power at {} and runs on battery",
                clock(start, now)
            )
        }
        (true, true) if now - end >= POWER_CHANGE => {
            let duration = format_duration((end - start).max(60) as u64);
            format!("🔌 SERVER has power again, after {duration} on battery")
        }
        _ => return None,
    };
    if let Some(battery) = &power.battery {
        text += &format!("\nBattery now: {}%", battery.percent);
    }
    Some(text)
}

/// The message about an outage, or `None` if there was none.
fn summarise(
    notes: &Notes,
    power: &Power,
    last_hot: Option<LastHot>,
    now: i64,
    boot_time: i64,
) -> Option<String> {
    let start = notes.last_online;
    let restarted = boot_time > start && boot_time <= now;
    if !restarted && now - start < SHORTEST_OUTAGE {
        return None;
    }

    let duration = format_duration((now - start).max(60) as u64);
    let mut text = format!(
        "🟢 SERVER is back online\nOffline for {duration}, from {} to {}\n\n",
        clock(start, now),
        clock(now, now)
    );
    // Too hot until the end, and then a new start.
    let shut_off_by_heat = last_hot
        .filter(|hot| restarted && hot.time < boot_time && hot.time >= notes.last_running - 120);
    text += &match shut_off_by_heat {
        Some(hot) => format!(
            "🔥 Likely cause: <b>overheating</b>\nIt was {:.0}°C just before the server went off.",
            hot.celsius
        ),
        None => likely_cause(notes, power, now, restarted),
    };
    text += &if restarted {
        format!("\nThe server started at {}.", clock(boot_time, now))
    } else {
        "\nThe server stayed on the whole time.".to_string()
    };
    if let Some(battery) = &power.battery {
        let charger = match power.plugged_in {
            Some(true) => ", plugged in",
            Some(false) => ", ⚠️ not plugged in",
            None => "",
        };
        text += &format!("\nBattery now: {}%{charger}", battery.percent);
    }
    Some(text)
}

fn likely_cause(notes: &Notes, power: &Power, now: i64, restarted: bool) -> String {
    if let Some((start, end)) = notes.on_battery
        && notes.had_power_cut()
    {
        let until = if power.plugged_in == Some(false) {
            "and still is".to_string()
        } else {
            format!("until about {}", clock(end, now))
        };
        return format!(
            "⚡ Likely cause: <b>power failure</b>\n\
            The server was on battery from about {} {until}.",
            clock(start, now)
        );
    }

    let checks = notes.router_answered + notes.router_silent;
    if !restarted && checks == 0 {
        // The server was on, but nothing was checked.
        return "🤖 Likely cause: <b>the bot wasn't running</b>".to_string();
    }
    if restarted && checks < ENOUGH_CHECKS {
        return match power.plugged_in {
            Some(_) => {
                "🔄 Likely cause: <b>the server was off or restarting</b>\nI saw no power failure."
            }
            None => "🔄 Likely cause: <b>the server was off</b>, from a restart or a power failure",
        }
        .to_string();
    }
    let mut text = if notes.router_answered > notes.router_silent {
        "🌐 Likely cause: <b>internet outage</b>\nThe router answered, but the internet didn't."
    } else {
        "📶 Likely cause: <b>Wi-Fi or the router</b>\nThe server couldn't reach the router."
    }
    .to_string();
    if power.plugged_in.is_some() {
        text += " I saw no power failure.";
    }
    text
}

/// Such as "14:05", or "30 Dec, 14:05" for another day.
fn clock(time: i64, now: i64) -> String {
    let local = |time| Local.timestamp_opt(time, 0).single();
    let (Some(time), Some(now)) = (local(time), local(now)) else {
        return "an unknown time".to_string();
    };
    let format = if time.date_naive() == now.date_naive() {
        "%H:%M"
    } else {
        "%-d %b, %H:%M"
    };
    time.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60;
    /// The outage in these tests starts here.
    const START: i64 = 1_800_000_000;
    const LONG_AGO: i64 = START - 100_000;

    fn plugged_in(plugged_in: bool) -> Power {
        Power {
            battery: None,
            plugged_in: Some(plugged_in),
        }
    }

    fn notes(router_answered: u32, router_silent: u32) -> Notes {
        Notes {
            last_online: START,
            last_running: START,
            on_battery: None,
            router_answered,
            router_silent,
            said_on_battery: false,
        }
    }

    fn summary(notes: &Notes, minutes: i64, boot_time: i64) -> String {
        let now = START + minutes * MINUTE;
        summarise(notes, &plugged_in(true), None, now, boot_time).unwrap()
    }

    #[test]
    fn says_nothing_about_a_short_gap() {
        let text = summarise(&notes(0, 1), &plugged_in(true), None, START + 60, LONG_AGO);
        assert_eq!(text, None);
    }

    #[test]
    fn recognises_an_internet_outage() {
        let text = summary(&notes(20, 1), 120, LONG_AGO);
        assert!(text.contains("internet outage"), "{text}");
        assert!(text.contains("Offline for 2h 0m"), "{text}");
        assert!(text.contains("stayed on"), "{text}");
    }

    #[test]
    fn recognises_a_problem_with_the_router() {
        let text = summary(&notes(1, 20), 30, LONG_AGO);
        assert!(text.contains("Wi-Fi or the router"), "{text}");
        assert!(text.contains("no power failure"), "{text}");
    }

    #[test]
    fn recognises_a_power_failure_that_starts_later() {
        // The router stops first, and the server's own power 35 minutes later.
        let mut notes = notes(0, 40);
        for minute in 35..50 {
            notes.note_power(&plugged_in(false), START + minute * MINUTE);
        }
        assert_eq!(
            notes.on_battery,
            Some((START + 35 * MINUTE, START + 49 * MINUTE))
        );
        let text = summary(&notes, 50, LONG_AGO);
        assert!(text.contains("power failure</b>"), "{text}");
        assert!(text.contains("stayed on"), "{text}");
    }

    #[test]
    fn recognises_a_power_failure_that_turned_the_server_off() {
        let mut notes = notes(0, 10);
        notes.note_power(&plugged_in(false), START + 5);
        let text = summary(&notes, 240, START + 200 * MINUTE);
        assert!(text.contains("power failure</b>"), "{text}");
        assert!(text.contains("The server started at"), "{text}");
    }

    #[test]
    fn an_old_power_failure_is_not_the_cause() {
        let mut notes = notes(20, 0);
        notes.on_battery = Some((START - 5_000, START - 4_000));
        assert!(summary(&notes, 30, LONG_AGO).contains("internet outage"));

        // A new one starts from zero.
        notes.note_power(&plugged_in(false), START + 60);
        assert_eq!(notes.on_battery, Some((START + 60, START + 60)));
    }

    #[test]
    fn says_when_the_power_is_still_gone() {
        let mut notes = notes(0, 10);
        notes.note_power(&plugged_in(false), START + 5);
        let now = START + 10 * MINUTE;
        let text = summarise(&notes, &plugged_in(false), None, now, LONG_AGO).unwrap();
        assert!(text.contains("and still is"), "{text}");
    }

    #[test]
    fn reports_even_a_quick_restart() {
        // One check without the router is normal while Wi-Fi connects.
        let text = summary(&notes(0, 1), 1, START + 20);
        assert!(text.contains("off or restarting"), "{text}");
    }

    #[test]
    fn recognises_overheating() {
        let hot = |time| {
            let hot = LastHot {
                time,
                celsius: 96.0,
            };
            let now = START + 60 * MINUTE;
            let boot_time = START + 58 * MINUTE;
            summarise(&notes(0, 1), &plugged_in(true), Some(hot), now, boot_time).unwrap()
        };
        let text = hot(START - 5);
        assert!(text.contains("overheating"), "{text}");
        assert!(text.contains("96°C just before"), "{text}");
        // It had cooled down before the server went off.
        assert!(!hot(START - 10 * MINUTE).contains("overheating"));
        // It got hot after the server came back.
        assert!(!hot(START + 59 * MINUTE).contains("overheating"));
    }

    #[test]
    fn heat_is_not_the_cause_while_the_server_stays_on() {
        let hot = LastHot {
            time: START,
            celsius: 96.0,
        };
        let now = START + 60 * MINUTE;
        let text = summarise(&notes(0, 90), &plugged_in(true), Some(hot), now, LONG_AGO).unwrap();
        assert!(!text.contains("overheating"), "{text}");
    }

    #[test]
    fn reads_notes_from_an_older_version() {
        let old = r#"{"last_online":1,"on_battery":[2,3],"router_answered":0,"router_silent":0,"said_on_battery":false}"#;
        let notes: Notes = serde_json::from_str(old).unwrap();
        assert_eq!((notes.last_online, notes.last_running), (1, 0));
    }

    #[test]
    fn recognises_that_only_the_bot_was_off() {
        let text = summary(&notes(0, 0), 30, LONG_AGO);
        assert!(text.contains("the bot wasn't running"), "{text}");
    }

    #[test]
    fn without_a_battery_a_power_failure_stays_possible() {
        let now = START + 10 * MINUTE;
        let text = summarise(&notes(0, 0), &Power::default(), None, now, START + 60).unwrap();
        assert!(text.contains("a restart or a power failure"), "{text}");
    }

    #[test]
    fn tells_about_the_charger_once_each_way() {
        let mut notes = notes(0, 0);
        notes.note_power(&plugged_in(false), START);
        notes.note_power(&plugged_in(false), START + 90);
        let text = power_change(&notes, &plugged_in(false), START + 90).unwrap();
        assert!(text.contains("lost power"), "{text}");

        notes.said_on_battery = true;
        assert_eq!(power_change(&notes, &plugged_in(false), START + 95), None);
        assert_eq!(power_change(&notes, &plugged_in(true), START + 100), None);
        let text = power_change(&notes, &plugged_in(true), START + 150).unwrap();
        assert!(text.contains("power again, after 1m"), "{text}");

        notes.said_on_battery = false;
        assert_eq!(power_change(&notes, &plugged_in(true), START + 200), None);
    }

    #[test]
    fn says_nothing_about_a_flicker() {
        let mut notes = notes(0, 0);
        notes.note_power(&plugged_in(false), START);
        assert_eq!(power_change(&notes, &plugged_in(false), START + 10), None);
        assert_eq!(power_change(&notes, &plugged_in(true), START + 90), None);
    }
}
