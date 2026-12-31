//! Checks the connection for /network.

use std::{fs, net::Ipv4Addr, path::Path, time::Duration};

use serde::Deserialize;
use teloxide::utils::html::escape;
use tokio::process::Command;

use crate::status::bar;

/// A public server that answers pings, run by Cloudflare.
const INTERNET: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

const TIMEOUT: Duration = Duration::from_secs(10);

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub async fn read() -> anyhow::Result<String> {
    let route = read_route();
    let router = route.as_ref().map(|route| route.router);

    // `join!` runs these at the same time and waits for all of them.
    let (internet, router, tailscale) =
        tokio::join!(ping(Some(INTERNET)), ping(router), read_tailscale());

    let mut text = "🌐 <b>Network</b>\n".to_string();
    if let Some(route) = &route {
        text += &format_interface(&route.interface);
    }
    text += "\n<b>Response times</b>\n";
    if let Some(router) = router {
        text += &format!("Router: {}\n", format_ping(&router));
    }
    match internet {
        Some(internet) => text += &format!("Internet: {}\n", format_ping(&internet)),
        None => text += "Internet: could not run ping\n",
    }
    if let Some(tailscale) = tailscale {
        text += &format!("\n<b>Tailscale</b>\n{}", format_tailscale(&tailscale));
    }
    Ok(text)
}

/// False as well when the machine isn't connected to a network at all.
pub async fn router_answers() -> bool {
    let router = read_route().map(|route| route.router);
    ping(router)
        .await
        .is_some_and(|ping| ping.average_ms.is_some())
}

/// Where traffic to the internet goes.
#[derive(Debug, PartialEq)]
struct Route {
    interface: String,
    router: Ipv4Addr,
}

fn read_route() -> Option<Route> {
    parse_route(&read_file("/proc/net/route")?)
}

/// Finds the default route in /proc/net/route, the one with destination 0.
fn parse_route(text: &str) -> Option<Route> {
    text.lines().skip(1).find_map(|line| {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let [interface, "00000000", router, ..] = columns[..] else {
            return None;
        };
        // The address is one hexadecimal number, with its bytes in the order
        // that this processor keeps them in memory.
        let router = u32::from_str_radix(router, 16).ok()?;
        Some(Route {
            interface: interface.to_string(),
            router: Ipv4Addr::from(router.to_ne_bytes()),
        })
    })
}

fn format_interface(interface: &str) -> String {
    let folder = Path::new("/sys/class/net").join(interface);
    let is_wifi = folder.join("wireless").exists();
    let kind = if is_wifi { "Wi-Fi" } else { "Cable" };
    let mut text = format!("Connected by: {kind} ({})\n", escape(interface));

    let signal =
        read_file("/proc/net/wireless").and_then(|wireless| parse_signal(&wireless, interface));
    if let Some(dbm) = signal {
        let (percent, word) = rate_signal(dbm);
        text += &format!("Signal: {} {word}, {dbm:.0} dBm\n", bar(percent));
    }

    let bytes = |name| -> Option<f64> {
        read_file(folder.join("statistics").join(name))?
            .trim()
            .parse()
            .ok()
    };
    if let (Some(received), Some(sent)) = (bytes("rx_bytes"), bytes("tx_bytes")) {
        text += &format!(
            "Since the last restart: {:.1} GiB received, {:.1} GiB sent\n",
            received / GIB,
            sent / GIB,
        );
    }
    text
}

/// Reads the signal in dBm, such as -53. Closer to 0 is stronger.
fn parse_signal(text: &str, interface: &str) -> Option<f64> {
    let line = text
        .lines()
        .find_map(|line| line.trim().strip_prefix(interface)?.strip_prefix(':'))?;
    // The columns are: status, link quality, signal, noise.
    let signal = line.split_whitespace().nth(2)?;
    signal.trim_end_matches('.').parse().ok()
}

/// -50 dBm or more is as good as it gets, and -90 is barely there.
fn rate_signal(dbm: f64) -> (f64, &'static str) {
    let percent = ((dbm + 90.0) / 40.0 * 100.0).clamp(0.0, 100.0);
    let word = match dbm {
        -60.0.. => "strong",
        -70.0.. => "good",
        -80.0.. => "weak",
        _ => "very weak",
    };
    (percent, word)
}

#[derive(Debug, PartialEq)]
struct Ping {
    lost_percent: f64,
    /// `None` when nothing came back.
    average_ms: Option<f64>,
}

/// Sends 5 pings. `None` if there is no address or ping can't run.
async fn ping(address: Option<Ipv4Addr>) -> Option<Ping> {
    let output = run(
        "ping",
        &["-n", "-q", "-c", "5", "-i", "0.2", &address?.to_string()],
    )
    .await?;
    parse_ping(&output)
}

/// Reads the summary, which looks like this:
/// 5 packets transmitted, 5 received, 0% packet loss, time 805ms
/// rtt min/avg/max/mdev = 10.1/11.2/12.3/0.5 ms
fn parse_ping(output: &str) -> Option<Ping> {
    let lost = output
        .split(',')
        .find_map(|part| part.trim().split_once("% packet loss"))?
        .0;
    let average_ms = output
        .lines()
        .find(|line| line.contains("min/avg/max"))
        .and_then(|line| line.split_once('=')?.1.split('/').nth(1)?.parse().ok());
    Some(Ping {
        lost_percent: lost.parse().ok()?,
        average_ms,
    })
}

fn format_ping(ping: &Ping) -> String {
    let Some(average) = ping.average_ms else {
        return "⚠️ no answer".to_string();
    };
    let mut text = format!("{average:.0} ms");
    if ping.lost_percent > 0.0 {
        text += &format!(", ⚠️ {:.0}% lost", ping.lost_percent);
    }
    text
}

/// The parts of `tailscale status --json` that matter here.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Tailscale {
    backend_state: String,
    /// `Self` is a reserved word in Rust, so the field needs another name.
    #[serde(rename = "Self")]
    this_machine: Option<TailscaleMachine>,
    /// Problems that Tailscale has noticed. It writes null for none.
    health: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TailscaleMachine {
    online: bool,
}

/// `None` when Tailscale isn't installed.
async fn read_tailscale() -> Option<Tailscale> {
    let output = run("tailscale", &["status", "--json"]).await?;
    serde_json::from_str(&output).ok()
}

fn format_tailscale(tailscale: &Tailscale) -> String {
    let online = tailscale
        .this_machine
        .as_ref()
        .is_some_and(|machine| machine.online);
    let mut text = if online && tailscale.backend_state == "Running" {
        "✅ Connected\n".to_string()
    } else {
        format!("⚠️ Not connected ({})\n", escape(&tailscale.backend_state))
    };
    for problem in tailscale.health.iter().flatten() {
        text += &format!("⚠️ {}\n", escape(problem));
    }
    text
}

/// Runs a program and returns its output, or `None` if it can't run or hangs.
/// ping reports failure when nothing comes back, so that isn't checked here.
async fn run(program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(arguments)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(TIMEOUT, output).await.ok()?.ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn read_file(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_default_route() {
        let text = "\
Iface\tDestination\tGateway\tFlags
docker0\t000011AC\t00000000\t0001
wlan0\t00000000\t0100000A\t0003
";
        let expected = Route {
            interface: "wlan0".to_string(),
            router: Ipv4Addr::new(10, 0, 0, 1),
        };
        assert_eq!(parse_route(text), Some(expected));
        assert_eq!(parse_route("Iface\tDestination\tGateway\n"), None);
    }

    #[test]
    fn reads_the_wifi_signal() {
        let text = "\
Inter-| sta-|   Quality        |   Discarded packets
 face | tus | link level noise |  nwid  crypt   frag
 wlan0: 0000   57.  -53.  -256        0      0      0
";
        assert_eq!(parse_signal(text, "wlan0"), Some(-53.0));
        assert_eq!(parse_signal(text, "wlan1"), None);
        assert_eq!(rate_signal(-53.0).1, "strong");
        assert_eq!(rate_signal(-85.0).1, "very weak");
    }

    #[test]
    fn reads_ping_on_linux_and_mac() {
        let linux = "\
5 packets transmitted, 4 received, 20% packet loss, time 805ms
rtt min/avg/max/mdev = 10.1/11.2/12.3/0.5 ms";
        let ping = parse_ping(linux).unwrap();
        assert_eq!(ping.average_ms, Some(11.2));
        assert_eq!(format_ping(&ping), "11 ms, ⚠️ 20% lost");

        let mac = "\
5 packets transmitted, 5 packets received, 0.0% packet loss
round-trip min/avg/max/stddev = 9.1/10.4/12.3/0.5 ms";
        assert_eq!(format_ping(&parse_ping(mac).unwrap()), "10 ms");
    }

    #[test]
    fn a_ping_without_answers_is_a_warning() {
        let output = "5 packets transmitted, 0 received, 100% packet loss, time 4000ms";
        assert_eq!(format_ping(&parse_ping(output).unwrap()), "⚠️ no answer");
    }

    #[test]
    fn reads_tailscale() {
        let connected = r#"{"BackendState":"Running","Self":{"Online":true},"Health":null}"#;
        let status: Tailscale = serde_json::from_str(connected).unwrap();
        assert_eq!(format_tailscale(&status), "✅ Connected\n");

        let stopped = r#"{"BackendState":"Stopped","Health":["Tailscale is stopped."]}"#;
        let status: Tailscale = serde_json::from_str(stopped).unwrap();
        assert!(format_tailscale(&status).starts_with("⚠️ Not connected (Stopped)"));
    }
}
