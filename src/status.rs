//! Reads the numbers for /status and turns them into a message.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

use anyhow::Context;
use sysinfo::{Components, Disks, MINIMUM_CPU_UPDATE_INTERVAL, System};

use crate::{
    config::Config,
    power::{self, Power},
};

/// A failing disk can hang the reading, so give up after this long.
const TIMEOUT: Duration = Duration::from_secs(10);

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Debug)]
pub struct Status {
    host_name: String,
    uptime_seconds: u64,
    cpu_percent: f32,
    memory_used: u64,
    memory_total: u64,
    hottest: Option<Sensor>,
    disks: Vec<DiskSpace>,
    power: Power,
}

#[derive(Debug)]
struct Sensor {
    name: String,
    celsius: f32,
}

#[derive(Debug)]
struct DiskSpace {
    mount_point: PathBuf,
    /// Free and total bytes, or `None` when nothing is mounted there.
    space: Option<(u64, u64)>,
}

pub async fn read(config: Arc<Config>) -> anyhow::Result<Status> {
    // Reading files and sleeping would hold up the other async tasks,
    // so it happens on a separate thread.
    let reading = tokio::task::spawn_blocking(move || read_blocking(&config.disks));
    tokio::time::timeout(TIMEOUT, reading)
        .await
        .context("no answer after 10 seconds, a disk may be failing")?
        .context("the reading crashed")?
}

fn read_blocking(mount_points: &[PathBuf]) -> anyhow::Result<Status> {
    let mut system = System::new()?;
    system.refresh_memory();
    // Processor use is measured between two readings, so take two.
    system.refresh_cpu_usage();
    thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_cpu_usage();

    Ok(Status {
        host_name: System::host_name().unwrap_or_else(|_| "server".to_string()),
        uptime_seconds: System::uptime()?,
        cpu_percent: system.global_cpu_usage(),
        memory_used: system.used_memory(),
        memory_total: system.total_memory(),
        hottest: hottest_sensor(),
        disks: disk_space(mount_points)?,
        power: power::read(Path::new(power::POWER_SUPPLY_DIR)),
    })
}

fn hottest_sensor() -> Option<Sensor> {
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

fn disk_space(mount_points: &[PathBuf]) -> anyhow::Result<Vec<DiskSpace>> {
    let disks = Disks::new_with_refreshed_list()?;
    let space_at = |mount_point: &PathBuf| DiskSpace {
        mount_point: mount_point.clone(),
        space: disks
            .iter()
            .find(|disk| disk.mount_point() == mount_point)
            .map(|disk| (disk.available_space(), disk.total_space())),
    };
    Ok(mount_points.iter().map(space_at).collect())
}

/// `Display` is what `{}` and `.to_string()` use, so this is the message itself.
impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.host_name)?;
        writeln!(f, "Up for {}", format_uptime(self.uptime_seconds))?;
        writeln!(f)?;
        writeln!(f, "Processor: {:.0}%", self.cpu_percent)?;
        writeln!(
            f,
            "Memory: {:.1} of {:.1} GiB used",
            self.memory_used as f64 / GIB,
            self.memory_total as f64 / GIB,
        )?;
        if let Some(sensor) = &self.hottest {
            writeln!(f, "Hottest: {:.0}°C ({})", sensor.celsius, sensor.name)?;
        }

        for disk in &self.disks {
            let name = disk.mount_point.display();
            match disk.space {
                Some((free, total)) => writeln!(
                    f,
                    "Disk {name}: {:.0} of {:.0} GiB free",
                    free as f64 / GIB,
                    total as f64 / GIB,
                )?,
                None => writeln!(f, "⚠️ Disk {name}: not mounted")?,
            }
        }

        if let Some(battery) = &self.power.battery {
            let state = battery.state.to_lowercase();
            writeln!(f, "Battery: {}%, {state}", battery.percent)?;
        }
        match self.power.plugged_in {
            Some(true) => writeln!(f, "Charger: plugged in")?,
            Some(false) => writeln!(f, "⚠️ Charger: unplugged")?,
            None => {}
        }
        Ok(())
    }
}

fn format_uptime(seconds: u64) -> String {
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
    use super::*;
    use crate::power::Battery;

    fn example() -> Status {
        Status {
            host_name: "example".to_string(),
            uptime_seconds: 3 * 86_400 + 4 * 3_600,
            cpu_percent: 12.4,
            memory_used: 3 * 1024 * 1024 * 1024,
            memory_total: 8 * 1024 * 1024 * 1024,
            hottest: Some(Sensor {
                name: "cpu".to_string(),
                celsius: 51.6,
            }),
            disks: vec![DiskSpace {
                mount_point: PathBuf::from("/"),
                space: Some((60 * 1024 * 1024 * 1024, 100 * 1024 * 1024 * 1024)),
            }],
            power: Power {
                battery: Some(Battery {
                    percent: 80,
                    state: "Not charging".to_string(),
                }),
                plugged_in: Some(true),
            },
        }
    }

    #[test]
    fn message_shows_every_reading() {
        let expected = "\
example
Up for 3d 4h

Processor: 12%
Memory: 3.0 of 8.0 GiB used
Hottest: 52°C (cpu)
Disk /: 60 of 100 GiB free
Battery: 80%, not charging
Charger: plugged in
";
        assert_eq!(example().to_string(), expected);
    }

    #[test]
    fn problems_stand_out() {
        let mut status = example();
        status.disks[0].space = None;
        status.power.plugged_in = Some(false);
        let text = status.to_string();
        assert!(text.contains("⚠️ Disk /: not mounted"));
        assert!(text.contains("⚠️ Charger: unplugged"));
    }

    #[test]
    fn a_desktop_has_no_battery_lines() {
        let mut status = example();
        status.power = Power::default();
        let text = status.to_string();
        assert!(!text.contains("Battery") && !text.contains("Charger"));
    }

    #[test]
    fn uptime_uses_the_two_largest_units() {
        assert_eq!(format_uptime(59), "0m");
        assert_eq!(format_uptime(3 * 3_600 + 5 * 60), "3h 5m");
        assert_eq!(format_uptime(86_400), "1d 0h");
    }

    #[tokio::test]
    async fn reads_this_machine() {
        let config = Config {
            allowed_users: vec![],
            disks: vec![PathBuf::from("/not/a/mount")],
        };
        let status = read(Arc::new(config)).await.unwrap();
        assert!(status.memory_total > 0);
        assert!(status.disks[0].space.is_none());
    }
}
