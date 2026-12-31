//! Reads the numbers for /status and turns them into a message.

use std::{
    fmt,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::Context;
use sysinfo::{Components, Disks, System};
use teloxide::utils::html::escape;

use crate::{
    config::{Config, Disk},
    power::{self, Power},
};

/// A failing disk can hang the reading, so give up after this long.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Processor use and power are measured over this long.
const MEASURE_FOR: Duration = Duration::from_millis(500);

/// Ubuntu and Debian create this file when an update needs a restart.
const RESTART_NEEDED_FILE: &str = "/run/reboot-required";

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Above this, /status shows a warning.
const FULL_PERCENT: f64 = 90.0;

#[derive(Debug)]
pub struct Status {
    host_name: String,
    os: String,
    uptime_seconds: u64,
    restart_needed: bool,
    cpu_percent: f32,
    cpu_threads: usize,
    load: f64,
    memory: Usage,
    swap: Usage,
    hottest: Option<Sensor>,
    /// From here on, it counts as too hot.
    hot_celsius: f32,
    disks: Vec<DiskUsage>,
    power: Power,
    cpu_watts: Option<f64>,
}

/// How much of something is used, in bytes.
#[derive(Debug, Clone, Copy)]
struct Usage {
    used: u64,
    available: u64,
    total: u64,
}

impl Usage {
    fn percent(self) -> f64 {
        // Some disks keep space back for the system, so used and available
        // together can be less than the total.
        let usable = self.used + self.available;
        if usable == 0 {
            return 0.0;
        }
        self.used as f64 / usable as f64 * 100.0
    }
}

#[derive(Debug)]
pub struct Sensor {
    pub name: String,
    pub celsius: f32,
}

#[derive(Debug)]
struct DiskUsage {
    name: String,
    /// `None` when nothing is mounted there.
    usage: Option<Usage>,
}

pub async fn read(config: Arc<Config>) -> anyhow::Result<Status> {
    // Reading files and sleeping would hold up the other async tasks,
    // so it happens on a separate thread.
    let reading = tokio::task::spawn_blocking(move || read_blocking(&config));
    tokio::time::timeout(TIMEOUT, reading)
        .await
        .context("no answer after 10 seconds, a disk may be failing")?
        .context("the reading crashed")?
}

fn read_blocking(config: &Config) -> anyhow::Result<Status> {
    let mut system = System::new()?;
    system.refresh_memory();

    // Processor use and power both compare two readings, some time apart.
    let energy_file = Path::new(power::PROCESSOR_ENERGY_FILE);
    system.refresh_cpu_usage();
    let joules_before = power::processor_joules(energy_file);
    let started = Instant::now();
    thread::sleep(MEASURE_FOR);
    let joules_after = power::processor_joules(energy_file);
    let seconds = started.elapsed().as_secs_f64();
    system.refresh_cpu_usage();

    Ok(Status {
        host_name: System::host_name().unwrap_or_else(|_| "server".to_string()),
        os: System::long_os_version().unwrap_or_else(|_| "unknown system".to_string()),
        uptime_seconds: System::uptime()?,
        restart_needed: Path::new(RESTART_NEEDED_FILE).exists(),
        cpu_percent: system.global_cpu_usage(),
        cpu_threads: system.cpus().len(),
        load: System::load_average()?.five,
        memory: Usage {
            used: system.used_memory(),
            available: system.total_memory() - system.used_memory(),
            total: system.total_memory(),
        },
        swap: Usage {
            used: system.used_swap(),
            available: system.free_swap(),
            total: system.total_swap(),
        },
        hottest: hottest_sensor(),
        hot_celsius: config.hot_celsius,
        disks: disk_usage(&config.disks)?,
        power: power::read(Path::new(power::POWER_SUPPLY_DIR)),
        cpu_watts: cpu_watts(joules_before, joules_after, seconds),
    })
}

fn cpu_watts(joules_before: Option<f64>, joules_after: Option<f64>, seconds: f64) -> Option<f64> {
    let joules = joules_after? - joules_before?;
    // The counter starts again from 0 now and then. Skip that reading.
    (joules >= 0.0).then_some(joules / seconds)
}

pub fn hottest_sensor() -> Option<Sensor> {
    let components = Components::new_with_refreshed_list().ok()?;
    components
        .iter()
        .filter_map(|component| {
            Some(Sensor {
                name: component.label().to_string(),
                celsius: component.temperature()?,
            })
        })
        .max_by(|a, b| a.celsius.total_cmp(&b.celsius))
}

fn disk_usage(wanted: &[Disk]) -> anyhow::Result<Vec<DiskUsage>> {
    let mounted = Disks::new_with_refreshed_list()?;
    let usage_of = |disk: &Disk| DiskUsage {
        name: disk.name.clone(),
        usage: mounted
            .iter()
            .any(|candidate| candidate.mount_point() == disk.path)
            .then(|| read_usage(&disk.path))
            .flatten(),
    };
    Ok(wanted.iter().map(usage_of).collect())
}

/// The same numbers as the `df` command.
fn read_usage(path: &Path) -> Option<Usage> {
    let disk = rustix::fs::statvfs(path).ok()?;
    Some(Usage {
        used: (disk.f_blocks - disk.f_bfree) * disk.f_frsize,
        available: disk.f_bavail * disk.f_frsize,
        total: disk.f_blocks * disk.f_frsize,
    })
}

impl Status {
    /// Everything that needs attention, shown at the top of the message.
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.power.plugged_in == Some(false) {
            problems.push("Running on battery".to_string());
        }
        for disk in &self.disks {
            match disk.usage {
                None => problems.push(format!("{} is not mounted", disk.name)),
                Some(usage) if usage.percent() >= FULL_PERCENT => {
                    problems.push(format!("{} is almost full", disk.name));
                }
                Some(_) => {}
            }
        }
        if self.memory.percent() >= FULL_PERCENT {
            problems.push("Memory is almost full".to_string());
        }
        if let Some(sensor) = &self.hottest
            && sensor.celsius >= self.hot_celsius
        {
            problems.push(format!("Running hot, {:.0}°C", sensor.celsius));
        }
        if self.restart_needed {
            problems.push("Restart needed to finish updates".to_string());
        }
        problems
    }

    fn write_system(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "\n<b>System</b>")?;
        writeln!(f, "{}", escape(&self.os))?;
        writeln!(f, "Up for {}", format_duration(self.uptime_seconds))?;
        writeln!(
            f,
            "Processor: {:.0}%, load {:.1} on {} threads",
            self.cpu_percent, self.load, self.cpu_threads,
        )?;
        if let Some(sensor) = &self.hottest {
            let name = escape(&sensor.name);
            writeln!(f, "Hottest part: {:.0}°C ({name})", sensor.celsius)?;
        }
        Ok(())
    }

    fn write_memory(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "\n<b>Memory</b>")?;
        write_usage(f, self.memory)?;
        if self.swap.total > 0 {
            writeln!(
                f,
                "Swap: {:.1} of {:.1} GiB used",
                self.swap.used as f64 / GIB,
                self.swap.total as f64 / GIB,
            )?;
        }
        Ok(())
    }

    fn write_power(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Power {
            battery,
            plugged_in,
        } = &self.power;
        if battery.is_none() && plugged_in.is_none() && self.cpu_watts.is_none() {
            return Ok(()); // nothing to show on this machine
        }

        writeln!(f, "\n<b>Power</b>")?;
        match plugged_in {
            Some(true) => writeln!(f, "🔌 Plugged in")?,
            Some(false) => writeln!(f, "🔋 Unplugged, running on battery")?,
            None => {}
        }
        if let Some(battery) = battery {
            let state = escape(&battery.state.to_lowercase());
            writeln!(f, "Battery: {}%, {state}", battery.percent)?;
            // While plugged in and not charging, the battery's number is about 0
            // and says nothing about the machine, so leave it out.
            match (battery.state.as_str(), battery.watts) {
                ("Discharging", Some(watts)) => writeln!(f, "Whole machine: {watts:.1} W")?,
                ("Charging", Some(watts)) => writeln!(f, "Charging at {watts:.1} W")?,
                _ => {}
            }
            if let Some(hours) = battery.hours_left() {
                let left = format_duration((hours * 3_600.0) as u64);
                writeln!(f, "About {left} until empty")?;
            }
            if let Some(health) = battery.health_percent {
                writeln!(f, "Battery health: {health:.0}% of new")?;
            }
        }
        if let Some(watts) = self.cpu_watts {
            writeln!(f, "Processor only: {watts:.1} W")?;
        }
        Ok(())
    }
}

/// `Display` is what `{}` and `.to_string()` use, so this is the message itself.
/// It is HTML, so text from the system goes through `escape` first.
impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "🖥 <b>{}</b>", escape(&self.host_name))?;
        let problems = self.problems();
        if problems.is_empty() {
            writeln!(f, "✅ No problems found")?;
        }
        for problem in problems {
            writeln!(f, "⚠️ {}", escape(&problem))?;
        }

        self.write_system(f)?;
        self.write_memory(f)?;
        for disk in &self.disks {
            writeln!(f, "\n<b>{}</b>", escape(&disk.name))?;
            match disk.usage {
                Some(usage) => write_usage(f, usage)?,
                None => writeln!(f, "Not mounted")?,
            }
        }
        self.write_power(f)
    }
}

/// Writes a bar and the numbers, for memory and disks.
fn write_usage(f: &mut fmt::Formatter<'_>, usage: Usage) -> fmt::Result {
    writeln!(f, "{} {:.0}%", bar(usage.percent()), usage.percent())?;
    writeln!(
        f,
        "{:.1} of {:.1} GiB used",
        usage.used as f64 / GIB,
        usage.total as f64 / GIB,
    )
}

pub fn bar(percent: f64) -> String {
    let filled = (percent / 10.0).round().clamp(0.0, 10.0) as usize;
    "▰".repeat(filled) + &"▱".repeat(10 - filled)
}

pub fn format_duration(seconds: u64) -> String {
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if days > 0 {
        format!("{days}d {}h", hours % 24)
    } else if hours > 0 {
        format!("{hours}h {}m", minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::power::Battery;

    const ONE_GIB: u64 = 1024 * 1024 * 1024;

    fn usage(used: u64, total: u64) -> Usage {
        Usage {
            used: used * ONE_GIB,
            available: (total - used) * ONE_GIB,
            total: total * ONE_GIB,
        }
    }

    fn example() -> Status {
        Status {
            host_name: "example".to_string(),
            os: "Linux (Ubuntu 26.04)".to_string(),
            uptime_seconds: 3 * 86_400 + 4 * 3_600,
            restart_needed: false,
            cpu_percent: 12.4,
            cpu_threads: 8,
            load: 0.42,
            memory: usage(3, 8),
            swap: usage(0, 4),
            hot_celsius: 90.0,
            hottest: Some(Sensor {
                name: "cpu".to_string(),
                celsius: 51.6,
            }),
            disks: vec![DiskUsage {
                name: "Storage 1".to_string(),
                usage: Some(usage(40, 100)),
            }],
            power: Power {
                battery: Some(Battery {
                    percent: 80,
                    state: "Not charging".to_string(),
                    health_percent: Some(71.6),
                    watts: Some(0.0),
                    watt_hours: Some(20.0),
                }),
                plugged_in: Some(true),
            },
            cpu_watts: Some(3.21),
        }
    }

    #[test]
    fn message_shows_every_reading() {
        let expected = "\
🖥 <b>example</b>
✅ No problems found

<b>System</b>
Linux (Ubuntu 26.04)
Up for 3d 4h
Processor: 12%, load 0.4 on 8 threads
Hottest part: 52°C (cpu)

<b>Memory</b>
▰▰▰▰▱▱▱▱▱▱ 38%
3.0 of 8.0 GiB used
Swap: 0.0 of 4.0 GiB used

<b>Storage 1</b>
▰▰▰▰▱▱▱▱▱▱ 40%
40.0 of 100.0 GiB used

<b>Power</b>
🔌 Plugged in
Battery: 80%, not charging
Battery health: 72% of new
Processor only: 3.2 W
";
        assert_eq!(example().to_string(), expected);
    }

    #[test]
    fn problems_are_listed() {
        let mut status = example();
        status.disks[0].usage = None;
        status.disks.push(DiskUsage {
            name: "Storage 2".to_string(),
            usage: Some(usage(95, 100)),
        });
        status.memory = usage(15, 16);
        status.hottest.as_mut().unwrap().celsius = 90.0;
        status.power.plugged_in = Some(false);
        status.restart_needed = true;
        let expected = [
            "Running on battery",
            "Storage 1 is not mounted",
            "Storage 2 is almost full",
            "Memory is almost full",
            "Running hot, 90°C",
            "Restart needed to finish updates",
        ];
        assert_eq!(status.problems(), expected);
    }

    #[test]
    fn on_battery_it_shows_power_use_and_time_left() {
        let mut status = example();
        status.power.plugged_in = Some(false);
        let battery = status.power.battery.as_mut().unwrap();
        battery.state = "Discharging".to_string();
        battery.watts = Some(8.0);
        let text = status.to_string();
        assert!(text.contains("Whole machine: 8.0 W"));
        assert!(text.contains("About 2h 30m until empty"));
    }

    #[test]
    fn a_desktop_has_no_power_section() {
        let mut status = example();
        status.power = Power::default();
        status.cpu_watts = None;
        assert!(!status.to_string().contains("Power"));
    }

    #[test]
    fn text_from_the_system_cannot_break_the_formatting() {
        let mut status = example();
        status.host_name = "a<b>".to_string();
        assert!(status.to_string().contains("a&lt;b&gt;"));
    }

    #[test]
    fn space_kept_for_the_system_does_not_count_as_used() {
        let disk = Usage {
            used: 0,
            available: 95,
            total: 100,
        };
        assert_eq!(disk.percent(), 0.0);
    }

    #[test]
    fn processor_power_needs_two_readings() {
        assert_eq!(cpu_watts(Some(10.0), Some(12.0), 0.5), Some(4.0));
        assert_eq!(cpu_watts(Some(12.0), Some(1.0), 0.5), None);
        assert_eq!(cpu_watts(None, None, 0.5), None);
    }

    #[test]
    fn durations_use_the_two_largest_units() {
        assert_eq!(format_duration(59), "0m");
        assert_eq!(format_duration(3 * 3_600 + 5 * 60), "3h 5m");
        assert_eq!(format_duration(86_400), "1d 0h");
    }

    #[tokio::test]
    async fn reads_this_machine() {
        let config = Config {
            disks: vec![Disk {
                name: "Missing".to_string(),
                path: PathBuf::from("/not/a/mount"),
            }],
            ..Config::default()
        };
        let status = read(Arc::new(config)).await.unwrap();
        assert!(status.memory.total > 0);
        assert!(status.disks[0].usage.is_none());
        println!("{status}");
    }
}
