//! Finding listening TCP ports by running `lsof` and parsing its output.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Serialize, Serializer};

use crate::command;
use crate::context::decode_lsof_escapes;
use crate::docker::Container;

/// How long `lsof` may run before it is stopped.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Shown for a value that could not be read: the command or folder of a process that
/// exited or belongs to another user.
pub const UNKNOWN: &str = "-";

/// One process listening on one TCP port. Serializes to the JSON shape of `--json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortEntry {
    pub protocol: Protocol,
    pub local_address: String,
    pub port: u16,
    pub pid: u32,
    /// The program's name: lsof's 9-character cut from the scan, replaced with the full
    /// file name by [`crate::context::add_context`] when it can read it.
    pub process: String,
    pub user: String,
    pub state: State,
    /// The full command line. Filled in by [`crate::context::add_context`]; `-` until
    /// then or when it can't be read.
    pub command: String,
    /// The working directory: usually the project folder of a dev server. Filled in by
    /// [`crate::context::add_context`]; `-` until then or when it can't be read.
    pub cwd: String,
    /// The Docker container that publishes the port, when Docker owns it. Filled in by
    /// [`crate::docker::attach_containers`]; `null` in JSON otherwise.
    pub container: Option<Container>,
    /// Recent CPU use of the whole process, whichever port it is listed under. Filled in
    /// by [`crate::context::add_context`]; `None` when it can't be read.
    pub cpu_percent: Option<CpuPercent>,
    /// Memory use of the whole process, as Activity Monitor shows it. Filled in by
    /// [`crate::context::add_context`]; `None` when it can't be read.
    pub memory_bytes: Option<u64>,
}

/// CPU use as a percentage of one core, so a busy process can pass 100. Kept in tenths,
/// the precision `ps` prints, and a plain number such as `11.7` in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuPercent {
    tenths: u32,
}

impl CpuPercent {
    /// Parses `ps`'s `%cpu`, such as `11.7`.
    pub fn parse(text: &str) -> Option<Self> {
        let percent: f64 = text.parse().ok()?;
        // The cast can't truncate: a range check comes first.
        (0.0..=1_000_000.0).contains(&percent).then(|| Self {
            tenths: (percent * 10.0).round() as u32,
        })
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.tenths) / 10.0
    }
}

impl Serialize for CpuPercent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.as_f64())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Protocol {
    #[serde(rename = "TCP")]
    Tcp,
    #[serde(rename = "TCP6")]
    Tcp6,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Tcp6 => "TCP6",
        }
    }
}

/// Socket state. Only listening sockets are scanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum State {
    #[serde(rename = "LISTEN")]
    Listen,
}

/// Lists every process listening on a TCP port, sorted by port and then PID.
///
/// # Errors
///
/// Fails on any OS but macOS, or when lsof could not be run.
pub fn listening_ports() -> Result<Vec<PortEntry>> {
    match std::env::consts::OS {
        "macos" => scan_lsof().map_err(|err| anyhow!("Failed to scan ports with lsof: {err:#}")),
        os => bail!("Unsupported platform: {os}. killport supports macOS only."),
    }
}

/// Keeps the entries on `port`, or all of them when `port` is `None`.
pub fn filter_by_port(ports: Vec<PortEntry>, port: Option<u16>) -> Vec<PortEntry> {
    ports
        .into_iter()
        .filter(|entry| port.is_none_or(|port| entry.port == port))
        .collect()
}

/// Keeps the entries whose process name, full command line, working directory or Docker
/// container name contains `text`, ignoring case, or all of them when `text` is `None`.
///
/// Run it after [`crate::context::add_context`]: until then `command` and `cwd` are `-`
/// and only the name can match. A `-` that stands for an unread value never matches.
pub fn filter_by_process(ports: Vec<PortEntry>, text: Option<&str>) -> Vec<PortEntry> {
    let Some(needle) = text.map(str::to_lowercase) else {
        return ports;
    };
    ports
        .into_iter()
        .filter(|entry| matches_process(entry, &needle))
        .collect()
}

/// Whether the name, command, folder or container name of `entry` contains `needle`,
/// which is lowercase.
fn matches_process(entry: &PortEntry, needle: &str) -> bool {
    let contains = |value: &str| value.to_lowercase().contains(needle);
    contains(&entry.process)
        || [&entry.command, &entry.cwd]
            .into_iter()
            .any(|value| value != UNKNOWN && contains(value))
        || entry
            .container
            .as_ref()
            .is_some_and(|container| contains(&container.name))
}

fn scan_lsof() -> Result<Vec<PortEntry>> {
    // -iTCP -sTCP:LISTEN: listening TCP sockets only. -P -n: don't resolve port or host names.
    let output = command::run(
        "lsof",
        &["-iTCP", "-sTCP:LISTEN", "-P", "-n"],
        COMMAND_TIMEOUT,
    )?;
    match output.status.code() {
        Some(0) => Ok(parse_lsof_output(&output.stdout)),
        // lsof exits 1 when no socket matches.
        Some(1) => Ok(Vec::new()),
        _ => bail!("lsof exited with {}", output.status),
    }
}

/// Parses `lsof -iTCP -sTCP:LISTEN -P -n` output.
pub fn parse_lsof_output(output: &str) -> Vec<PortEntry> {
    let mut entries = Vec::new();

    // Columns: COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME [(LISTEN)]
    for line in output.trim().lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 9 {
            continue;
        }
        let Ok(pid) = parts[1].parse() else {
            continue;
        };
        let last = parts[parts.len() - 1];
        let name = if last.starts_with('(') {
            parts[parts.len() - 2]
        } else {
            last
        };
        let Some((local_address, port)) = parse_endpoint(name) else {
            continue;
        };

        entries.push(PortEntry {
            protocol: if parts[4] == "IPv6" {
                Protocol::Tcp6
            } else {
                Protocol::Tcp
            },
            local_address,
            port,
            pid,
            process: decode_lsof_name(parts[0]),
            user: parts[2].to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
            cpu_percent: None,
            memory_bytes: None,
        });
    }

    dedupe_and_sort(entries)
}

/// Decodes lsof's COMMAND column, which writes a space as `\x20` and cuts the name to 9
/// characters, sometimes in the middle of an escape (`AirPlay\x2`). The cut escape is
/// dropped. [`crate::context::add_context`] later replaces the name with the full one when
/// it can read it.
fn decode_lsof_name(name: &str) -> String {
    let cut = name
        .rfind('\\')
        .filter(|&at| {
            let escape = &name[at..];
            escape == "\\" || (escape.starts_with("\\x") && escape.len() < 4)
        })
        .map_or(name, |at| &name[..at]);
    decode_lsof_escapes(cut)
}

/// Splits `address:port`, normalising the address with [`normalize_address`].
fn parse_endpoint(endpoint: &str) -> Option<(String, u16)> {
    let (address, port) = endpoint.rsplit_once(':')?;
    let port = port.parse().ok()?;
    Some((normalize_address(address), port))
}

/// Removes the brackets around IPv6 addresses and shows the wildcard addresses `*`, `::`
/// and the empty address as `0.0.0.0`.
pub(crate) fn normalize_address(address: &str) -> String {
    let address = address
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(address);
    if address.is_empty() || address == "*" || address == "::" {
        "0.0.0.0".to_owned()
    } else {
        address.to_owned()
    }
}

/// Keeps the first entry for each PID and port, so a process listening on both IPv4 and
/// IPv6 shows once, then sorts by port and PID.
fn dedupe_and_sort(entries: Vec<PortEntry>) -> Vec<PortEntry> {
    let mut seen = HashSet::new();
    let mut unique: Vec<PortEntry> = entries
        .into_iter()
        .filter(|entry| seen.insert((entry.pid, entry.port)))
        .collect();
    unique.sort_by_key(|entry| (entry.port, entry.pid));
    unique
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        protocol: Protocol,
        address: &str,
        port: u16,
        pid: u32,
        process: &str,
        user: &str,
    ) -> PortEntry {
        PortEntry {
            protocol,
            local_address: address.to_owned(),
            port,
            pid,
            process: process.to_owned(),
            user: user.to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
            cpu_percent: None,
            memory_bytes: None,
        }
    }

    #[test]
    fn parses_and_dedupes_lsof_output() {
        let output = "
COMMAND   PID USER   FD   TYPE             DEVICE SIZE/OFF NODE NAME
node    12345 dev   22u  IPv4 0xabc123        0t0  TCP *:3000 (LISTEN)
node    12345 dev   23u  IPv6 0xabc456        0t0  TCP *:3000 (LISTEN)
postgres 999 dev    7u  IPv4 0xabc789        0t0  TCP 127.0.0.1:5432 (LISTEN)
";

        assert_eq!(
            parse_lsof_output(output),
            vec![
                entry(Protocol::Tcp, "0.0.0.0", 3000, 12345, "node", "dev"),
                entry(Protocol::Tcp, "127.0.0.1", 5432, 999, "postgres", "dev"),
            ]
        );
    }

    #[test]
    fn lsof_output_with_only_a_header_is_empty() {
        assert!(
            parse_lsof_output("COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n").is_empty()
        );
        assert!(parse_lsof_output("").is_empty());
    }

    #[test]
    fn lsof_ipv6_listener_is_tcp6_and_sorted_by_port_then_pid() {
        let output = "
COMMAND   PID USER   FD   TYPE  DEVICE SIZE/OFF NODE NAME
java      20 dev   5u  IPv6 0x1        0t0  TCP [::1]:8080 (LISTEN)
java      10 dev   5u  IPv6 0x2        0t0  TCP [::]:8080 (LISTEN)
ruby      30 dev   5u  IPv4 0x3        0t0  TCP 127.0.0.1:4000 (LISTEN)
";

        assert_eq!(
            parse_lsof_output(output),
            vec![
                entry(Protocol::Tcp, "127.0.0.1", 4000, 30, "ruby", "dev"),
                entry(Protocol::Tcp6, "0.0.0.0", 8080, 10, "java", "dev"),
                entry(Protocol::Tcp6, "::1", 8080, 20, "java", "dev"),
            ]
        );
    }

    #[test]
    fn lsof_names_are_decoded() {
        assert_eq!(decode_lsof_name("Code\\x20H"), "Code H");
        assert_eq!(decode_lsof_name("T3\\x20Cod"), "T3 Cod");
        assert_eq!(decode_lsof_name("AirPlay\\x2"), "AirPlay");
        assert_eq!(decode_lsof_name("AirPlay\\x"), "AirPlay");
        assert_eq!(decode_lsof_name("AirPlay\\"), "AirPlay");
        assert_eq!(decode_lsof_name("node"), "node");
        // A control character stays one; the display shows it as `?`.
        assert_eq!(decode_lsof_name("evil\\x1b"), "evil\u{1b}");
    }

    #[test]
    fn endpoint_addresses_are_normalised() {
        assert_eq!(parse_endpoint("*:3000"), Some(("0.0.0.0".to_owned(), 3000)));
        assert_eq!(
            parse_endpoint(":::8080"),
            Some(("0.0.0.0".to_owned(), 8080))
        );
        assert_eq!(
            parse_endpoint("[::]:8080"),
            Some(("0.0.0.0".to_owned(), 8080))
        );
        assert_eq!(parse_endpoint("[::1]:5432"), Some(("::1".to_owned(), 5432)));
        assert_eq!(parse_endpoint(":9000"), Some(("0.0.0.0".to_owned(), 9000)));
        assert_eq!(parse_endpoint("127.0.0.1:*"), None);
        assert_eq!(parse_endpoint("no-port"), None);
    }

    #[test]
    fn filters_by_port() {
        let ports = vec![
            entry(Protocol::Tcp, "0.0.0.0", 3000, 1, "node", "dev"),
            entry(Protocol::Tcp, "0.0.0.0", 8080, 2, "node", "dev"),
        ];

        assert_eq!(
            filter_by_port(ports.clone(), Some(3000)),
            vec![ports[0].clone()]
        );
        assert!(filter_by_port(ports.clone(), Some(5432)).is_empty());
        assert_eq!(filter_by_port(ports.clone(), None), ports);
    }

    /// A `node` that is really Next.js, a Postgres in a data folder, and a process whose
    /// command and folder could not be read.
    fn processes_with_context() -> Vec<PortEntry> {
        let mut next = entry(Protocol::Tcp, "0.0.0.0", 3000, 1, "node", "dev");
        next.command = "next-server (v16.4.2)".to_owned();
        next.cwd = "/Users/dev/Developer/Shop-Web".to_owned();
        let mut postgres = entry(Protocol::Tcp, "127.0.0.1", 5432, 2, "postgres", "dev");
        postgres.command =
            "/opt/homebrew/bin/postgres -D /opt/homebrew/var/postgresql@17".to_owned();
        postgres.cwd = "/opt/homebrew/var/postgresql@17".to_owned();
        let unread = entry(Protocol::Tcp, "0.0.0.0", 8080, 3, "nginx", "root");
        vec![next, postgres, unread]
    }

    fn pids_matching(text: &str) -> Vec<u32> {
        filter_by_process(processes_with_context(), Some(text))
            .iter()
            .map(|entry| entry.pid)
            .collect()
    }

    #[test]
    fn process_filter_matches_the_name_ignoring_case() {
        assert_eq!(pids_matching("NODE"), vec![1]);
        assert_eq!(pids_matching("gres"), vec![2]);
        assert_eq!(pids_matching("NginX"), vec![3]);
        assert_eq!(
            filter_by_process(processes_with_context(), None),
            processes_with_context()
        );
    }

    #[test]
    fn process_filter_matches_the_full_command_ignoring_case() {
        // `lsof` names it `node`; only the command line says it is Next.js.
        assert_eq!(pids_matching("next"), vec![1]);
        assert_eq!(pids_matching("Next-Server"), vec![1]);
        assert_eq!(pids_matching("homebrew/bin"), vec![2]);
    }

    #[test]
    fn process_filter_matches_the_folder_ignoring_case() {
        assert_eq!(pids_matching("shop-web"), vec![1]);
        assert_eq!(pids_matching("developer/SHOP"), vec![1]);
        assert_eq!(pids_matching("postgresql@17"), vec![2]);
    }

    #[test]
    fn unread_command_and_folder_never_match() {
        // Processes 1 and 2 have a `-` in their command. Process 3's command and folder
        // were not read and show as `-`, which must not count.
        assert_eq!(pids_matching("-"), vec![1, 2]);
        assert!(pids_matching("no-such-text").is_empty());
    }

    #[test]
    fn process_filter_matches_the_container_name_ignoring_case() {
        let mut docker = entry(Protocol::Tcp, "127.0.0.1", 5432, 7, "com.docke", "dev");
        docker.container = Some(Container {
            id: "4f2a9c1b7e3d".to_owned(),
            name: "web-Postgres-1".to_owned(),
        });
        let ports = vec![
            entry(Protocol::Tcp, "0.0.0.0", 3000, 1, "node", "dev"),
            docker,
        ];

        assert_eq!(
            filter_by_process(ports.clone(), Some("postgres")),
            vec![ports[1].clone()]
        );
        assert_eq!(
            filter_by_process(ports.clone(), Some("docke")),
            vec![ports[1].clone()]
        );
    }

    #[test]
    fn port_and_process_filters_combine() {
        let ports = filter_by_port(processes_with_context(), Some(3000));
        assert_eq!(filter_by_process(ports.clone(), Some("next")), ports);
        assert!(filter_by_process(ports, Some("postgres")).is_empty());
    }

    #[test]
    fn json_has_the_v1_keys_then_command_cwd_and_container() {
        let mut entry = entry(Protocol::Tcp6, "::1", 5432, 999, "postgres", "dev");
        entry.command = "postgres -D /usr/local/var/postgres".to_owned();
        entry.cwd = "/usr/local/var/postgres".to_owned();
        entry.cpu_percent = CpuPercent::parse("11.7");
        entry.memory_bytes = Some(217_055_232);
        let json = serde_json::to_value(entry).expect("entry serializes");

        assert_eq!(
            json,
            serde_json::json!({
                "protocol": "TCP6",
                "localAddress": "::1",
                "port": 5432,
                "pid": 999,
                "process": "postgres",
                "user": "dev",
                "state": "LISTEN",
                "command": "postgres -D /usr/local/var/postgres",
                "cwd": "/usr/local/var/postgres",
                "container": null,
                "cpuPercent": 11.7,
                "memoryBytes": 217_055_232,
            })
        );
    }

    #[test]
    fn cpu_use_keeps_one_decimal_and_can_pass_100() {
        for (text, expected) in [
            ("0.0", 0.0),
            ("11.7", 11.7),
            ("99.9", 99.9),
            ("812.3", 812.3),
        ] {
            let cpu = CpuPercent::parse(text).expect("a valid percentage");
            assert_eq!(serde_json::json!(cpu), serde_json::json!(expected));
        }
        for text in ["", "-", "-1.0", "NaN", "inf", "1e300", "11,7"] {
            assert_eq!(CpuPercent::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn json_container_is_the_container_name() {
        let mut docker = entry(Protocol::Tcp, "127.0.0.1", 5432, 7, "com.docke", "dev");
        docker.container = Some(Container {
            id: "4f2a9c1b7e3d".to_owned(),
            name: "web-postgres-1".to_owned(),
        });
        let text = serde_json::to_string(&docker).expect("entry serializes");

        // `container` is the name, after the seven keys v1 had and `command` and `cwd`.
        assert!(
            text.ends_with(
                r#","cwd":"-","container":"web-postgres-1","cpuPercent":null,"memoryBytes":null}"#
            ),
            "{text}"
        );
    }

    #[test]
    fn scanned_entries_start_without_command_or_cwd() {
        let output = "COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n\
                      node 12345 dev 22u IPv4 0x1 0t0 TCP *:3000 (LISTEN)\n";
        let [entry] = parse_lsof_output(output).try_into().expect("one entry");
        assert_eq!((entry.command.as_str(), entry.cwd.as_str()), ("-", "-"));
    }
}
