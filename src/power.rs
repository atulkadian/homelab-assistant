//! Battery, charger and power use. Linux shows these as small text files:
//! one folder for each battery or charger, and one for the processor.

use std::{fs, path::Path};

pub const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";

/// Counts the energy the processor has used. Despite the name, this is also
/// where recent AMD processors report it. Only root can read it by default.
pub const PROCESSOR_ENERGY_FILE: &str = "/sys/class/powercap/intel-rapl:0/energy_uj";

/// Linux gives power, energy and charge in millionths.
const MILLION: f64 = 1_000_000.0;

#[derive(Debug, PartialEq)]
pub struct Battery {
    pub percent: u8,
    /// Linux's own word, such as "Charging", "Discharging" or "Not charging".
    pub state: String,
    /// How much a full charge holds now, compared with when it was new.
    pub health_percent: Option<f64>,
    /// Power going in or out of the battery.
    pub watts: Option<f64>,
    /// Energy left, in watt-hours.
    pub watt_hours: Option<f64>,
}

impl Battery {
    /// Hours until empty at the current rate, while running on battery.
    pub fn hours_left(&self) -> Option<f64> {
        let watts = self.watts.filter(|watts| *watts > 0.0)?;
        (self.state == "Discharging").then_some(self.watt_hours? / watts)
    }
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

/// `?` on an `Option` means "return None here if this is missing".
fn read_battery(supply: &Path) -> Option<Battery> {
    let volts = read_number(supply, "voltage_now");
    // Some batteries report energy in watt-hours, others charge in amp-hours.
    // Volts times amps gives watts, so the second kind can be converted.
    let watts = read_number(supply, "power_now")
        .or_else(|| Some(read_number(supply, "current_now")? * volts?))
        .map(f64::abs); // some report a negative number while discharging
    let watt_hours = read_number(supply, "energy_now")
        .or_else(|| Some(read_number(supply, "charge_now")? * volts?));

    Some(Battery {
        percent: read_file(supply, "capacity")?.parse().ok()?,
        state: read_file(supply, "status")?,
        health_percent: health_percent(supply),
        watts,
        watt_hours,
    })
}

fn health_percent(supply: &Path) -> Option<f64> {
    let share = |full, new| Some(read_number(supply, full)? / read_number(supply, new)?);
    let health = share("energy_full", "energy_full_design")
        .or_else(|| share("charge_full", "charge_full_design"))?;
    // Some batteries report 0 for a value they don't know.
    (health.is_finite() && health > 0.0).then_some(health * 100.0)
}

/// Energy used by the processor so far, in joules. Two readings some time
/// apart give the power: joules per second are watts.
pub fn processor_joules(file: &Path) -> Option<f64> {
    let text = fs::read_to_string(file).ok()?;
    Some(text.trim().parse::<f64>().ok()? / MILLION)
}

/// Reads a number that Linux gives in millionths.
fn read_number(supply: &Path, name: &str) -> Option<f64> {
    Some(read_file(supply, name)?.parse::<f64>().ok()? / MILLION)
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

        let power = read(dir.path());
        assert_eq!(power.plugged_in, Some(true));
        let battery = power.battery.unwrap();
        assert_eq!(battery.percent, 80);
        assert_eq!(battery.state, "Not charging");
        assert_eq!(battery.watts, None);
    }

    #[test]
    fn reads_a_battery_that_reports_energy() {
        let dir = tempfile::tempdir().unwrap();
        let battery = [
            ("type", "Battery"),
            ("capacity", "50"),
            ("status", "Discharging"),
            ("power_now", "10000000"),
            ("energy_now", "20000000"),
            ("energy_full", "40000000"),
            ("energy_full_design", "50000000"),
        ];
        add_supply(dir.path(), "BAT0", &battery);

        let battery = read(dir.path()).battery.unwrap();
        assert_eq!(battery.watts, Some(10.0));
        assert_eq!(battery.health_percent, Some(80.0));
        assert_eq!(battery.hours_left(), Some(2.0));
    }

    #[test]
    fn reads_a_battery_that_reports_charge() {
        let dir = tempfile::tempdir().unwrap();
        let battery = [
            ("type", "Battery"),
            ("capacity", "50"),
            ("status", "Discharging"),
            ("voltage_now", "10000000"),
            ("current_now", "-500000"),
            ("charge_now", "2000000"),
            ("charge_full", "3000000"),
            ("charge_full_design", "4000000"),
        ];
        add_supply(dir.path(), "BAT0", &battery);

        let battery = read(dir.path()).battery.unwrap();
        assert_eq!(battery.watts, Some(5.0));
        assert_eq!(battery.health_percent, Some(75.0));
        assert_eq!(battery.hours_left(), Some(4.0));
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
        assert_eq!(processor_joules(Path::new("/does/not/exist")), None);
    }
}
