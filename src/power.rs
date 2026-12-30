//! Battery and charger. Linux describes each one as a folder of small text
//! files in /sys/class/power_supply.

use std::{fs, path::Path};

pub const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";

#[derive(Debug, PartialEq)]
pub struct Battery {
    pub percent: u8,
    /// Linux's own word, such as "Charging", "Discharging" or "Not charging".
    pub state: String,
}

/// Both are `None` on a machine that has no battery or doesn't report a charger.
#[derive(Debug, Default, PartialEq)]
pub struct Power {
    pub battery: Option<Battery>,
    pub plugged_in: Option<bool>,
}

/// Takes the folder as an argument so the tests can use a pretend one.
pub fn read(dir: &Path) -> Power {
    let mut power = Power::default();
    let Ok(entries) = fs::read_dir(dir) else {
        return power;
    };

    for entry in entries.flatten() {
        let supply = entry.path();
        // Wireless mice and keyboards report a battery too, marked "Device".
        if read_file(&supply, "scope").as_deref() == Some("Device") {
            continue;
        }
        match read_file(&supply, "type").as_deref() {
            Some("Battery") => {
                if let Some(battery) = read_battery(&supply) {
                    power.battery = Some(battery);
                }
            }
            Some("Mains" | "USB") => {
                if let Some(online) = read_file(&supply, "online") {
                    // A laptop can list several chargers; one plugged in is enough.
                    let already_plugged_in = power.plugged_in == Some(true);
                    power.plugged_in = Some(already_plugged_in || online != "0");
                }
            }
            _ => {}
        }
    }
    power
}

fn read_battery(supply: &Path) -> Option<Battery> {
    Some(Battery {
        percent: read_file(supply, "capacity")?.parse().ok()?,
        state: read_file(supply, "status")?,
    })
}

fn read_file(supply: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(supply.join(name)).ok()?;
    Some(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_supply(dir: &Path, name: &str, files: &[(&str, &str)]) {
        let supply = dir.join(name);
        fs::create_dir(&supply).unwrap();
        for (file, text) in files {
            fs::write(supply.join(file), format!("{text}\n")).unwrap();
        }
    }

    #[test]
    fn reads_battery_and_charger() {
        let dir = tempfile::tempdir().unwrap();
        let battery = [
            ("type", "Battery"),
            ("capacity", "80"),
            ("status", "Not charging"),
        ];
        add_supply(dir.path(), "BAT0", &battery);
        add_supply(dir.path(), "AC0", &[("type", "Mains"), ("online", "1")]);
        // An empty USB port must not hide the charger that is plugged in.
        add_supply(dir.path(), "usb", &[("type", "USB"), ("online", "0")]);

        let expected = Power {
            battery: Some(Battery {
                percent: 80,
                state: "Not charging".to_string(),
            }),
            plugged_in: Some(true),
        };
        assert_eq!(read(dir.path()), expected);
    }

    #[test]
    fn ignores_a_wireless_mouse() {
        let dir = tempfile::tempdir().unwrap();
        let mouse = [
            ("type", "Battery"),
            ("scope", "Device"),
            ("capacity", "15"),
            ("status", "Discharging"),
        ];
        add_supply(dir.path(), "mouse", &mouse);
        assert_eq!(read(dir.path()), Power::default());
    }

    #[test]
    fn a_machine_without_power_information_is_fine() {
        assert_eq!(read(Path::new("/does/not/exist")), Power::default());
    }
}
